#!/usr/bin/env python3
"""End-to-end regression tests for pureview-lri-unpack (`tools/lri/unpack_lri.py`)."""

from __future__ import annotations

import json
import struct
import tempfile
import unittest
from pathlib import Path

import numpy as np
from PIL import Image

import unpack_lri as ul


def _varint(v: int) -> bytes:
    out = bytearray()
    v &= 0xFFFFFFFFFFFFFFFF
    while True:
        b = v & 0x7F
        v >>= 7
        if v:
            out.append(b | 0x80)
        else:
            out.append(b)
            break
    return bytes(out)


def _pb_varint(fnum: int, val: int) -> bytes:
    return _varint((fnum << 3) | 0) + _varint(val)


def _pb_float(fnum: int, val: float) -> bytes:
    return _varint((fnum << 3) | 5) + struct.pack("<f", val)


def _pb_bytes(fnum: int, payload: bytes) -> bytes:
    return _varint((fnum << 3) | 2) + _varint(len(payload)) + payload


def _pb_str(fnum: int, text: str) -> bytes:
    return _pb_bytes(fnum, text.encode("utf-8"))


def _pb_point2i(x: int, y: int) -> bytes:
    return _pb_varint(1, x & 0xFFFFFFFF) + _pb_varint(2, y & 0xFFFFFFFF)


def _pb_point3f(x: float, y: float, z: float) -> bytes:
    return _pb_float(1, x) + _pb_float(2, y) + _pb_float(3, z)


def _pb_mat3(m: list[float]) -> bytes:
    return b"".join(_pb_float(i + 1, m[i]) for i in range(9))


def _pack_10bpp_le(img_u16: np.ndarray) -> bytes:
    """Packs uint16 (H, W) with values 0..1023 into Light's RAW_PACKED_10BPP format."""
    h, w = img_u16.shape
    assert w % 4 == 0
    g = img_u16.reshape(h, w // 4, 4).astype(np.uint16)
    p0, p1, p2, p3 = g[:, :, 0], g[:, :, 1], g[:, :, 2], g[:, :, 3]
    out = np.empty((h, w // 4, 5), dtype=np.uint8)
    out[:, :, 0] = p0 & 0xFF
    out[:, :, 1] = ((p0 >> 8) & 0x03) | ((p1 & 0x3F) << 2)
    out[:, :, 2] = ((p1 >> 6) & 0x0F) | ((p2 & 0x0F) << 4)
    out[:, :, 3] = ((p2 >> 4) & 0x3F) | ((p3 & 0x03) << 6)
    out[:, :, 4] = (p3 >> 2) & 0xFF
    return out.tobytes()


def _lelr_block(raw_payload: bytes, proto_hdr: bytes, msg_type: int = 0) -> bytes:
    hdr_offset = 32 + len(raw_payload)
    combined_len = hdr_offset + len(proto_hdr)
    hdr = struct.pack(ul.LELR_FMT, ul.LELR_MAGIC, combined_len, hdr_offset, len(proto_hdr), msg_type, b"\x00" * 7)
    return hdr + raw_payload + proto_hdr


class TestUnpackLri(unittest.TestCase):
    def test_synthetic_5cam_lri_roundtrip(self) -> None:
        w, h = 64, 48
        row_stride = (w // 4) * 5

        # Build 5 distinct synthetic 10-bit sensor frames (A1/A2 RGB, A3/A4/A5 Mono)
        specs = [
            (0, "A1", 4, (0, 0), False, False, [0.0, 0.0, 0.0]),
            (1, "A2", 4, (1, 0), True, False, [14.0, 0.0, 0.0]),
            (2, "A3", 5, None, False, False, [-12.0, 8.0, 0.0]),
            (3, "A4", 5, None, False, True, [7.0, 13.0, 0.0]),
            (4, "A5", 5, None, False, False, [0.0, -11.5, 0.0]),
        ]

        raw_blob = bytearray()
        mod_msgs = []
        expected_arrays: dict[str, np.ndarray] = {}
        for cam_num, cid, stype, red_ov, hflip, vflip, _t in specs:
            yy, xx = np.mgrid[0:h, 0:w]
            arr = (64 + ((xx * 7 + yy * 5 + cam_num * 80) % 900)).astype(np.uint16)
            data_offset = 32 + len(raw_blob)
            raw_blob += _pack_10bpp_le(arr)

            # Compute expected output after hflip/vflip
            exp_arr = arr.copy()
            if hflip:
                exp_arr = exp_arr[:, ::-1]
            if vflip:
                exp_arr = exp_arr[::-1, :]
            expected_arrays[cid] = exp_arr

            surf = (
                _pb_bytes(1, _pb_point2i(0, 0))
                + _pb_bytes(2, _pb_point2i(w, h))
                + _pb_varint(3, 7)  # RAW_PACKED_10BPP
                + _pb_varint(4, row_stride)
                + _pb_varint(5, data_offset)
            )
            mod = (
                _pb_varint(2, cam_num)
                + _pb_varint(5, 420 + cam_num * 5)
                + _pb_float(7, 1.5 + cam_num * 0.25)
                + _pb_varint(8, 10_000_000)
                + _pb_bytes(9, surf)
                + _pb_varint(10, 72)  # sint32(+36 C)
                + _pb_varint(11, 1 if hflip else 0)
                + _pb_varint(12, 1 if vflip else 0)
            )
            if red_ov is not None:
                mod += _pb_bytes(13, _pb_point2i(red_ov[0], red_ov[1]))
            mod_msgs.append(_pb_bytes(12, mod))

        lh0 = _pb_varint(4, 28) + _pb_varint(5, 0) + _pb_str(9, "00WW_5_25Y") + b"".join(mod_msgs)
        blk0 = _lelr_block(bytes(raw_blob), lh0, msg_type=0)

        # Block 1: HwInfo + GeometricCalibration + ColorCalibration
        hw_cams = b"".join(
            _pb_bytes(1, _pb_varint(1, cam_num) + _pb_varint(2, stype))
            for cam_num, _cid, stype, *_ in specs
        )
        hw_info = hw_cams + _pb_str(5, "Nokia")

        cal_msgs = []
        eye3 = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
        kmat = [3000.0, 0.0, w / 2.0, 0.0, 3000.0, h / 2.0, 0.0, 0.0, 1.0]
        for cam_num, _cid, _stype, _rov, _hf, _vf, tvec in specs:
            canonical = _pb_bytes(1, _pb_mat3(eye3)) + _pb_bytes(2, _pb_point3f(*tvec))
            extr = _pb_bytes(1, canonical)
            intr = _pb_bytes(1, _pb_mat3(kmat)) + _pb_float(2, 0.12)
            bundle = _pb_float(1, 1500.0) + _pb_bytes(2, intr) + _pb_bytes(3, extr) + _pb_float(6, 420.0)
            geo = _pb_bytes(2, bundle)
            col_d65 = (
                _pb_varint(1, 2)  # D65
                + _pb_bytes(2, _pb_mat3(eye3))
                + _pb_bytes(3, _pb_mat3(eye3))
                + _pb_float(4, 0.55)
                + _pb_float(5, 0.65)
            )
            fmc = _pb_varint(1, cam_num) + _pb_bytes(2, col_d65) + _pb_bytes(3, geo)
            cal_msgs.append(_pb_bytes(13, fmc))

        lh1 = _pb_str(8, "Nokia 9 PureView") + _pb_bytes(18, hw_info) + b"".join(cal_msgs)
        blk1 = _lelr_block(b"", lh1, msg_type=0)

        with tempfile.TemporaryDirectory() as td:
            lri_path = Path(td) / "synthetic_5cam.lri"
            lri_path.write_bytes(blk0 + blk1)
            out_dir = Path(td) / "out"

            doc = ul.unpack_lri(lri_path, out_dir, save_npz=True)

            self.assertEqual(doc["device_model"], "Nokia 9 PureView")
            self.assertEqual(len(doc["frames"]), 5)
            self.assertTrue((out_dir / "calibration.json").is_file())
            self.assertTrue((out_dir / "contact_sheet.png").is_file())
            self.assertTrue((out_dir / "raw_stack.npz").is_file())

            # Verify bit-exact 10-bit unpacking across all 5 sensors (including hflip/vflip!)
            npz = np.load(out_dir / "raw_stack.npz")
            self.assertEqual(len(npz.files), 5)
            for fr in doc["frames"]:
                cid = fr["camera_id"]
                got = npz[fr["stem"]]
                np.testing.assert_array_equal(got, expected_arrays[cid])
                dng_path = out_dir / fr["dng_file"]
                self.assertTrue(dng_path.is_file())
                # Verify DNG TIFF header magic + IFD0 tags + bit-exact pixel strip
                raw_dng = dng_path.read_bytes()
                self.assertEqual(raw_dng[:4], b"II*\x00")
                ifd_off = struct.unpack_from("<I", raw_dng, 4)[0]
                n_tags = struct.unpack_from("<H", raw_dng, ifd_off)[0]
                tags: dict[int, tuple[int, int, bytes]] = {}
                for ti in range(n_tags):
                    tag, typ, cnt, val4 = struct.unpack_from("<HHI4s", raw_dng, ifd_off + 2 + ti * 12)
                    tags[tag] = (typ, cnt, val4)
                self.assertEqual(struct.unpack("<I", tags[256][2])[0], w)
                self.assertEqual(struct.unpack("<I", tags[257][2])[0], h)
                expected_photo = 34892 if fr["is_mono"] else 32803
                self.assertEqual(struct.unpack("<H", tags[262][2][:2])[0], expected_photo)
                self.assertEqual(tags[50706][2], bytes([1, 4, 0, 0]))  # DNGVersion 1.4.0.0
                self.assertEqual(struct.unpack("<I", tags[50717][2])[0], 1023)  # WhiteLevel
                strip_off = struct.unpack("<I", tags[273][2])[0]
                strip_len = struct.unpack("<I", tags[279][2])[0]
                self.assertEqual(strip_len, w * h * 2)
                dng_px = np.frombuffer(raw_dng[strip_off : strip_off + strip_len], dtype="<u2").reshape(h, w)
                np.testing.assert_array_equal(dng_px, expected_arrays[cid])
                # Verify preview PNG loads cleanly
                with Image.open(out_dir / fr["preview_file"]) as prev:
                    self.assertEqual(prev.mode, "RGB")

            # Verify Bayer shift on hflipped A2 (original red_ov=(1,0), width=64 -> mirrored x=(63-1)&1=0 -> RGGB)
            a2_meta = next(fr for fr in doc["frames"] if fr["camera_id"] == "A2")
            self.assertEqual(a2_meta["bayer_pattern"], "RGGB")
            a3_meta = next(fr for fr in doc["frames"] if fr["camera_id"] == "A3")
            self.assertTrue(a3_meta["is_mono"])
            self.assertEqual(a3_meta["bayer_pattern"], "MONO")

            # Verify calibration.json is valid JSON with 5 cameras' extrinsics
            cal_json = json.loads((out_dir / "calibration.json").read_text())
            self.assertEqual(len(cal_json["calibrations"]), 5)
            self.assertAlmostEqual(cal_json["calibrations"]["A2"]["geometry"]["focus_bundles"][0]["t"][0], 14.0)


if __name__ == "__main__":
    unittest.main()
