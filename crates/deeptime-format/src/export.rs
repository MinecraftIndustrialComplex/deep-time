// SPDX-License-Identifier: MPL-2.0
//! Equirectangular GIS/heightmap/shaded-relief PNG and raw f32 exporters.

use std::f64::consts::PI;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct ColorStop {
    pub value: f32,
    pub rgb: [u8; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct ExportOptions {
    pub width: u32,
    pub height: u32,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            width: 1024,
            height: 512,
        }
    }
}

#[inline]
fn equirect_dir(x: u32, y: u32, w: u32, h: u32) -> [f64; 3] {
    let lon = ((x as f64 + 0.5) / w as f64) * 2.0 * PI - PI;
    let lat = 0.5 * PI - ((y as f64 + 0.5) / h as f64) * PI;
    let cl = lat.cos();
    [cl * lon.cos(), lat.sin(), cl * lon.sin()]
}

pub fn sample_color_ramp(value: f32, stops: &[ColorStop]) -> [u8; 3] {
    if stops.is_empty() {
        return [128, 128, 128];
    }
    if value <= stops[0].value {
        return stops[0].rgb;
    }
    for w in stops.windows(2) {
        if value <= w[1].value {
            let span = (w[1].value - w[0].value).max(1e-6);
            let t = ((value - w[0].value) / span).clamp(0.0, 1.0);
            return [
                (w[0].rgb[0] as f32 + t * (w[1].rgb[0] as f32 - w[0].rgb[0] as f32)) as u8,
                (w[0].rgb[1] as f32 + t * (w[1].rgb[1] as f32 - w[0].rgb[1] as f32)) as u8,
                (w[0].rgb[2] as f32 + t * (w[1].rgb[2] as f32 - w[0].rgb[2] as f32)) as u8,
            ];
        }
    }
    stops[stops.len() - 1].rgb
}

pub fn write_equirectangular_rgb_png<F>(
    path: &Path,
    opts: ExportOptions,
    mut sample_rgb: F,
) -> io::Result<()>
where
    F: FnMut([f64; 3]) -> [u8; 3],
{
    let mut pixels = vec![0u8; (opts.width * opts.height * 3) as usize];
    for y in 0..opts.height {
        for x in 0..opts.width {
            let rgb = sample_rgb(equirect_dir(x, y, opts.width, opts.height));
            let idx = ((y * opts.width + x) * 3) as usize;
            pixels[idx] = rgb[0];
            pixels[idx + 1] = rgb[1];
            pixels[idx + 2] = rgb[2];
        }
    }
    let file = File::create(path)?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, opts.width, opts.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| io::Error::other(e.to_string()))?;
    writer
        .write_image_data(&pixels)
        .map_err(|e| io::Error::other(e.to_string()))
}

pub fn write_equirectangular_png16<F>(
    path: &Path,
    opts: ExportOptions,
    min_val: f32,
    max_val: f32,
    mut sample_val: F,
) -> io::Result<()>
where
    F: FnMut([f64; 3]) -> f32,
{
    let span = (max_val - min_val).max(1e-6);
    let mut pixels = vec![0u8; (opts.width * opts.height * 2) as usize];
    for y in 0..opts.height {
        for x in 0..opts.width {
            let v = sample_val(equirect_dir(x, y, opts.width, opts.height));
            let norm = ((v - min_val) / span).clamp(0.0, 1.0);
            let u = (norm * 65535.0).round() as u16;
            let idx = ((y * opts.width + x) * 2) as usize;
            let be = u.to_be_bytes();
            pixels[idx] = be[0];
            pixels[idx + 1] = be[1];
        }
    }
    let file = File::create(path)?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, opts.width, opts.height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Sixteen);
    let mut writer = encoder
        .write_header()
        .map_err(|e| io::Error::other(e.to_string()))?;
    writer
        .write_image_data(&pixels)
        .map_err(|e| io::Error::other(e.to_string()))
}

pub fn write_equirectangular_f32_raw<F>(
    path: &Path,
    opts: ExportOptions,
    mut sample_val: F,
) -> io::Result<()>
where
    F: FnMut([f64; 3]) -> f32,
{
    let file = File::create(path)?;
    let mut w = BufWriter::new(file);
    for y in 0..opts.height {
        for x in 0..opts.width {
            let v = sample_val(equirect_dir(x, y, opts.width, opts.height));
            w.write_all(&v.to_le_bytes())?;
        }
    }
    w.flush()
}
