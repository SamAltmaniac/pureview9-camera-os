#!/usr/bin/env python3
"""
PureView 9 Light `.lri` (Light Raw Image) 5-Sensor Unpacker (`pureview-lri-unpack`).

Cracks open a Nokia 9 PureView 5-camera `.lri` (`LELR` + `ltpb.LightHeader`) container into:
  1. Individual 16-bit Adobe DNG RAW files per sensor (3x true LinearRaw Mono + 2x CFA RGB)
     with factory BlackLevel/WhiteLevel, Bayer CFAPattern, D65 ColorMatrix1, and AsShotNeutral.
  2. Fast tone-mapped preview PNGs per sensor + a 3x2 `contact_sheet.png` showing all 5 eyes
     side-by-side alongside a live 2D optical-baseline plot decoded from real 3D [R|t] extrinsics.
  3. `calibration.json` containing per-sensor K intrinsics, [R|t] extrinsics, distortion,
     color matrices, exposures, gains, and lens hall codes for RTX 2000 GPU fusion & depth.
  4. Optional `--save-npz` raw uint16 tensor bundle for direct PyTorch/CUDA loading.
"""

from __future__ import annotations

import argparse
import json
import math
import struct
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import numpy as np
from PIL import Image, ImageDraw, ImageFont

LELR_MAGIC = b"LELR"
LELR_HEADER_SIZE = 32
LELR_FMT = "<4sQQIB7s"

CAMERA_ID_NAMES = {
    0: "A1", 1: "A2", 2: "A3", 3: "A4", 4: "A5",
    5: "B1", 6: "B2", 7: "B3", 8: "B4", 9: "B5",
    10: "C1", 11: "C2", 12: "C3", 13: "C4", 14: "C5", 15: "C6",
}

SENSOR_TYPE_NAMES = {
    0: "SENSOR_UNKNOWN",
    1: "SENSOR_AR835",
    2: "SENSOR_AR1335",
    3: "SENSOR_AR1335_MONO",
    4: "SENSOR_IMX386",
    5: "SENSOR_IMX386_MONO",
}

FORMAT_TYPE_NAMES = {
    0: "RAW_BAYER_JPEG",
    7: "RAW_PACKED_10BPP",
    8: "RAW_PACKED_12BPP",
    9: "RAW_PACKED_14BPP",
}

ILLUMINANT_NAMES = {
    0: "A", 1: "D50", 2: "D65", 3: "D75",
    4: "F2", 5: "F7", 6: "F11", 7: "TL84", 99: "UNKNOWN",
}

# ── Zero-dependency Protobuf wire decoder ────────────────────────────────────


def _read_varint(buf: bytes | memoryview, pos: int) -> tuple[int, int]:
    shift = 0
    val = 0
    n = len(buf)
    while pos < n:
        b = buf[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if (b & 0x80) == 0:
            return val, pos
        shift += 7
    raise ValueError("Truncated protobuf varint")


def _zigzag32(v: int) -> int:
    return (v >> 1) ^ -(v & 1)


def _to_i32(v: int) -> int:
    v &= 0xFFFFFFFF
    return v - 0x100000000 if v >= 0x80000000 else v


def _parse_fields(buf: bytes) -> dict[int, list[tuple[int, Any]]]:
    """Parses protobuf message into {field_num: [(wire_type, raw_value), ...]}."""
    out: dict[int, list[tuple[int, Any]]] = {}
    pos = 0
    end = len(buf)
    while pos < end:
        tag, pos = _read_varint(buf, pos)
        fnum = tag >> 3
        wtype = tag & 0x07
        if wtype == 0:
            val, pos = _read_varint(buf, pos)
        elif wtype == 1:
            if pos + 8 > end:
                break
            val = buf[pos : pos + 8]
            pos += 8
        elif wtype == 2:
            length, pos = _read_varint(buf, pos)
            if pos + length > end:
                break
            val = buf[pos : pos + length]
            pos += length
        elif wtype == 5:
            if pos + 4 > end:
                break
            val = buf[pos : pos + 4]
            pos += 4
        else:
            break
        out.setdefault(fnum, []).append((wtype, val))
    return out


def _first_varint(fields: dict[int, list[tuple[int, Any]]], fnum: int, default: int | None = None) -> int | None:
    vals = fields.get(fnum)
    if not vals:
        return default
    for wt, v in vals:
        if wt == 0:
            return int(v)
    return default


def _first_float(fields: dict[int, list[tuple[int, Any]]], fnum: int, default: float | None = None) -> float | None:
    vals = fields.get(fnum)
    if not vals:
        return default
    for wt, v in vals:
        if wt == 5 and len(v) == 4:
            return float(struct.unpack("<f", v)[0])
    return default


def _first_bytes(fields: dict[int, list[tuple[int, Any]]], fnum: int) -> bytes | None:
    vals = fields.get(fnum)
    if not vals:
        return None
    for wt, v in vals:
        if wt == 2:
            return bytes(v)
    return None


def _first_str(fields: dict[int, list[tuple[int, Any]]], fnum: int, default: str | None = None) -> str | None:
    b = _first_bytes(fields, fnum)
    return b.decode("utf-8", errors="replace") if b is not None else default


def _all_bytes(fields: dict[int, list[tuple[int, Any]]], fnum: int) -> list[bytes]:
    return [bytes(v) for wt, v in fields.get(fnum, []) if wt == 2]


def _packed_floats(fields: dict[int, list[tuple[int, Any]]], fnum: int) -> list[float]:
    out: list[float] = []
    for wt, v in fields.get(fnum, []):
        if wt == 5 and len(v) == 4:
            out.append(float(struct.unpack("<f", v)[0]))
        elif wt == 2 and len(v) % 4 == 0:
            cnt = len(v) // 4
            out.extend(struct.unpack(f"<{cnt}f", v))
    return out


def _decode_point2i(b: bytes | None) -> tuple[int, int] | None:
    if b is None:
        return None
    f = _parse_fields(b)
    return (_to_i32(_first_varint(f, 1, 0) or 0), _to_i32(_first_varint(f, 2, 0) or 0))


def _decode_point2f(b: bytes | None) -> list[float] | None:
    if b is None:
        return None
    f = _parse_fields(b)
    return [float(_first_float(f, 1, 0.0) or 0.0), float(_first_float(f, 2, 0.0) or 0.0)]


def _decode_point3f(b: bytes | None) -> list[float] | None:
    if b is None:
        return None
    f = _parse_fields(b)
    return [
        float(_first_float(f, 1, 0.0) or 0.0),
        float(_first_float(f, 2, 0.0) or 0.0),
        float(_first_float(f, 3, 0.0) or 0.0),
    ]


def _decode_mat3x3(b: bytes | None) -> list[list[float]] | None:
    if b is None:
        return None
    f = _parse_fields(b)
    vals = [float(_first_float(f, i, 0.0) or 0.0) for i in range(1, 10)]
    return [vals[0:3], vals[3:6], vals[6:9]]


def _decode_range2f(b: bytes | None) -> list[float] | None:
    if b is None:
        return None
    f = _parse_fields(b)
    return [float(_first_float(f, 1, 0.0) or 0.0), float(_first_float(f, 2, 0.0) or 0.0)]


# ── LightHeader Domain Decoders ──────────────────────────────────────────────


@dataclass
class ModuleFrame:
    camera_id_num: int
    camera_id: str
    frame_index: int
    block_index: int
    block_offset: int
    width: int
    height: int
    start_x: int
    start_y: int
    format_code: int
    format_name: str
    row_stride: int
    data_offset: int
    exposure_ns: int
    analog_gain: float
    digital_gain: float
    lens_position: int
    sensor_temp_c: int | None
    hflip: bool
    vflip: bool
    bayer_red_override: tuple[int, int] | None
    disparity_focus_mm: float | None = None
    contrast_focus_mm: float | None = None
    sensor_type: str = "SENSOR_UNKNOWN"
    is_mono: bool = False


@dataclass
class ParsedLri:
    path: Path
    device_model: str = ""
    device_fw: str = ""
    asic_fw: str = ""
    manufacturer: str = ""
    focal_length_mm: int | None = None
    reference_camera: str = "A1"
    tof_range_mm: float | None = None
    hw_sensors: dict[str, str] = field(default_factory=dict)
    frames: list[ModuleFrame] = field(default_factory=list)
    calibrations: dict[str, dict[str, Any]] = field(default_factory=dict)


def _decode_camera_module(blob: bytes, block_idx: int, block_offset: int) -> ModuleFrame | None:
    f = _parse_fields(blob)
    cam_num = _first_varint(f, 2)
    surf_b = _first_bytes(f, 9)
    if cam_num is None or surf_b is None:
        return None
    sf = _parse_fields(surf_b)
    start = _decode_point2i(_first_bytes(sf, 1)) or (0, 0)
    size = _decode_point2i(_first_bytes(sf, 2)) or (0, 0)
    fmt_code = _first_varint(sf, 3, -1) or 0
    row_stride = _first_varint(sf, 4, 0) or 0
    data_offset = _first_varint(sf, 5, 0) or 0

    disp_mm = None
    cont_mm = None
    af_b = _first_bytes(f, 1)
    if af_b is not None:
        af = _parse_fields(af_b)
        disp_mm = _first_float(af, 3)
        cont_mm = _first_float(af, 4)

    temp_raw = _first_varint(f, 10)
    temp_c = _zigzag32(temp_raw) if temp_raw is not None else None

    return ModuleFrame(
        camera_id_num=cam_num,
        camera_id=CAMERA_ID_NAMES.get(cam_num, f"CAM{cam_num}"),
        frame_index=_first_varint(f, 15, 0) or 0,
        block_index=block_idx,
        block_offset=block_offset,
        width=size[0],
        height=size[1],
        start_x=start[0],
        start_y=start[1],
        format_code=fmt_code,
        format_name=FORMAT_TYPE_NAMES.get(fmt_code, f"UNKNOWN({fmt_code})"),
        row_stride=row_stride,
        data_offset=data_offset,
        exposure_ns=_first_varint(f, 8, 0) or 0,
        analog_gain=float(_first_float(f, 7, 1.0) or 1.0),
        digital_gain=float(_first_float(f, 14, 1.0) or 1.0),
        lens_position=_to_i32(_first_varint(f, 5, 0) or 0),
        sensor_temp_c=temp_c,
        hflip=bool(_first_varint(f, 11, 0)),
        vflip=bool(_first_varint(f, 12, 0)),
        bayer_red_override=_decode_point2i(_first_bytes(f, 13)),
        disparity_focus_mm=disp_mm,
        contrast_focus_mm=cont_mm,
    )


def _decode_geometry(blob: bytes) -> dict[str, Any]:
    f = _parse_fields(blob)
    geo: dict[str, Any] = {}
    bundles = []
    for bb in _all_bytes(f, 2):
        bf = _parse_fields(bb)
        entry: dict[str, Any] = {
            "focus_distance_mm": _first_float(bf, 1),
            "focus_hall_code": _first_float(bf, 6),
        }
        intr_b = _first_bytes(bf, 2)
        if intr_b:
            inf = _parse_fields(intr_b)
            entry["K"] = _decode_mat3x3(_first_bytes(inf, 1))
            entry["rms_error"] = _first_float(inf, 2)
        extr_b = _first_bytes(bf, 3)
        if extr_b:
            exf = _parse_fields(extr_b)
            can_b = _first_bytes(exf, 1)
            if can_b:
                cf = _parse_fields(can_b)
                entry["R"] = _decode_mat3x3(_first_bytes(cf, 1))
                entry["t"] = _decode_point3f(_first_bytes(cf, 2))
                entry["stereo_error"] = _first_float(cf, 3)
                entry["reprojection_error"] = _first_float(cf, 4)
        bundles.append(entry)
    if bundles:
        geo["focus_bundles"] = bundles

    dist_b = _first_bytes(f, 3)
    if dist_b:
        df = _parse_fields(dist_b)
        poly_b = _first_bytes(df, 1)
        if poly_b:
            pf = _parse_fields(poly_b)
            geo["distortion_polynomial"] = {
                "center": _decode_point2f(_first_bytes(pf, 1)),
                "normalization": _decode_point2f(_first_bytes(pf, 2)),
                "coeffs": _packed_floats(pf, 3),
                "fit_cost": _first_float(pf, 4),
            }
    if _first_bytes(f, 4):
        geo["lens_hall_code_range"] = _decode_range2f(_first_bytes(f, 4))
    if _first_bytes(f, 5):
        geo["focus_distance_range_mm"] = _decode_range2f(_first_bytes(f, 5))
    return geo


def _decode_color_cal(blob: bytes) -> dict[str, Any]:
    f = _parse_fields(blob)
    ill = _first_varint(f, 1, 99)
    return {
        "illuminant": ILLUMINANT_NAMES.get(ill if ill is not None else 99, f"ILL_{ill}"),
        "forward_matrix": _decode_mat3x3(_first_bytes(f, 2)),
        "color_matrix": _decode_mat3x3(_first_bytes(f, 3)),
        "rg_ratio": _first_float(f, 4),
        "bg_ratio": _first_float(f, 5),
    }


def parse_lri_metadata(path: Path) -> ParsedLri:
    parsed = ParsedLri(path=path)
    total_size = path.stat().st_size

    with path.open("rb") as fp:
        offset = 0
        block_idx = 0
        while offset + LELR_HEADER_SIZE <= total_size:
            fp.seek(offset)
            raw_hdr = fp.read(LELR_HEADER_SIZE)
            if len(raw_hdr) < LELR_HEADER_SIZE:
                break
            magic, combined_len, header_offset, header_len, msg_type, _ = struct.unpack(LELR_FMT, raw_hdr)
            if magic != LELR_MAGIC or combined_len < LELR_HEADER_SIZE or offset + combined_len > total_size:
                break

            if msg_type == 0 and header_len > 0 and header_offset + header_len <= combined_len:
                fp.seek(offset + header_offset)
                proto = fp.read(header_len)
                lh = _parse_fields(proto)

                if (fl := _first_varint(lh, 4)) is not None:
                    parsed.focal_length_mm = _to_i32(fl)
                if (rc := _first_varint(lh, 5)) is not None:
                    parsed.reference_camera = CAMERA_ID_NAMES.get(rc, f"CAM{rc}")
                if (dm := _first_str(lh, 8)):
                    parsed.device_model = dm
                if (fw := _first_str(lh, 9)):
                    parsed.device_fw = fw
                if (afw := _first_str(lh, 10)):
                    parsed.asic_fw = afw
                if (tof := _first_float(lh, 17)) is not None:
                    parsed.tof_range_mm = tof

                # CameraModule entries (field 12)
                for mb in _all_bytes(lh, 12):
                    mf = _decode_camera_module(mb, block_idx, offset)
                    if mf is not None:
                        parsed.frames.append(mf)

                # FactoryModuleCalibration entries (field 13)
                for cb in _all_bytes(lh, 13):
                    cf = _parse_fields(cb)
                    cid_num = _first_varint(cf, 1)
                    if cid_num is None:
                        continue
                    cid = CAMERA_ID_NAMES.get(cid_num, f"CAM{cid_num}")
                    cal = parsed.calibrations.setdefault(cid, {"camera_id": cid, "color": []})
                    for col_b in _all_bytes(cf, 2):
                        cal["color"].append(_decode_color_cal(col_b))
                    geo_b = _first_bytes(cf, 3)
                    if geo_b:
                        cal["geometry"] = _decode_geometry(geo_b)
                    vig_b = _first_bytes(cf, 4)
                    if vig_b:
                        cal["has_vignetting_map"] = True
                        cal["vignetting_bytes"] = len(vig_b)

                # HwInfo (field 18)
                hw_b = _first_bytes(lh, 18)
                if hw_b:
                    hf = _parse_fields(hw_b)
                    if (mfr := _first_str(hf, 5)):
                        parsed.manufacturer = mfr
                    for chb in _all_bytes(hf, 1):
                        chf = _parse_fields(chb)
                        cid_num = _first_varint(chf, 1)
                        st_num = _first_varint(chf, 2, 0) or 0
                        if cid_num is not None:
                            cid = CAMERA_ID_NAMES.get(cid_num, f"CAM{cid_num}")
                            parsed.hw_sensors[cid] = SENSOR_TYPE_NAMES.get(st_num, f"SENSOR_{st_num}")

            offset += combined_len
            block_idx += 1

    # Annotate frames with sensor type & mono/RGB flag
    for fr in parsed.frames:
        st = parsed.hw_sensors.get(fr.camera_id, "SENSOR_UNKNOWN")
        fr.sensor_type = st
        if "MONO" in st:
            fr.is_mono = True
        elif st != "SENSOR_UNKNOWN":
            fr.is_mono = False
        else:
            # Fallback if HwInfo absent: Nokia 9 PureView A1/A2=RGB, A3/A4/A5=Mono
            fr.is_mono = fr.camera_id in {"A3", "A4", "A5"}

    return parsed


# ── Vectorized 10-bit / 12-bit / 14-bit RAW Unpacker ─────────────────────────


def unpack_raw_frame(path: Path, frame: ModuleFrame, apply_flip: bool = True) -> tuple[np.ndarray, tuple[int, int] | None]:
    """Unpacks a CameraModule surface into a uint16 (H, W) array and effective Bayer red pos."""
    w, h = frame.width, frame.height
    start = frame.block_offset + frame.data_offset
    stride = frame.row_stride

    if frame.format_code == 7:  # RAW_PACKED_10BPP: little-endian 4 px in 5 bytes
        if w % 4 != 0:
            raise ValueError(f"{frame.camera_id}: width {w} not divisible by 4 for RAW_PACKED_10BPP")
        row_bytes = (w // 4) * 5
        eff_stride = stride if stride >= row_bytes else row_bytes
        total = (h - 1) * eff_stride + row_bytes
        with path.open("rb") as fp:
            fp.seek(start)
            raw = fp.read(total)
        if len(raw) < total:
            raise ValueError(f"{frame.camera_id}: truncated raw buffer ({len(raw)} < {total})")
        # Pad last row up to eff_stride so we can reshape cleanly without copies
        if eff_stride > row_bytes:
            buf = np.zeros(h * eff_stride, dtype=np.uint8)
            buf[: len(raw)] = np.frombuffer(raw, dtype=np.uint8)
            rows = buf.reshape(h, eff_stride)[:, :row_bytes]
        else:
            rows = np.frombuffer(raw, dtype=np.uint8, count=h * row_bytes).reshape(h, row_bytes)

        blk = rows.reshape(h, w // 4, 5).astype(np.uint16)
        b0, b1, b2, b3, b4 = blk[:, :, 0], blk[:, :, 1], blk[:, :, 2], blk[:, :, 3], blk[:, :, 4]
        out = np.empty((h, w), dtype=np.uint16)
        out[:, 0::4] = b0 | ((b1 & 0x03) << 8)
        out[:, 1::4] = (b1 >> 2) | ((b2 & 0x0F) << 6)
        out[:, 2::4] = (b2 >> 4) | ((b3 & 0x3F) << 4)
        out[:, 3::4] = (b3 >> 6) | (b4 << 2)
    elif frame.format_code == 8:  # RAW_PACKED_12BPP: little-endian 2 px in 3 bytes
        row_bytes = (w // 2) * 3
        eff_stride = stride if stride >= row_bytes else row_bytes
        total = (h - 1) * eff_stride + row_bytes
        with path.open("rb") as fp:
            fp.seek(start)
            raw = fp.read(total)
        buf = np.zeros(h * eff_stride, dtype=np.uint8)
        buf[: len(raw)] = np.frombuffer(raw, dtype=np.uint8)
        blk = buf.reshape(h, eff_stride)[:, :row_bytes].reshape(h, w // 2, 3).astype(np.uint16)
        out = np.empty((h, w), dtype=np.uint16)
        out[:, 0::2] = blk[:, :, 0] | ((blk[:, :, 1] & 0x0F) << 8)
        out[:, 1::2] = (blk[:, :, 1] >> 4) | (blk[:, :, 2] << 4)
    else:
        raise NotImplementedError(
            f"{frame.camera_id}: format {frame.format_name} (code={frame.format_code}) not yet supported"
        )

    red_xy = frame.bayer_red_override if frame.bayer_red_override is not None else (0, 0)
    rx, ry = red_xy[0] & 1, red_xy[1] & 1
    if apply_flip:
        if frame.hflip:
            out = np.ascontiguousarray(out[:, ::-1])
            rx = (w - 1 - rx) & 1
        if frame.vflip:
            out = np.ascontiguousarray(out[::-1, :])
            ry = (h - 1 - ry) & 1

    return out, (None if frame.is_mono else (rx, ry))


def bayer_pattern_bytes(red_xy: tuple[int, int]) -> bytes:
    """Returns 4-byte DNG CFAPattern (0=R, 1=G, 2=B) for a 2x2 Bayer cell with R at (rx, ry)."""
    rx, ry = red_xy[0] & 1, red_xy[1] & 1
    pat = bytearray(4)
    for y in range(2):
        for x in range(2):
            if x == rx and y == ry:
                c = 0  # Red
            elif x != rx and y != ry:
                c = 2  # Blue
            else:
                c = 1  # Green
            pat[y * 2 + x] = c
    return bytes(pat)


def bayer_pattern_name(pat: bytes) -> str:
    lut = {0: "R", 1: "G", 2: "B"}
    return "".join(lut[b] for b in pat)


# ── Pure-Python Adobe DNG 1.4 Writer (16-bit LinearRaw Mono & CFA RGB) ──────


def _rational(val: float, denom: int = 10000) -> tuple[int, int]:
    return (int(round(val * denom)), denom)


def write_dng(
    out_path: Path,
    pixels_u16: np.ndarray,
    *,
    is_mono: bool,
    red_xy: tuple[int, int] | None,
    black_level: int = 64,
    white_level: int = 1023,
    color_matrix_d65: list[list[float]] | None = None,
    forward_matrix_d65: list[list[float]] | None = None,
    rg_ratio: float | None = None,
    bg_ratio: float | None = None,
    make: str = "Nokia / Light",
    model: str = "Nokia 9 PureView (AOP_sprout)",
    unique_model: str = "Nokia 9 PureView",
    exposure_ns: int = 0,
    analog_gain: float = 1.0,
) -> None:
    """Writes a standard uncompressed 16-bit Adobe DNG 1.4 file (LinearRaw or CFA)."""
    h, w = pixels_u16.shape
    raw_bytes = np.ascontiguousarray(pixels_u16, dtype="<u2").tobytes()

    # Build IFD entries: (tag, typ, count, raw_value_bytes)
    # TIFF types: 1=BYTE, 2=ASCII, 3=SHORT, 4=LONG, 5=RATIONAL, 10=SRATIONAL
    entries: list[tuple[int, int, int, bytes]] = []

    def add_u16(tag: int, *vals: int) -> None:
        entries.append((tag, 3, len(vals), struct.pack(f"<{len(vals)}H", *vals)))

    def add_u32(tag: int, *vals: int) -> None:
        entries.append((tag, 4, len(vals), struct.pack(f"<{len(vals)}I", *vals)))

    def add_bytes(tag: int, data: bytes) -> None:
        entries.append((tag, 1, len(data), data))

    def add_ascii(tag: int, text: str) -> None:
        b = text.encode("ascii", errors="replace") + b"\x00"
        entries.append((tag, 2, len(b), b))

    def add_rat(tag: int, pairs: list[tuple[int, int]], signed: bool = False) -> None:
        fmt = "<ii" if signed else "<II"
        b = b"".join(struct.pack(fmt, num, den) for num, den in pairs)
        entries.append((tag, 10 if signed else 5, len(pairs), b))

    add_u32(254, 0)  # NewSubfileType: full-res main image
    add_u32(256, w)  # ImageWidth
    add_u32(257, h)  # ImageLength
    add_u16(258, 16)  # BitsPerSample
    add_u16(259, 1)  # Compression: None
    add_u16(262, 34892 if is_mono else 32803)  # Photometric: LinearRaw (Mono) or CFA (RGB)
    add_ascii(271, make)
    add_ascii(272, model)
    add_u32(273, 0)  # StripOffsets placeholder (patched below)
    add_u16(274, 1)  # Orientation: TopLeft
    add_u16(277, 1)  # SamplesPerPixel
    add_u32(278, h)  # RowsPerStrip
    add_u32(279, len(raw_bytes))  # StripByteCounts
    add_u16(284, 1)  # PlanarConfiguration: Chunky
    add_ascii(305, "pureview-lri-unpack 1.0")
    if not is_mono and red_xy is not None:
        add_u16(33421, 2, 2)  # CFARepeatPatternDim
        add_bytes(33422, bayer_pattern_bytes(red_xy))  # CFAPattern
        add_u16(33423, 1)  # CFALayout: Rectangular (actually DNG tag 50711)
    # DNG tags
    add_bytes(50706, bytes([1, 4, 0, 0]))  # DNGVersion 1.4.0.0
    add_bytes(50707, bytes([1, 1, 0, 0]))  # DNGBackwardVersion 1.1.0.0
    add_ascii(50708, unique_model)
    if not is_mono:
        add_u16(50711, 1)  # CFALayout: Rectangular
    add_u32(50714, black_level)  # BlackLevel
    add_u32(50717, white_level)  # WhiteLevel
    add_rat(50718, [(1, 1), (1, 1)])  # DefaultScale
    add_u32(50719, 0, 0)  # DefaultCropOrigin
    add_u32(50720, w, h)  # DefaultCropSize

    if not is_mono:
        add_u16(50778, 21)  # CalibrationIlluminant1 = D65
        if color_matrix_d65 is not None:
            flat_cm = [v for row in color_matrix_d65 for v in row]
            add_rat(50721, [_rational(v) for v in flat_cm], signed=True)  # ColorMatrix1
        else:
            # Sensible fallback identity-ish D65 matrix
            add_rat(50721, [_rational(v) for v in [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]], signed=True)
        if forward_matrix_d65 is not None:
            flat_fm = [v for row in forward_matrix_d65 for v in row]
            add_rat(50964, [_rational(v) for v in flat_fm], signed=True)  # ForwardMatrix1
        if rg_ratio and bg_ratio and rg_ratio > 0 and bg_ratio > 0:
            add_rat(50728, [_rational(rg_ratio), (10000, 10000), _rational(bg_ratio)])  # AsShotNeutral
        else:
            add_rat(50728, [(5500, 10000), (10000, 10000), (6500, 10000)])

    # Remove tag 33423 (that's BatteryLevel in TIFF/EP; CFALayout is 50711)
    entries = [e for e in entries if e[0] != 33423]
    entries.sort(key=lambda e: e[0])

    # Layout: [8B TIFF header][2B count][12*N IFD][4B next=0][extra data...][aligned pixel strip]
    ifd_offset = 8
    ifd_size = 2 + 12 * len(entries) + 4
    extra_base = ifd_offset + ifd_size
    extra_chunks = bytearray()
    ifd_records = bytearray()

    # Pre-compute total extra size to find pixel strip offset
    extra_len = 0
    for _, _, _, data in entries:
        if len(data) > 4:
            extra_len += len(data) + (len(data) & 1)
    pixel_offset = (extra_base + extra_len + 15) & ~15

    for tag, typ, count, data in entries:
        if tag == 273:
            data = struct.pack("<I", pixel_offset)
        if len(data) <= 4:
            padded = data + b"\x00" * (4 - len(data))
            ifd_records += struct.pack("<HHI4s", tag, typ, count, padded)
        else:
            val_off = extra_base + len(extra_chunks)
            extra_chunks += data
            if len(data) & 1:
                extra_chunks += b"\x00"
            ifd_records += struct.pack("<HHII", tag, typ, count, val_off)

    header = struct.pack("<2sHI", b"II", 42, ifd_offset)
    ifd_block = struct.pack("<H", len(entries)) + bytes(ifd_records) + struct.pack("<I", 0)
    pad_to_pixels = b"\x00" * (pixel_offset - (extra_base + len(extra_chunks)))

    with out_path.open("wb") as fp:
        fp.write(header)
        fp.write(ifd_block)
        fp.write(extra_chunks)
        fp.write(pad_to_pixels)
        fp.write(raw_bytes)


# ── Fast Preview Demosaic + Tone-Map & 5-Camera Contact Sheet ────────────────


def _srgb_encode(lin: np.ndarray) -> np.ndarray:
    x = np.clip(lin, 0.0, 1.0)
    out = np.where(x <= 0.0031308, x * 12.92, 1.055 * np.power(np.maximum(x, 1e-8), 1.0 / 2.4) - 0.055)
    return np.clip(out * 255.0 + 0.5, 0, 255).astype(np.uint8)


def render_preview_image(
    pixels_u16: np.ndarray,
    *,
    is_mono: bool,
    red_xy: tuple[int, int] | None,
    black_level: int = 64,
    white_level: int = 1023,
    rg_ratio: float | None = None,
    bg_ratio: float | None = None,
    downsample: int = 2,
) -> Image.Image:
    """Produces a fast, clean sRGB preview Image (half-res superpixel demosaic for RGB)."""
    lin = (pixels_u16.astype(np.float32) - float(black_level)) / max(1.0, float(white_level - black_level))
    lin = np.clip(lin, 0.0, 1.0)

    if is_mono or red_xy is None:
        if downsample > 1:
            h2 = (lin.shape[0] // downsample) * downsample
            w2 = (lin.shape[1] // downsample) * downsample
            lin = lin[:h2, :w2].reshape(h2 // downsample, downsample, w2 // downsample, downsample).mean(axis=(1, 3))
        p99 = float(np.percentile(lin, 99.5))
        scale = 0.92 / max(p99, 0.05)
        u8 = _srgb_encode(lin * scale)
        return Image.fromarray(u8, mode="L").convert("RGB")

    # Fast 2x2 superpixel demosaic (exact color with zero zipper artifacts, 2016x1508!)
    h2 = (lin.shape[0] // 2) * 2
    w2 = (lin.shape[1] // 2) * 2
    crop = lin[:h2, :w2]
    rx, ry = red_xy[0] & 1, red_xy[1] & 1
    bx, by = 1 - rx, 1 - ry

    r = crop[ry::2, rx::2]
    b = crop[by::2, bx::2]
    g1 = crop[ry::2, bx::2]
    g2 = crop[by::2, rx::2]
    g = 0.5 * (g1 + g2)

    # White balance: invert D65 neutral ratios if available, else gray-world fallback
    if rg_ratio and bg_ratio and 0.1 < rg_ratio < 3.0 and 0.1 < bg_ratio < 3.0:
        r_gain = 1.0 / rg_ratio
        b_gain = 1.0 / bg_ratio
    else:
        gm = float(np.mean(g)) + 1e-5
        r_gain = gm / (float(np.mean(r)) + 1e-5)
        b_gain = gm / (float(np.mean(b)) + 1e-5)

    rgb = np.stack([r * r_gain, g, b * b_gain], axis=-1)
    p99 = float(np.percentile(rgb, 99.5))
    scale = 0.92 / max(p99, 0.05)
    u8 = _srgb_encode(rgb * scale)
    img = Image.fromarray(u8, mode="RGB")
    if downsample > 2:
        step = downsample // 2
        img = img.resize((img.width // step, img.height // step), Image.Resampling.BILINEAR)
    return img


def render_contact_sheet(
    parsed: ParsedLri,
    previews: list[tuple[ModuleFrame, Image.Image, dict[str, Any]]],
    out_path: Path,
) -> None:
    """Builds a 3x2 cyberpunk/technical contact sheet of all 5 lenses + 2D optical baseline map."""
    tile_w, tile_h = 640, 480
    hdr_h = 34
    pad = 14
    cols, rows = 3, 2
    canvas_w = cols * tile_w + (cols + 1) * pad
    canvas_h = rows * (tile_h + hdr_h) + (rows + 1) * pad + 44

    sheet = Image.new("RGB", (canvas_w, canvas_h), (11, 14, 23))
    draw = ImageDraw.Draw(sheet)
    font = ImageFont.load_default()

    # Top title banner
    title = (
        f"AOP-09 BEHOLDER 5-SENSOR .LRI UNPACK :: {parsed.path.name}  |  "
        f"{parsed.device_model or 'Nokia 9 PureView'}  |  REF={parsed.reference_camera}  |  "
        f"FRAMES={len(previews)}"
    )
    draw.rectangle([0, 0, canvas_w, 38], fill=(18, 24, 38))
    draw.text((16, 12), title, fill=(0, 240, 255), font=font)

    # First 5 tiles = sensor previews
    for idx, (fr, img, stats) in enumerate(previews[:5]):
        col = idx % cols
        row = idx // cols
        x0 = pad + col * (tile_w + pad)
        y0 = 44 + pad + row * (tile_h + hdr_h + pad)

        border_col = (0, 240, 255) if fr.is_mono else (255, 0, 110)
        badge = "MONO (FILTERLESS)" if fr.is_mono else f"RGB ({stats.get('bayer', 'BAYER')})"
        exp_str = f"1/{int(round(1e9 / fr.exposure_ns))}s" if fr.exposure_ns > 0 else "N/A"
        label = (
            f"{fr.camera_id} [{badge}]  {fr.width}x{fr.height}  "
            f"EXP={exp_str}  GAIN={fr.analog_gain:.2f}x  HALL={fr.lens_position}"
        )

        draw.rectangle([x0 - 2, y0 - 2, x0 + tile_w + 2, y0 + hdr_h + tile_h + 2], outline=border_col, width=2)
        draw.rectangle([x0, y0, x0 + tile_w, y0 + hdr_h], fill=(20, 26, 42))
        draw.text((x0 + 8, y0 + 10), label, fill=border_col, font=font)

        thumb = img.resize((tile_w, tile_h), Image.Resampling.LANCZOS)
        sheet.paste(thumb, (x0, y0 + hdr_h))

        # Bottom-left stats bar
        st_txt = f"min={stats['min']}  mean={stats['mean']:.1f}  p99={stats['p99']:.0f}  T={fr.sensor_temp_c}C"
        draw.rectangle([x0, y0 + hdr_h + tile_h - 22, x0 + tile_w, y0 + hdr_h + tile_h], fill=(11, 14, 23))
        draw.text((x0 + 8, y0 + hdr_h + tile_h - 17), st_txt, fill=(190, 210, 230), font=font)

    # 6th tile = 2D Optical Baseline Map from real decoded [R|t] extrinsics
    x0 = pad + 2 * (tile_w + pad)
    y0 = 44 + pad + 1 * (tile_h + hdr_h + pad)
    draw.rectangle([x0 - 2, y0 - 2, x0 + tile_w + 2, y0 + hdr_h + tile_h + 2], outline=(0, 255, 159), width=2)
    draw.rectangle([x0, y0, x0 + tile_w, y0 + hdr_h], fill=(20, 26, 42))
    draw.text((x0 + 8, y0 + 10), "2D OPTICAL ARRAY BASELINE MAP (DECODED 3D EXTRINSICS)", fill=(0, 255, 159), font=font)
    draw.rectangle([x0, y0 + hdr_h, x0 + tile_w, y0 + hdr_h + tile_h], fill=(14, 18, 30))

    # Extract camera centers C = -R^T * t in reference camera coordinates (mm)
    positions: dict[str, tuple[float, float, float, bool]] = {}
    mono_map = {fr.camera_id: fr.is_mono for fr, _, _ in previews}
    for cid, cal in parsed.calibrations.items():
        geo = cal.get("geometry", {})
        bundles = geo.get("focus_bundles", [])
        ext_bundle = next((b for b in bundles if b.get("R") and b.get("t")), None)
        if not ext_bundle:
            continue
        R = ext_bundle.get("R")
        t = ext_bundle.get("t")
        if R and t:
            Rm = np.array(R, dtype=np.float64)
            tv = np.array(t, dtype=np.float64)
            center = -Rm.T @ tv
            positions[cid] = (float(center[0]), float(center[1]), float(center[2]), mono_map.get(cid, False))

    cx = x0 + tile_w // 2
    cy = y0 + hdr_h + tile_h // 2 - 20
    # Draw subtle crosshair
    draw.line([x0 + 30, cy, x0 + tile_w - 30, cy], fill=(35, 48, 70), width=1)
    draw.line([cx, y0 + hdr_h + 30, cx, y0 + hdr_h + tile_h - 80], fill=(35, 48, 70), width=1)

    if positions:
        xs = [p[0] for p in positions.values()]
        ys = [p[1] for p in positions.values()]
        mx, my = sum(xs) / len(xs), sum(ys) / len(ys)
        span = max(max(abs(x - mx) for x in xs), max(abs(y - my) for y in ys), 5.0)
        scale_px = 140.0 / span

        # Connect baselines
        pts = {}
        for cid, (px, py, pz, is_m) in positions.items():
            sx = int(round(cx + (px - mx) * scale_px))
            sy = int(round(cy + (py - my) * scale_px))
            pts[cid] = (sx, sy, px, py, pz, is_m)

        cids = sorted(pts.keys())
        for i in range(len(cids)):
            for j in range(i + 1, len(cids)):
                a, b = pts[cids[i]], pts[cids[j]]
                draw.line([a[0], a[1], b[0], b[1]], fill=(40, 62, 92), width=1)

        max_bl = 0.0
        for i in range(len(cids)):
            for j in range(i + 1, len(cids)):
                a, b = pts[cids[i]], pts[cids[j]]
                d = math.dist((a[2], a[3], a[4]), (b[2], b[3], b[4]))
                if d > max_bl:
                    max_bl = d

        for cid, (sx, sy, px, py, pz, is_m) in pts.items():
            col = (0, 240, 255) if is_m else (255, 0, 110)
            r = 18
            draw.ellipse([sx - r, sy - r, sx + r, sy + r], fill=(22, 30, 48), outline=col, width=3)
            draw.text((sx - 6, sy - 6), cid, fill=(238, 244, 255), font=font)
            draw.text((sx + 22, sy - 6), f"({px:+.1f},{py:+.1f})mm", fill=(170, 190, 215), font=font)

        draw.text(
            (x0 + 16, y0 + hdr_h + tile_h - 62),
            f"Max Stereo Baseline: {max_bl:.2f} mm  |  Ref Cam: {parsed.reference_camera}",
            fill=(0, 255, 159),
            font=font,
        )
    else:
        draw.text((x0 + 24, cy), "No 3D extrinsics decoded in this LRI", fill=(255, 158, 0), font=font)

    # Legend
    draw.text(
        (x0 + 16, y0 + hdr_h + tile_h - 38),
        "CYAN = Filterless Monochrome IMX386   |   MAGENTA = Bayer RGB IMX386",
        fill=(180, 200, 225),
        font=font,
    )
    draw.text(
        (x0 + 16, y0 + hdr_h + tile_h - 20),
        f"FW: {parsed.device_fw or 'n/a'}  |  ToF: {parsed.tof_range_mm or 'n/a'} mm",
        fill=(120, 140, 170),
        font=font,
    )

    sheet.save(out_path, optimize=True)


# ── Main CLI ─────────────────────────────────────────────────────────────────


def _pick_d65_color(cal: dict[str, Any] | None) -> dict[str, Any] | None:
    if not cal:
        return None
    cols = cal.get("color", [])
    for c in cols:
        if c.get("illuminant") == "D65":
            return c
    return cols[0] if cols else None


def unpack_lri(
    lri_path: Path,
    out_dir: Path,
    *,
    write_dngs: bool = True,
    write_previews: bool = True,
    save_npz: bool = False,
    apply_flip: bool = True,
) -> dict[str, Any]:
    parsed = parse_lri_metadata(lri_path)
    out_dir.mkdir(parents=True, exist_ok=True)

    previews: list[tuple[ModuleFrame, Image.Image, dict[str, Any]]] = []
    npz_arrays: dict[str, np.ndarray] = {}
    manifest_frames: list[dict[str, Any]] = []

    print(
        f"[*] LRI: {lri_path.name} | Model={parsed.device_model or 'Nokia 9 PureView'} "
        f"| Ref={parsed.reference_camera} | Modules={len(parsed.frames)}"
    )

    for idx, fr in enumerate(parsed.frames):
        role = "mono" if fr.is_mono else "rgb"
        stem = f"{fr.camera_id}_{role}_f{fr.frame_index:02d}"
        try:
            pixels, eff_red = unpack_raw_frame(lri_path, fr, apply_flip=apply_flip)
        except Exception as exc:
            print(f"  [!] Skipping {stem}: {exc}", file=sys.stderr)
            continue

        # Estimate black level safely (IMX386 standard 10-bit black pedestal is 64)
        p01 = int(np.percentile(pixels, 0.1))
        black_lvl = 64 if p01 >= 56 else max(0, p01)
        white_lvl = 1023 if fr.format_code == 7 else ((1 << 12) - 1)

        cal = parsed.calibrations.get(fr.camera_id)
        d65 = _pick_d65_color(cal)
        bayer_str = bayer_pattern_name(bayer_pattern_bytes(eff_red)) if eff_red is not None else "MONO"

        stats = {
            "min": int(pixels.min()),
            "max": int(pixels.max()),
            "mean": round(float(pixels.mean()), 2),
            "p99": round(float(np.percentile(pixels, 99.0)), 1),
            "black_level": black_lvl,
            "white_level": white_lvl,
            "bayer": bayer_str,
        }

        dng_file = None
        if write_dngs:
            dng_path = out_dir / f"{stem}.dng"
            write_dng(
                dng_path,
                pixels,
                is_mono=fr.is_mono,
                red_xy=eff_red,
                black_level=black_lvl,
                white_level=white_lvl,
                color_matrix_d65=d65.get("color_matrix") if d65 else None,
                forward_matrix_d65=d65.get("forward_matrix") if d65 else None,
                rg_ratio=d65.get("rg_ratio") if d65 else None,
                bg_ratio=d65.get("bg_ratio") if d65 else None,
                make=parsed.manufacturer or "Nokia / Light",
                model=parsed.device_model or "Nokia 9 PureView",
                unique_model=f"Nokia 9 PureView {fr.camera_id} ({role.upper()})",
                exposure_ns=fr.exposure_ns,
                analog_gain=fr.analog_gain,
            )
            dng_file = dng_path.name

        preview_file = None
        if write_previews:
            prev_img = render_preview_image(
                pixels,
                is_mono=fr.is_mono,
                red_xy=eff_red,
                black_level=black_lvl,
                white_level=white_lvl,
                rg_ratio=d65.get("rg_ratio") if d65 else None,
                bg_ratio=d65.get("bg_ratio") if d65 else None,
                downsample=2,
            )
            prev_path = out_dir / f"{stem}_preview.png"
            prev_img.save(prev_path, optimize=True)
            preview_file = prev_path.name
            previews.append((fr, prev_img, stats))

        if save_npz:
            npz_arrays[stem] = pixels

        exp_ms = fr.exposure_ns / 1e6
        print(
            f"  [+] {stem:12s} | {fr.sensor_type:18s} | {fr.width}x{fr.height} | "
            f"{bayer_str:4s} | exp={exp_ms:6.2f}ms gain={fr.analog_gain:4.2f}x "
            f"hall={fr.lens_position:4d} | mean={stats['mean']:6.1f} -> {dng_file or preview_file}"
        )

        manifest_frames.append(
            {
                "index": idx,
                "stem": stem,
                "camera_id": fr.camera_id,
                "sensor_type": fr.sensor_type,
                "is_mono": fr.is_mono,
                "frame_index": fr.frame_index,
                "width": fr.width,
                "height": fr.height,
                "format": fr.format_name,
                "exposure_ns": fr.exposure_ns,
                "analog_gain": fr.analog_gain,
                "digital_gain": fr.digital_gain,
                "lens_position": fr.lens_position,
                "sensor_temp_c": fr.sensor_temp_c,
                "hflip": fr.hflip,
                "vflip": fr.vflip,
                "bayer_pattern": bayer_str,
                "disparity_focus_mm": fr.disparity_focus_mm,
                "contrast_focus_mm": fr.contrast_focus_mm,
                "stats": stats,
                "dng_file": dng_file,
                "preview_file": preview_file,
            }
        )

    contact_sheet_name = None
    if write_previews and previews:
        cs_path = out_dir / "contact_sheet.png"
        render_contact_sheet(parsed, previews, cs_path)
        contact_sheet_name = cs_path.name
        print(f"[+] Wrote 5-camera contact sheet -> {cs_path}")

    if save_npz and npz_arrays:
        npz_path = out_dir / "raw_stack.npz"
        np.savez_compressed(npz_path, **npz_arrays)
        print(f"[+] Wrote NumPy uint16 raw stack -> {npz_path}")

    calibration_doc = {
        "source_lri": str(lri_path),
        "device_model": parsed.device_model,
        "manufacturer": parsed.manufacturer,
        "device_fw": parsed.device_fw,
        "asic_fw": parsed.asic_fw,
        "focal_length_mm": parsed.focal_length_mm,
        "reference_camera": parsed.reference_camera,
        "tof_range_mm": parsed.tof_range_mm,
        "hw_sensors": parsed.hw_sensors,
        "frames": manifest_frames,
        "calibrations": parsed.calibrations,
        "contact_sheet": contact_sheet_name,
    }
    cal_path = out_dir / "calibration.json"
    cal_path.write_text(json.dumps(calibration_doc, indent=2), encoding="utf-8")
    print(f"[+] Wrote optical calibration & telemetry -> {cal_path}")
    return calibration_doc


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Unpack a Nokia 9 PureView 5-camera Light .lri into 5x 16-bit DNGs, previews, contact sheet, and calibration.json"
    )
    parser.add_argument("lri_file", type=Path, help="Path to .lri file")
    parser.add_argument(
        "-o",
        "--out",
        type=Path,
        default=None,
        help="Output directory (default: <lri_stem>_unpacked next to the .lri)",
    )
    parser.add_argument("--no-dng", action="store_true", help="Skip writing 16-bit .dng files (previews + calibration only)")
    parser.add_argument("--no-preview", action="store_true", help="Skip preview PNGs & contact_sheet.png")
    parser.add_argument("--save-npz", action="store_true", help="Also save compressed uint16 raw_stack.npz for PyTorch/CUDA")
    parser.add_argument("--no-flip", action="store_true", help="Do not apply sensor hflip/vflip flags")
    args = parser.parse_args()

    if not args.lri_file.is_file():
        print(f"[ERROR] File not found: {args.lri_file}", file=sys.stderr)
        return 2

    out_dir = args.out or args.lri_file.with_name(args.lri_file.stem + "_unpacked")
    unpack_lri(
        args.lri_file,
        out_dir,
        write_dngs=not args.no_dng,
        write_previews=not args.no_preview,
        save_npz=args.save_npz,
        apply_flip=not args.no_flip,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
