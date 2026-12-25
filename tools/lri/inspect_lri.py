#!/usr/bin/env python3
"""
PureView 9 Light `.lri` (Light Raw Image) Inspector (`pureview-lri-inspect`).

Zero-dependency parser for Light's `LELR` block framing and top-level protobuf wire headers.
Inspects captured Nokia 9 PureView 5-camera `.lri` containers to report:
  - Total `LELR` blocks (LightHeader, ViewPreferences, GPSData)
  - Raw sensor payload blocks vs protobuf metadata lengths
  - Optional `--dump-headers DIR` to extract protobuf header blobs for schema inspection
"""

from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path

LELR_MAGIC = b"LELR"
LELR_HEADER_SIZE = 32
LELR_FMT = "<4sQQIB7s"

MSG_TYPE_NAMES = {
    0: "LightHeader",
    1: "ViewPreferences",
    2: "GPSData",
}


def read_varint(buf: bytes, pos: int) -> tuple[int, int]:
    shift = 0
    val = 0
    while pos < len(buf):
        b = buf[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if (b & 0x80) == 0:
            return val, pos
        shift += 7
    raise ValueError("Truncated protobuf varint")


def summarize_proto_wire(buf: bytes) -> dict[str, int]:
    """Counts top-level protobuf field numbers & wire types without requiring generated stubs."""
    counts: dict[str, int] = {}
    pos = 0
    end = len(buf)
    while pos < end:
        try:
            tag, pos = read_varint(buf, pos)
        except ValueError:
            break
        field_num = tag >> 3
        wire_type = tag & 0x07
        key = f"f{field_num}_w{wire_type}"
        counts[key] = counts.get(key, 0) + 1
        if wire_type == 0:  # varint
            _, pos = read_varint(buf, pos)
        elif wire_type == 1:  # 64-bit
            pos += 8
        elif wire_type == 2:  # length-delimited
            length, pos = read_varint(buf, pos)
            pos += length
        elif wire_type == 5:  # 32-bit
            pos += 4
        else:
            break
    return counts


def inspect_lri(path: Path, dump_dir: Path | None = None) -> dict:
    total_size = path.stat().st_size
    blocks = []
    if dump_dir:
        dump_dir.mkdir(parents=True, exist_ok=True)

    with path.open("rb") as f:
        offset = 0
        idx = 0
        while offset + LELR_HEADER_SIZE <= total_size:
            f.seek(offset)
            raw_hdr = f.read(LELR_HEADER_SIZE)
            if len(raw_hdr) < LELR_HEADER_SIZE:
                break
            magic, combined_len, header_offset, header_len, msg_type, _reserved = struct.unpack(
                LELR_FMT, raw_hdr
            )
            if magic != LELR_MAGIC:
                blocks.append(
                    {
                        "index": idx,
                        "offset": offset,
                        "error": f"Unexpected magic {magic!r} (expected b'LELR')",
                    }
                )
                break
            if combined_len < LELR_HEADER_SIZE or offset + combined_len > total_size:
                blocks.append(
                    {
                        "index": idx,
                        "offset": offset,
                        "error": f"Invalid combined_length={combined_len} at offset={offset} (file={total_size})",
                    }
                )
                break

            payload_bytes = max(0, header_offset - LELR_HEADER_SIZE)
            proto_summary = {}
            if header_len > 0 and header_offset + header_len <= combined_len:
                f.seek(offset + header_offset)
                proto_blob = f.read(header_len)
                proto_summary = summarize_proto_wire(proto_blob)
                if dump_dir:
                    (dump_dir / f"block_{idx:02d}_type{msg_type}.pb").write_bytes(proto_blob)

            blocks.append(
                {
                    "index": idx,
                    "offset": offset,
                    "combined_length": combined_len,
                    "raw_payload_bytes": payload_bytes,
                    "header_offset": header_offset,
                    "header_length": header_len,
                    "message_type": msg_type,
                    "message_name": MSG_TYPE_NAMES.get(msg_type, f"Unknown({msg_type})"),
                    "proto_fields": proto_summary,
                }
            )
            offset += combined_len
            idx += 1

    return {
        "file": str(path),
        "size_bytes": total_size,
        "size_mb": round(total_size / (1024.0 * 1024.0), 2),
        "block_count": len(blocks),
        "blocks": blocks,
    }


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Inspect Nokia 9 PureView Light .lri (LELR) 5-camera raw container structure"
    )
    parser.add_argument("lri_file", type=Path, help="Path to .lri file")
    parser.add_argument("--json", action="store_true", help="Emit JSON report")
    parser.add_argument("--dump-headers", type=Path, default=None, help="Optional directory to extract .pb header blobs")
    args = parser.parse_args()

    if not args.lri_file.is_file():
        print(f"[ERROR] File not found: {args.lri_file}", file=sys.stderr)
        return 2

    report = inspect_lri(args.lri_file, dump_dir=args.dump_headers)
    if args.json:
        print(json.dumps(report, indent=2))
        return 0

    print(f"File:   {report['file']} ({report['size_mb']} MB, {report['size_bytes']} bytes)")
    print(f"Blocks: {report['block_count']} LELR block(s)")
    print("-" * 78)
    for b in report["blocks"]:
        if "error" in b:
            print(f"  [#{b['index']:02d}] ERROR @ {b['offset']}: {b['error']}")
            continue
        raw_mb = b["raw_payload_bytes"] / (1024.0 * 1024.0)
        print(
            f"  [#{b['index']:02d}] {b['message_name']:16s} | total={b['combined_length']:10d} B "
            f"| raw_data={raw_mb:6.2f} MB | proto_hdr={b['header_length']:7d} B"
        )
        if b["proto_fields"]:
            sample = ", ".join(f"{k}:{v}" for k, v in list(b["proto_fields"].items())[:8])
            print(f"        wire fields: {sample}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
