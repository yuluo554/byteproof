#!/usr/bin/env python3
"""Regenerate the embedded codec / printability tables of organ `mojibake-forensics`.

Outputs (byte-for-byte reproducible; both are locked by
`crates/byteproof-core/tests/mojibake_tables.rs`):

    crates/byteproof-core/src/organs/mojibake_forensics/tables.bin      (codec tables)
    crates/byteproof-core/src/organs/mojibake_forensics/printable.bin   (repr() printability)

The only inputs are the CPython standard library codecs named by the organ's
frozen encoder/decoder lists (`spec.ENCODERS` / `spec.DECODERS`) plus
`str.isprintable` (the `unicodedata` data shipped with CPython).  This script is
read-only on the legacy Python clone: it imports nothing from `byteproof`; it
just asks CPython's own codecs to encode/decode every candidate byte sequence
and every code point, so the Rust tables match the legacy oracle exactly instead
of relying on `encoding_rs` (which differs from CPython on e.g. big5 duplicate
mappings, shift_jis yen/overline aliases and the euc-kr UHC hangul composition).

======================================================================
tables.bin -- layout (all words are little-endian u32, no header)
======================================================================

     u32 offset   length      section      what it holds
     ----------   --------    ----------   -------------------------------------
          0         8 * 256     dec1       one-byte decode table per codec
                                            (0x00000000.. slots of 256 words,
                                             in CODECS order below);
                                             each entry is a code point, or
                                             INVALID (0xFFFFFFFF) when the byte
                                             does not decode on its own
       2048     6 * 65536      dec2       two-byte decode table for the first six
                                            codecs (the CJK ones): key is
                                            b1 << 8 | b2, value is a code point
                                            or INVALID; only sequences that
                                            decode to exactly one character are
                                            stored (single-byte rules for
                                            0xA1..0xDF halfwidth katakana and the
                                            euc-kr composition lead 0xA4D4 are
                                            handled by codec.rs, not here)
     395264        65536       dec3       euc-jp three-byte table: bytes
                                            0x8F b2 b3 -> key b2 << 8 | b3
     460800     8 * 65536       enc       encode table per codec (CODECS order):
                                            cp -> packed bytes
                                            len << 24 | bytes   (len 1..4)
                                            0                   = not encodable
                                            0xFF000000 | idx     = euc-kr 8-byte
                                            composition, see the kr pool
     985088      1 + 3 * nr     ranges     gb18030 four-byte runs:
                                            count, then (linear_start,
                                            linear_end, cp_start) triples; a
                                            linear slot in [start, end] maps to
                                            cp_start + (lin - start); the CPython
                                            4-byte space has unmapped gaps, which
                                            simply fall between runs
     985710      1 + 2 * nk     kr         euc-kr 8-byte encodings:
                                            count, then (first 4 bytes as one
                                            big-endian u32, last 4 bytes as one
                                            big-endian u32); CPython's euc-kr
                                            (CP949/UHC) encodes 8822 hangul
                                            syllables as 0xA4D4 + L + V + T jamo
                                            pairs instead of a 2-byte code

  CODECS = gb18030, gbk, big5, shift_jis, euc-jp, euc-kr, cp1252, cp437
  (dec1/enc have 8 slots, dec2 has the first 6, dec3 is one table for euc-jp.)

  Why split this way: the Rust search probes these tables on every chain step,
  so every lookup must be a single indexed load (no binary search, no parsing
  at startup) -- hence dense 65536-word tables keyed by the raw byte pair and
  by the code point.  The two sparse sections (gb18030 runs, euc-kr pool) stay
  run-length/index encoded because their dense form would be megabytes larger;
  they are touched rarely and looked up with a binary search / index.

======================================================================
printable.bin -- layout (little-endian u32, no header)
======================================================================

    u32 offset   length      what it holds
         0            1      number of runs
         1      2 * runs     (first cp, last cp) pairs, ascending, of every code
                           point for which `chr(cp).isprintable()` is False
                           (categories Cc, Cf, Cs, Co, Cn, Zl, Zp, Zs except
                           U+0020).  Python's `repr(str)` escapes exactly those,
                           and the organ renders `%r` in messages, so the ranges
                           come from CPython instead of a hand-made category table.

Usage:  python tools/gen_mojibake_tables.py
"""

from __future__ import annotations

import hashlib
import os
import struct
import sys

CODECS = ["gb18030", "gbk", "big5", "shift_jis", "euc-jp", "euc-kr", "cp1252", "cp437"]
DEC2_CODECS = CODECS[:6]
INVALID = 0xFFFFFFFF

# Frozen digests of the two files as committed.  A mismatch means the CPython
# codec tables (or isprintable data) differ from the ones the Rust tables were
# generated from -- do not silently rewrite the binaries, investigate first.
EXPECTED = {
    "tables.bin": "3aba3185142fab81ea2d5f3db8b4a9ab0399c6cd2ff9515841f5d00194c2f806",
    "printable.bin": "24e97141cbe548ccc9a18f293af0656a0beaa4274f67dda9afdfb9e60248cb2b",
}

HERE = os.path.dirname(os.path.abspath(__file__))
KIT = os.path.dirname(HERE)
OUT_DIR = os.path.join(
    KIT, "crates", "byteproof-core", "src", "organs", "mojibake_forensics"
)


# --------------------------------------------------------------------------- dec1
def dec1_table(codec):
    """One-byte decode table: byte -> code point (only single-character decodes)."""
    table = [INVALID] * 256
    for byte in range(256):
        try:
            text = bytes([byte]).decode(codec)
        except UnicodeDecodeError:
            continue
        assert len(text) == 1, (codec, byte, text)
        table[byte] = ord(text)
    return table


# --------------------------------------------------------------------------- dec2
def dec2_table(codec):
    """Two-byte decode table: b1 << 8 | b2 -> code point (high lead bytes only)."""
    table = [INVALID] * 65536
    for b1 in range(0x80, 256):
        for b2 in range(256):
            try:
                text = bytes([b1, b2]).decode(codec)
            except UnicodeDecodeError:
                continue
            if len(text) == 1:
                table[(b1 << 8) | b2] = ord(text)
    return table


# --------------------------------------------------------------------------- dec3
def dec3_eucjp():
    """euc-jp JIS X 0212 form: 0x8F b2 b3 -> key b2 << 8 | b3."""
    table = [INVALID] * 65536
    for b2 in range(256):
        for b3 in range(256):
            try:
                text = bytes([0x8F, b2, b3]).decode("euc-jp")
            except UnicodeDecodeError:
                continue
            if len(text) == 1:
                table[(b2 << 8) | b3] = ord(text)
    return table


# --------------------------------------------------------------------------- enc
def enc_table(codec, kr_multi):
    """Encode table for the BMP: cp -> len << 24 | big-endian bytes.

    gb18030's four-byte encodings are left as 0; codec.rs derives them from the
    `ranges` section (the two are verified to agree below).  The 8822 eight-byte
    euc-kr compositions go into `kr_multi` and the table stores 0xFF000000|idx.
    """
    table = [0] * 65536
    four_byte = []
    for cp in range(0x10000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        try:
            encoded = chr(cp).encode(codec)
        except UnicodeEncodeError:
            continue
        if codec == "gb18030" and len(encoded) == 4:
            # covered by the 4-byte runs; asserted in build_tables()
            four_byte.append((cp, encoded))
            table[cp] = 0
            continue
        if len(encoded) > 4:
            assert codec == "euc-kr" and len(encoded) == 8, (codec, cp, encoded)
            idx = len(kr_multi)
            kr_multi.append(
                (
                    int.from_bytes(encoded[:4], "big"),
                    int.from_bytes(encoded[4:], "big"),
                )
            )
            table[cp] = 0xFF000000 | idx
        else:
            table[cp] = (len(encoded) << 24) | int.from_bytes(encoded, "big")
    return table, four_byte


# --------------------------------------------------------------------------- ranges
LINEAR_SPACE = 126 * 10 * 126 * 10  # gb18030 four-byte slot count


def gb18030_ranges():
    """Compress the gb18030 four-byte space into runs where cp - linear is constant."""
    values = [-1] * LINEAR_SPACE
    for b1 in range(0x81, 0xFF):
        for b2 in range(0x30, 0x3A):
            for b3 in range(0x81, 0xFF):
                for b4 in range(0x30, 0x3A):
                    lin = (
                        ((b1 - 0x81) * 10 + (b2 - 0x30)) * 1260
                        + (b3 - 0x81) * 10
                        + (b4 - 0x30)
                    )
                    try:
                        text = bytes([b1, b2, b3, b4]).decode("gb18030")
                    except UnicodeDecodeError:
                        continue
                    values[lin] = ord(text)
    ranges = []
    i = 0
    while i < LINEAR_SPACE:
        cp = values[i]
        if cp < 0:
            i += 1
            continue
        delta = cp - i
        j = i
        while j < LINEAR_SPACE and values[j] == j + delta:
            j += 1
        ranges.append((i, j - 1, cp))
        i = j
    return ranges


def gb18030_four_bytes(lin):
    return bytes(
        [
            0x81 + lin // 12600,
            0x30 + (lin // 1260) % 10,
            0x81 + (lin // 10) % 126,
            0x30 + lin % 10,
        ]
    )


def range_rev(ranges, cp):
    """code point -> linear slot (the inverse of a run), or None."""
    lo, hi = 0, len(ranges)
    while lo < hi:  # last run whose cp_start <= cp
        mid = (lo + hi) // 2
        if ranges[mid][2] <= cp:
            lo = mid + 1
        else:
            hi = mid
    if lo == 0:
        return None
    start, end, cp_start = ranges[lo - 1]
    if cp <= cp_start + (end - start):
        return start + (cp - cp_start)
    return None


# --------------------------------------------------------------------------- tables.bin
def build_tables():
    kr_multi = []
    parts = []
    for codec in CODECS:
        parts.append(dec1_table(codec))
    for codec in DEC2_CODECS:
        parts.append(dec2_table(codec))
    parts.append(dec3_eucjp())
    four_byte_checks = []
    for codec in CODECS:
        table, four_byte = enc_table(codec, kr_multi)
        parts.append(table)
        if codec == "gb18030":
            four_byte_checks = four_byte
    ranges = gb18030_ranges()

    # the 4-byte BMP encodings left out of the enc table must be exactly what the
    # runs decode; otherwise codec.rs would disagree with CPython.
    bad = 0
    for cp, encoded in four_byte_checks:
        lin = range_rev(ranges, cp)
        if lin is None or gb18030_four_bytes(lin) != encoded:
            bad += 1
    if bad:
        raise SystemExit("gb18030 4-byte table/range mismatch: %d code points" % bad)

    words = []
    for table in parts:
        words.extend(table)
    words.append(len(ranges))
    for start, end, cp_start in ranges:
        words.extend((start, end, cp_start))
    words.append(len(kr_multi))
    for hi, lo in kr_multi:
        words.extend((hi, lo))
    return struct.pack("<%dI" % len(words), *words), len(ranges), len(kr_multi)


# --------------------------------------------------------------------------- printable.bin
def build_printable():
    runs = []
    cp = 0
    limit = 0x110000
    while cp < limit:
        if chr(cp).isprintable():
            cp += 1
            continue
        end = cp
        while end + 1 < limit and not chr(end + 1).isprintable():
            end += 1
        runs.append((cp, end))
        cp = end + 1
    words = [len(runs)]
    for start, end in runs:
        words.extend((start, end))
    return struct.pack("<%dI" % len(words), *words), len(runs)


# --------------------------------------------------------------------------- main
def emit(name, blob):
    path = os.path.join(OUT_DIR, name)
    digest = hashlib.sha256(blob).hexdigest()
    old = None
    if os.path.isfile(path):
        with open(path, "rb") as fh:
            old = fh.read()
    identical = old == blob
    with open(path, "wb") as fh:
        fh.write(blob)
    print(
        "%-14s %8d bytes  sha256=%s  %s"
        % (
            name,
            len(blob),
            digest,
            "identical to previous file" if identical else "WRITTEN (content changed)",
        )
    )
    if digest != EXPECTED[name]:
        print("  !! expected sha256=%s" % EXPECTED[name], file=sys.stderr)
        print(
            "  !! CPython codec/isprintable data differs from the locked tables.",
            file=sys.stderr,
        )
        return False
    print("  ok: matches the locked sha256 (%s...)" % EXPECTED[name][:16])
    return True


def main():
    tables, nr, nk = build_tables()
    printable, np = build_printable()
    print(
        "codec tables: %d dense words, %d gb18030 runs, %d euc-kr 8-byte entries"
        % ((8 * 256 + 6 * 65536 + 65536 + 8 * 65536), nr, nk)
    )
    print("printable runs: %d" % np)
    ok1 = emit("tables.bin", tables)
    ok2 = emit("printable.bin", printable)
    if not (ok1 and ok2):
        return 1
    print("both files regenerated byte-for-byte and match the locked sha256")
    return 0


if __name__ == "__main__":
    sys.exit(main())
