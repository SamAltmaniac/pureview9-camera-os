#!/usr/bin/env python3
"""
Desktop / NAS Wi-Fi Auto-Upload Receiver for PureView9 Camera Appliance.

Run this on your laptop, desktop, or home server:
    python3 pc_dng_receiver.py ./PureViewCaptures --port 9090

Then in the PureView9 Camera Appliance Wi-Fi panel on the phone, set Auto-Upload URL to:
    http://<your-computer-lan-ip>:9090/upload

Supports both:
  - WebDAV-style `PUT /upload/<filename>` (used by PureView9 AutoUploadManager)
  - Raw binary `POST /upload` with `X-Filename: <filename>` header
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import os
import re
import socket
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote


SAFE_NAME_RE = re.compile(r"[^A-Za-z0-9._\-]")


def sanitize_filename(raw: str) -> str:
    base = os.path.basename(unquote(raw).strip())
    cleaned = SAFE_NAME_RE.sub("_", base)
    return cleaned or f"capture_{dt.datetime.now().strftime('%Y%m%d_%H%M%S')}.bin"


def make_handler(dest_root: Path, auth_token: str | None):
    class UploadHandler(BaseHTTPRequestHandler):
        server_version = "PureViewDNGReceiver/1.0"

        def _check_auth(self) -> bool:
            if not auth_token:
                return True
            hdr = self.headers.get("Authorization", "")
            token_hdr = self.headers.get("X-Appliance-Token", "")
            if hdr == f"Bearer {auth_token}" or token_hdr == auth_token:
                return True
            self.send_response(401)
            self.end_headers()
            self.wfile.write(b'{"error":"unauthorized"}\n')
            return False

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"status":"ok","service":"PureView9 DNG Receiver"}\n')

        def do_PUT(self):
            self._receive_file()

        def do_POST(self):
            self._receive_file()

        def _receive_file(self):
            if not self._check_auth():
                return

            length = int(self.headers.get("Content-Length", "0"))
            if length <= 0:
                self.send_response(400)
                self.end_headers()
                self.wfile.write(b'{"error":"empty_body"}\n')
                return

            path_tail = self.path.rstrip("/").split("/")[-1]
            header_name = self.headers.get("X-Filename", "")
            raw_name = header_name if header_name else (path_tail if path_tail and path_tail != "upload" else "")
            filename = sanitize_filename(raw_name)

            day_dir = dest_root / dt.date.today().isoformat()
            day_dir.mkdir(parents=True, exist_ok=True)
            out_path = day_dir / filename

            # Avoid overwriting existing DNG/JPEG if same name arrives twice
            if out_path.exists():
                stem, suffix = out_path.stem, out_path.suffix
                idx = 1
                while (day_dir / f"{stem}_{idx}{suffix}").exists():
                    idx += 1
                out_path = day_dir / f"{stem}_{idx}{suffix}"

            hasher = hashlib.sha256()
            remaining = length
            tmp_path = out_path.with_suffix(out_path.suffix + ".part")

            with tmp_path.open("wb") as f:
                while remaining > 0:
                    chunk = self.rfile.read(min(65536, remaining))
                    if not chunk:
                        break
                    f.write(chunk)
                    hasher.update(chunk)
                    remaining -= len(chunk)

            tmp_path.rename(out_path)
            digest = hasher.hexdigest()
            mb = length / (1024 * 1024)
            print(f"[+] Saved {out_path} ({mb:.2f} MB | sha256={digest[:12]}...)")

            self.send_response(201)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            resp = f'{{"saved":"{out_path.name}","bytes":{length},"sha256":"{digest}"}}\n'
            self.wfile.write(resp.encode("utf-8"))

    return UploadHandler


def detect_lan_ip() -> str:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.connect(("8.8.8.8", 80))
            return s.getsockname()[0]
    except OSError:
        return "127.0.0.1"


def main() -> int:
    parser = argparse.ArgumentParser(description="Receive RAW DNGs and JPEGs over Wi-Fi from PureView9 Camera Appliance")
    parser.add_argument("output_dir", type=Path, help="Folder to store incoming DNG/JPEG captures")
    parser.add_argument("--host", default="0.0.0.0", help="Bind address (default: 0.0.0.0)")
    parser.add_argument("--port", type=int, default=9090, help="Listen port (default: 9090)")
    parser.add_argument("--token", default=None, help="Optional bearer token required from phone")
    args = parser.parse_args()

    args.output_dir.mkdir(parents=True, exist_ok=True)
    lan_ip = detect_lan_ip()
    server = ThreadingHTTPServer((args.host, args.port), make_handler(args.output_dir, args.token))

    print("======================================================================")
    print(f" PureView9 Wi-Fi DNG/JPEG Receiver listening on {args.host}:{args.port}")
    print(f" Destination: {args.output_dir.resolve()}")
    print(f" Phone Auto-Upload URL: http://{lan_ip}:{args.port}/upload")
    print("======================================================================")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n[*] Shutting down receiver.")
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
