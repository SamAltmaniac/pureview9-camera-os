#!/usr/bin/env python3
"""
PureView 9 Real-Time RTX GPU / CPU Live Gyro Stabilizer (`pureview-live-stab`).

Connects directly to the Nokia 9 PureView multi-client `PV9S` stream (`:9095`) and
stabilizes the live video feed in real time (~1-2 frames / 33-66 ms buffer latency)
using the phone's 200 Hz `icm4x6xx` gyroscope + accelerometer packets (`TYPE_GYRO_BATCH`)
and factory-calibrated A1 camera intrinsics `K`.

Pipeline:
  PV9S TCP (:9095)
    ├── TYPE_VIDEO_CONFIG / TYPE_VIDEO_FRAME ──► ffmpeg decode (NVDEC / CPU) ──► raw RGB24 frames
    └── TYPE_GYRO_BATCH (200 Hz IMU)         ──► Quaternion Integrator + SLERP Smooth (+ optional Horizon Lock)
                                                       │
                                                       ▼
                                       H = K · R_corr · K⁻¹ (with border zoom)
                                                       │
                                       PyTorch CUDA (RTX 2000) OR NumPy/SciPy Warp
                                                       │
                    ┌──────────────────────────────────┼──────────────────────────────────┐
                    ▼                                  ▼                                  ▼
         --v4l2 /dev/video10                 --preview (mpv)                   --record stab.mkv
"""

from __future__ import annotations

import argparse
import collections
import json
import math
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import numpy as np

try:
    import torch
    import torch.nn.functional as F

    HAS_TORCH = True
except ImportError:
    torch = None  # type: ignore
    F = None  # type: ignore
    HAS_TORCH = False

try:
    from scipy.ndimage import map_coordinates

    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

sys.path.insert(0, str(Path(__file__).resolve().parent))
import stabilize_video as sv  # noqa: E402

PV9S_MAGIC = b"PV9S"
TYPE_VIDEO_CONFIG = 1
TYPE_VIDEO_FRAME = 2
TYPE_GYRO_BATCH = 4
TYPE_META_JSON = 5


# ── Quaternion Math & Real-Time Gyro Stabilizer ──────────────────────────────


def quat_mul(q1: np.ndarray, q2: np.ndarray) -> np.ndarray:
    w1, x1, y1, z1 = q1
    w2, x2, y2, z2 = q2
    return np.array(
        [
            w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2,
            w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2,
            w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2,
            w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2,
        ],
        dtype=np.float64,
    )


def quat_conj(q: np.ndarray) -> np.ndarray:
    return np.array([q[0], -q[1], -q[2], -q[3]], dtype=np.float64)


def quat_norm(q: np.ndarray) -> np.ndarray:
    n = float(np.linalg.norm(q))
    if n < 1e-12:
        return np.array([1.0, 0.0, 0.0, 0.0], dtype=np.float64)
    return q / n


def quat_from_rotvec(rv: np.ndarray) -> np.ndarray:
    theta = float(np.linalg.norm(rv))
    if theta < 1e-9:
        return np.array([1.0, 0.5 * rv[0], 0.5 * rv[1], 0.5 * rv[2]], dtype=np.float64)
    axis = rv / theta
    half = 0.5 * theta
    s = math.sin(half)
    return np.array([math.cos(half), axis[0] * s, axis[1] * s, axis[2] * s], dtype=np.float64)


def quat_slerp(q0: np.ndarray, q1: np.ndarray, alpha: float) -> np.ndarray:
    q0 = quat_norm(q0)
    q1 = quat_norm(q1)
    dot = float(np.dot(q0, q1))
    if dot < 0.0:
        q1 = -q1
        dot = -dot
    if dot > 0.9995:
        return quat_norm(q0 + alpha * (q1 - q0))
    theta_0 = math.acos(min(1.0, max(-1.0, dot)))
    sin_theta_0 = math.sin(theta_0)
    theta = theta_0 * alpha
    s0 = math.sin(theta_0 - theta) / sin_theta_0
    s1 = math.sin(theta) / sin_theta_0
    return quat_norm(s0 * q0 + s1 * q1)


def quat_to_rotmat(q: np.ndarray) -> np.ndarray:
    w, x, y, z = quat_norm(q)
    return np.array(
        [
            [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
            [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
            [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)],
        ],
        dtype=np.float64,
    )


class LiveGyroStabilizer:
    """
    Integrates 200 Hz Android IMU gyro + accelerometer packets into continuous camera orientation
    quaternions, applies low-latency SLERP smoothing (with optional gravity horizon lock), and
    computes the exact 3x3 rotational homography H = K_zoom · R_corr · K⁻¹ for each video frame.
    """

    def __init__(
        self,
        width: int,
        height: int,
        *,
        smoothness: float = 0.88,
        zoom: float = 1.12,
        horizon_lock: bool = False,
        calibration_json: Path | None = None,
    ) -> None:
        self.width = width
        self.height = height
        self.smoothness = float(np.clip(smoothness, 0.05, 0.99))
        self.zoom = max(1.0, float(zoom))
        self.horizon_lock = horizon_lock

        if calibration_json and calibration_json.is_file():
            fw, fh, fx0, fy0, cx0, cy0 = sv.load_a1_intrinsics_from_calibration(calibration_json)
            fx, fy, cx, cy = sv.scale_intrinsics_for_video(width, height, fw, fh, fx0, fy0, cx0, cy0)
        else:
            fx, fy, cx, cy = sv.scale_intrinsics_for_video(width, height)

        self.K = np.array([[fx, 0.0, cx], [0.0, fy, cy], [0.0, 0.0, 1.0]], dtype=np.float64)
        self.K_inv = np.linalg.inv(self.K)
        # Zoomed output intrinsics keep dynamic borders filled
        self.K_out = np.array([[fx * self.zoom, 0.0, cx], [0.0, fy * self.zoom, cy], [0.0, 0.0, 1.0]], dtype=np.float64)
        self.K_out_inv = np.linalg.inv(self.K_out)

        self._lock = threading.Lock()
        self._last_ts_ns: int | None = None
        self._q_raw = np.array([1.0, 0.0, 0.0, 0.0], dtype=np.float64)
        self._q_smooth = np.array([1.0, 0.0, 0.0, 0.0], dtype=np.float64)
        # Rolling history of (ts_ns, q_raw, q_smooth) for timestamp-aligned lookup
        self._history: collections.deque[tuple[int, np.ndarray, np.ndarray]] = collections.deque(maxlen=2000)

    def ingest_sample(self, ts_ns: int, gx: float, gy: float, gz: float, ax: float = 0.0, ay: float = 0.0, az: float = 0.0) -> None:
        """
        Ingests one IMU sample (Android sensor coords: rad/s, m/s^2).
        Maps phone-landscape camera frame: cam_x = +sensor_y, cam_y = -sensor_x, cam_z = -sensor_z.
        """
        with self._lock:
            if self._last_ts_ns is None:
                self._last_ts_ns = ts_ns
                self._history.append((ts_ns, self._q_raw.copy(), self._q_smooth.copy()))
                return
            dt = (ts_ns - self._last_ts_ns) * 1e-9
            self._last_ts_ns = ts_ns
            if dt <= 0.0 or dt > 0.25:
                return

            # Map Android sensor axes -> landscape rear camera optical axes (X=right, Y=down, Z=forward)
            omega = np.array([gy, -gx, -gz], dtype=np.float64)
            dq = quat_from_rotvec(omega * dt)
            self._q_raw = quat_norm(quat_mul(self._q_raw, dq))

            # Sample-rate invariant exponential SLERP filter (smoothness in [0.05..0.99] -> tau in [0.05s..1.0s])
            tau_sec = 0.05 + 0.95 * (self.smoothness ** 2)
            alpha = 1.0 - math.exp(-dt / tau_sec)
            q_target = self._q_raw
            if self.horizon_lock:
                g_norm = math.hypot(ax, ay, az)
                if 6.0 < g_norm < 14.0:
                    # Remove roll relative to gravity in landscape plane
                    roll_rad = math.atan2(ay, ax) - (math.pi / 2.0)
                    q_level = quat_from_rotvec(np.array([0.0, 0.0, -0.04 * roll_rad], dtype=np.float64))
                    q_target = quat_norm(quat_mul(q_target, q_level))

            self._q_smooth = quat_slerp(self._q_smooth, q_target, alpha)
            self._history.append((ts_ns, self._q_raw.copy(), self._q_smooth.copy()))

    def ingest_batch_csv(self, payload_text: str) -> int:
        count = 0
        for line in payload_text.splitlines():
            parts = line.strip().split(",")
            if len(parts) < 4:
                continue
            try:
                ts_ns = int(parts[0])
                gx, gy, gz = float(parts[1]), float(parts[2]), float(parts[3])
                ax = float(parts[4]) if len(parts) > 4 else 0.0
                ay = float(parts[5]) if len(parts) > 5 else 0.0
                az = float(parts[6]) if len(parts) > 6 else 0.0
                self.ingest_sample(ts_ns, gx, gy, gz, ax, ay, az)
                count += 1
            except ValueError:
                continue
        return count

    def correction_homography_for_frame(self, frame_ts_ns: int | None = None) -> np.ndarray:
        """
        Returns 3x3 inverse-mapping homography H_out_to_in mapping stabilized output pixel
        coordinates (u_out, v_out, 1) -> source input frame coordinates (u_in, v_in, 1).
        """
        with self._lock:
            if not self._history:
                # Pure crop zoom identity
                return self.K @ self.K_out_inv
            if frame_ts_ns is None:
                _, q_raw, q_smooth = self._history[-1]
            else:
                # Find closest timestamp in recent gyro history
                best = self._history[-1]
                best_dt = abs(best[0] - frame_ts_ns)
                for item in reversed(self._history):
                    dt = abs(item[0] - frame_ts_ns)
                    if dt <= best_dt:
                        best = item
                        best_dt = dt
                    else:
                        break
                _, q_raw, q_smooth = best

        # Rotation from stabilized virtual camera into shaky raw camera frame:
        # d_in = R(q_raw) * R(q_smooth)^T * d_smooth
        q_out_to_in = quat_mul(q_raw, quat_conj(q_smooth))
        R_out_to_in = quat_to_rotmat(q_out_to_in)
        return self.K @ R_out_to_in @ self.K_out_inv


# ── GPU (RTX CUDA PyTorch) & CPU Frame Warper ────────────────────────────────


class FrameWarper:
    """Warps RGB24 video frames via 3x3 homography on RTX CUDA (PyTorch) or CPU (NumPy/SciPy)."""

    def __init__(self, width: int, height: int, device: str = "auto") -> None:
        self.width = width
        self.height = height
        req = device.lower()
        if req != "cpu" and HAS_TORCH and (req == "cuda" or (req == "auto" and torch.cuda.is_available())):
            self.backend = "cuda" if torch.cuda.is_available() else "torch-cpu"
        elif req == "torch-cpu" and HAS_TORCH:
            self.backend = "torch-cpu"
        else:
            self.backend = "cpu-numpy"

        if self.backend in ("cuda", "torch-cpu"):
            self._dev = torch.device("cuda" if self.backend == "cuda" else "cpu")
            yy, xx = torch.meshgrid(
                torch.arange(height, device=self._dev, dtype=torch.float32),
                torch.arange(width, device=self._dev, dtype=torch.float32),
                indexing="ij",
            )
            self._pix_hom = torch.stack([xx.reshape(-1), yy.reshape(-1), torch.ones_like(xx).reshape(-1)], dim=0)
        else:
            yy, xx = np.mgrid[0:height, 0:width].astype(np.float32)
            self._xx = xx
            self._yy = yy

    def warp_rgb24(self, frame_u8: np.ndarray, H_out_to_in: np.ndarray) -> np.ndarray:
        H, W = self.height, self.width
        if self.backend in ("cuda", "torch-cpu"):
            with torch.no_grad():
                Ht = torch.from_numpy(H_out_to_in.astype(np.float32)).to(self._dev)
                proj = Ht @ self._pix_hom
                w = proj[2].clamp_min(1e-6)
                u = (proj[0] / w).reshape(H, W)
                v = (proj[1] / w).reshape(H, W)
                gx = (2.0 * u / max(W - 1, 1)) - 1.0
                gy = (2.0 * v / max(H - 1, 1)) - 1.0
                grid = torch.stack([gx, gy], dim=-1)[None]
                img_t = torch.from_numpy(frame_u8).to(self._dev, dtype=torch.float32).permute(2, 0, 1)[None]
                warped = F.grid_sample(img_t, grid, mode="bilinear", padding_mode="border", align_corners=True)
                return warped[0].permute(1, 2, 0).clamp(0, 255).to(torch.uint8).cpu().numpy()

        Hm = H_out_to_in.astype(np.float32)
        denom = np.maximum(Hm[2, 0] * self._xx + Hm[2, 1] * self._yy + Hm[2, 2], 1e-6)
        u = (Hm[0, 0] * self._xx + Hm[0, 1] * self._yy + Hm[0, 2]) / denom
        v = (Hm[1, 0] * self._xx + Hm[1, 1] * self._yy + Hm[1, 2]) / denom
        if HAS_SCIPY:
            out = np.empty_like(frame_u8)
            for c in range(3):
                out[..., c] = np.clip(
                    map_coordinates(frame_u8[..., c], [v, u], order=1, mode="nearest"), 0, 255
                ).astype(np.uint8)
            return out
        u0 = np.clip(np.floor(u).astype(np.int32), 0, W - 1)
        v0 = np.clip(np.floor(v).astype(np.int32), 0, H - 1)
        u1 = np.clip(u0 + 1, 0, W - 1)
        v1 = np.clip(v0 + 1, 0, H - 1)
        du = (u - u0)[..., None]
        dv = (v - v0)[..., None]
        f = frame_u8.astype(np.float32)
        res = (
            f[v0, u0] * (1 - du) * (1 - dv)
            + f[v0, u1] * du * (1 - dv)
            + f[v1, u0] * (1 - du) * dv
            + f[v1, u1] * du * dv
        )
        return np.clip(res, 0, 255).astype(np.uint8)


# ── Live PV9S Streaming Client ───────────────────────────────────────────────


def _recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = bytearray(n)
    mv = memoryview(buf)
    got = 0
    while got < n:
        chunk = sock.recv(n - got)
        if not chunk:
            raise ConnectionError("PV9S stream closed")
        mv[got : got + len(chunk)] = chunk
        got += len(chunk)
    return bytes(buf)


def _read_pv9s_packet(sock: socket.socket) -> tuple[int, int, int, bytes]:
    hdr = _recv_exact(sock, 22)
    if hdr[:4] != PV9S_MAGIC:
        raise ValueError(f"Invalid PV9S magic: {hdr[:4]!r}")
    ptype = hdr[5]
    flags = struct.unpack(">H", hdr[6:8])[0]
    ts_ns = struct.unpack(">q", hdr[10:18])[0]
    plen = struct.unpack(">I", hdr[18:22])[0]
    payload = _recv_exact(sock, plen) if plen > 0 else b""
    return ptype, flags, ts_ns, payload


def run_live_stabilizer(args: argparse.Namespace) -> int:
    if args.adb:
        subprocess.run(["adb", "forward", f"tcp:{args.port}", f"tcp:{args.port}"], check=False)

    print(f"[*] pureview-live-stab | connecting to PV9S {args.host}:{args.port} (buffer={args.buffer_frames}f, zoom={args.zoom:.2f}x)")
    sock = socket.create_connection((args.host, args.port), timeout=10.0)
    sock.settimeout(30.0)

    codec = args.codec
    w, h, fps = args.width, args.height, args.fps
    stabilizer = LiveGyroStabilizer(
        w,
        h,
        smoothness=args.smoothness,
        zoom=args.zoom,
        horizon_lock=args.horizon_lock,
        calibration_json=args.calibration,
    )
    warper = FrameWarper(w, h, device=args.device)
    print(f"[+] Warp backend: {warper.backend} | Output: {w}x{h}@{fps}fps | Horizon Lock: {args.horizon_lock}")

    ffmpeg_bin = shutil.which("ffmpeg") or "ffmpeg"
    dec_cmd = [ffmpeg_bin, "-hide_banner", "-loglevel", "error"]
    if Path("/dev/nvidia0").exists() and not args.no_hwdec:
        dec_cmd += ["-hwaccel", "cuda"]
    dec_cmd += [
        "-f",
        "hevc" if codec == "hevc" else "h264",
        "-i",
        "pipe:0",
        "-vf",
        f"scale={w}:{h}",
        "-pix_fmt",
        "rgb24",
        "-f",
        "rawvideo",
        "pipe:1",
    ]
    decoder = subprocess.Popen(dec_cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    # Build output sinks (v4l2loopback, preview, and/or live stabilized recording)
    sinks: list[subprocess.Popen[bytes]] = []
    if args.v4l2:
        sinks.append(
            subprocess.Popen(
                [
                    ffmpeg_bin,
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgb24",
                    "-s",
                    f"{w}x{h}",
                    "-r",
                    str(fps),
                    "-i",
                    "pipe:0",
                    "-pix_fmt",
                    "yuv420p",
                    "-f",
                    "v4l2",
                    args.v4l2,
                ],
                stdin=subprocess.PIPE,
            )
        )
        print(f"[+] Stabilized virtual webcam -> {args.v4l2}")

    if args.record:
        enc_name, enc_args = sv.detect_preferred_video_encoder()
        sinks.append(
            subprocess.Popen(
                [
                    ffmpeg_bin,
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgb24",
                    "-s",
                    f"{w}x{h}",
                    "-r",
                    str(fps),
                    "-i",
                    "pipe:0",
                    "-pix_fmt",
                    "yuv420p",
                    *enc_args,
                    str(args.record),
                ],
                stdin=subprocess.PIPE,
            )
        )
        print(f"[+] Recording stabilized live clip ({enc_name}) -> {args.record}")

    if args.preview:
        mpv = shutil.which("mpv")
        if mpv:
            sinks.append(
                subprocess.Popen(
                    [
                        mpv,
                        "--no-cache",
                        "--untimed",
                        "--profile=low-latency",
                        f"--demuxer=rawvideo",
                        f"--demuxer-rawvideo-w={w}",
                        f"--demuxer-rawvideo-h={h}",
                        "--demuxer-rawvideo-mp-format=rgb24",
                        f"--demuxer-rawvideo-fps={fps}",
                        "--title=PureView 9 Live RTX Gyro Stabilized",
                        "-",
                    ],
                    stdin=subprocess.PIPE,
                )
            )
            print("[+] Stabilized live preview window -> mpv")

    if not sinks:
        print("[WARN] No output sink specified (--v4l2, --preview, or --record); running benchmark mode.")

    stop_ev = threading.Event()
    frame_ts_queue: collections.deque[int] = collections.deque(maxlen=128)
    ts_lock = threading.Lock()

    def pv9s_reader() -> None:
        try:
            while not stop_ev.is_set():
                ptype, _flags, ts_ns, payload = _read_pv9s_packet(sock)
                if ptype == TYPE_GYRO_BATCH:
                    stabilizer.ingest_batch_csv(payload.decode("utf-8", errors="ignore"))
                elif ptype in (TYPE_VIDEO_CONFIG, TYPE_VIDEO_FRAME):
                    if ptype == TYPE_VIDEO_FRAME:
                        with ts_lock:
                            frame_ts_queue.append(ts_ns)
                    if decoder.stdin:
                        decoder.stdin.write(payload)
                        decoder.stdin.flush()
                elif ptype == TYPE_META_JSON:
                    try:
                        meta = json.loads(payload.decode("utf-8", errors="ignore"))
                        if "width" in meta and "height" in meta:
                            print(f"[i] Phone stream meta: {meta.get('profile')} {meta.get('width')}x{meta.get('height')}@{meta.get('fps')}")
                    except Exception:
                        pass
        except Exception as exc:
            if not stop_ev.is_set():
                print(f"[WARN] PV9S reader stopped: {exc}", file=sys.stderr)
        finally:
            stop_ev.set()
            if decoder.stdin:
                try:
                    decoder.stdin.close()
                except Exception:
                    pass

    reader_thr = threading.Thread(target=pv9s_reader, daemon=True)
    reader_thr.start()

    frame_bytes = w * h * 3
    ring: collections.deque[tuple[np.ndarray, int | None]] = collections.deque()
    n_frames = 0
    t0 = time.monotonic()

    try:
        assert decoder.stdout is not None
        while not stop_ev.is_set():
            raw = decoder.stdout.read(frame_bytes)
            if len(raw) < frame_bytes:
                break
            with ts_lock:
                fts = frame_ts_queue.popleft() if frame_ts_queue else None
            arr = np.frombuffer(raw, dtype=np.uint8).reshape((h, w, 3))
            ring.append((arr, fts))
            if len(ring) <= args.buffer_frames:
                continue

            src_frame, src_ts = ring.popleft()
            H_warp = stabilizer.correction_homography_for_frame(src_ts)
            out_frame = warper.warp_rgb24(src_frame, H_warp)
            out_bytes = out_frame.tobytes()
            for sink in sinks:
                if sink.stdin and sink.poll() is None:
                    try:
                        sink.stdin.write(out_bytes)
                    except BrokenPipeError:
                        pass
            n_frames += 1
            if n_frames % 90 == 0:
                dt = max(time.monotonic() - t0, 1e-3)
                print(f"[*] Live RTX Gyro Stab: {n_frames} frames ({n_frames / dt:.1f} fps, backend={warper.backend})")
    except KeyboardInterrupt:
        print("\n[*] Stopping live stabilizer...")
    finally:
        stop_ev.set()
        sock.close()
        decoder.terminate()
        for sink in sinks:
            if sink.stdin:
                try:
                    sink.stdin.close()
                except Exception:
                    pass
            sink.terminate()
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(
        description="PureView 9 Real-Time RTX GPU / CPU Live Gyro Stabilizer for PV9S Streams"
    )
    parser.add_argument("--host", default="127.0.0.1", help="PV9S host (default: 127.0.0.1 via adb forward)")
    parser.add_argument("--port", type=int, default=9095, help="PV9S port (default: 9095)")
    parser.add_argument("--adb", action="store_true", help="Run adb forward tcp:9095 tcp:9095 before connecting")
    parser.add_argument("--codec", default="hevc", choices=["hevc", "h264"], help="Incoming PV9S codec (default: hevc)")
    parser.add_argument("--width", type=int, default=1920, help="Working/output width (default: 1920)")
    parser.add_argument("--height", type=int, default=1080, help="Working/output height (default: 1080)")
    parser.add_argument("--fps", type=int, default=30, help="Output FPS (default: 30)")
    parser.add_argument("--device", default="auto", choices=["auto", "cuda", "torch-cpu", "cpu"], help="Warp backend")
    parser.add_argument("--buffer-frames", type=int, default=2, help="Lookahead buffer frames (~66ms @ 30fps, default: 2)")
    parser.add_argument("--smoothness", type=float, default=0.88, help="SLERP gyro smoothing [0.05..0.99] (default: 0.88)")
    parser.add_argument("--zoom", type=float, default=1.12, help="Border safety zoom factor (default: 1.12)")
    parser.add_argument("--horizon-lock", action="store_true", help="Enable gravity-based live horizon leveling")
    parser.add_argument("--calibration", type=Path, default=None, help="Optional calibration.json for exact unit intrinsics")
    parser.add_argument("--v4l2", default=None, help="Output to v4l2loopback device (e.g. /dev/video10)")
    parser.add_argument("--preview", action="store_true", help="Open low-latency mpv preview window")
    parser.add_argument("--record", type=Path, default=None, help="Record stabilized output to .mkv")
    parser.add_argument("--no-hwdec", action="store_true", help="Disable NVIDIA NVDEC decode")
    args = parser.parse_args()
    return run_live_stabilizer(args)


if __name__ == "__main__":
    raise SystemExit(main())
