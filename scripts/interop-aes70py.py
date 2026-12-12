#!/usr/bin/env python3
"""Interop check of aes70-ocp1 against AES70py (MIT), run as a program.

Reads the lines printed by `cargo run -p aes70-ocp1 --example vectors` on stdin:
kind, name and hex, separated by tabs. AES70py must be importable (see
scripts/interop.sh, which sets PYTHONPATH and checks the Python version).
Nothing of AES70py is copied here; the script only imports the installed package.

For a `pdu` line, AES70py decodes the message and encodes it again; the result
must equal the input from offset 3 on (AES70py ignores the version field).
For a `value` line, the named AES70py type decodes the bytes and encodes them
again; the result must equal the input. A name with no AES70py type is UNCHECKED.

Exit status: 0 if no line failed, 1 if any did, 2 on bad input.
"""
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

# Value names as printed by the example, mapped to AES70py types.
VALUE_TYPES = {
    "OcaString": lambda: OcaString,
    "OcaList<OcaFloat32>": lambda: OcaList(OcaFloat32),
    "OcaInt64": lambda: OcaInt64,
    "OcaBitstring": lambda: OcaBitstring,
    "OcaClassIdentification": lambda: OcaClassIdentification,
    "OcaBlob": lambda: OcaBlob,
    "OcaMap<OcaUint16,OcaUint8>": lambda: OcaMap(OcaUint16, OcaUint8),
    "OcaList2D<OcaUint8>": lambda: OcaList2D(OcaUint8),
}


def check_pdu(data):
    buf = bytearray(data)
    messages = []
    end = decode_message(buf, 0, messages)
    if end == -1:
        return "AES70py found the PDU incomplete"
    if end != len(buf):
        return "AES70py consumed %d of %d bytes" % (end, len(buf))
    again = bytes(encode_message(messages))
    if again[3:] != data[3:]:
        return "re-encoded %s, expected %s" % (again.hex(), data.hex())
    return None


def check_value(name, data):
    make = VALUE_TYPES.get(name)
    if make is None:
        return "UNCHECKED"
    typ = make()
    buf = bytearray(data)
    pos, value = typ.decode_from(buf, 0)
    if pos != len(buf):
        return "decoded %d of %d bytes" % (pos, len(buf))
    out = bytearray(typ.encoded_length(value))
    end = typ.encode_to(out, 0, value)
    again = bytes(out[:end])
    if again != data:
        return "re-encoded %s, expected %s" % (again.hex(), data.hex())
    return None


def main():
    failed = 0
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
            problem = check_pdu(data) if kind == "pdu" else check_value(name, data)
        except Exception as e:  # AES70py raises plain exceptions of many kinds
            problem = "AES70py raised %s: %s" % (type(e).__name__, e)
        if problem is None:
            print("OK        %s %s" % (kind, name))
        elif problem == "UNCHECKED":
            print("UNCHECKED %s %s (no AES70py type)" % (kind, name))
        else:
            failed += 1
            print("MISMATCH  %s %s: %s" % (kind, name, problem))
    if seen == 0:
        print("no vectors on stdin", file=sys.stderr)
        return 2
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
