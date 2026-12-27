use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const LELR_MAGIC: &[u8; 4] = b"LELR";
pub const LELR_HEADER_SIZE: usize = 32;

pub fn camera_id_name(num: u64) -> String {
    match num {
        0 => "A1".into(),
        1 => "A2".into(),
        2 => "A3".into(),
        3 => "A4".into(),
        4 => "A5".into(),
        5 => "B1".into(),
        6 => "B2".into(),
        7 => "B3".into(),
        8 => "B4".into(),
        9 => "B5".into(),
        10 => "C1".into(),
        11 => "C2".into(),
        12 => "C3".into(),
        13 => "C4".into(),
        14 => "C5".into(),
        15 => "C6".into(),
        n => format!("CAM{n}"),
    }
}

pub fn sensor_type_name(num: u64) -> String {
    match num {
        0 => "SENSOR_UNKNOWN".into(),
        1 => "SENSOR_AR835".into(),
        2 => "SENSOR_AR1335".into(),
        3 => "SENSOR_AR1335_MONO".into(),
        4 => "SENSOR_IMX386".into(),
        5 => "SENSOR_IMX386_MONO".into(),
        n => format!("SENSOR_{n}"),
    }
}

pub fn format_type_name(num: u64) -> String {
    match num {
        0 => "RAW_BAYER_JPEG".into(),
        7 => "RAW_PACKED_10BPP".into(),
        8 => "RAW_PACKED_12BPP".into(),
        9 => "RAW_PACKED_14BPP".into(),
        n => format!("UNKNOWN({n})"),
    }
}

pub fn illuminant_name(num: u64) -> String {
    match num {
        0 => "A".into(),
        1 => "D50".into(),
        2 => "D65".into(),
        3 => "D75".into(),
        4 => "F2".into(),
        5 => "F7".into(),
        6 => "F11".into(),
        7 => "TL84".into(),
        99 => "UNKNOWN".into(),
        n => format!("ILL_{n}"),
    }
}

pub fn msg_type_name(msg_type: u8) -> String {
    match msg_type {
        0 => "LightHeader".into(),
        1 => "ViewPreferences".into(),
        2 => "GPSData".into(),
        n => format!("Unknown({n})"),
    }
}

// ── Zero-dependency Protobuf Wire Decoder ────────────────────────────────────

#[allow(dead_code)]
#[derive(Debug, Clone)]
enum WireVal<'a> {
    Varint(u64),
    Fixed64(&'a [u8]),
    Bytes(&'a [u8]),
    Fixed32(&'a [u8]),
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut shift = 0u32;
    let mut val = 0u64;
    while *pos < buf.len() {
        let b = buf[*pos];
        *pos += 1;
        if shift < 64 {
            val |= ((b & 0x7F) as u64) << shift;
        }
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift > 70 {
            bail!("Malformed protobuf varint");
        }
    }
    bail!("Truncated protobuf varint")
}

fn zigzag32(v: u64) -> i32 {
    let v32 = v as u32;
    ((v32 >> 1) as i32) ^ (-((v32 & 1) as i32))
}

fn to_i32(v: u64) -> i32 {
    (v & 0xFFFF_FFFF) as u32 as i32
}

fn parse_fields<'a>(buf: &'a [u8]) -> BTreeMap<u32, Vec<WireVal<'a>>> {
    let mut out: BTreeMap<u32, Vec<WireVal<'a>>> = BTreeMap::new();
    let mut pos = 0usize;
    let end = buf.len();
    while pos < end {
        let Ok(tag) = read_varint(buf, &mut pos) else {
            break;
        };
        let fnum = (tag >> 3) as u32;
        let wtype = (tag & 0x07) as u8;
        let val = match wtype {
            0 => match read_varint(buf, &mut pos) {
                Ok(v) => WireVal::Varint(v),
                Err(_) => break,
            },
            1 => {
                if pos + 8 > end {
                    break;
                }
                let s = &buf[pos..pos + 8];
                pos += 8;
                WireVal::Fixed64(s)
            }
            2 => {
                let Ok(len) = read_varint(buf, &mut pos) else {
                    break;
                };
                let len = len as usize;
                if pos.saturating_add(len) > end {
                    break;
                }
                let s = &buf[pos..pos + len];
                pos += len;
                WireVal::Bytes(s)
            }
            5 => {
                if pos + 4 > end {
                    break;
                }
                let s = &buf[pos..pos + 4];
                pos += 4;
                WireVal::Fixed32(s)
            }
            _ => break,
        };
        out.entry(fnum).or_default().push(val);
    }
    out
}

pub fn summarize_proto_wire(buf: &[u8]) -> BTreeMap<String, usize> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut pos = 0usize;
    let end = buf.len();
    while pos < end {
        let Ok(tag) = read_varint(buf, &mut pos) else {
            break;
        };
        let fnum = tag >> 3;
        let wtype = tag & 0x07;
        let key = format!("f{fnum}_w{wtype}");
        *counts.entry(key).or_insert(0) += 1;
        match wtype {
            0 => {
                if read_varint(buf, &mut pos).is_err() {
                    break;
                }
            }
            1 => pos = pos.saturating_add(8),
            2 => {
                let Ok(len) = read_varint(buf, &mut pos) else {
                    break;
                };
                pos = pos.saturating_add(len as usize);
            }
            5 => pos = pos.saturating_add(4),
            _ => break,
        }
    }
    counts
}

fn first_varint(fields: &BTreeMap<u32, Vec<WireVal<'_>>>, fnum: u32) -> Option<u64> {
    fields.get(&fnum)?.iter().find_map(|v| match v {
        WireVal::Varint(x) => Some(*x),
        _ => None,
    })
}

fn first_f32(fields: &BTreeMap<u32, Vec<WireVal<'_>>>, fnum: u32) -> Option<f32> {
    fields.get(&fnum)?.iter().find_map(|v| match v {
        WireVal::Fixed32(b) if b.len() == 4 => Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        _ => None,
    })
}

fn first_bytes<'a>(fields: &BTreeMap<u32, Vec<WireVal<'a>>>, fnum: u32) -> Option<&'a [u8]> {
    fields.get(&fnum)?.iter().find_map(|v| match v {
        WireVal::Bytes(b) => Some(*b),
        _ => None,
    })
}

fn first_str(fields: &BTreeMap<u32, Vec<WireVal<'_>>>, fnum: u32) -> Option<String> {
    let b = first_bytes(fields, fnum)?;
    Some(String::from_utf8_lossy(b).into_owned())
}

fn all_bytes<'a>(fields: &BTreeMap<u32, Vec<WireVal<'a>>>, fnum: u32) -> Vec<&'a [u8]> {
    fields
        .get(&fnum)
        .map(|vs| {
            vs.iter()
                .filter_map(|v| match v {
                    WireVal::Bytes(b) => Some(*b),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn packed_floats(fields: &BTreeMap<u32, Vec<WireVal<'_>>>, fnum: u32) -> Vec<f64> {
    let mut out = Vec::new();
    if let Some(vs) = fields.get(&fnum) {
        for v in vs {
            match v {
                WireVal::Fixed32(b) if b.len() == 4 => {
                    out.push(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64);
                }
                WireVal::Bytes(b) if b.len() % 4 == 0 => {
                    for chunk in b.chunks_exact(4) {
                        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn decode_point2i(b: Option<&[u8]>) -> Option<(i32, i32)> {
    let f = parse_fields(b?);
    Some((
        to_i32(first_varint(&f, 1).unwrap_or(0)),
        to_i32(first_varint(&f, 2).unwrap_or(0)),
    ))
}

fn decode_point2f(b: Option<&[u8]>) -> Option<[f64; 2]> {
    let f = parse_fields(b?);
    Some([
        first_f32(&f, 1).unwrap_or(0.0) as f64,
        first_f32(&f, 2).unwrap_or(0.0) as f64,
    ])
}

fn decode_point3f(b: Option<&[u8]>) -> Option<[f64; 3]> {
    let f = parse_fields(b?);
    Some([
        first_f32(&f, 1).unwrap_or(0.0) as f64,
        first_f32(&f, 2).unwrap_or(0.0) as f64,
        first_f32(&f, 3).unwrap_or(0.0) as f64,
    ])
}

fn decode_mat3x3(b: Option<&[u8]>) -> Option<[[f64; 3]; 3]> {
    let f = parse_fields(b?);
    let mut v = [0.0f64; 9];
    for i in 0..9 {
        v[i] = first_f32(&f, (i + 1) as u32).unwrap_or(0.0) as f64;
    }
    Some([
        [v[0], v[1], v[2]],
        [v[3], v[4], v[5]],
        [v[6], v[7], v[8]],
    ])
}

fn decode_range2f(b: Option<&[u8]>) -> Option<[f64; 2]> {
    let f = parse_fields(b?);
    Some([
        first_f32(&f, 1).unwrap_or(0.0) as f64,
        first_f32(&f, 2).unwrap_or(0.0) as f64,
    ])
}

// ── Public LRI Domain Structures (100% schema parity with calibration.json) ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusBundle {
    pub focus_distance_mm: Option<f64>,
    pub focus_hall_code: Option<f64>,
    #[serde(rename = "K", skip_serializing_if = "Option::is_none")]
    pub k: Option<[[f64; 3]; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rms_error: Option<f64>,
    #[serde(rename = "R", skip_serializing_if = "Option::is_none")]
    pub r: Option<[[f64; 3]; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stereo_error: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reprojection_error: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistortionPolynomial {
    pub center: Option<[f64; 2]>,
    pub normalization: Option<[f64; 2]>,
    pub coeffs: Vec<f64>,
    pub fit_cost: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeometryCal {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focus_bundles: Vec<FocusBundle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distortion_polynomial: Option<DistortionPolynomial>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens_hall_code_range: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_distance_range_mm: Option<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorCal {
    pub illuminant: String,
    pub forward_matrix: Option<[[f64; 3]; 3]>,
    pub color_matrix: Option<[[f64; 3]; 3]>,
    pub rg_ratio: Option<f64>,
    pub bg_ratio: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraCalibration {
    pub camera_id: String,
    #[serde(default)]
    pub color: Vec<ColorCal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry: Option<GeometryCal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_vignetting_map: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vignetting_bytes: Option<usize>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ModuleFrame {
    pub camera_id_num: u64,
    pub camera_id: String,
    pub frame_index: u64,
    pub block_index: usize,
    pub block_offset: u64,
    pub width: usize,
    pub height: usize,
    pub start_x: i32,
    pub start_y: i32,
    pub format_code: u64,
    pub format_name: String,
    pub row_stride: usize,
    pub data_offset: u64,
    pub exposure_ns: u64,
    pub analog_gain: f64,
    pub digital_gain: f64,
    pub lens_position: i32,
    pub sensor_temp_c: Option<i32>,
    pub hflip: bool,
    pub vflip: bool,
    pub bayer_red_override: Option<(i32, i32)>,
    pub disparity_focus_mm: Option<f64>,
    pub contrast_focus_mm: Option<f64>,
    pub sensor_type: String,
    pub is_mono: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedLri {
    pub path: PathBuf,
    pub device_model: String,
    pub device_fw: String,
    pub asic_fw: String,
    pub manufacturer: String,
    pub focal_length_mm: Option<i32>,
    pub reference_camera: String,
    pub tof_range_mm: Option<f64>,
    pub hw_sensors: BTreeMap<String, String>,
    pub frames: Vec<ModuleFrame>,
    pub calibrations: BTreeMap<String, CameraCalibration>,
}

fn decode_camera_module(blob: &[u8], block_idx: usize, block_offset: u64) -> Option<ModuleFrame> {
    let f = parse_fields(blob);
    let cam_num = first_varint(&f, 2)?;
    let surf_b = first_bytes(&f, 9)?;
    let sf = parse_fields(surf_b);
    let start = decode_point2i(first_bytes(&sf, 1)).unwrap_or((0, 0));
    let size = decode_point2i(first_bytes(&sf, 2)).unwrap_or((0, 0));
    let fmt_code = first_varint(&sf, 3).unwrap_or(0);
    let row_stride = first_varint(&sf, 4).unwrap_or(0) as usize;
    let data_offset = first_varint(&sf, 5).unwrap_or(0);

    let (disp_mm, cont_mm) = if let Some(af_b) = first_bytes(&f, 1) {
        let af = parse_fields(af_b);
        (
            first_f32(&af, 3).map(|v| v as f64),
            first_f32(&af, 4).map(|v| v as f64),
        )
    } else {
        (None, None)
    };

    let temp_c = first_varint(&f, 10).map(zigzag32);

    Some(ModuleFrame {
        camera_id_num: cam_num,
        camera_id: camera_id_name(cam_num),
        frame_index: first_varint(&f, 15).unwrap_or(0),
        block_index: block_idx,
        block_offset,
        width: size.0.max(0) as usize,
        height: size.1.max(0) as usize,
        start_x: start.0,
        start_y: start.1,
        format_code: fmt_code,
        format_name: format_type_name(fmt_code),
        row_stride,
        data_offset,
        exposure_ns: first_varint(&f, 8).unwrap_or(0),
        analog_gain: first_f32(&f, 7).unwrap_or(1.0) as f64,
        digital_gain: first_f32(&f, 14).unwrap_or(1.0) as f64,
        lens_position: to_i32(first_varint(&f, 5).unwrap_or(0)),
        sensor_temp_c: temp_c,
        hflip: first_varint(&f, 11).unwrap_or(0) != 0,
        vflip: first_varint(&f, 12).unwrap_or(0) != 0,
        bayer_red_override: decode_point2i(first_bytes(&f, 13)),
        disparity_focus_mm: disp_mm,
        contrast_focus_mm: cont_mm,
        sensor_type: "SENSOR_UNKNOWN".into(),
        is_mono: false,
    })
}

fn decode_geometry(blob: &[u8]) -> GeometryCal {
    let f = parse_fields(blob);
    let mut geo = GeometryCal::default();
    for bb in all_bytes(&f, 2) {
        let bf = parse_fields(bb);
        let mut entry = FocusBundle {
            focus_distance_mm: first_f32(&bf, 1).map(|v| v as f64),
            focus_hall_code: first_f32(&bf, 6).map(|v| v as f64),
            k: None,
            rms_error: None,
            r: None,
            t: None,
            stereo_error: None,
            reprojection_error: None,
        };
        if let Some(intr_b) = first_bytes(&bf, 2) {
            let inf = parse_fields(intr_b);
            entry.k = decode_mat3x3(first_bytes(&inf, 1));
            entry.rms_error = first_f32(&inf, 2).map(|v| v as f64);
        }
        if let Some(extr_b) = first_bytes(&bf, 3) {
            let exf = parse_fields(extr_b);
            if let Some(can_b) = first_bytes(&exf, 1) {
                let cf = parse_fields(can_b);
                entry.r = decode_mat3x3(first_bytes(&cf, 1));
                entry.t = decode_point3f(first_bytes(&cf, 2));
                entry.stereo_error = first_f32(&cf, 3).map(|v| v as f64);
                entry.reprojection_error = first_f32(&cf, 4).map(|v| v as f64);
            }
        }
        geo.focus_bundles.push(entry);
    }

    if let Some(dist_b) = first_bytes(&f, 3) {
        let df = parse_fields(dist_b);
        if let Some(poly_b) = first_bytes(&df, 1) {
            let pf = parse_fields(poly_b);
            geo.distortion_polynomial = Some(DistortionPolynomial {
                center: decode_point2f(first_bytes(&pf, 1)),
                normalization: decode_point2f(first_bytes(&pf, 2)),
                coeffs: packed_floats(&pf, 3),
                fit_cost: first_f32(&pf, 4).map(|v| v as f64),
            });
        }
    }
    if let Some(b) = first_bytes(&f, 4) {
        geo.lens_hall_code_range = decode_range2f(Some(b));
    }
    if let Some(b) = first_bytes(&f, 5) {
        geo.focus_distance_range_mm = decode_range2f(Some(b));
    }
    geo
}

fn decode_color_cal(blob: &[u8]) -> ColorCal {
    let f = parse_fields(blob);
    let ill = first_varint(&f, 1).unwrap_or(99);
    ColorCal {
        illuminant: illuminant_name(ill),
        forward_matrix: decode_mat3x3(first_bytes(&f, 2)),
        color_matrix: decode_mat3x3(first_bytes(&f, 3)),
        rg_ratio: first_f32(&f, 4).map(|v| v as f64),
        bg_ratio: first_f32(&f, 5).map(|v| v as f64),
    }
}

fn parse_lelr_header(raw: &[u8; LELR_HEADER_SIZE]) -> ([u8; 4], u64, u64, u32, u8) {
    let magic = [raw[0], raw[1], raw[2], raw[3]];
    let combined_len = u64::from_le_bytes(raw[4..12].try_into().unwrap());
    let header_offset = u64::from_le_bytes(raw[12..20].try_into().unwrap());
    let header_len = u32::from_le_bytes(raw[20..24].try_into().unwrap());
    let msg_type = raw[24];
    (magic, combined_len, header_offset, header_len, msg_type)
}

pub fn parse_lri_metadata(path: &Path) -> Result<ParsedLri> {
    let total_size = fs::metadata(path)
        .with_context(|| format!("Failed to stat {}", path.display()))?
        .len();
    let mut fp = File::open(path).with_context(|| format!("Failed to open {}", path.display()))?;

    let mut parsed = ParsedLri {
        path: path.to_path_buf(),
        device_model: String::new(),
        device_fw: String::new(),
        asic_fw: String::new(),
        manufacturer: String::new(),
        focal_length_mm: None,
        reference_camera: "A1".into(),
        tof_range_mm: None,
        hw_sensors: BTreeMap::new(),
        frames: Vec::new(),
        calibrations: BTreeMap::new(),
    };

    let mut offset = 0u64;
    let mut block_idx = 0usize;
    let mut raw_hdr = [0u8; LELR_HEADER_SIZE];

    while offset + (LELR_HEADER_SIZE as u64) <= total_size {
        fp.seek(SeekFrom::Start(offset))?;
        if fp.read_exact(&mut raw_hdr).is_err() {
            break;
        }
        let (magic, combined_len, header_offset, header_len, msg_type) = parse_lelr_header(&raw_hdr);
        if &magic != LELR_MAGIC
            || combined_len < LELR_HEADER_SIZE as u64
            || offset.saturating_add(combined_len) > total_size
        {
            break;
        }

        if msg_type == 0
            && header_len > 0
            && header_offset.saturating_add(header_len as u64) <= combined_len
        {
            fp.seek(SeekFrom::Start(offset + header_offset))?;
            let mut proto = vec![0u8; header_len as usize];
            fp.read_exact(&mut proto)?;
            let lh = parse_fields(&proto);

            if let Some(fl) = first_varint(&lh, 4) {
                parsed.focal_length_mm = Some(to_i32(fl));
            }
            if let Some(rc) = first_varint(&lh, 5) {
                parsed.reference_camera = camera_id_name(rc);
            }
            if let Some(dm) = first_str(&lh, 8) {
                if !dm.is_empty() {
                    parsed.device_model = dm;
                }
            }
            if let Some(fw) = first_str(&lh, 9) {
                if !fw.is_empty() {
                    parsed.device_fw = fw;
                }
            }
            if let Some(afw) = first_str(&lh, 10) {
                if !afw.is_empty() {
                    parsed.asic_fw = afw;
                }
            }
            if let Some(tof) = first_f32(&lh, 17) {
                parsed.tof_range_mm = Some(tof as f64);
            }

            for mb in all_bytes(&lh, 12) {
                if let Some(mf) = decode_camera_module(mb, block_idx, offset) {
                    parsed.frames.push(mf);
                }
            }

            for cb in all_bytes(&lh, 13) {
                let cf = parse_fields(cb);
                let Some(cid_num) = first_varint(&cf, 1) else {
                    continue;
                };
                let cid = camera_id_name(cid_num);
                let cal = parsed
                    .calibrations
                    .entry(cid.clone())
                    .or_insert_with(|| CameraCalibration {
                        camera_id: cid,
                        color: Vec::new(),
                        geometry: None,
                        has_vignetting_map: None,
                        vignetting_bytes: None,
                    });
                for col_b in all_bytes(&cf, 2) {
                    cal.color.push(decode_color_cal(col_b));
                }
                if let Some(geo_b) = first_bytes(&cf, 3) {
                    cal.geometry = Some(decode_geometry(geo_b));
                }
                if let Some(vig_b) = first_bytes(&cf, 4) {
                    cal.has_vignetting_map = Some(true);
                    cal.vignetting_bytes = Some(vig_b.len());
                }
            }

            if let Some(hw_b) = first_bytes(&lh, 18) {
                let hf = parse_fields(hw_b);
                if let Some(mfr) = first_str(&hf, 5) {
                    if !mfr.is_empty() {
                        parsed.manufacturer = mfr;
                    }
                }
                for chb in all_bytes(&hf, 1) {
                    let chf = parse_fields(chb);
                    if let Some(cid_num) = first_varint(&chf, 1) {
                        let st_num = first_varint(&chf, 2).unwrap_or(0);
                        parsed
                            .hw_sensors
                            .insert(camera_id_name(cid_num), sensor_type_name(st_num));
                    }
                }
            }
        }

        offset += combined_len;
        block_idx += 1;
    }

    for fr in &mut parsed.frames {
        let st = parsed
            .hw_sensors
            .get(&fr.camera_id)
            .cloned()
            .unwrap_or_else(|| "SENSOR_UNKNOWN".into());
        fr.is_mono = if st.contains("MONO") {
            true
        } else if st != "SENSOR_UNKNOWN" {
            false
        } else {
            matches!(fr.camera_id.as_str(), "A3" | "A4" | "A5")
        };
        fr.sensor_type = st;
    }

    Ok(parsed)
}

// ── Parallel 10-bit / 12-bit RAW Unpacker (rayon) ────────────────────────────

pub fn unpack_raw_frame(
    path: &Path,
    frame: &ModuleFrame,
    apply_flip: bool,
) -> Result<(Vec<u16>, Option<(i32, i32)>)> {
    let w = frame.width;
    let h = frame.height;
    let start = frame.block_offset + frame.data_offset;
    let stride = frame.row_stride;

    let mut out = vec![0u16; w * h];

    match frame.format_code {
        7 => {
            // RAW_PACKED_10BPP: little-endian 4 px in 5 bytes
            if w % 4 != 0 {
                bail!(
                    "{}: width {} not divisible by 4 for RAW_PACKED_10BPP",
                    frame.camera_id,
                    w
                );
            }
            let row_bytes = (w / 4) * 5;
            let eff_stride = stride.max(row_bytes);
            let total = (h.saturating_sub(1)) * eff_stride + row_bytes;
            let mut raw = vec![0u8; total];
            let mut fp = File::open(path)?;
            fp.seek(SeekFrom::Start(start))?;
            fp.read_exact(&mut raw).with_context(|| {
                format!("{}: truncated raw buffer (expected {total} bytes)", frame.camera_id)
            })?;

            out.par_chunks_mut(w).enumerate().for_each(|(y, dst_row)| {
                let src_row = &raw[y * eff_stride..y * eff_stride + row_bytes];
                for gx in 0..(w / 4) {
                    let s = gx * 5;
                    let b0 = src_row[s] as u16;
                    let b1 = src_row[s + 1] as u16;
                    let b2 = src_row[s + 2] as u16;
                    let b3 = src_row[s + 3] as u16;
                    let b4 = src_row[s + 4] as u16;
                    let d = gx * 4;
                    dst_row[d] = b0 | ((b1 & 0x03) << 8);
                    dst_row[d + 1] = (b1 >> 2) | ((b2 & 0x0F) << 6);
                    dst_row[d + 2] = (b2 >> 4) | ((b3 & 0x3F) << 4);
                    dst_row[d + 3] = (b3 >> 6) | (b4 << 2);
                }
            });
        }
        8 => {
            // RAW_PACKED_12BPP: little-endian 2 px in 3 bytes
            if w % 2 != 0 {
                bail!(
                    "{}: width {} not divisible by 2 for RAW_PACKED_12BPP",
                    frame.camera_id,
                    w
                );
            }
            let row_bytes = (w / 2) * 3;
            let eff_stride = stride.max(row_bytes);
            let total = (h.saturating_sub(1)) * eff_stride + row_bytes;
            let mut raw = vec![0u8; total];
            let mut fp = File::open(path)?;
            fp.seek(SeekFrom::Start(start))?;
            fp.read_exact(&mut raw)?;

            out.par_chunks_mut(w).enumerate().for_each(|(y, dst_row)| {
                let src_row = &raw[y * eff_stride..y * eff_stride + row_bytes];
                for gx in 0..(w / 2) {
                    let s = gx * 3;
                    let b0 = src_row[s] as u16;
                    let b1 = src_row[s + 1] as u16;
                    let b2 = src_row[s + 2] as u16;
                    let d = gx * 2;
                    dst_row[d] = b0 | ((b1 & 0x0F) << 8);
                    dst_row[d + 1] = (b1 >> 4) | (b2 << 4);
                }
            });
        }
        code => bail!(
            "{}: format {} (code={}) not yet supported",
            frame.camera_id,
            frame.format_name,
            code
        ),
    }

    let (mut rx, mut ry) = frame
        .bayer_red_override
        .map(|(x, y)| (x & 1, y & 1))
        .unwrap_or((0, 0));

    if apply_flip {
        if frame.hflip {
            out.par_chunks_mut(w).for_each(|row| row.reverse());
            rx = ((w as i32) - 1 - rx) & 1;
        }
        if frame.vflip {
            let mut flipped = vec![0u16; w * h];
            for y in 0..h {
                let src = &out[(h - 1 - y) * w..(h - y) * w];
                flipped[y * w..(y + 1) * w].copy_from_slice(src);
            }
            out = flipped;
            ry = ((h as i32) - 1 - ry) & 1;
        }
    }

    let eff_red = if frame.is_mono { None } else { Some((rx, ry)) };
    Ok((out, eff_red))
}

pub fn bayer_pattern_bytes(red_xy: (i32, i32)) -> [u8; 4] {
    let rx = red_xy.0 & 1;
    let ry = red_xy.1 & 1;
    let mut pat = [0u8; 4];
    for y in 0..2 {
        for x in 0..2 {
            let c = if x == rx && y == ry {
                0
            } else if x != rx && y != ry {
                2
            } else {
                1
            };
            pat[(y * 2 + x) as usize] = c;
        }
    }
    pat
}

pub fn bayer_pattern_name(pat: [u8; 4]) -> String {
    pat.iter()
        .map(|&b| match b {
            0 => 'R',
            1 => 'G',
            _ => 'B',
        })
        .collect()
}

// ── LRI Inspector (`pureview-lri-inspect` parity) ────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct InspectBlock {
    pub index: usize,
    pub offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combined_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_payload_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_length: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_type: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proto_fields: Option<BTreeMap<String, usize>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectReport {
    pub file: String,
    pub size_bytes: u64,
    pub size_mb: f64,
    pub block_count: usize,
    pub blocks: Vec<InspectBlock>,
}

pub fn inspect_lri(path: &Path, dump_dir: Option<&Path>) -> Result<InspectReport> {
    let total_size = fs::metadata(path)
        .with_context(|| format!("File not found: {}", path.display()))?
        .len();
    if let Some(dir) = dump_dir {
        fs::create_dir_all(dir)?;
    }

    let mut fp = File::open(path)?;
    let mut blocks = Vec::new();
    let mut offset = 0u64;
    let mut idx = 0usize;
    let mut raw_hdr = [0u8; LELR_HEADER_SIZE];

    while offset + (LELR_HEADER_SIZE as u64) <= total_size {
        fp.seek(SeekFrom::Start(offset))?;
        if fp.read_exact(&mut raw_hdr).is_err() {
            break;
        }
        let (magic, combined_len, header_offset, header_len, msg_type) = parse_lelr_header(&raw_hdr);
        if &magic != LELR_MAGIC {
            blocks.push(InspectBlock {
                index: idx,
                offset,
                error: Some(format!("Unexpected magic {:?} (expected b'LELR')", magic)),
                combined_length: None,
                raw_payload_bytes: None,
                header_offset: None,
                header_length: None,
                message_type: None,
                message_name: None,
                proto_fields: None,
            });
            break;
        }
        if combined_len < LELR_HEADER_SIZE as u64 || offset.saturating_add(combined_len) > total_size {
            blocks.push(InspectBlock {
                index: idx,
                offset,
                error: Some(format!(
                    "Invalid combined_length={combined_len} at offset={offset} (file={total_size})"
                )),
                combined_length: None,
                raw_payload_bytes: None,
                header_offset: None,
                header_length: None,
                message_type: None,
                message_name: None,
                proto_fields: None,
            });
            break;
        }

        let payload_bytes = header_offset.saturating_sub(LELR_HEADER_SIZE as u64);
        let mut proto_summary = BTreeMap::new();
        if header_len > 0 && header_offset.saturating_add(header_len as u64) <= combined_len {
            fp.seek(SeekFrom::Start(offset + header_offset))?;
            let mut proto_blob = vec![0u8; header_len as usize];
            fp.read_exact(&mut proto_blob)?;
            proto_summary = summarize_proto_wire(&proto_blob);
            if let Some(dir) = dump_dir {
                fs::write(dir.join(format!("block_{idx:02}_type{msg_type}.pb")), &proto_blob)?;
            }
        }

        blocks.push(InspectBlock {
            index: idx,
            offset,
            error: None,
            combined_length: Some(combined_len),
            raw_payload_bytes: Some(payload_bytes),
            header_offset: Some(header_offset),
            header_length: Some(header_len),
            message_type: Some(msg_type),
            message_name: Some(msg_type_name(msg_type)),
            proto_fields: Some(proto_summary),
        });
        offset += combined_len;
        idx += 1;
    }

    let size_mb = ((total_size as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
    Ok(InspectReport {
        file: path.display().to_string(),
        size_bytes: total_size,
        size_mb,
        block_count: blocks.len(),
        blocks,
    })
}

pub fn run_inspect(path: &Path, json_out: bool, dump_dir: Option<&Path>) -> Result<()> {
    let report = inspect_lri(path, dump_dir)?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!(
        "File:   {} ({:.2} MB, {} bytes)",
        report.file, report.size_mb, report.size_bytes
    );
    println!("Blocks: {} LELR block(s)", report.block_count);
    println!("{}", "-".repeat(78));
    for b in &report.blocks {
        if let Some(err) = &b.error {
            println!("  [#{:02}] ERROR @ {}: {}", b.index, b.offset, err);
            continue;
        }
        let raw_mb = b.raw_payload_bytes.unwrap_or(0) as f64 / (1024.0 * 1024.0);
        println!(
            "  [#{:02}] {:16} | total={:10} B | raw_data={:6.2} MB | proto_hdr={:7} B",
            b.index,
            b.message_name.as_deref().unwrap_or("Unknown"),
            b.combined_length.unwrap_or(0),
            raw_mb,
            b.header_length.unwrap_or(0),
        );
        if let Some(fields) = &b.proto_fields {
            if !fields.is_empty() {
                let sample: Vec<String> = fields
                    .iter()
                    .take(8)
                    .map(|(k, v)| format!("{k}:{v}"))
                    .collect();
                println!("        wire fields: {}", sample.join(", "));
            }
        }
    }
    Ok(())
}
