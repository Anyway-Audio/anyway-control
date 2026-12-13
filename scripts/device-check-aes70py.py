#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
"""Checks the virtual-amp example of aes70-device with AES70py (MIT) as the controller.

Usage: device-check-aes70py.py PORT [HOST]   (HOST defaults to 127.0.0.1)

scripts/device-check.sh starts the example and runs this with AES70py importable.
Only AES70py's public controller API is used; nothing of it is copied here.

Each step prints one line: OK; MISMATCH when the device answered something other
than expected, answered with an error status, did not answer within the time-out,
or could not be reached; LIBRARY-FAULT when AES70py itself raised an exception, or
gave a value of a shape the script does not know, before a comparison could be
made. A summary line counting each status is always printed.

Exit status: 0 if no line is a MISMATCH, 1 if any is, 2 on bad arguments.
"""
import asyncio
import contextlib
import io
import os
import sys
import time

from aes70.controller.remote_device import RemoteDevice
from aes70.controller.remote_error import RemoteError
from aes70.controller.tcp_connection import connect
from aes70.types.ocamutestate import OcaMuteState

OK, FAULT, MISMATCH = "OK", "LIBRARY-FAULT", "MISMATCH"

# What the example serves (crates/aes70-device/examples/virtual-amp.rs).
DEVICE_NAME = "Virtual Amp"
CHANNEL_ROLES = ["Ch 1", "Ch 2"]
ROOT_BLOCK_ONO = 100
OCA_BLOCK = [1, 1, 3]
# Each channel block's members, in order: role and class ID.
MEMBERS = [("Gain", [1, 1, 1, 5]), ("Mute", [1, 1, 1, 2]), ("Level", [1, 1, 2, 2])]
GAIN_LIMITS = (-80.0, 12.0)
START_GAIN = 0.0

# Seconds to wait for each answer.
PATIENCE = 5.0
# The level sensor must notify at least this often within this many seconds.
LEVEL_NOTIFICATIONS, LEVEL_WINDOW = 5, 2.0


class LibraryFault(Exception):
    """AES70py raised an exception of its own."""


class Mismatch(Exception):
    """The device did not give what was expected."""


async def ask(what, make):
    """Runs `make()`, an AES70py call returning an awaitable, and waits for its
    result. AES70py's own output (it prints debugging lines) is swallowed."""
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            return await asyncio.wait_for(make(), PATIENCE)
    except RemoteError as e:
        raise Mismatch("%s: the device answered %s" % (what, e)) from e
    except TimeoutError:
        raise Mismatch("%s: no answer within %.0f s" % (what, PATIENCE))
    except Exception as e:  # AES70py raises plain exceptions of many kinds
        raise LibraryFault("%s raised %s: %s" % (what, type(e).__name__, e))


def values(arguments):
    """The values of an AES70py Arguments (a method's several outputs) as a list."""
    try:
        return [arguments.item(i) for i in range(arguments.length)]
    except Exception as e:
        raise LibraryFault("outputs %r of unknown shape: %s" % (arguments, e))


def enum_name(value):
    """The item name of an enum value AES70py decoded."""
    try:
        return value.name
    except Exception as e:
        raise LibraryFault("enum value %r of unknown shape: %s" % (value, e))


def field(value, name):
    """A field of a value AES70py decoded, as an attribute or a key."""
    if isinstance(value, dict) and name in value:
        return value[name]
    if hasattr(value, name):
        return getattr(value, name)
    raise Mismatch("a decoded value has no field %s: %r" % (name, value))


def class_id(identification):
    """The class ID's fields as a list of ints. AES70py reads the class ID as a
    String16, one code unit per field."""
    cid = field(field(identification, "ClassIdentification"), "ClassID")
    if isinstance(cid, str):
        return [ord(c) for c in cid]
    return list(cid)


class Check:
    def __init__(self, host, port):
        self.host, self.port = host, port
        self.connection = None
        self.device = None
        self.counts = {OK: 0, FAULT: 0, MISMATCH: 0}

    def report(self, status, step, why=""):
        self.counts[status] += 1
        print("%-13s %s%s" % (status, step, ": " + why if why else ""), flush=True)

    async def step(self, name, run):
        """Runs one step; True when it is OK. An exception other than the two
        of this script comes from AES70py (or a value of a shape it did not
        expect) and is a LIBRARY-FAULT."""
        try:
            why = await run()
            status = OK
        except Mismatch as e:
            status, why = MISMATCH, str(e)
        except LibraryFault as e:
            status, why = FAULT, str(e)
        except Exception as e:
            status, why = FAULT, "unexpected %s: %s" % (type(e).__name__, e)
        self.report(status, name, why or "")
        return status == OK

    async def connect(self):
        try:
            with contextlib.redirect_stdout(io.StringIO()):
                self.connection = connect(host=self.host, port=self.port)
                self.device = RemoteDevice(self.connection)
        except OSError as e:
            raise Mismatch("cannot reach %s:%d: %s" % (self.host, self.port, e))
        except Exception as e:
            raise LibraryFault("connecting raised %s: %s" % (type(e).__name__, e))
        return "%s:%d" % (self.host, self.port)

    async def device_name(self):
        name = await ask("DeviceManager.GetDeviceName", self.device.DeviceManager.GetDeviceName)
        if name != DEVICE_NAME:
            raise Mismatch("%r, expected %r" % (name, DEVICE_NAME))
        return repr(name)

    async def root_members(self):
        members = await ask("Root.GetMembers", self.device.Root.GetMembers)
        found = [(field(m, "ONo"), class_id(m)) for m in members]
        if len(found) != len(CHANNEL_ROLES) or any(c != OCA_BLOCK for _, c in found):
            raise Mismatch("%r, expected %d blocks" % (found, len(CHANNEL_ROLES)))
        return "objects %s, each an OcaBlock" % [o for o, _ in found]

    async def device_tree(self):
        """The tree as AES70py walks it: each channel block's role, and the
        roles of its members. Keeps the first channel's objects for the steps
        that follow."""
        tree = await ask("get_device_tree", self.device.get_device_tree)
        # A list of the root block's members, each followed by the list of its
        # own members when it is a block.
        if len(tree) != 2 * len(CHANNEL_ROLES):
            raise Mismatch("%d entries, expected %d: %r" % (len(tree), 2 * len(CHANNEL_ROLES), tree))
        roles = []
        for block, children in zip(tree[0::2], tree[1::2]):
            role = await ask("GetRole of object %s" % block.ObjectNumber, block.GetRole)
            roles.append(role)
            member_roles = [await ask("GetRole of a member of %r" % role, m.GetRole) for m in children]
            expected = [r for r, _ in MEMBERS]
            if member_roles != expected:
                raise Mismatch("%r holds %r, expected %r" % (role, member_roles, expected))
            members = await ask("GetMembers of %r" % role, block.GetMembers)
            found = [class_id(m) for m in members]
            if found != [c for _, c in MEMBERS]:
                raise Mismatch("%r lists classes %r, expected %r" % (role, found, MEMBERS))
        if roles != CHANNEL_ROLES:
            raise Mismatch("roles %r, expected %r" % (roles, CHANNEL_ROLES))
        self.gain, self.mute, self.level = tree[1]
        return "roles %r, each holding %r" % (roles, [r for r, _ in MEMBERS])

    async def members_recursive(self):
        members = await ask("Root.GetMembersRecursive", self.device.Root.GetMembersRecursive)
        found = [
            (class_id(field(m, "MemberObjectIdentification")), field(m, "ContainerObjectNumber"))
            for m in members
        ]
        blocks = [field(field(m, "MemberObjectIdentification"), "ONo") for m in members[:: len(MEMBERS) + 1]]
        expected = []
        for block in blocks:
            expected.append((OCA_BLOCK, ROOT_BLOCK_ONO))
            expected.extend((c, block) for _, c in MEMBERS)
        if len(blocks) != len(CHANNEL_ROLES) or found != expected:
            raise Mismatch("%r, expected %r" % (found, expected))
        return "%d objects: each block, then its members" % len(found)

    async def read_gain(self):
        got = values(await ask("Gain.GetGain", self.gain.GetGain))
        if got != [START_GAIN, *GAIN_LIMITS]:
            raise Mismatch("%r, expected %r" % (got, [START_GAIN, *GAIN_LIMITS]))
        return "%r dB, limits %r to %r" % tuple(got)

    async def set_gain(self):
        await ask("Gain.SetGain(-6)", lambda: self.gain.SetGain(-6.0))
        got = values(await ask("Gain.GetGain", self.gain.GetGain))
        if got[:1] != [-6.0]:
            raise Mismatch("read back %r, expected -6.0" % got)
        return "read back %r dB" % got[0]

    async def refuse_gain(self):
        try:
            await ask("Gain.SetGain(99)", lambda: self.gain.SetGain(99.0))
        except Mismatch as e:
            # AES70py's RemoteError reads as the status's name.
            if isinstance(e.__cause__, RemoteError) and str(e.__cause__) == "ParameterOutOfRange":
                return "refused: ParameterOutOfRange"
            raise Mismatch("refused, but not with ParameterOutOfRange: %s" % e)
        raise Mismatch("99 dB was accepted")

    async def mute_unmute(self):
        seen = []
        for state in (OcaMuteState.Muted, OcaMuteState.Unmuted):
            await ask("Mute.SetState(%s)" % enum_name(state), lambda: self.mute.SetState(state))
            got = enum_name(await ask("Mute.GetState", self.mute.GetState))
            if got != enum_name(state):
                raise Mismatch("read back %s after setting %s" % (got, enum_name(state)))
            seen.append(got)
        return "read back %s" % " then ".join(seen)

    async def level_notifications(self):
        readings = []

        def on_reading(*args):
            readings.append(args[0])

        # The subscription is kept until the connection closes: after AES70py
        # unsubscribes (the device answers RemoveSubscription2 OK), AES70py
        # (commit f6bd999) leaves every later answer unread.
        with contextlib.redirect_stdout(io.StringIO()):
            self.level.OnReadingChanged.subscribe(on_reading)
        started = time.monotonic()
        await asyncio.sleep(LEVEL_WINDOW)
        count = len(readings)
        if count < LEVEL_NOTIFICATIONS:
            raise Mismatch(
                "%d notifications in %.1f s, expected at least %d"
                % (count, time.monotonic() - started, LEVEL_NOTIFICATIONS)
            )
        return "%d notifications in %.0f s, readings %.1f to %.1f dB" % (
            count, LEVEL_WINDOW, min(readings), max(readings)
        )

    async def gain_notification(self):
        changes = []

        def on_gain(*args):
            changes.append(args[0])

        # Kept until the connection closes, as the level's is.
        with contextlib.redirect_stdout(io.StringIO()):
            self.gain.OnGainChanged.subscribe(on_gain)
        # Give the subscription time to reach the device before the change.
        await asyncio.sleep(0.5)
        await ask("Gain.SetGain(-12)", lambda: self.gain.SetGain(-12.0))
        deadline = time.monotonic() + PATIENCE
        while -12.0 not in changes and time.monotonic() < deadline:
            await asyncio.sleep(0.05)
        if -12.0 not in changes:
            raise Mismatch("no notification of -12.0 within %.0f s (got %r)" % (PATIENCE, changes))
        return "notified of %r dB" % changes

    async def run(self):
        if not await self.step("connect", self.connect):
            return
        await self.step("device name", self.device_name)
        await self.step("root block members", self.root_members)
        if not await self.step("device tree", self.device_tree):
            return
        await self.step("root block members, recursive", self.members_recursive)
        await self.step("gain with limits", self.read_gain)
        await self.step("gain set to -6 dB", self.set_gain)
        await self.step("gain of 99 dB refused", self.refuse_gain)
        await self.step("mute and unmute", self.mute_unmute)
        await self.step("level sensor notifies", self.level_notifications)
        await self.step("gain change notified", self.gain_notification)

    def summary(self):
        print(
            "summary: %d OK, %d LIBRARY-FAULT, %d MISMATCH"
            % (self.counts[OK], self.counts[FAULT], self.counts[MISMATCH]),
            flush=True,
        )
        return 1 if self.counts[MISMATCH] else 0

    def close(self):
        if self.connection is not None:
            with contextlib.suppress(Exception), contextlib.redirect_stdout(io.StringIO()):
                self.connection.close()


def main():
    if len(sys.argv) not in (2, 3) or not sys.argv[1].isdigit():
        print("usage: device-check-aes70py.py PORT [HOST]", file=sys.stderr)
        return 2
    check = Check(sys.argv[2] if len(sys.argv) == 3 else "127.0.0.1", int(sys.argv[1]))
    try:
        asyncio.run(check.run())
    except Exception as e:
        check.report(FAULT, "run", "unexpected %s: %s" % (type(e).__name__, e))
    status = check.summary()
    print(
        "NOTE: unsubscribing is not checked: AES70py stops reading answers"
        " after it unsubscribes",
        flush=True,
    )
    # AES70py prints lines of its own as the connection closes; the run is
    # over, so they are dropped.
    sys.stdout = sys.stderr = io.StringIO()
    check.close()
    return status


if __name__ == "__main__":
    status = main()
    sys.__stdout__.flush()
    sys.__stderr__.flush()
    # AES70py's receiving thread may outlive the connection; do not wait for it.
    os._exit(status)
