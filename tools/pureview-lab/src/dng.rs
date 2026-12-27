use crate::lri::{
    bayer_pattern_bytes, bayer_pattern_name, parse_lri_metadata, unpack_raw_frame,
    CameraCalibration, ColorCal, ModuleFrame, ParsedLri,
};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::Path;

// ── Minimal 2D Image + PNG + Built-in 5x7 Bitmap Font ────────────────────────

#[derive(Clone)]
pub struct RgbCanvas {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>, // RGBRGB...
}

impl RgbCanvas {
    pub fn new(w: usize, h: usize, bg: [u8; 3]) -> Self {
        let mut data = vec![0u8; w * h * 3];
        for px in data.chunks_exact_mut(3) {
            px.copy_from_slice(&bg);
        }
        Self { w, h, data }
    }

    pub fn from_rgb(w: usize, h: usize, data: Vec<u8>) -> Self {
        assert_eq!(data.len(), w * h * 3);
        Self { w, h, data }
    }

    #[inline]
    pub fn set_px(&mut self, x: i32, y: i32, c: [u8; 3]) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = (y as usize * self.w + x as usize) * 3;
            self.data[i] = c[0];
            self.data[i + 1] = c[1];
            self.data[i + 2] = c[2];
        }
    }

    pub fn fill_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 3]) {
        let xa = x0.max(0).min(self.w as i32);
        let xb = x1.max(0).min(self.w as i32);
        let ya = y0.max(0).min(self.h as i32);
        let yb = y1.max(0).min(self.h as i32);
        for y in ya..yb {
            for x in xa..xb {
                self.set_px(x, y, c);
            }
        }
    }

    pub fn stroke_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 3], width: i32) {
        let t = width.max(1);
        self.fill_rect(x0, y0, x1, y0 + t, c);
        self.fill_rect(x0, y1 - t, x1, y1, c);
        self.fill_rect(x0, y0, x0 + t, y1, c);
        self.fill_rect(x1 - t, y0, x1, y1, c);
    }

    pub fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 3]) {
        let mut x = x0;
        let mut y = y0;
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.set_px(x, y, c);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    pub fn draw_circle(&mut self, cx: i32, cy: i32, r: i32, fill: [u8; 3], outline: [u8; 3], border: i32) {
        let r2 = r * r;
        let ri = (r - border).max(0);
        let ri2 = ri * ri;
        for dy in -r..=r {
            for dx in -r..=r {
                let d2 = dx * dx + dy * dy;
                if d2 <= r2 {
                    let col = if d2 >= ri2 { outline } else { fill };
                    self.set_px(cx + dx, cy + dy, col);
                }
            }
        }
    }

    pub fn blit(&mut self, src: &RgbCanvas, dst_x: usize, dst_y: usize) {
        for y in 0..src.h {
            if dst_y + y >= self.h {
                break;
            }
            let copy_w = src.w.min(self.w.saturating_sub(dst_x));
            let s_off = y * src.w * 3;
            let d_off = ((dst_y + y) * self.w + dst_x) * 3;
            self.data[d_off..d_off + copy_w * 3].copy_from_slice(&src.data[s_off..s_off + copy_w * 3]);
        }
    }

    pub fn resize_bilinear(&self, new_w: usize, new_h: usize) -> RgbCanvas {
        if self.w == new_w && self.h == new_h {
            return self.clone();
        }
        let mut out = vec![0u8; new_w * new_h * 3];
        let sx = self.w as f32 / new_w.max(1) as f32;
        let sy = self.h as f32 / new_h.max(1) as f32;
        out.par_chunks_mut(new_w * 3).enumerate().for_each(|(y, row)| {
            let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (self.h - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(self.h - 1);
            let dy = fy - y0 as f32;
            for x in 0..new_w {
                let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (self.w - 1) as f32);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(self.w - 1);
                let dx = fx - x0 as f32;

                let i00 = (y0 * self.w + x0) * 3;
                let i01 = (y0 * self.w + x1) * 3;
                let i10 = (y1 * self.w + x0) * 3;
                let i11 = (y1 * self.w + x1) * 3;
                for c in 0..3 {
                    let top = self.data[i00 + c] as f32 * (1.0 - dx) + self.data[i01 + c] as f32 * dx;
                    let bot = self.data[i10 + c] as f32 * (1.0 - dx) + self.data[i11 + c] as f32 * dx;
                    row[x * 3 + c] = (top * (1.0 - dy) + bot * dy + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
        });
        RgbCanvas {
            w: new_w,
            h: new_h,
            data: out,
        }
    }

    pub fn draw_text(&mut self, x0: i32, y0: i32, text: &str, color: [u8; 3], scale: i32) {
        let sc = scale.max(1);
        let mut cx = x0;
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 != 0 {
                        self.fill_rect(
                            cx + col * sc,
                            y0 + row as i32 * sc,
                            cx + (col + 1) * sc,
                            y0 + (row as i32 + 1) * sc,
                            color,
                        );
                    }
                }
            }
            cx += 6 * sc;
        }
    }

    pub fn save_png(&self, path: &Path) -> Result<()> {
        write_png_rgb8(path, self.w, self.h, &self.data)
    }
}

pub fn write_png_rgb8(path: &Path, w: usize, h: usize, data: &[u8]) -> Result<()> {
    let file = File::create(path).with_context(|| format!("Failed to create {}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(data)?;
    Ok(())
}

pub fn write_png_gray8(path: &Path, w: usize, h: usize, data: &[u8]) -> Result<()> {
    let file = File::create(path).with_context(|| format!("Failed to create {}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(data)?;
    Ok(())
}

pub fn write_png_gray16(path: &Path, w: usize, h: usize, data_u16: &[u16]) -> Result<()> {
    let file = File::create(path).with_context(|| format!("Failed to create {}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Sixteen);
    let mut writer = enc.write_header()?;
    // PNG 16-bit is big-endian!
    let mut be = Vec::with_capacity(data_u16.len() * 2);
    for &v in data_u16 {
        be.extend_from_slice(&v.to_be_bytes());
    }
    writer.write_image_data(&be)?;
    Ok(())
}

// Compact 5x7 ASCII bitmap font (uppercase/digits/symbols; lowercase folds to crisp caps)
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0E],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x0E],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
        '#' => [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x00, 0x00, 0x00, 0x0E, 0x00, 0x00, 0x00],
    }
}

// ── Adobe DNG 1.4 Writer (16-bit LinearRaw Mono & Bayer CFA RGB) ─────────────

fn rational(val: f64, denom: i32) -> (i32, i32) {
    ((val * denom as f64).round() as i32, denom)
}

pub struct DngParams<'a> {
    pub is_mono: bool,
    pub red_xy: Option<(i32, i32)>,
    pub black_level: u32,
    pub white_level: u32,
    pub color_matrix_d65: Option<[[f64; 3]; 3]>,
    pub forward_matrix_d65: Option<[[f64; 3]; 3]>,
    pub rg_ratio: Option<f64>,
    pub bg_ratio: Option<f64>,
    pub make: &'a str,
    pub model: &'a str,
    pub unique_model: &'a str,
}

pub fn write_dng(out_path: &Path, w: usize, h: usize, pixels_u16: &[u16], p: &DngParams<'_>) -> Result<()> {
    assert_eq!(pixels_u16.len(), w * h);
    let raw_byte_len = (w * h * 2) as u32;

    // (tag, typ, count, bytes)
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
    let add_u16 = |entries: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, vals: &[u16]| {
        let mut b = Vec::with_capacity(vals.len() * 2);
        for &v in vals {
            b.extend_from_slice(&v.to_le_bytes());
        }
        entries.push((tag, 3, vals.len() as u32, b));
    };
    let add_u32 = |entries: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, vals: &[u32]| {
        let mut b = Vec::with_capacity(vals.len() * 4);
        for &v in vals {
            b.extend_from_slice(&v.to_le_bytes());
        }
        entries.push((tag, 4, vals.len() as u32, b));
    };
    let add_bytes = |entries: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, data: &[u8]| {
        entries.push((tag, 1, data.len() as u32, data.to_vec()));
    };
    let add_ascii = |entries: &mut Vec<(u16, u16, u32, Vec<u8>)>, tag: u16, text: &str| {
        let mut b: Vec<u8> = text.bytes().map(|c| if c.is_ascii() { c } else { b'?' }).collect();
        b.push(0);
        entries.push((tag, 2, b.len() as u32, b));
    };
    let add_rat = |entries: &mut Vec<(u16, u16, u32, Vec<u8>)>,
                   tag: u16,
                   pairs: &[(i32, i32)],
                   signed: bool| {
        let mut b = Vec::with_capacity(pairs.len() * 8);
        for &(num, den) in pairs {
            if signed {
                b.extend_from_slice(&num.to_le_bytes());
                b.extend_from_slice(&den.to_le_bytes());
            } else {
                b.extend_from_slice(&(num.max(0) as u32).to_le_bytes());
                b.extend_from_slice(&(den.max(1) as u32).to_le_bytes());
            }
        }
        entries.push((tag, if signed { 10 } else { 5 }, pairs.len() as u32, b));
    };

    add_u32(&mut entries, 254, &[0]); // NewSubfileType
    add_u32(&mut entries, 256, &[w as u32]); // ImageWidth
    add_u32(&mut entries, 257, &[h as u32]); // ImageLength
    add_u16(&mut entries, 258, &[16]); // BitsPerSample
    add_u16(&mut entries, 259, &[1]); // Compression: None
    add_u16(&mut entries, 262, &[if p.is_mono { 34892 } else { 32803 }]); // LinearRaw or CFA
    add_ascii(&mut entries, 271, p.make);
    add_ascii(&mut entries, 272, p.model);
    add_u32(&mut entries, 273, &[0]); // StripOffsets placeholder
    add_u16(&mut entries, 274, &[1]); // Orientation
    add_u16(&mut entries, 277, &[1]); // SamplesPerPixel
    add_u32(&mut entries, 278, &[h as u32]); // RowsPerStrip
    add_u32(&mut entries, 279, &[raw_byte_len]); // StripByteCounts
    add_u16(&mut entries, 284, &[1]); // PlanarConfiguration
    add_ascii(&mut entries, 305, "pureview-lab 1.0");
    if !p.is_mono {
        if let Some(red_xy) = p.red_xy {
            add_u16(&mut entries, 33421, &[2, 2]);
            add_bytes(&mut entries, 33422, &bayer_pattern_bytes(red_xy));
        }
    }
    add_bytes(&mut entries, 50706, &[1, 4, 0, 0]); // DNGVersion 1.4.0.0
    add_bytes(&mut entries, 50707, &[1, 1, 0, 0]); // DNGBackwardVersion 1.1.0.0
    add_ascii(&mut entries, 50708, p.unique_model);
    if !p.is_mono {
        add_u16(&mut entries, 50711, &[1]); // CFALayout: Rectangular
    }
    add_u32(&mut entries, 50714, &[p.black_level]);
    add_u32(&mut entries, 50717, &[p.white_level]);
    add_rat(&mut entries, 50718, &[(1, 1), (1, 1)], false);
    add_u32(&mut entries, 50719, &[0, 0]);
    add_u32(&mut entries, 50720, &[w as u32, h as u32]);

    if !p.is_mono {
        add_u16(&mut entries, 50778, &[21]); // CalibrationIlluminant1 = D65
        let cm = p.color_matrix_d65.unwrap_or([
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ]);
        let cm_pairs: Vec<(i32, i32)> = cm
            .iter()
            .flat_map(|r| r.iter())
            .map(|&v| rational(v, 10000))
            .collect();
        add_rat(&mut entries, 50721, &cm_pairs, true);

        if let Some(fm) = p.forward_matrix_d65 {
            let fm_pairs: Vec<(i32, i32)> = fm
                .iter()
                .flat_map(|r| r.iter())
                .map(|&v| rational(v, 10000))
                .collect();
            add_rat(&mut entries, 50964, &fm_pairs, true);
        }

        let neutral = match (p.rg_ratio, p.bg_ratio) {
            (Some(rg), Some(bg)) if rg > 0.0 && bg > 0.0 => {
                vec![rational(rg, 10000), (10000, 10000), rational(bg, 10000)]
            }
            _ => vec![(5500, 10000), (10000, 10000), (6500, 10000)],
        };
        add_rat(&mut entries, 50728, &neutral, false);
    }

    entries.sort_by_key(|e| e.0);

    let ifd_offset = 8u32;
    let ifd_size = 2 + 12 * entries.len() as u32 + 4;
    let extra_base = ifd_offset + ifd_size;
    let mut extra_len = 0u32;
    for (_, _, _, data) in &entries {
        if data.len() > 4 {
            extra_len += data.len() as u32 + ((data.len() as u32) & 1);
        }
    }
    let pixel_offset = (extra_base + extra_len + 15) & !15;

    let mut ifd_records = Vec::with_capacity(entries.len() * 12);
    let mut extra_chunks = Vec::with_capacity(extra_len as usize);

    for (tag, typ, count, mut data) in entries {
        if tag == 273 {
            data = pixel_offset.to_le_bytes().to_vec();
        }
        ifd_records.extend_from_slice(&tag.to_le_bytes());
        ifd_records.extend_from_slice(&typ.to_le_bytes());
        ifd_records.extend_from_slice(&count.to_le_bytes());
        if data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..data.len()].copy_from_slice(&data);
            ifd_records.extend_from_slice(&inline);
        } else {
            let val_off = extra_base + extra_chunks.len() as u32;
            extra_chunks.extend_from_slice(&data);
            if data.len() & 1 != 0 {
                extra_chunks.push(0);
            }
            ifd_records.extend_from_slice(&val_off.to_le_bytes());
        }
    }

    let pad_len = (pixel_offset - (extra_base + extra_chunks.len() as u32)) as usize;
    let mut out = BufWriter::new(File::create(out_path)?);
    out.write_all(b"II")?;
    out.write_all(&42u16.to_le_bytes())?;
    out.write_all(&ifd_offset.to_le_bytes())?;
    out.write_all(&((ifd_records.len() / 12) as u16).to_le_bytes())?;
    out.write_all(&ifd_records)?;
    out.write_all(&0u32.to_le_bytes())?;
    out.write_all(&extra_chunks)?;
    if pad_len > 0 {
        out.write_all(&vec![0u8; pad_len])?;
    }
    // Raw 16-bit little-endian pixel strip
    let mut raw_le = Vec::with_capacity(pixels_u16.len() * 2);
    for &px in pixels_u16 {
        raw_le.extend_from_slice(&px.to_le_bytes());
    }
    out.write_all(&raw_le)?;
    out.flush()?;
    Ok(())
}

// ── NumPy .npy v1.0 & .npz (Deflate ZIP) Interop ─────────────────────────────

fn encode_npy_header(descr: &str, shape: &[usize]) -> Vec<u8> {
    let shape_str = if shape.len() == 1 {
        format!("({},)", shape[0])
    } else {
        let parts: Vec<String> = shape.iter().map(|d| d.to_string()).collect();
        format!("({})", parts.join(", "))
    };
    let mut dict = format!("{{'descr': '{descr}', 'fortran_order': False, 'shape': {shape_str}, }}");
    let preamble = 10usize; // 6 magic + 2 version + 2 header_len
    let total = preamble + dict.len() + 1;
    let pad = (64 - (total % 64)) % 64;
    for _ in 0..pad {
        dict.push(' ');
    }
    dict.push('\n');

    let mut hdr = Vec::with_capacity(preamble + dict.len());
    hdr.extend_from_slice(b"\x93NUMPY");
    hdr.push(1);
    hdr.push(0);
    hdr.extend_from_slice(&(dict.len() as u16).to_le_bytes());
    hdr.extend_from_slice(dict.as_bytes());
    hdr
}

pub fn write_npy_f32_2d(path: &Path, h: usize, w: usize, data: &[f32]) -> Result<()> {
    assert_eq!(data.len(), h * w);
    let hdr = encode_npy_header("<f4", &[h, w]);
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(&hdr)?;
    for &v in data {
        out.write_all(&v.to_le_bytes())?;
    }
    out.flush()?;
    Ok(())
}

pub fn encode_npy_u16_2d(h: usize, w: usize, data: &[u16]) -> Vec<u8> {
    assert_eq!(data.len(), h * w);
    let mut buf = encode_npy_header("<u2", &[h, w]);
    buf.reserve(data.len() * 2);
    for &v in data {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf
}

pub fn decode_npy_u16_2d(bytes: &[u8]) -> Result<(usize, usize, Vec<u16>)> {
    if bytes.len() < 12 || &bytes[0..6] != b"\x93NUMPY" {
        bail!("Invalid .npy magic");
    }
    let major = bytes[6];
    let (hdr_len, data_start) = if major == 1 {
        let l = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
        (l, 10 + l)
    } else if major == 2 || major == 3 {
        let l = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        (l, 12 + l)
    } else {
        bail!("Unsupported .npy version {major}");
    };
    if data_start > bytes.len() {
        bail!("Truncated .npy header");
    }
    let hdr_str = std::str::from_utf8(&bytes[data_start - hdr_len..data_start])?;
    if !hdr_str.contains("<u2") && !hdr_str.contains("|u2") {
        bail!("Expected <u2 dtype in .npy, got header: {hdr_str}");
    }
    let shape_pos = hdr_str
        .find("'shape'")
        .or_else(|| hdr_str.find("\"shape\""))
        .context("Missing shape in .npy header")?;
    let after = &hdr_str[shape_pos..];
    let lp = after.find('(').context("Malformed shape tuple")?;
    let rp = after.find(')').context("Malformed shape tuple")?;
    let dims: Vec<usize> = after[lp + 1..rp]
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .collect();
    if dims.len() != 2 {
        bail!("Expected 2D .npy array, got {:?}", dims);
    }
    let (h, w) = (dims[0], dims[1]);
    let raw = &bytes[data_start..];
    if raw.len() < h * w * 2 {
        bail!("Truncated .npy payload");
    }
    let mut out = Vec::with_capacity(h * w);
    for chunk in raw[..h * w * 2].chunks_exact(2) {
        out.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Ok((h, w, out))
}

pub fn write_npz_u16(path: &Path, arrays: &BTreeMap<String, (usize, usize, Vec<u16>)>) -> Result<()> {
    let file = File::create(path)?;
    let mut zw = zip::ZipWriter::new(BufWriter::new(file));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, (h, w, data)) in arrays {
        let entry_name = if name.ends_with(".npy") {
            name.clone()
        } else {
            format!("{name}.npy")
        };
        zw.start_file(entry_name, opts)?;
        let npy_bytes = encode_npy_u16_2d(*h, *w, data);
        zw.write_all(&npy_bytes)?;
    }
    zw.finish()?;
    Ok(())
}

pub fn read_npz_u16(path: &Path) -> Result<BTreeMap<String, (usize, usize, Vec<u16>)>> {
    let file = File::open(path).with_context(|| format!("Failed to open {}", path.display()))?;
    let mut za = zip::ZipArchive::new(file)?;
    let mut map = BTreeMap::new();
    for i in 0..za.len() {
        let mut entry = za.by_index(i)?;
        let raw_name = entry.name().to_string();
        let key = raw_name.strip_suffix(".npy").unwrap_or(&raw_name).to_string();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        let parsed = decode_npy_u16_2d(&buf)?;
        map.insert(key, parsed);
    }
    Ok(map)
}

// ── Calibration JSON Schema (100% parity with unpack_lri.py) ─────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameStats {
    pub min: u16,
    pub max: u16,
    pub mean: f64,
    pub p99: f64,
    pub black_level: u32,
    pub white_level: u32,
    pub bayer: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFrame {
    pub index: usize,
    pub stem: String,
    pub camera_id: String,
    pub sensor_type: String,
    pub is_mono: bool,
    pub frame_index: u64,
    pub width: usize,
    pub height: usize,
    pub format: String,
    pub exposure_ns: u64,
    pub analog_gain: f64,
    pub digital_gain: f64,
    pub lens_position: i32,
    pub sensor_temp_c: Option<i32>,
    pub hflip: bool,
    pub vflip: bool,
    pub bayer_pattern: String,
    pub disparity_focus_mm: Option<f64>,
    pub contrast_focus_mm: Option<f64>,
    pub stats: FrameStats,
    pub dng_file: Option<String>,
    pub preview_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationDoc {
    pub source_lri: String,
    pub device_model: String,
    pub manufacturer: String,
    pub device_fw: String,
    pub asic_fw: String,
    pub focal_length_mm: Option<i32>,
    pub reference_camera: String,
    pub tof_range_mm: Option<f64>,
    pub hw_sensors: BTreeMap<String, String>,
    pub frames: Vec<ManifestFrame>,
    pub calibrations: BTreeMap<String, CameraCalibration>,
    pub contact_sheet: Option<String>,
}

// ── Fast Tone-Map Previews & 3x2 Contact Sheet ───────────────────────────────

#[inline]
pub fn srgb_u8(lin: f32) -> u8 {
    let x = lin.clamp(0.0, 1.0);
    let s = if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.max(1e-8).powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

pub fn percentile_u16(vals: &[u16], pct: f64) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    // Exact histogram percentile on 16-bit sensor values (O(N) instead of O(N log N)!)
    let mut hist = vec![0u64; 65536];
    for &v in vals {
        hist[v as usize] += 1;
    }
    let target = ((vals.len() - 1) as f64 * (pct / 100.0)).round() as u64;
    let mut acc = 0u64;
    for (val, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if acc > target {
            return val as f64;
        }
    }
    65535.0
}

pub fn percentile_f32(vals: &[f32], pct: f64) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    // Stride-sample up to ~120k finite values for blazing fast percentile
    let step = (vals.len() / 120_000).max(1);
    let mut sample: Vec<f32> = vals
        .iter()
        .step_by(step)
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if sample.is_empty() {
        return 0.0;
    }
    sample.sort_unstable_by(|a, b| a.total_cmp(b));
    let idx = (((sample.len() - 1) as f64) * (pct / 100.0)).round() as usize;
    sample[idx.min(sample.len() - 1)]
}

pub fn render_preview_image(
    w: usize,
    h: usize,
    pixels_u16: &[u16],
    is_mono: bool,
    red_xy: Option<(i32, i32)>,
    black_level: u32,
    white_level: u32,
    rg_ratio: Option<f64>,
    bg_ratio: Option<f64>,
) -> RgbCanvas {
    let inv_range = 1.0f32 / (white_level.saturating_sub(black_level).max(1) as f32);
    let bl = black_level as f32;
    let hw = w / 2;
    let hh = h / 2;

    if is_mono || red_xy.is_none() {
        let mut luma = vec![0.0f32; hw * hh];
        luma.par_chunks_mut(hw).enumerate().for_each(|(y, row)| {
            let y2 = y * 2;
            for x in 0..hw {
                let x2 = x * 2;
                let a = ((pixels_u16[y2 * w + x2] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                let b = ((pixels_u16[y2 * w + x2 + 1] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                let c = ((pixels_u16[(y2 + 1) * w + x2] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                let d = ((pixels_u16[(y2 + 1) * w + x2 + 1] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                row[x] = 0.25 * (a + b + c + d);
            }
        });
        let p99 = percentile_f32(&luma, 99.5);
        let scale = 0.92 / p99.max(0.05);
        let mut rgb = vec![0u8; hw * hh * 3];
        for (i, &v) in luma.iter().enumerate() {
            let u = srgb_u8(v * scale);
            rgb[i * 3] = u;
            rgb[i * 3 + 1] = u;
            rgb[i * 3 + 2] = u;
        }
        return RgbCanvas::from_rgb(hw, hh, rgb);
    }

    let (rx, ry) = red_xy.unwrap();
    let rx = (rx & 1) as usize;
    let ry = (ry & 1) as usize;
    let bx = 1 - rx;
    let by = 1 - ry;

    let mut r_ch = vec![0.0f32; hw * hh];
    let mut g_ch = vec![0.0f32; hw * hh];
    let mut b_ch = vec![0.0f32; hw * hh];

    r_ch.par_chunks_mut(hw)
        .zip(g_ch.par_chunks_mut(hw))
        .zip(b_ch.par_chunks_mut(hw))
        .enumerate()
        .for_each(|(y, ((rr, gr), br))| {
            let y2 = y * 2;
            for x in 0..hw {
                let x2 = x * 2;
                let r = ((pixels_u16[(y2 + ry) * w + (x2 + rx)] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                let b = ((pixels_u16[(y2 + by) * w + (x2 + bx)] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                let g1 = ((pixels_u16[(y2 + ry) * w + (x2 + bx)] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                let g2 = ((pixels_u16[(y2 + by) * w + (x2 + rx)] as f32 - bl) * inv_range).clamp(0.0, 1.0);
                rr[x] = r;
                gr[x] = 0.5 * (g1 + g2);
                br[x] = b;
            }
        });

    let (r_gain, b_gain) = match (rg_ratio, bg_ratio) {
        (Some(rg), Some(bg)) if rg > 0.1 && rg < 3.0 && bg > 0.1 && bg < 3.0 => {
            (1.0 / rg as f32, 1.0 / bg as f32)
        }
        _ => {
            let rm: f64 = r_ch.iter().map(|&v| v as f64).sum::<f64>() / r_ch.len().max(1) as f64;
            let gm: f64 = g_ch.iter().map(|&v| v as f64).sum::<f64>() / g_ch.len().max(1) as f64;
            let bm: f64 = b_ch.iter().map(|&v| v as f64).sum::<f64>() / b_ch.len().max(1) as f64;
            (
                ((gm + 1e-5) / (rm + 1e-5)) as f32,
                ((gm + 1e-5) / (bm + 1e-5)) as f32,
            )
        }
    };

    let mut lin_rgb = vec![0.0f32; hw * hh * 3];
    for i in 0..hw * hh {
        lin_rgb[i * 3] = r_ch[i] * r_gain;
        lin_rgb[i * 3 + 1] = g_ch[i];
        lin_rgb[i * 3 + 2] = b_ch[i] * b_gain;
    }
    let p99 = percentile_f32(&lin_rgb, 99.5);
    let scale = 0.92 / p99.max(0.05);
    let u8_rgb: Vec<u8> = lin_rgb.iter().map(|&v| srgb_u8(v * scale)).collect();
    RgbCanvas::from_rgb(hw, hh, u8_rgb)
}

pub fn render_contact_sheet(
    parsed: &ParsedLri,
    previews: &[(&ModuleFrame, RgbCanvas, FrameStats)],
    out_path: &Path,
) -> Result<()> {
    let tile_w = 640usize;
    let tile_h = 480usize;
    let hdr_h = 34usize;
    let pad = 14usize;
    let cols = 3usize;
    let rows = 2usize;
    let canvas_w = cols * tile_w + (cols + 1) * pad;
    let canvas_h = rows * (tile_h + hdr_h) + (rows + 1) * pad + 44;

    let mut sheet = RgbCanvas::new(canvas_w, canvas_h, [11, 14, 23]);
    let fname = parsed
        .path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "capture.lri".into());
    let model = if parsed.device_model.is_empty() {
        "Nokia 9 PureView"
    } else {
        &parsed.device_model
    };
    let title = format!(
        "AOP-09 BEHOLDER 5-SENSOR .LRI UNPACK :: {} | {} | REF={} | FRAMES={}",
        fname,
        model,
        parsed.reference_camera,
        previews.len()
    );
    sheet.fill_rect(0, 0, canvas_w as i32, 38, [18, 24, 38]);
    sheet.draw_text(16, 15, &title, [0, 240, 255], 1);

    for (idx, (fr, img, stats)) in previews.iter().take(5).enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let x0 = pad + col * (tile_w + pad);
        let y0 = 44 + pad + row * (tile_h + hdr_h + pad);

        let border_col = if fr.is_mono { [0, 240, 255] } else { [255, 0, 110] };
        let badge = if fr.is_mono {
            "MONO (FILTERLESS)".to_string()
        } else {
            format!("RGB ({})", stats.bayer)
        };
        let exp_str = if fr.exposure_ns > 0 {
            format!("1/{}S", (1e9 / fr.exposure_ns as f64).round() as i64)
        } else {
            "N/A".into()
        };
        let label = format!(
            "{} [{}] {}X{} EXP={} GAIN={:.2}X HALL={}",
            fr.camera_id, badge, fr.width, fr.height, exp_str, fr.analog_gain, fr.lens_position
        );

        sheet.stroke_rect(
            x0 as i32 - 2,
            y0 as i32 - 2,
            (x0 + tile_w) as i32 + 2,
            (y0 + hdr_h + tile_h) as i32 + 2,
            border_col,
            2,
        );
        sheet.fill_rect(x0 as i32, y0 as i32, (x0 + tile_w) as i32, (y0 + hdr_h) as i32, [20, 26, 42]);
        sheet.draw_text(x0 as i32 + 8, y0 as i32 + 13, &label, border_col, 1);

        let thumb = img.resize_bilinear(tile_w, tile_h);
        sheet.blit(&thumb, x0, y0 + hdr_h);

        let temp_str = fr
            .sensor_temp_c
            .map(|t| format!("{t}C"))
            .unwrap_or_else(|| "NA".into());
        let st_txt = format!(
            "MIN={} MEAN={:.1} P99={:.0} T={}",
            stats.min, stats.mean, stats.p99, temp_str
        );
        sheet.fill_rect(
            x0 as i32,
            (y0 + hdr_h + tile_h - 22) as i32,
            (x0 + tile_w) as i32,
            (y0 + hdr_h + tile_h) as i32,
            [11, 14, 23],
        );
        sheet.draw_text(
            x0 as i32 + 8,
            (y0 + hdr_h + tile_h - 14) as i32,
            &st_txt,
            [190, 210, 230],
            1,
        );
    }

    // 6th tile = 2D Optical Baseline Map from real decoded [R|t] extrinsics
    let x0 = pad + 2 * (tile_w + pad);
    let y0 = 44 + pad + (tile_h + hdr_h + pad);
    sheet.stroke_rect(
        x0 as i32 - 2,
        y0 as i32 - 2,
        (x0 + tile_w) as i32 + 2,
        (y0 + hdr_h + tile_h) as i32 + 2,
        [0, 255, 159],
        2,
    );
    sheet.fill_rect(x0 as i32, y0 as i32, (x0 + tile_w) as i32, (y0 + hdr_h) as i32, [20, 26, 42]);
    sheet.draw_text(
        x0 as i32 + 8,
        y0 as i32 + 13,
        "2D OPTICAL ARRAY BASELINE MAP (DECODED 3D EXTRINSICS)",
        [0, 255, 159],
        1,
    );
    sheet.fill_rect(
        x0 as i32,
        (y0 + hdr_h) as i32,
        (x0 + tile_w) as i32,
        (y0 + hdr_h + tile_h) as i32,
        [14, 18, 30],
    );

    let mono_map: BTreeMap<&str, bool> = previews
        .iter()
        .map(|(fr, _, _)| (fr.camera_id.as_str(), fr.is_mono))
        .collect();
    let mut positions: BTreeMap<String, (f64, f64, f64, bool)> = BTreeMap::new();
    for (cid, cal) in &parsed.calibrations {
        if let Some(geo) = &cal.geometry {
            if let Some(b) = geo.focus_bundles.iter().find(|b| b.r.is_some() && b.t.is_some()) {
                let r = b.r.unwrap();
                let t = b.t.unwrap();
                // C = -R^T * t
                let cx = -(r[0][0] * t[0] + r[1][0] * t[1] + r[2][0] * t[2]);
                let cy = -(r[0][1] * t[0] + r[1][1] * t[1] + r[2][1] * t[2]);
                let cz = -(r[0][2] * t[0] + r[1][2] * t[1] + r[2][2] * t[2]);
                let is_m = mono_map.get(cid.as_str()).copied().unwrap_or(false);
                positions.insert(cid.clone(), (cx, cy, cz, is_m));
            }
        }
    }

    let cx = (x0 + tile_w / 2) as i32;
    let cy = (y0 + hdr_h + tile_h / 2) as i32 - 20;
    sheet.draw_line(x0 as i32 + 30, cy, (x0 + tile_w) as i32 - 30, cy, [35, 48, 70]);
    sheet.draw_line(
        cx,
        (y0 + hdr_h) as i32 + 30,
        cx,
        (y0 + hdr_h + tile_h) as i32 - 80,
        [35, 48, 70],
    );

    if !positions.is_empty() {
        let n = positions.len() as f64;
        let mx = positions.values().map(|p| p.0).sum::<f64>() / n;
        let my = positions.values().map(|p| p.1).sum::<f64>() / n;
        let span = positions
            .values()
            .fold(5.0f64, |acc, p| acc.max((p.0 - mx).abs()).max((p.1 - my).abs()));
        let scale_px = 140.0 / span;

        let pts: Vec<(String, i32, i32, f64, f64, f64, bool)> = positions
            .iter()
            .map(|(cid, &(px, py, pz, is_m))| {
                let sx = (cx as f64 + (px - mx) * scale_px).round() as i32;
                let sy = (cy as f64 + (py - my) * scale_px).round() as i32;
                (cid.clone(), sx, sy, px, py, pz, is_m)
            })
            .collect();

        let mut max_bl = 0.0f64;
        for i in 0..pts.len() {
            for j in (i + 1)..pts.len() {
                sheet.draw_line(pts[i].1, pts[i].2, pts[j].1, pts[j].2, [40, 62, 92]);
                let d = ((pts[i].3 - pts[j].3).powi(2)
                    + (pts[i].4 - pts[j].4).powi(2)
                    + (pts[i].5 - pts[j].5).powi(2))
                .sqrt();
                if d > max_bl {
                    max_bl = d;
                }
            }
        }

        for (cid, sx, sy, px, py, _, is_m) in &pts {
            let col = if *is_m { [0, 240, 255] } else { [255, 0, 110] };
            sheet.draw_circle(*sx, *sy, 18, [22, 30, 48], col, 3);
            sheet.draw_text(sx - 6, sy - 3, cid, [238, 244, 255], 1);
            let coord = format!("({:+.1},{:+.1})MM", px, py);
            sheet.draw_text(sx + 22, sy - 3, &coord, [170, 190, 215], 1);
        }

        let bl_txt = format!(
            "MAX STEREO BASELINE: {:.2} MM | REF CAM: {}",
            max_bl, parsed.reference_camera
        );
        sheet.draw_text(x0 as i32 + 16, (y0 + hdr_h + tile_h - 58) as i32, &bl_txt, [0, 255, 159], 1);
    } else {
        sheet.draw_text(
            x0 as i32 + 24,
            cy,
            "NO 3D EXTRINSICS DECODED IN THIS LRI",
            [255, 158, 0],
            1,
        );
    }

    sheet.draw_text(
        x0 as i32 + 16,
        (y0 + hdr_h + tile_h - 36) as i32,
        "CYAN = FILTERLESS MONO IMX386 | MAGENTA = BAYER RGB IMX386",
        [180, 200, 225],
        1,
    );
    let fw_line = format!(
        "FW: {} | TOF: {} MM",
        if parsed.device_fw.is_empty() {
            "N/A"
        } else {
            &parsed.device_fw
        },
        parsed
            .tof_range_mm
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "N/A".into())
    );
    sheet.draw_text(
        x0 as i32 + 16,
        (y0 + hdr_h + tile_h - 18) as i32,
        &fw_line,
        [120, 140, 170],
        1,
    );

    sheet.save_png(out_path)
}

pub fn pick_d65_color(cal: Option<&CameraCalibration>) -> Option<&ColorCal> {
    let cal = cal?;
    cal.color
        .iter()
        .find(|c| c.illuminant == "D65")
        .or_else(|| cal.color.first())
}

pub fn unpack_lri(
    lri_path: &Path,
    out_dir: &Path,
    write_dngs: bool,
    write_previews: bool,
    save_npz: bool,
    apply_flip: bool,
) -> Result<CalibrationDoc> {
    let parsed = parse_lri_metadata(lri_path)?;
    fs::create_dir_all(out_dir)?;

    let fname = lri_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| lri_path.display().to_string());
    println!(
        "[*] LRI: {} | Model={} | Ref={} | Modules={}",
        fname,
        if parsed.device_model.is_empty() {
            "Nokia 9 PureView"
        } else {
            &parsed.device_model
        },
        parsed.reference_camera,
        parsed.frames.len()
    );

    let mut previews: Vec<(&ModuleFrame, RgbCanvas, FrameStats)> = Vec::new();
    let mut npz_arrays: BTreeMap<String, (usize, usize, Vec<u16>)> = BTreeMap::new();
    let mut manifest_frames: Vec<ManifestFrame> = Vec::new();

    for (idx, fr) in parsed.frames.iter().enumerate() {
        let role = if fr.is_mono { "mono" } else { "rgb" };
        let stem = format!("{}_{}_f{:02}", fr.camera_id, role, fr.frame_index);
        let (pixels, eff_red) = match unpack_raw_frame(lri_path, fr, apply_flip) {
            Ok(v) => v,
            Err(exc) => {
                eprintln!("  [!] Skipping {stem}: {exc}");
                continue;
            }
        };

        let p01 = percentile_u16(&pixels, 0.1) as u32;
        let black_lvl = if p01 >= 56 { 64 } else { p01 };
        let white_lvl = if fr.format_code == 7 { 1023 } else { (1 << 12) - 1 };

        let cal = parsed.calibrations.get(&fr.camera_id);
        let d65 = pick_d65_color(cal);
        let bayer_str = eff_red
            .map(|r| bayer_pattern_name(bayer_pattern_bytes(r)))
            .unwrap_or_else(|| "MONO".into());

        let min_v = *pixels.iter().min().unwrap_or(&0);
        let max_v = *pixels.iter().max().unwrap_or(&0);
        let mean_v =
            ((pixels.iter().map(|&v| v as u64).sum::<u64>() as f64 / pixels.len().max(1) as f64)
                * 100.0)
                .round()
                / 100.0;
        let p99_v = (percentile_u16(&pixels, 99.0) * 10.0).round() / 10.0;

        let stats = FrameStats {
            min: min_v,
            max: max_v,
            mean: mean_v,
            p99: p99_v,
            black_level: black_lvl,
            white_level: white_lvl,
            bayer: bayer_str.clone(),
        };

        let mut dng_file = None;
        if write_dngs {
            let dng_path = out_dir.join(format!("{stem}.dng"));
            let unique_model = format!("Nokia 9 PureView {} ({})", fr.camera_id, role.to_uppercase());
            write_dng(
                &dng_path,
                fr.width,
                fr.height,
                &pixels,
                &DngParams {
                    is_mono: fr.is_mono,
                    red_xy: eff_red,
                    black_level: black_lvl,
                    white_level: white_lvl,
                    color_matrix_d65: d65.and_then(|c| c.color_matrix),
                    forward_matrix_d65: d65.and_then(|c| c.forward_matrix),
                    rg_ratio: d65.and_then(|c| c.rg_ratio),
                    bg_ratio: d65.and_then(|c| c.bg_ratio),
                    make: if parsed.manufacturer.is_empty() {
                        "Nokia / Light"
                    } else {
                        &parsed.manufacturer
                    },
                    model: if parsed.device_model.is_empty() {
                        "Nokia 9 PureView"
                    } else {
                        &parsed.device_model
                    },
                    unique_model: &unique_model,
                },
            )?;
            dng_file = Some(format!("{stem}.dng"));
        }

        let mut preview_file = None;
        if write_previews {
            let prev_img = render_preview_image(
                fr.width,
                fr.height,
                &pixels,
                fr.is_mono,
                eff_red,
                black_lvl,
                white_lvl,
                d65.and_then(|c| c.rg_ratio),
                d65.and_then(|c| c.bg_ratio),
            );
            let prev_path = out_dir.join(format!("{stem}_preview.png"));
            prev_img.save_png(&prev_path)?;
            preview_file = Some(format!("{stem}_preview.png"));
            previews.push((fr, prev_img, stats.clone()));
        }

        if save_npz {
            npz_arrays.insert(stem.clone(), (fr.height, fr.width, pixels));
        }

        let exp_ms = fr.exposure_ns as f64 / 1e6;
        println!(
            "  [+] {:12} | {:18} | {}x{} | {:4} | exp={:6.2}ms gain={:4.2}x hall={:4} | mean={:6.1} -> {}",
            stem,
            fr.sensor_type,
            fr.width,
            fr.height,
            bayer_str,
            exp_ms,
            fr.analog_gain,
            fr.lens_position,
            stats.mean,
            dng_file
                .as_deref()
                .or(preview_file.as_deref())
                .unwrap_or("npz")
        );

        manifest_frames.push(ManifestFrame {
            index: idx,
            stem,
            camera_id: fr.camera_id.clone(),
            sensor_type: fr.sensor_type.clone(),
            is_mono: fr.is_mono,
            frame_index: fr.frame_index,
            width: fr.width,
            height: fr.height,
            format: fr.format_name.clone(),
            exposure_ns: fr.exposure_ns,
            analog_gain: fr.analog_gain,
            digital_gain: fr.digital_gain,
            lens_position: fr.lens_position,
            sensor_temp_c: fr.sensor_temp_c,
            hflip: fr.hflip,
            vflip: fr.vflip,
            bayer_pattern: bayer_str,
            disparity_focus_mm: fr.disparity_focus_mm,
            contrast_focus_mm: fr.contrast_focus_mm,
            stats,
            dng_file,
            preview_file,
        });
    }

    let mut contact_sheet_name = None;
    if write_previews && !previews.is_empty() {
        let cs_path = out_dir.join("contact_sheet.png");
        render_contact_sheet(&parsed, &previews, &cs_path)?;
        contact_sheet_name = Some("contact_sheet.png".into());
        println!("[+] Wrote 5-camera contact sheet -> {}", cs_path.display());
    }

    if save_npz && !npz_arrays.is_empty() {
        let npz_path = out_dir.join("raw_stack.npz");
        write_npz_u16(&npz_path, &npz_arrays)?;
        println!("[+] Wrote NumPy uint16 raw stack -> {}", npz_path.display());
    }

    let cal_doc = CalibrationDoc {
        source_lri: lri_path.display().to_string(),
        device_model: parsed.device_model,
        manufacturer: parsed.manufacturer,
        device_fw: parsed.device_fw,
        asic_fw: parsed.asic_fw,
        focal_length_mm: parsed.focal_length_mm,
        reference_camera: parsed.reference_camera,
        tof_range_mm: parsed.tof_range_mm,
        hw_sensors: parsed.hw_sensors,
        frames: manifest_frames,
        calibrations: parsed.calibrations,
        contact_sheet: contact_sheet_name,
    };

    let cal_path = out_dir.join("calibration.json");
    fs::write(&cal_path, serde_json::to_string_pretty(&cal_doc)?)?;
    println!("[+] Wrote optical calibration & telemetry -> {}", cal_path.display());
    Ok(cal_doc)
}
