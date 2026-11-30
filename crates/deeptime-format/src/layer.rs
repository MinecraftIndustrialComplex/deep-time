// SPDX-License-Identifier: MPL-2.0
//! LZ4-compressed binary layer codec (`.dtl`) for cubed-sphere fields.

use std::fs;
use std::io;
use std::path::Path;

const LAYER_MAGIC: &[u8; 4] = b"DTLY";
const LAYER_VERSION: u16 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LayerDtype {
    F32 = 1,
    U16 = 2,
    U8 = 3,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayerData {
    F32(Vec<f32>),
    U16(Vec<u16>),
    U8(Vec<u8>),
}

impl LayerData {
    pub fn dtype(&self) -> LayerDtype {
        match self {
            LayerData::F32(_) => LayerDtype::F32,
            LayerData::U16(_) => LayerDtype::U16,
            LayerData::U8(_) => LayerDtype::U8,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            LayerData::F32(v) => v.len(),
            LayerData::U16(v) => v.len(),
            LayerData::U8(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub fn write_layer(path: &Path, face_res: usize, data: &LayerData) -> io::Result<()> {
    let expected = 6 * face_res * face_res;
    if data.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "layer length {} != 6 * {face_res}^2 ({expected})",
                data.len()
            ),
        ));
    }
    let raw: Vec<u8> = match data {
        LayerData::F32(v) => {
            let mut b = Vec::with_capacity(v.len() * 4);
            for &x in v {
                b.extend_from_slice(&x.to_le_bytes());
            }
            b
        }
        LayerData::U16(v) => {
            let mut b = Vec::with_capacity(v.len() * 2);
            for &x in v {
                b.extend_from_slice(&x.to_le_bytes());
            }
            b
        }
        LayerData::U8(v) => v.clone(),
    };

    let compressed = lz4_flex::block::compress_prepend_size(&raw);
    let mut out = Vec::with_capacity(16 + compressed.len());
    out.extend_from_slice(LAYER_MAGIC);
    out.extend_from_slice(&LAYER_VERSION.to_le_bytes());
    out.push(data.dtype() as u8);
    out.push(0u8);
    out.extend_from_slice(&(face_res as u32).to_le_bytes());
    out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    out.extend_from_slice(&compressed);
    fs::write(path, out)
}

pub fn read_layer(path: &Path) -> io::Result<(usize, LayerData)> {
    let bytes = fs::read(path)?;
    if bytes.len() < 16 || &bytes[0..4] != LAYER_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid DTLY header",
        ));
    }
    let ver = u16::from_le_bytes([bytes[4], bytes[5]]);
    if ver != LAYER_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported layer version {ver}"),
        ));
    }
    let dtype = match bytes[6] {
        1 => LayerDtype::F32,
        2 => LayerDtype::U16,
        3 => LayerDtype::U8,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown dtype {other}"),
            ));
        }
    };
    let face_res = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let payload_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    if bytes.len() < 16 + payload_len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated DTLY payload",
        ));
    }
    let raw = lz4_flex::block::decompress_size_prepended(&bytes[16..16 + payload_len])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

    let expected = 6 * face_res * face_res;
    let data = match dtype {
        LayerDtype::F32 => {
            if raw.len() != expected * 4 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "f32 length mismatch",
                ));
            }
            let (chunks, _) = raw.as_chunks::<4>();
            LayerData::F32(chunks.iter().map(|c| f32::from_le_bytes(*c)).collect())
        }
        LayerDtype::U16 => {
            if raw.len() != expected * 2 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "u16 length mismatch",
                ));
            }
            let (chunks, _) = raw.as_chunks::<2>();
            LayerData::U16(chunks.iter().map(|c| u16::from_le_bytes(*c)).collect())
        }
        LayerDtype::U8 => {
            if raw.len() != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "u8 length mismatch",
                ));
            }
            LayerData::U8(raw)
        }
    };
    Ok((face_res, data))
}
