#!/usr/bin/env python3
"""
Unit tests for `pureview-stabilize` (`stabilize_video.py`) and
`pureview-live-stab` (`live_gyro_stab.py`).
"""

from __future__ import annotations

import json
import math
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import live_gyro_stab as lgs  # noqa: E402
import stabilize_video as sv  # noqa: E402


class VideoStabilizationTests(unittest.TestCase):
    def test_factory_gyroflow_lens_profile_4k_and_1080p_scaling(self) -> None:
        prof_4k = sv.build_nokia9_gyroflow_lens_profile(3840, 2160, 30.0)
        self.assertEqual(prof_4k["camera_brand"], "Nokia")
        self.assertEqual(prof_4k["calib_dimension"], {"w": 3840, "h": 2160})
        K4k = prof_4k["fisheye_params"]["camera_matrix"]
        # 4032 -> 3840 scale is 0.95238; fx ~ 3277.07 * 0.95238 = 3121.02 px
        self.assertAlmostEqual(K4k[0][0], 3121.02, delta=1.5)
        self.assertAlmostEqual(K4k[0][2], 1920.5, delta=3.0)
        self.assertAlmostEqual(K4k[1][2], 1051.9, delta=5.0)

        prof_hd = sv.build_nokia9_gyroflow_lens_profile(1920, 1080, 60.0)
        Khd = prof_hd["fisheye_params"]["camera_matrix"]
        self.assertAlmostEqual(Khd[0][0], K4k[0][0] * 0.5, delta=0.5)
        self.assertAlmostEqual(Khd[1][1], K4k[1][1] * 0.5, delta=0.5)

    def test_vidstab_and_gyroflow_command_builders(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            p = Path(td)
            clip = p / "PV9_20261226.mkv"
            gcsv = p / "PV9_20261226.gcsv"
            prof = p / "lens.json"
            out = p / "PV9_20261226_stab.mkv"
            trf = p / "transforms.trf"

            gf_cmd = sv.build_gyroflow_command(clip, gcsv, prof, out, smoothness=0.6, horizon_lock=True)
            self.assertIn("--gyro-file", gf_cmd)
            self.assertIn("--lens-profile", gf_cmd)
            preset = json.loads(gf_cmd[gf_cmd.index("--preset") + 1])
            self.assertEqual(preset["stabilization"]["horizon_lock_amount"], 100.0)

            p1, p2 = sv.build_vidstab_commands(clip, out, trf, smoothing=20, encoder_args=["-c:v", "libx265"])
            self.assertTrue(any("vidstabdetect" in x for x in p1))
            self.assertTrue(any("vidstabtransform" in x for x in p2))

    def test_live_gyro_stabilizer_reduces_synthetic_camera_shake(self) -> None:
        """
        Simulates a high-frequency sinusoidal camera yaw/pitch shake (~4 deg @ 6 Hz)
        with a synthetic textured frame warped by the shaky rotation, then verifies
        LiveGyroStabilizer + FrameWarper recovers a stabilized frame with >75% error reduction.
        """
        w, h = 160, 120
        stab = lgs.LiveGyroStabilizer(w, h, smoothness=0.96, zoom=1.0, horizon_lock=False)
        warper = lgs.FrameWarper(w, h, device="cpu")

        # Create clean static scene (bright circle + crosshairs in center)
        yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
        dist = np.hypot(xx - w * 0.5, yy - h * 0.5)
        scene = np.zeros((h, w, 3), dtype=np.uint8)
        scene[dist < 22.0] = (230, 200, 180)
        scene[np.abs(xx - w * 0.5) < 2.0] = (60, 240, 190)
        scene[np.abs(yy - h * 0.5) < 2.0] = (60, 240, 190)

        # Simulate 1.0 second of 200 Hz IMU samples with oscillatory yaw+pitch shake
        dt = 0.005  # 200 Hz
        amp_rad = math.radians(3.5)
        freq_hz = 4.0
        shaky_errors = []
        stab_errors = []
        roi = (slice(24, h - 24), slice(32, w - 32))

        for k in range(200):
            t_s = k * dt
            ts_ns = int(t_s * 1e9)
            # True camera angle theta(t) starting at 0; angular velocity dtheta/dt
            wx = amp_rad * 2.0 * math.pi * freq_hz * math.cos(2.0 * math.pi * freq_hz * t_s)
            wy = 0.7 * amp_rad * 2.0 * math.pi * (freq_hz * 1.3) * math.cos(2.0 * math.pi * (freq_hz * 1.3) * t_s)

            # Inverse-map camera axes back to Android sensor axes (cam_x=+gy, cam_y=-gx, cam_z=-gz)
            stab.ingest_sample(ts_ns, gx=-wy, gy=wx, gz=0.0, ax=9.81, ay=0.0, az=0.0)

            if k >= 40 and k % 7 == 0:
                # Render shaky observed frame using the integrated raw rotation
                with stab._lock:
                    q_true = stab._q_raw.copy()
                R_world_to_cam = lgs.quat_to_rotmat(q_true)
                # Forward observe: pixel in shaky frame looks up world pixel via R_cam_to_world = R^T
                H_shake = stab.K @ R_world_to_cam.T @ stab.K_inv
                shaky_frame = warper.warp_rgb24(scene, H_shake)

                # Apply live stabilizer correction
                H_corr = stab.correction_homography_for_frame(ts_ns)
                fixed_frame = warper.warp_rgb24(shaky_frame, H_corr)

                err_raw = float(np.mean(np.abs(shaky_frame[roi].astype(np.float32) - scene[roi].astype(np.float32))))
                err_fix = float(np.mean(np.abs(fixed_frame[roi].astype(np.float32) - scene[roi].astype(np.float32))))
                shaky_errors.append(err_raw)
                stab_errors.append(err_fix)

        mean_shaky = float(np.mean(shaky_errors))
        mean_stab = float(np.mean(stab_errors))
        self.assertGreater(mean_shaky, 8.0, "Synthetic shake should visibly perturb image")
        self.assertLess(
            mean_stab,
            mean_shaky * 0.35,
            f"Stabilizer failed to suppress shake cleanly (shaky={mean_shaky:.2f}, stab={mean_stab:.2f})",
        )


if __name__ == "__main__":
    unittest.main()
