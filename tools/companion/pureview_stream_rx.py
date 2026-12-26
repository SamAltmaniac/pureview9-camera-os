#!/usr/bin/env python3
"""
PureView 9 Tethered Studio Receiver (`pureview-stream-rx`) for NixOS / Linux (NVIDIA RTX NVDEC).

Supports transport-tuned zero-loss profiles over BOTH wired USB-C (`adb forward`) and Wi-Fi:
  - `usb-studio`  : Wired USB-C 3.1 Gen 1 -> 4K30 HEVC 100 Mbps + lossless RAW16 DNG + 200Hz IMU
  - `usb-1080p60` : Wired USB-C 3.1 Gen 1 -> 1080p60 HEVC 80 Mbps + lossless RAW16 DNG + 200Hz IMU
  - `wifi-5g`     : 5 GHz 802.11ac LAN    -> 1080p30 HEVC 28 Mbps (adaptive congestion control) + lossless RAW16/IMU
  - `wifi-safe`   : Crowded/long-range RF -> 720p30 HEVC 10 Mbps (adaptive down to 4 Mbps) + lossless RAW16/IMU

Sinks (can be combined simultaneously):
  1. Ultra-low-latency live monitor (`mpv --hwdec=nvdec --profile=low-latency --untimed`)
  2. Virtual Linux webcam (`v4l2loopback` via `ffmpeg -hwaccel cuda` -> `/dev/videoX`)
  3. Zero-reencode cinema recorder (`ffmpeg -c:v copy` -> `.mkv` + Gyroflow `.gcsv` sidecar)
  4. Zero-phone-storage atomic RAW16 DNG offload straight to laptop NVMe (`--raw-out`)
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Optional

PV9S_MAGIC = b"PV9S"
PV9S_VERSION = 1
PV9S_HEADER_FMT = ">4sBBBBQII"
PV9S_HEADER_SIZE = struct.calcsize(PV9S_HEADER_FMT)

TYPE_VIDEO_CONFIG = 1
TYPE_VIDEO_FRAME = 2
TYPE_RAW_DNG = 3
TYPE_GYRO_BATCH = 4
TYPE_META_JSON = 5
TYPE_LIGHT_LRI = 6

FLAG_KEYFRAME = 1 << 0
FLAG_HEVC = 1 << 1

TRANSPORT_PROFILES = {
    "usb-studio": {
        "usb": True,
        "codec": "hevc",
        "width": 3840,
        "height": 2160,
        "fps": 30,
        "bitrate": 100,
        "adaptive": False,
        "rcvbuf": 4 * 1024 * 1024,
    },
    "usb-1080p60": {
        "usb": True,
        "codec": "hevc",
        "width": 1920,
        "height": 1080,
        "fps": 60,
        "bitrate": 80,
        "adaptive": False,
        "rcvbuf": 4 * 1024 * 1024,
    },
    "wifi-5g": {
        "usb": False,
        "codec": "hevc",
        "width": 1920,
        "height": 1080,
        "fps": 30,
        "bitrate": 28,
        "adaptive": True,
        "rcvbuf": 2 * 1024 * 1024,
    },
    "wifi-safe": {
        "usb": False,
        "codec": "hevc",
        "width": 1280,
        "height": 720,
        "fps": 30,
        "bitrate": 10,
        "adaptive": True,
        "rcvbuf": 1024 * 1024,
    },
}


class Pv9sIdleTimeout(TimeoutError):
    """Raised only when 0 bytes of the next packet header have arrived before timeout."""


def recv_exact(sock: socket.socket, n: int, allow_idle_timeout: bool = False) -> Optional[bytes]:
    chunks = bytearray()
    while len(chunks) < n:
        try:
            part = sock.recv(min(262144, n - len(chunks)))
        except socket.timeout as exc:
            if allow_idle_timeout and len(chunks) == 0:
                raise Pv9sIdleTimeout() from exc
            raise ConnectionError(
                f"Timed out mid-packet after {len(chunks)}/{n} bytes"
            ) from exc
        if not part:
            return None
        chunks.extend(part)
    return bytes(chunks)


def read_pv9s_packet(sock: socket.socket, idle_timeout: float = 2.0):
    sock.settimeout(idle_timeout)
    hdr = recv_exact(sock, PV9S_HEADER_SIZE, allow_idle_timeout=True)
    if hdr is None:
        return None
    magic, version, ptype, stream_id, flags, ts_ns, payload_len, seq = struct.unpack(
        PV9S_HEADER_FMT, hdr
    )
    if magic != PV9S_MAGIC:
        raise ValueError(f"Invalid PV9S magic: {magic!r}")
    if version != PV9S_VERSION:
        raise ValueError(f"Unsupported PV9S version: {version}")
    sock.settimeout(30.0)
    payload = recv_exact(sock, payload_len, allow_idle_timeout=False) if payload_len > 0 else b""
    if payload is None:
        return None
    return {
        "type": ptype,
        "stream_id": stream_id,
        "flags": flags,
        "timestamp_ns": ts_ns,
        "sequence": seq,
        "payload": payload,
    }


def _pick_free_local_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _adb_forward_with_fallback(preferred_local: int, remote_port: int) -> int:
    cmd = ["adb", "forward", f"tcp:{preferred_local}", f"tcp:{remote_port}"]
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode == 0:
        return preferred_local
    if "Address already in use" in res.stderr:
        alt = _pick_free_local_port()
        cmd2 = ["adb", "forward", f"tcp:{alt}", f"tcp:{remote_port}"]
        res2 = subprocess.run(cmd2, capture_output=True, text=True)
        if res2.returncode == 0:
            print(f"[i] Local port {preferred_local} is busy; forwarded localhost:{alt} -> phone:{remote_port}")
            return alt
        raise RuntimeError(f"adb forward failed ({' '.join(cmd2)}): {res2.stderr.strip()}")
    raise RuntimeError(f"adb forward failed ({' '.join(cmd)}): {res.stderr.strip()}")


def setup_adb_forwards(stream_port: int, control_port: int) -> tuple[int, int]:
    local_stream = _adb_forward_with_fallback(stream_port, stream_port)
    local_control = _adb_forward_with_fallback(control_port, control_port)
    print(f"[+] USB-C ADB tunnel ready: localhost:{local_stream} (PV9S) & localhost:{local_control} (Control)")
    return local_stream, local_control


def post_tether_control(host: str, control_port: int, payload: dict) -> Optional[dict]:
    url = f"http://{host}:{control_port}/api/tether"
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=5) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except Exception as exc:
        print(f"[!] Control request to {url} failed: {exc}", file=sys.stderr)
        return None


def start_remote_proxy(listen_port: int, target_host: str, target_port: int) -> ThreadingHTTPServer:
    """Exposes the phone's :8080 UI/API (/remote, /watch, /watch/*, /api/*) on the NixOS LAN."""

    class ProxyHandler(BaseHTTPRequestHandler):
        def _forward(self, method: str) -> None:
            length = int(self.headers.get("Content-Length", "0") or "0")
            body = self.rfile.read(length) if length > 0 else None
            url = f"http://{target_host}:{target_port}{self.path}"
            headers = {}
            if "Content-Type" in self.headers:
                headers["Content-Type"] = self.headers["Content-Type"]
            req = urllib.request.Request(url, data=body, headers=headers, method=method)
            try:
                with urllib.request.urlopen(req, timeout=8) as resp:
                    data = resp.read()
                    self.send_response(resp.status)
                    self.send_header("Content-Type", resp.headers.get("Content-Type", "application/octet-stream"))
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
            except Exception as exc:
                msg = f"Proxy error: {exc}".encode("utf-8")
                self.send_response(502)
                self.send_header("Content-Type", "text/plain; charset=utf-8")
                self.send_header("Content-Length", str(len(msg)))
                self.end_headers()
                self.wfile.write(msg)

        def do_GET(self) -> None:
            self._forward("GET")

        def do_POST(self) -> None:
            self._forward("POST")

        def log_message(self, _fmt, *_args) -> None:
            return

    srv = ThreadingHTTPServer(("0.0.0.0", listen_port), ProxyHandler)
    t = threading.Thread(target=srv.serve_forever, name="Pv9RemoteProxy", daemon=True)
    t.start()
    print(f"[+] Apple Watch / Phone Remote Bridge listening on http://0.0.0.0:{listen_port}/remote (and /watch)")
    return srv


class SinkManager:
    def __init__(
        self,
        codec: str,
        hwdec: str,
        enable_monitor: bool,
        v4l2_device: Optional[str],
        record_dir: Optional[Path],
        raw_out_dir: Optional[Path],
        width: int,
        height: int,
        fps: int,
        log_cb=None,
        quiet_subprocs: bool = False,
    ):
        self.codec = codec
        self.hwdec = hwdec
        self.enable_monitor = enable_monitor
        self.v4l2_device = v4l2_device
        self.record_dir = record_dir
        self.raw_out_dir = raw_out_dir
        self.width = width
        self.height = height
        self.fps = fps
        self.log_cb = log_cb or print
        self.quiet_subprocs = quiet_subprocs

        self.monitor_proc: Optional[subprocess.Popen] = None
        self.v4l2_proc: Optional[subprocess.Popen] = None
        self.record_proc: Optional[subprocess.Popen] = None
        self.gyro_file = None
        self.started = False
        self.csd_cache: Optional[bytes] = None
        self.last_mkv_path: Optional[Path] = None

        if self.raw_out_dir:
            self.raw_out_dir.mkdir(parents=True, exist_ok=True)
        if self.record_dir:
            self.record_dir.mkdir(parents=True, exist_ok=True)

    def _spawn(self, cmd: list[str]) -> subprocess.Popen:
        if self.quiet_subprocs:
            return subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        return subprocess.Popen(cmd, stdin=subprocess.PIPE)

    def _start_video_sinks(self) -> None:
        if self.started:
            return
        self.started = True
        lavf_fmt = "hevc" if self.codec == "hevc" else "h264"

        if self.enable_monitor:
            mpv_cmd = [
                "mpv",
                "--no-terminal",
                f"--hwdec={self.hwdec}",
                "--profile=low-latency",
                "--untimed",
                "--no-cache",
                "--cache-pause=no",
                f"--demuxer-lavf-format={lavf_fmt}",
                "--title=PureView 9 Studio Monitor (RTX NVDEC)",
                "-",
            ]
            self.log_cb(f"[+] Live monitor: mpv ({self.hwdec}, {lavf_fmt})")
            self.monitor_proc = self._spawn(mpv_cmd)

        if self.v4l2_device:
            ff_v4l2 = ["ffmpeg", "-hide_banner", "-loglevel", "error"]
            if self.hwdec in ("nvdec", "cuda"):
                ff_v4l2 += ["-hwaccel", "cuda"]
            ff_v4l2 += [
                "-fflags", "nobuffer",
                "-flags", "low_delay",
                "-f", lavf_fmt,
                "-i", "pipe:0",
                "-vf", "format=yuv420p",
                "-f", "v4l2",
                self.v4l2_device,
            ]
            self.log_cb(f"[+] Virtual webcam -> {self.v4l2_device}")
            self.v4l2_proc = self._spawn(ff_v4l2)

        if self.record_dir:
            stamp = dt.datetime.now().strftime("%Y%m%d_%H%M%S")
            mkv_path = self.record_dir / f"PV9_{stamp}.mkv"
            gcsv_path = self.record_dir / f"PV9_{stamp}.gcsv"
            self.last_mkv_path = mkv_path
            ff_rec = [
                "ffmpeg",
                "-hide_banner",
                "-loglevel", "error",
                "-use_wallclock_as_timestamps", "1",
                "-fflags", "+genpts",
                "-f", lavf_fmt,
                "-i", "pipe:0",
                "-c:v", "copy",
                str(mkv_path),
            ]
            self.log_cb(f"[+] Recording MKV  -> {mkv_path}")
            self.log_cb(f"[+] Recording IMU  -> {gcsv_path}")
            self.record_proc = self._spawn(ff_rec)
            self.gyro_file = open(gcsv_path, "w", encoding="utf-8")
            self.gyro_file.write(
                "GYROFLOW IMU LOG\n"
                "version,1.3\n"
                "id,Nokia_9_PureView_AOP_sprout\n"
                "orientation,XYZ\n"
                "tscale,0.000000001\n"
                "gscale,1.0\n"
                "ascale,1.0\n"
                "t,gx,gy,gz,ax,ay,az\n"
            )
            self.gyro_file.flush()

    def write_video_bytes(self, data: bytes, is_config: bool = False) -> None:
        if is_config:
            self.csd_cache = data
        self._start_video_sinks()
        for proc in (self.monitor_proc, self.v4l2_proc, self.record_proc):
            if proc and proc.stdin and proc.poll() is None:
                try:
                    proc.stdin.write(data)
                    proc.stdin.flush()
                except BrokenPipeError:
                    pass

    def write_gyro_csv(self, csv_bytes: bytes) -> None:
        if self.gyro_file:
            self.gyro_file.write(csv_bytes.decode("utf-8", errors="replace"))
            self.gyro_file.flush()

    def save_raw_dng(self, dng_bytes: bytes, timestamp_ns: int) -> Path:
        out_dir = self.raw_out_dir or Path("./PureViewRaw")
        out_dir.mkdir(parents=True, exist_ok=True)
        stamp = dt.datetime.now().strftime("%Y%m%d_%H%M%S_%f")[:-3]
        final_path = out_dir / f"PV9_{stamp}_{timestamp_ns}.dng"
        tmp_path = out_dir / f".{final_path.name}.tmp"
        tmp_path.write_bytes(dng_bytes)
        os.replace(tmp_path, final_path)
        mb = len(dng_bytes) / (1024.0 * 1024.0)
        self.log_cb(f"[+] RAW16 DNG ({mb:.2f} MB) -> {final_path.name}")
        return final_path

    def save_light_lri(self, lri_bytes: bytes, timestamp_ns: int) -> Path:
        out_dir = self.raw_out_dir or Path("./PureViewRaw")
        out_dir.mkdir(parents=True, exist_ok=True)
        stamp = dt.datetime.now().strftime("%Y%m%d_%H%M%S_%f")[:-3]
        final_path = out_dir / f"PV9_5CAM_{stamp}_{timestamp_ns}.lri"
        tmp_path = out_dir / f".{final_path.name}.tmp"
        tmp_path.write_bytes(lri_bytes)
        os.replace(tmp_path, final_path)
        mb = len(lri_bytes) / (1024.0 * 1024.0)
        self.log_cb(f"[+] 5-CAM LIGHT .LRI ({mb:.2f} MB) -> {final_path}")
        return final_path

    def close(self) -> None:
        for proc in (self.monitor_proc, self.v4l2_proc, self.record_proc):
            if proc:
                try:
                    if proc.stdin:
                        proc.stdin.close()
                    proc.wait(timeout=3)
                except Exception:
                    proc.kill()
        if self.gyro_file:
            try:
                self.gyro_file.close()
            except Exception:
                pass


def main() -> int:
    parser = argparse.ArgumentParser(
        description="PureView 9 Tethered Studio Receiver (USB-C & 5GHz Wi-Fi Profiles -> NVIDIA NVDEC / v4l2loopback / MKV+Gyroflow / RAW DNG)"
    )
    RECORDING_PRESETS = {
        "cinema-4k-gyro": {"profile": "usb-studio", "blackout": True, "raw_offload": True, "eis": False},
        "webcam-1080p60-eis": {"profile": "usb-1080p60", "blackout": True, "raw_offload": False, "eis": True},
        "handheld-wifi-eis": {"profile": "wifi-5g", "blackout": False, "raw_offload": False, "eis": True},
        "scanner-5cam-3d": {"profile": "usb-studio", "blackout": False, "raw_offload": True, "eis": False},
        "monochrome-raw-studio": {"profile": "usb-studio", "blackout": False, "raw_offload": True, "eis": False},
        "lowlight-longrange": {"profile": "wifi-safe", "blackout": False, "raw_offload": False, "eis": False},
        "security-night-close": {
            "profile": "usb-studio",
            "blackout": True,
            "raw_offload": True,
            "eis": False,
            "width": 1920,
            "height": 1080,
            "fps": 24,
            "bitrate": 18,
        },
    }

    parser.add_argument(
        "--preset",
        choices=tuple(RECORDING_PRESETS.keys()),
        default=None,
        help="Unified multi-axis recording profile (sets transport, EIS, RAW offload, OLED blackout & phone camera mode atomically)",
    )
    parser.add_argument(
        "--eis",
        action="store_true",
        help="Enable on-phone Camera2 electronic video stabilization (keep off for Gyroflow .gcsv)",
    )
    parser.add_argument(
        "--profile",
        choices=tuple(TRANSPORT_PROFILES.keys()),
        default="usb-studio",
        help="Transport profile (default: usb-studio = 4K30 100Mbps USB-C; wifi-5g = 1080p30 28Mbps adaptive Wi-Fi)",
    )
    parser.add_argument("--usb", action="store_true", help="Force USB-C adb forward (enabled automatically for usb-* profiles)")
    parser.add_argument("--host", default=None, help="Phone IP for wifi-* profiles (default: 127.0.0.1 for usb-* profiles)")
    parser.add_argument("--port", type=int, default=9095, help="PV9S binary stream port (default: 9095)")
    parser.add_argument("--control-port", type=int, default=8080, help="HTTP control port (default: 8080)")

    parser.add_argument("--codec", choices=("hevc", "h264"), default=None, help="Override profile codec")
    parser.add_argument("--width", type=int, default=None, help="Override profile width")
    parser.add_argument("--height", type=int, default=None, help="Override profile height")
    parser.add_argument("--fps", type=int, default=None, help="Override profile FPS")
    parser.add_argument("--bitrate", type=int, default=None, help="Override profile bitrate in Mbps")

    parser.add_argument("--no-auto-start", action="store_true", help="Do not call POST /api/tether automatically")
    parser.add_argument("--blackout", action="store_true", help="Engage pure-black OLED blackout on phone to minimize heat")
    parser.add_argument("--raw-offload", action="store_true", help="Stream RAW16 DNG captures directly to laptop (0B phone storage)")
    parser.add_argument("--reconnect", action="store_true", help="Automatically reconnect if Wi-Fi blips or USB cable is bumped")

    parser.add_argument("--hwdec", default="nvdec", help="mpv/ffmpeg hardware decode backend (default: nvdec for NVIDIA RTX)")
    parser.add_argument("--no-monitor", action="store_true", help="Disable live mpv monitor window")
    parser.add_argument("--v4l2", default=None, help="Optional v4l2loopback device (e.g. /dev/video10) for OBS/webcam")
    parser.add_argument("--record", type=Path, default=None, help="Directory to record zero-reencode .mkv + Gyroflow .gcsv")
    parser.add_argument("--raw-out", type=Path, default=None, help="Directory to save incoming RAW16 .dng frames")
    parser.add_argument(
        "--remote-port",
        type=int,
        default=0,
        help="Optional LAN HTTP proxy port (e.g. 8088) so Apple Watch / iPhone can reach /remote & /watch even when phone Wi-Fi is off",
    )

    args = parser.parse_args()
    if args.preset:
        rp = RECORDING_PRESETS[args.preset]
        args.profile = rp["profile"]
        args.blackout = args.blackout or rp["blackout"]
        args.raw_offload = args.raw_offload or rp["raw_offload"]
        args.eis = args.eis or rp["eis"]
        if args.width is None and "width" in rp:
            args.width = rp["width"]
        if args.height is None and "height" in rp:
            args.height = rp["height"]
        if args.fps is None and "fps" in rp:
            args.fps = rp["fps"]
        if args.bitrate is None and "bitrate" in rp:
            args.bitrate = rp["bitrate"]
    prof = TRANSPORT_PROFILES[args.profile]

    use_usb = args.usb or (prof["usb"] and args.host is None)
    host = args.host or ("127.0.0.1" if use_usb else None)
    if not host:
        print(
            f"[ERROR] Profile '{args.profile}' requires --host <phone-wifi-ip> (shown in the phone's Wi-Fi badge).",
            file=sys.stderr,
        )
        return 2

    codec = args.codec or prof["codec"]
    width = args.width or prof["width"]
    height = args.height or prof["height"]
    fps = args.fps or prof["fps"]
    bitrate = args.bitrate or prof["bitrate"]
    adaptive = prof["adaptive"]
    rcvbuf = prof["rcvbuf"]

    print(
        f"[*] Preset: {args.preset or 'custom'} | Profile: {args.profile} | EIS: {'ON' if args.eis else 'OFF (Gyroflow)'} "
        f"| Transport: {'USB-C (adb forward)' if use_usb else f'Wi-Fi ({host})'} "
        f"| {codec.upper()} {width}x{height}@{fps} {bitrate} Mbps (adaptive={adaptive})"
    )

    stream_port = args.port
    control_port = args.control_port
    if use_usb:
        stream_port, control_port = setup_adb_forwards(args.port, args.control_port)

    remote_proxy: Optional[ThreadingHTTPServer] = None
    if args.remote_port > 0:
        remote_proxy = start_remote_proxy(args.remote_port, host, control_port)

    auto_started = False
    if not args.no_auto_start:
        if args.preset:
            try:
                req = urllib.request.Request(
                    f"http://{host}:{control_port}/api/preset",
                    data=json.dumps({"preset": args.preset}).encode("utf-8"),
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=5):
                    pass
            except Exception:
                pass
        elif args.eis:
            try:
                req = urllib.request.Request(
                    f"http://{host}:{control_port}/api/settings",
                    data=json.dumps({"videoStabilization": True}).encode("utf-8"),
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=5):
                    pass
            except Exception:
                pass
        ctrl = {
            "profile": args.profile,
            "videoStreaming": True,
            "codec": codec,
            "width": width,
            "height": height,
            "fps": fps,
            "bitrateMbps": bitrate,
            "adaptiveBitrate": adaptive,
            "rawOffloadOnly": args.raw_offload,
            "oledBlackout": args.blackout,
        }
        resp = post_tether_control(host, control_port, ctrl)
        if resp is not None:
            auto_started = True
            print(f"[+] Phone sensor-head configured: {json.dumps(resp)}")

    stop_requested = False

    def handle_sig(_sig, _frame):
        nonlocal stop_requested
        stop_requested = True

    signal.signal(signal.SIGINT, handle_sig)
    signal.signal(signal.SIGTERM, handle_sig)

    sinks = SinkManager(
        codec=codec,
        hwdec=args.hwdec,
        enable_monitor=not args.no_monitor,
        v4l2_device=args.v4l2,
        record_dir=args.record,
        raw_out_dir=args.raw_out,
        width=width,
        height=height,
        fps=fps,
    )

    video_frames = 0
    total_bytes = 0
    last_seq: Optional[int] = None
    seq_gaps = 0
    t0 = time.monotonic()

    try:
        while not stop_requested:
            try:
                print(f"[*] Connecting to PV9S stream at {host}:{stream_port}...")
                sock = socket.create_connection((host, stream_port), timeout=10.0)
                sock.settimeout(2.0)
                sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, rcvbuf)
                print("[+] Connected! Receiving PV9S frames (Ctrl+C to stop)...")

                try:
                    while not stop_requested:
                        try:
                            pkt = read_pv9s_packet(sock)
                        except Pv9sIdleTimeout:
                            continue
                        if pkt is None:
                            print("[*] Stream closed by phone.")
                            break

                        seq = pkt["sequence"]
                        if last_seq is not None and seq > last_seq + 1:
                            seq_gaps += seq - last_seq - 1
                        last_seq = seq

                        ptype = pkt["type"]
                        payload = pkt["payload"]
                        total_bytes += PV9S_HEADER_SIZE + len(payload)

                        if ptype == TYPE_META_JSON:
                            meta = json.loads(payload.decode("utf-8", errors="replace"))
                            if "codec" in meta:
                                sinks.codec = meta["codec"]
                            print(f"[i] Stream meta: {meta}")
                        elif ptype == TYPE_VIDEO_CONFIG:
                            sinks.codec = "hevc" if (pkt["flags"] & FLAG_HEVC) else "h264"
                            sinks.write_video_bytes(payload, is_config=True)
                        elif ptype == TYPE_VIDEO_FRAME:
                            sinks.write_video_bytes(payload, is_config=False)
                            video_frames += 1
                            if video_frames % 150 == 0:
                                elapsed = max(0.001, time.monotonic() - t0)
                                mbps = (total_bytes * 8.0) / (elapsed * 1_000_000.0)
                                fps_est = video_frames / elapsed
                                print(
                                    f"[~] {video_frames} frames | {fps_est:.1f} fps | {mbps:.1f} Mbps | seq_gaps={seq_gaps}"
                                )
                        elif ptype == TYPE_GYRO_BATCH:
                            sinks.write_gyro_csv(payload)
                        elif ptype == TYPE_RAW_DNG:
                            sinks.save_raw_dng(payload, pkt["timestamp_ns"])
                        elif ptype == TYPE_LIGHT_LRI:
                            sinks.save_light_lri(payload, pkt["timestamp_ns"])
                finally:
                    sock.close()
            except OSError as exc:
                print(f"[!] Connection interrupted: {exc}", file=sys.stderr)

            if not args.reconnect or stop_requested:
                break
            print("[*] Reconnecting in 1.5s...")
            time.sleep(1.5)
            if use_usb:
                try:
                    stream_port, control_port = setup_adb_forwards(args.port, args.control_port)
                except Exception:
                    pass
    finally:
        sinks.close()
        if remote_proxy:
            remote_proxy.shutdown()
            remote_proxy.server_close()
        if auto_started:
            print("[*] Waking phone OLED and stopping remote encoder...")
            post_tether_control(
                host,
                control_port,
                {"videoStreaming": False, "oledBlackout": False},
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
