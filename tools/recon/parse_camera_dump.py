#!/usr/bin/env python3
"""
Parser & Interoperability Profile Generator for Nokia 9 PureView (AOP_sprout)
Reads `dumpsys media.camera -v 2` and package/logcat dumps collected by `probe_light_hal.sh`,
extracts all logical/physical Camera IDs, RAW/DNG stream sizes, and custom Camera2 Vendor Tags
(such as `co.light.*`, `com.hmdglobal.*`, `com.fihtdc.*`, `org.codeaurora.qcamera3.*`),
and emits:
  1. `vendor_tags_report.md` — human-readable reverse-engineering breakdown
  2. `light_vendor_profile.json` — runtime vendor-tag profile consumable by PureView9 Camera Appliance
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass, asdict, field
from pathlib import Path
from typing import Dict, List, Optional


VENDOR_TAG_LINE_RE = re.compile(
    r"^\s*(?:0x(?P<hex_id>[0-9a-fA-F]+)|(?P<dec_id>\d+))\s*[:\-]?\s*"
    r"(?P<full_name>[a-zA-Z0-9_]+(?:\.[a-zA-Z0-9_\-]+){2,})"
    r"(?:\s*\(?(?P<data_type>byte|int32|int64|float|double|rational|string)\)?.*)?$",
    re.IGNORECASE,
)

ALT_SECTION_TAG_RE = re.compile(
    r"^\s*Tag\s+(?P<tag_name>[a-zA-Z0-9_\-\.]+)\s*\(0x(?P<hex_id>[0-9a-fA-F]+)\)\s*:\s*(?P<data_type>[a-zA-Z0-9_]+)",
    re.IGNORECASE,
)

METADATA_ENTRY_RE = re.compile(
    r"^\s*(?P<full_name>(?:co\.light|com\.light|light|com\.hmd|com\.fihtdc|org\.codeaurora|com\.qti)\.[a-zA-Z0-9_\.\-]+)"
    r"\s*\((?P<hex_id>[0-9a-fA-F]+)\):\s*(?P<data_type>[a-zA-Z0-9_]+)\[(?P<count>\d+)\]",
    re.IGNORECASE,
)

CAMERA_DEVICE_HEADER_RE = re.compile(
    r"==\s*Camera\s+(?:device\s+)?(?P<cam_id>\d+|[\w\-]+)\s+(?:static\s+info|info).*==",
    re.IGNORECASE,
)

CAMERA_HAL_ID_RE = re.compile(
    r"Camera\s+ID:\s*(?P<cam_id>\d+)\b", re.IGNORECASE
)

RAW_STREAM_RE = re.compile(
    r"(?:RAW_SENSOR|RAW10|RAW16|0x20)\s*[:,]?\s*(?P<width>\d{3,5})\s*x\s*(?P<height>\d{3,5})",
    re.IGNORECASE,
)

PHYSICAL_IDS_RE = re.compile(
    r"android\.logicalMultiCamera\.physicalIds.*?\n\s*\[(?P<ids>[^\]]+)\]",
    re.IGNORECASE | re.MULTILINE,
)

INTERESTING_PREFIXES = (
    "co.light",
    "com.light",
    "light.",
    "com.hmd",
    "com.nokia",
    "com.fihtdc",
    "org.codeaurora.qcamera3",
    "com.qti",
)


@dataclass
class VendorTagInfo:
    tag_id_hex: str
    full_name: str
    section: str
    data_type: str = "int32"
    count: int = 1
    is_light_specific: bool = False
    inferred_role: str = "unknown"


@dataclass
class CameraEndpointInfo:
    camera_id: str
    facing: str = "unknown"
    hardware_level: str = "unknown"
    capabilities: List[str] = field(default_factory=list)
    physical_sub_cameras: List[str] = field(default_factory=list)
    raw_resolutions: List[str] = field(default_factory=list)


def infer_tag_role(name: str) -> str:
    lower = name.lower()
    if any(k in lower for k in ("mono", "bw", "grayscale")):
        return "monochrome_fusion_mode"
    if any(k in lower for k in ("depth", "bokeh", "dof", "tof")):
        return "depth_map_or_bokeh"
    if any(k in lower for k in ("raw", "dng", "lri", "bayer")):
        return "raw_dng_pipeline"
    if any(k in lower for k in ("hdr", "fusion", "multi", "stack", "bracket", "asic", "lux")):
        return "multi_sensor_hdr_fusion"
    if any(k in lower for k in ("iso", "gain", "exp", "shutter")):
        return "exposure_or_gain_control"
    return "vendor_extension"


def parse_dumpsys_camera(text: str) -> tuple[List[CameraEndpointInfo], List[VendorTagInfo]]:
    tags_by_name: Dict[str, VendorTagInfo] = {}
    current_section_prefix = ""

    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue

        # Detect vendor section headers like `Section co.light.camera:`
        sec_match = re.match(r"^Section\s+['\"]?([a-zA-Z0-9_\.\-]+)['\"]?\s*:?$", line, re.IGNORECASE)
        if sec_match:
            current_section_prefix = sec_match.group(1).rstrip(".")
            continue

        m_entry = METADATA_ENTRY_RE.match(raw_line)
        if m_entry:
            full_name = m_entry.group("full_name")
            hex_id = "0x" + m_entry.group("hex_id").lower()
            dtype = m_entry.group("data_type").lower()
            count = int(m_entry.group("count"))
            section = ".".join(full_name.split(".")[:-1])
            is_light = any(k in full_name.lower() for k in ("light", "hmd", "fih", "nokia", "pureview"))
            tags_by_name[full_name] = VendorTagInfo(
                tag_id_hex=hex_id,
                full_name=full_name,
                section=section,
                data_type=dtype,
                count=count,
                is_light_specific=is_light,
                inferred_role=infer_tag_role(full_name),
            )
            continue

        m_alt = ALT_SECTION_TAG_RE.match(raw_line)
        if m_alt:
            short_name = m_alt.group("tag_name")
            full_name = f"{current_section_prefix}.{short_name}" if current_section_prefix and "." not in short_name else short_name
            hex_id = "0x" + m_alt.group("hex_id").lower()
            dtype = m_alt.group("data_type").lower()
            section = ".".join(full_name.split(".")[:-1])
            is_light = any(k in full_name.lower() for k in ("light", "hmd", "fih", "nokia", "pureview"))
            tags_by_name[full_name] = VendorTagInfo(
                tag_id_hex=hex_id,
                full_name=full_name,
                section=section,
                data_type=dtype,
                is_light_specific=is_light,
                inferred_role=infer_tag_role(full_name),
            )
            continue

        m_line = VENDOR_TAG_LINE_RE.match(raw_line)
        if m_line:
            full_name = m_line.group("full_name")
            if full_name.lower().startswith(INTERESTING_PREFIXES):
                hex_part = m_line.group("hex_id")
                dec_part = m_line.group("dec_id")
                hex_id = f"0x{hex_part.lower()}" if hex_part else hex(int(dec_part))
                dtype = (m_line.group("data_type") or "int32").lower()
                section = ".".join(full_name.split(".")[:-1])
                is_light = any(k in full_name.lower() for k in ("light", "hmd", "fih", "nokia", "pureview"))
                tags_by_name.setdefault(
                    full_name,
                    VendorTagInfo(
                        tag_id_hex=hex_id,
                        full_name=full_name,
                        section=section,
                        data_type=dtype,
                        is_light_specific=is_light,
                        inferred_role=infer_tag_role(full_name),
                    ),
                )

    # Parse per-camera blocks
    cameras: Dict[str, CameraEndpointInfo] = {}
    blocks = re.split(r"(?=== Camera)", text)
    for block in blocks:
        hdr = CAMERA_DEVICE_HEADER_RE.search(block) or CAMERA_HAL_ID_RE.search(block)
        if not hdr:
            continue
        cam_id = hdr.group("cam_id")
        cam = cameras.setdefault(cam_id, CameraEndpointInfo(camera_id=cam_id))

        if re.search(r"android\.lens\.facing.*?\bBACK\b", block, re.IGNORECASE | re.DOTALL):
            cam.facing = "BACK"
        elif re.search(r"android\.lens\.facing.*?\bFRONT\b", block, re.IGNORECASE | re.DOTALL):
            cam.facing = "FRONT"

        for lvl in ("LEVEL_3", "FULL", "LIMITED", "LEGACY"):
            if re.search(rf"android\.info\.supportedHardwareLevel.*?\b{lvl}\b", block, re.IGNORECASE | re.DOTALL):
                cam.hardware_level = lvl
                break

        for cap in ("RAW", "MANUAL_SENSOR", "MANUAL_POST_PROCESSING", "LOGICAL_MULTI_CAMERA", "DEPTH_OUTPUT", "MONOCHROME"):
            if cap in block and cap not in cam.capabilities:
                cam.capabilities.append(cap)

        phys = PHYSICAL_IDS_RE.search(block)
        if phys:
            ids = [p.strip() for p in re.split(r"[\s,]+", phys.group("ids")) if p.strip()]
            for pid in ids:
                if pid not in cam.physical_sub_cameras:
                    cam.physical_sub_cameras.append(pid)

        for rm in RAW_STREAM_RE.finditer(block):
            res = f"{rm.group('width')}x{rm.group('height')}"
            if res not in cam.raw_resolutions:
                cam.raw_resolutions.append(res)

    sorted_cameras = sorted(cameras.values(), key=lambda c: (len(c.camera_id), c.camera_id))
    sorted_tags = sorted(tags_by_name.values(), key=lambda t: (not t.is_light_specific, t.full_name))
    return sorted_cameras, sorted_tags


def build_runtime_profile(
    cameras: List[CameraEndpointInfo],
    tags: List[VendorTagInfo],
    packages_related: List[str],
) -> dict:
    """Builds `light_vendor_profile.json` consumed by PureView9 Camera Appliance."""
    presets = []
    light_tags = [t for t in tags if t.is_light_specific]
    all_candidate_tags = light_tags if light_tags else tags

    # Automatically group candidate presets by inferred role so the user can test them in-app
    by_role: Dict[str, List[VendorTagInfo]] = {}
    for t in all_candidate_tags:
        by_role.setdefault(t.inferred_role, []).append(t)

    if "multi_sensor_hdr_fusion" in by_role:
        presets.append({
            "id": "light_5cam_fusion",
            "label": "5-Camera Light HDR Fusion",
            "description": "Applies discovered multi-sensor Light/HAL fusion request keys",
            "capture_request_keys": [
                {"name": t.full_name, "type": t.data_type, "test_value": 1}
                for t in by_role["multi_sensor_hdr_fusion"][:8]
            ],
        })

    if "monochrome_fusion_mode" in by_role:
        presets.append({
            "id": "light_3cam_mono",
            "label": "3-Sensor Native Monochrome",
            "description": "Applies discovered monochrome Light/HAL sensor fusion keys",
            "capture_request_keys": [
                {"name": t.full_name, "type": t.data_type, "test_value": 1}
                for t in by_role["monochrome_fusion_mode"][:8]
            ],
        })

    if "depth_map_or_bokeh" in by_role:
        presets.append({
            "id": "light_depth_1200",
            "label": "Depth Map / Bokeh (ToF + Multi-Lens)",
            "description": "Applies discovered depth / bokeh HAL request keys",
            "capture_request_keys": [
                {"name": t.full_name, "type": t.data_type, "test_value": 1}
                for t in by_role["depth_map_or_bokeh"][:8]
            ],
        })

    return {
        "schema_version": 1,
        "device": "AOP_sprout",
        "codename": "beholder",
        "stock_camera_packages_detected": packages_related,
        "cameras": [asdict(c) for c in cameras],
        "vendor_tags": [asdict(t) for t in tags],
        "experimental_presets": presets,
    }


def render_markdown_report(profile: dict) -> str:
    lines = [
        "# Nokia 9 PureView (`AOP_sprout`) Camera HAL & Light ASIC Recon Report",
        "",
        "## 1. Camera Endpoints Exposed by `cameraserver`",
        "",
    ]
    cameras = profile.get("cameras", [])
    if not cameras:
        lines.append("_No Camera2 endpoints parsed from dump. Ensure the phone was unlocked when running `dumpsys media.camera`._")
    else:
        lines.append("| Camera ID | Facing | Hardware Level | Capabilities | Physical Sub-IDs | RAW Stream Sizes |")
        lines.append("| --- | --- | --- | --- | --- | --- |")
        for c in cameras:
            caps = ", ".join(c["capabilities"]) or "-"
            phys = ", ".join(c["physical_sub_cameras"]) or "-"
            raws = ", ".join(c["raw_resolutions"]) or "-"
            lines.append(
                f"| `{c['camera_id']}` | {c['facing']} | `{c['hardware_level']}` | {caps} | {phys} | {raws} |"
            )

    lines.extend([
        "",
        "## 2. Discovered Camera2 Vendor Tags",
        "",
    ])
    tags = profile.get("vendor_tags", [])
    if not tags:
        lines.append("_No vendor tags matched in `dumpsys_media_camera.txt`._")
    else:
        lines.append("| Tag ID | Full Vendor Key Name | Type | Light/HMD Specific | Inferred Role |")
        lines.append("| --- | --- | --- | --- | --- |")
        for t in tags:
            badge = "Yes" if t["is_light_specific"] else "Qualcomm/Vendor"
            lines.append(
                f"| `{t['tag_id_hex']}` | `{t['full_name']}` | `{t['data_type']}` | {badge} | `{t['inferred_role']}` |"
            )

    lines.extend([
        "",
        "## 3. Related System Packages",
        "",
    ])
    pkgs = profile.get("stock_camera_packages_detected", [])
    if pkgs:
        for p in pkgs:
            lines.append(f"- `{p}`")
    else:
        lines.append("- _No package list found in recon folder._")

    lines.extend([
        "",
        "## 4. Next Steps for Interoperability Testing",
        "",
        "1. Push `light_vendor_profile.json` to `/sdcard/PureViewAppliance/light_vendor_profile.json`.",
        "2. Open **PureView9 Camera Appliance -> ASIC Probe** to test toggling discovered `CaptureRequest` vendor tags directly.",
        "3. If `cameraserver` rejects a tag with `SecurityException` or ignores it for non-privileged UIDs, either:",
        "   - Use **Hybrid Light Mode** (locked bootloader) where our app triggers the stock 5-camera engine and auto-ingests/offloads finished DNGs in the background, or",
        "   - Move to **Stage 2 (`rom/stage2-aosp-privapp/`)** after unlocking via `HCTSW Care UU4` to install our APK into `/system/priv-app/PureViewAppliance`.",
        "",
    ])
    return "\n".join(lines)


def analyze_directory(recon_dir: Path) -> tuple[Path, Path]:
    dumpsys_path = recon_dir / "dumpsys_media_camera.txt"
    text = dumpsys_path.read_text(encoding="utf-8", errors="replace") if dumpsys_path.exists() else ""

    pkg_path = recon_dir / "packages_camera_related.txt"
    pkgs: List[str] = []
    if pkg_path.exists():
        for line in pkg_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if "=" in line:
                pkgs.append(line.split("=")[-1])
            elif line:
                pkgs.append(line)

    cameras, tags = parse_dumpsys_camera(text)
    profile = build_runtime_profile(cameras, tags, pkgs)

    json_out = recon_dir / "light_vendor_profile.json"
    md_out = recon_dir / "vendor_tags_report.md"

    json_out.write_text(json.dumps(profile, indent=2) + "\n", encoding="utf-8")
    md_out.write_text(render_markdown_report(profile), encoding="utf-8")
    return json_out, md_out


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Analyze Nokia 9 PureView dumpsys media.camera output")
    parser.add_argument("recon_dir", type=Path, help="Directory generated by probe_light_hal.sh")
    args = parser.parse_args(argv)

    if not args.recon_dir.exists():
        print(f"[ERROR] Directory does not exist: {args.recon_dir}", file=sys.stderr)
        return 1

    json_out, md_out = analyze_directory(args.recon_dir)
    print(f"[+] Wrote JSON profile: {json_out}")
    print(f"[+] Wrote Markdown report: {md_out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
