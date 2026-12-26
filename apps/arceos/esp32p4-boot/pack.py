#!/usr/bin/env python3
"""Reorder an esptool-generated ESP32-P4 app image so DROM is segment 0.

The ESP-IDF bootloader reads esp_app_desc from segment 0 and requires Flash XIP
segments (DROM/IROM) to satisfy `file_data_offset % 0x10000 == vaddr % 0x10000`
with at most two mapped segments.
"""

import hashlib
import struct
import sys

PAGE_ALIGN = 0x10000


def parse_image(data: bytes):
    if len(data) < 24 or data[0] != 0xE9:
        raise ValueError("not a valid ESP image header")
    header = bytearray(data[:24])
    seg_count = header[1]
    hash_appended = header[23]
    off = 24
    segs = []
    for _ in range(seg_count):
        addr, size = struct.unpack_from("<II", data, off)
        off += 8
        payload = data[off : off + size]
        if len(payload) != size:
            raise ValueError(f"truncated segment at 0x{addr:08x}")
        off += size
        segs.append((addr, payload))
    return header, segs, hash_appended


def is_drom(addr: int) -> bool:
    return 0x4000_0000 <= addr < 0x4010_0000


def is_irom(addr: int) -> bool:
    return 0x4010_0000 <= addr < 0x4400_0000


def pack(raw_path: str, out_path: str) -> None:
    with open(raw_path, "rb") as f:
        header, segs, hash_appended = parse_image(f.read())

    real_segs = [(a, p) for a, p in segs if a != 0]
    drom = [(a, p) for a, p in real_segs if is_drom(a)]
    irom = [(a, p) for a, p in real_segs if is_irom(a)]
    ram = [(a, p) for a, p in real_segs if not is_drom(a) and not is_irom(a)]

    if len(drom) != 1 or len(irom) != 1:
        raise ValueError(f"expected exactly 1 DROM and 1 IROM segment, got {len(drom)} and {len(irom)}")

    drom_addr, drom_data = drom[0]
    irom_addr, irom_data = irom[0]

    ordered = [(drom_addr, drom_data)] + ram

    # Current end offset after header + ordered segments
    pos = len(header)
    if (pos + 8) % PAGE_ALIGN != drom_addr % PAGE_ALIGN:
        raise ValueError(
            f"DROM offset 0x{pos + 8:x} does not match vaddr 0x{drom_addr:x} mod 0x10000"
        )
    for _, payload in ordered:
        pos += 8 + len(payload)

    # Insert padding segment so IROM payload satisfies file_off % 0x10000 == irom_addr % 0x10000
    target_mod = irom_addr % PAGE_ALIGN
    pad_data_off = pos + 8
    cur_after_hdr = pad_data_off + 8
    pad_len = (target_mod - (cur_after_hdr % PAGE_ALIGN)) % PAGE_ALIGN
    if pad_len > 0:
        # Ensure pad segment length is 4-byte aligned (always true when target_mod & pos are 4-byte aligned)
        ordered.append((0, b"\x00" * pad_len))
    ordered.append((irom_addr, irom_data))

    header[1] = len(ordered)
    out = bytearray(header)
    checksum = 0xEF
    for addr, payload in ordered:
        out += struct.pack("<II", addr, len(payload))
        data_off = len(out)
        if (is_drom(addr) or is_irom(addr)) and (data_off % PAGE_ALIGN) != (addr % PAGE_ALIGN):
            raise ValueError(f"misaligned XIP segment 0x{addr:08x} at file offset 0x{data_off:x}")
        out += payload
        for b in payload:
            checksum ^= b
        print(f"  seg addr=0x{addr:08x} size=0x{len(payload):06x} file_data_off=0x{data_off:06x}")

    # Pad so the checksum byte sits at offset % 16 == 15
    pad_to_ck = (15 - (len(out) % 16)) % 16
    out += b"\x00" * pad_to_ck
    out.append(checksum & 0xFF)

    if hash_appended:
        out += hashlib.sha256(out).digest()

    with open(out_path, "wb") as f:
        f.write(out)
    print(f"wrote {len(out)} bytes to {out_path} (segs={len(ordered)}, checksum=0x{checksum:02x})")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} <raw-image.bin> <out-image.bin>", file=sys.stderr)
        sys.exit(2)
    pack(sys.argv[1], sys.argv[2])
