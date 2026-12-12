#!/usr/bin/env python3
"""Checks the virtual-amp example of aes70-device with AES70py (MIT) as the controller.

Usage: device-check-aes70py.py PORT [HOST]   (HOST defaults to 127.0.0.1)

scripts/device-check.sh starts the example and runs this with AES70py importable.
Only AES70py's public controller API is used; nothing of it is copied here.

Each step prints one line: OK; MISMATCH when the device answered something other
than expected, answered with an error status, did not answer within the time-out,
or could not be reached; LIBRARY-FAULT when AES70py itself raised an exception
before a comparison could be made. A summary line counts each status.

Exit status: 0 if no line is a MISMATCH, 1 if any is, 2 on bad arguments.
"""
import asyncio
import contextlib
import io
import os
import sys

from aes70.controller.remote_device import RemoteDevice
from aes70.controller.remote_error import RemoteError
from aes70.controller.tcp_connection import connect

OK, FAULT, MISMATCH = "OK", "LIBRARY-FAULT", "MISMATCH"

# What the example serves (crates/aes70-device/examples/virtual-amp.rs).
DEVICE_NAME = "Virtual Amp"
CHANNEL_ROLES = ["Ch 1", "Ch 2"]
ROOT_BLOCK_ONO = 100
OCA_BLOCK = [1, 1, 3]

# Seconds to wait for each answer.
PATIENCE = 5.0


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
        raise Mismatch("%s: the device answered %s" % (what, e))
    except TimeoutError:
        raise Mismatch("%s: no answer within %.0f s" % (what, PATIENCE))
    except Exception as e:  # AES70py raises plain exceptions of many kinds
        raise LibraryFault("%s raised %s: %s" % (what, type(e).__name__, e))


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
        """Runs one step; True when it is OK."""
        try:
            why = await run()
            status = OK
        except Mismatch as e:
            status, why = MISMATCH, str(e)
        except LibraryFault as e:
            status, why = FAULT, str(e)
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
        """The tree as AES70py walks it: each member's role, and its own (empty)
        member list."""
        tree = await ask("get_device_tree", self.device.get_device_tree)
        # A list of the root block's members, each followed by the list of its
        # own members when it is a block.
        if len(tree) != 2 * len(CHANNEL_ROLES):
            raise Mismatch("%d entries, expected %d: %r" % (len(tree), 2 * len(CHANNEL_ROLES), tree))
        roles = []
        for block, children in zip(tree[0::2], tree[1::2]):
            role = await ask("GetRole of object %s" % block.ObjectNumber, block.GetRole)
            roles.append(role)
            if children != []:
                raise Mismatch("%r has members %r, expected none" % (role, children))
            members = await ask("GetMembers of %r" % role, block.GetMembers)
            if list(members) != []:
                raise Mismatch("%r lists members %r, expected none" % (role, members))
        if roles != CHANNEL_ROLES:
            raise Mismatch("roles %r, expected %r" % (roles, CHANNEL_ROLES))
        return "roles %r, no members below them" % roles

    async def members_recursive(self):
        members = await ask("Root.GetMembersRecursive", self.device.Root.GetMembersRecursive)
        found = [
            (class_id(field(m, "MemberObjectIdentification")), field(m, "ContainerObjectNumber"))
            for m in members
        ]
        expected = [(OCA_BLOCK, ROOT_BLOCK_ONO)] * len(CHANNEL_ROLES)
        if found != expected:
            raise Mismatch("%r, expected %r" % (found, expected))
        return "%d blocks, both in the root block" % len(found)

    async def run(self):
        if await self.step("connect", self.connect):
            await self.step("device name", self.device_name)
            await self.step("root block members", self.root_members)
            await self.step("device tree", self.device_tree)
            await self.step("root block members, recursive", self.members_recursive)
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
        return asyncio.run(check.run())
    finally:
        check.close()


if __name__ == "__main__":
    status = main()
    sys.stdout.flush()
    sys.stderr.flush()
    # AES70py's receiving thread may outlive the connection; do not wait for it.
    os._exit(status)
