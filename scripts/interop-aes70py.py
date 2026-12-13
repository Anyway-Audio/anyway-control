#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
"""Interop check of aes70-ocp1 against AES70py (MIT), run as a program.

Reads the lines printed by `cargo run -p aes70-ocp1 --example vectors` on stdin:
kind, name and hex, separated by tabs. AES70py must be importable (see
scripts/interop.sh, which sets PYTHONPATH and checks the Python version).
Nothing of AES70py is copied here; the script only imports the installed package.

For a `pdu` line, AES70py decodes the message and encodes it again; the result
must equal the input from offset 3 on (AES70py ignores the version field).
For a `value` line, the named AES70py type decodes the bytes and encodes them
again; the result must equal the input. A name with no AES70py type is UNCHECKED.

A defect in AES70py itself (an AttributeError or TypeError raised from its own
code) is reported as LIBRARY-FAULT, with whatever direction did work; it does not
change the exit status. A byte difference, a value that decodes differently from
what was sent, or any other failure is MISMATCH. A summary line counts each status.

Exit status: 0 if no line is a MISMATCH, 1 if any is, 2 on bad input.
"""
import contextlib
import io
import sys

from aes70.ocp1.decode_message import decode_message
from aes70.ocp1.encode_message import encode_message
from aes70.ocp1.ocabitstring import OcaBitstring
from aes70.ocp1.ocablob import OcaBlob
from aes70.ocp1.ocaclassidentification import OcaClassIdentification
from aes70.ocp1.ocafloat32 import OcaFloat32
from aes70.ocp1.ocaint64 import OcaInt64
from aes70.ocp1.ocalist import OcaList
from aes70.ocp1.ocalist2d import OcaList2D
from aes70.ocp1.ocamap import OcaMap
from aes70.ocp1.ocastring import OcaString
from aes70.ocp1.ocauint16 import OcaUint16
from aes70.ocp1.ocauint8 import OcaUint8

# Value names as printed by the example, mapped to AES70py types, with the value
# the bytes must decode to.
VALUE_TYPES = {
    "OcaString": (lambda: OcaString, "h\xe9llo"),
    "OcaList<OcaFloat32>": (lambda: OcaList(OcaFloat32), [1.0, -0.5]),
    "OcaInt64": (lambda: OcaInt64, -4294967297),
    "OcaBitstring": (
        lambda: OcaBitstring,
        [True, False, True, False, False, False, False, True, True],
    ),
    # AES70py reads the class ID as a String16: each field is one code unit.
    "OcaClassIdentification": (
        lambda: OcaClassIdentification,
        {"ClassID": "\x01\x01\x01\x05", "ClassVersion": 3},
    ),
    "OcaBlob": (lambda: OcaBlob, b"\x01\x02\x03"),
    "OcaMap<OcaUint16,OcaUint8>": (lambda: OcaMap(OcaUint16, OcaUint8), {1: 10, 2: 20}),
    "OcaList2D<OcaUint8>": (lambda: OcaList2D(OcaUint8), [[1, 2, 3], [4, 5, 6]]),
}

OK, UNCHECKED, FAULT, MISMATCH = "OK", "UNCHECKED", "LIBRARY-FAULT", "MISMATCH"


class LibraryFault(Exception):
    pass


def call(what, fn, *args):
    """Calls into AES70py with its stdout captured (it prints debugging lines).

    AttributeError and TypeError raised from its own code are library faults;
    anything else propagates and is a MISMATCH.
    """
    try:
        with contextlib.redirect_stdout(io.StringIO()):
            return fn(*args)
    except (AttributeError, TypeError) as e:
        raise LibraryFault("%s raised %s: %s" % (what, type(e).__name__, e))


def check_pdu(data):
    buf = bytearray(data)
    messages = []
    try:
        end = call("decode_message", decode_message, buf, 0, messages)
    except LibraryFault as e:
        return FAULT, "%s; nothing else could be compared" % e
    if end == -1:
        return MISMATCH, "AES70py found the PDU incomplete"
    if end != len(buf):
        return MISMATCH, "AES70py consumed %d of %d bytes" % (end, len(buf))
    try:
        again = bytes(call("encode_message", encode_message, messages))
    except LibraryFault as e:
        return FAULT, "AES70py decoded the PDU; %s" % e
    if again[3:] != data[3:]:
        return MISMATCH, "re-encoded %s, expected %s" % (again.hex(), data.hex())
    return OK, ""


def as_plain(value):
    """AES70py's Struct decodes to an object but encodes from something
    subscriptable by field name, so hand it a dict of the fields."""
    if hasattr(value, "__dict__") and not isinstance(value, (list, dict, str, bytes)):
        return dict(vars(value))
    return value


def check_value(name, data):
    entry = VALUE_TYPES.get(name)
    if entry is None:
        return UNCHECKED, "no AES70py type"
    make, expected = entry
    buf = bytearray(data)
    try:
        typ = call("building the type", make)
        if typ is None:
            raise LibraryFault("building the type returned None")
        pos, value = call("decode_from", lambda b: typ.decode_from(b, 0), buf)
    except LibraryFault as e:
        return FAULT, "%s; nothing else could be compared" % e
    if pos != len(buf):
        return MISMATCH, "decoded %d of %d bytes" % (pos, len(buf))
    plain = as_plain(value)
    if plain != expected:
        return MISMATCH, "decoded to %r, expected %r" % (plain, expected)
    try:
        out = bytearray(call("encoded_length", lambda v: typ.encoded_length(v), plain))
        end = call("encode_to", lambda b, v: typ.encode_to(b, 0, v), out, plain)
    except LibraryFault as e:
        return FAULT, "AES70py decoded the expected value; %s" % e
    again = bytes(out[:end])
    if again != data:
        return MISMATCH, "re-encoded %s, expected %s" % (again.hex(), data.hex())
    return OK, ""


def main():
    counts = {OK: 0, UNCHECKED: 0, FAULT: 0, MISMATCH: 0}
    seen = 0
    for line in sys.stdin:
        line = line.rstrip("\n")
        if not line:
            continue
        parts = line.split("\t")
        if len(parts) != 3 or parts[0] not in ("pdu", "value"):
            print("bad input line: %r" % line, file=sys.stderr)
            return 2
        kind, name, hexstr = parts
        seen += 1
        data = bytes.fromhex(hexstr)
        try:
            status, why = check_pdu(data) if kind == "pdu" else check_value(name, data)
        except Exception as e:  # AES70py raises plain exceptions of many kinds
            status, why = MISMATCH, "AES70py raised %s: %s" % (type(e).__name__, e)
        counts[status] += 1
        print("%-13s %s %s%s" % (status, kind, name, ": " + why if why else ""))
    if seen == 0:
        print("no vectors on stdin", file=sys.stderr)
        return 2
    print(
        "summary: %d OK, %d UNCHECKED, %d LIBRARY-FAULT, %d MISMATCH"
        % (counts[OK], counts[UNCHECKED], counts[FAULT], counts[MISMATCH])
    )
    return 1 if counts[MISMATCH] else 0


if __name__ == "__main__":
    sys.exit(main())
