// SPDX-License-Identifier: MPL-2.0
//! DTVA v2. All integers and IEEE floats are little endian. The header
//! contains the pin and a u64 section count. A frame contains three i64
//! section coordinates, a tag, a u64 payload length and the payload. Each
//! frame digest covers the header digest, ordinal, frame header and payload.
//! Voxel order is x + 16 * (z + 16 * y). Empty is distinct from material 0.

use deeptime_model::{
    CatalogDigest, ContentHash, DeepTimeError, DeepTimeResult, MaterialId, PlanetId, PlanetView,
    RealizationId, Sha256, StableId,
};
use std::collections::HashMap;
use std::io::{self, Read, Write};

pub const SECTION_VOLUME: usize = 16 * 16 * 16;
const WORD: usize = 15;
const HEADER: usize = 4 + 2 + 3 * 32 + 3 * 8;
const FRAME: usize = 3 * 8 + 1 + 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voxel {
    pub material_id: MaterialId,
    pub ore_grade: f32,
    pub is_cave: bool,
    pub formation_id: StableId,
}

impl Voxel {
    fn encode(self) -> [u8; WORD] {
        let mut b = [0; WORD];
        b[..2].copy_from_slice(&self.material_id.0.to_le_bytes());
        b[2..6].copy_from_slice(&self.ore_grade.to_le_bytes());
        b[6] = self.is_cave.into();
        b[7..].copy_from_slice(&self.formation_id.0.to_le_bytes());
        b
    }
    fn decode(b: &[u8; WORD]) -> Self {
        Self {
            material_id: MaterialId(u16::from_le_bytes(b[..2].try_into().unwrap())),
            ore_grade: f32::from_le_bytes(b[2..6].try_into().unwrap()),
            is_cave: b[6] == 1,
            formation_id: StableId(u64::from_le_bytes(b[7..].try_into().unwrap())),
        }
    }
}

pub enum SectionBlocks<'a> {
    Empty,
    Uniform(Voxel),
    Voxels(&'a [Voxel; SECTION_VOLUME]),
    /// Forward the validated wire payload directly to another stream.
    Encoded(&'a Section<'a>),
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
#[repr(u8)]
pub enum Encoding {
    Empty = 0,
    Uniform = 1,
    Paletted = 2,
    Dense = 3,
}

pub struct DtvaWriter<W> {
    writer: W,
    pin_hash: ContentHash,
    count: u64,
    ordinal: u64,
    payload: Vec<u8>,
    failed: bool,
}

impl<W: Write> DtvaWriter<W> {
    pub fn new(mut writer: W, pin: PlanetView, count: u64) -> DeepTimeResult<Self> {
        let mut header = Vec::with_capacity(HEADER);
        header.extend_from_slice(b"DTVA");
        header.extend_from_slice(&2u16.to_le_bytes());
        for h in [pin.planet_id.0, pin.realization_id.0, pin.catalog_digest.0] {
            header.extend_from_slice(&h.0);
        }
        for n in [pin.base_epoch, pin.overlay_epoch, count] {
            header.extend_from_slice(&n.to_le_bytes());
        }
        let pin_hash = ContentHash::of_bytes(&header);
        writer.write_all(&header)?;
        writer.write_all(&pin_hash.0)?;
        Ok(Self {
            writer,
            pin_hash,
            count,
            ordinal: 0,
            payload: Vec::new(),
            failed: false,
        })
    }

    pub fn write_section(
        &mut self,
        coords: [i64; 3],
        blocks: SectionBlocks<'_>,
    ) -> DeepTimeResult<()> {
        if self.failed || self.ordinal == self.count {
            return Err(DeepTimeError::invalid_config(
                "DTVA writer failed or section count exhausted",
            ));
        }
        self.payload.clear();
        let (encoding, payload): (_, &[u8]) = match blocks {
            SectionBlocks::Empty => (Encoding::Empty, &[]),
            SectionBlocks::Uniform(v) => {
                self.payload.extend_from_slice(&v.encode());
                (Encoding::Uniform, &self.payload)
            }
            SectionBlocks::Voxels(voxels) => {
                (encode_voxels(voxels, &mut self.payload), &self.payload)
            }
            SectionBlocks::Encoded(section) => (section.encoding(), section.payload),
        };
        let mut frame = [0; FRAME];
        for (word, c) in frame[..24].as_chunks_mut::<8>().0.iter_mut().zip(coords) {
            word.copy_from_slice(&c.to_le_bytes());
        }
        frame[24] = encoding as u8;
        frame[25..].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        let digest = frame_hash(self.pin_hash, self.ordinal, &frame, payload);
        self.failed = true;
        self.writer.write_all(&frame)?;
        self.writer.write_all(payload)?;
        self.writer.write_all(&digest.0)?;
        self.failed = false;
        self.ordinal += 1;
        Ok(())
    }

    pub fn finish(mut self) -> DeepTimeResult<W> {
        if self.failed || self.ordinal != self.count {
            return Err(DeepTimeError::invalid_config("incomplete DTVA stream"));
        }
        self.writer.flush()?;
        Ok(self.writer)
    }
}

fn encode_voxels(voxels: &[Voxel; SECTION_VOLUME], out: &mut Vec<u8>) -> Encoding {
    let first = voxels[0].encode();
    if voxels.iter().all(|v| v.encode() == first) {
        out.extend_from_slice(&first);
        return Encoding::Uniform;
    }
    let mut palette = HashMap::new();
    let mut indices = [0; SECTION_VOLUME];
    out.extend_from_slice(&[0; 8]);
    for (index, v) in indices.iter_mut().zip(voxels) {
        let word = v.encode();
        let next = palette.len();
        match palette.entry(word) {
            std::collections::hash_map::Entry::Occupied(e) => *index = *e.get(),
            std::collections::hash_map::Entry::Vacant(e) if next < 256 => {
                *index = *e.insert(next as u8);
                out.extend_from_slice(&word);
            }
            _ => {
                out.clear();
                out.extend(voxels.iter().flat_map(|v| v.encode()));
                return Encoding::Dense;
            }
        }
    }
    out[..8].copy_from_slice(&(palette.len() as u64).to_le_bytes());
    out.extend_from_slice(&indices);
    Encoding::Paletted
}

fn frame_hash(pin: ContentHash, ordinal: u64, frame: &[u8; FRAME], payload: &[u8]) -> ContentHash {
    let mut h = Sha256::new();
    h.update_hash(pin);
    h.update_u64(ordinal);
    h.update(frame);
    h.update(payload);
    h.finalize()
}

/// A borrowed, validated section. Random access decodes at most one voxel.
/// Empty and uniform frames require no per-voxel storage or expansion.
#[derive(Debug)]
pub struct Section<'a> {
    pub coords: [i64; 3],
    blocks: Blocks<'a>,
    payload: &'a [u8],
}

#[derive(Debug)]
enum Blocks<'a> {
    Empty,
    Uniform(Voxel),
    Paletted(&'a [[u8; WORD]], &'a [u8]),
    Dense(&'a [[u8; WORD]]),
}

impl Section<'_> {
    pub fn encoding(&self) -> Encoding {
        match self.blocks {
            Blocks::Empty => Encoding::Empty,
            Blocks::Uniform(_) => Encoding::Uniform,
            Blocks::Paletted(..) => Encoding::Paletted,
            Blocks::Dense(_) => Encoding::Dense,
        }
    }
    /// None for an empty section or an index outside the section.
    pub fn voxel(&self, index: usize) -> Option<Voxel> {
        if index >= SECTION_VOLUME {
            return None;
        }
        match self.blocks {
            Blocks::Empty => None,
            Blocks::Uniform(v) => Some(v),
            Blocks::Paletted(words, indices) => {
                Some(Voxel::decode(&words[indices[index] as usize]))
            }
            Blocks::Dense(words) => Some(Voxel::decode(&words[index])),
        }
    }
}

pub struct DtvaReader<R> {
    reader: R,
    pin: PlanetView,
    pin_hash: ContentHash,
    count: u64,
    ordinal: u64,
    payload: Vec<u8>,
    failed: bool,
}

fn exact<const N: usize>(r: &mut impl Read) -> DeepTimeResult<[u8; N]> {
    let mut b = [0; N];
    read_bytes(r, &mut b)?;
    Ok(b)
}
fn read_bytes(r: &mut impl Read, b: &mut [u8]) -> DeepTimeResult<()> {
    r.read_exact(b).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => DeepTimeError::corrupt_archive("truncated DTVA stream"),
        _ => e.into(),
    })
}

impl<R: Read> DtvaReader<R> {
    pub fn new(mut reader: R) -> DeepTimeResult<Self> {
        let header: [u8; HEADER] = exact(&mut reader)?;
        if &header[..4] != b"DTVA" {
            return Err(DeepTimeError::corrupt_archive("invalid DTVA magic"));
        }
        if header[4..6] != 2u16.to_le_bytes() {
            return Err(DeepTimeError::unsupported_version(
                "unsupported DTVA version",
            ));
        }
        let pin_hash = ContentHash::of_bytes(&header);
        if exact::<32>(&mut reader)? != pin_hash.0 {
            return Err(DeepTimeError::corrupt_archive(
                "DTVA header digest mismatch",
            ));
        }
        let mut data = &header[6..];
        let pin = PlanetView {
            planet_id: PlanetId(ContentHash(exact(&mut data)?)),
            realization_id: RealizationId(ContentHash(exact(&mut data)?)),
            catalog_digest: CatalogDigest(ContentHash(exact(&mut data)?)),
            base_epoch: u64::from_le_bytes(exact(&mut data)?),
            overlay_epoch: u64::from_le_bytes(exact(&mut data)?),
        };
        let count = u64::from_le_bytes(exact(&mut data)?);
        Ok(Self {
            reader,
            pin,
            pin_hash,
            count,
            ordinal: 0,
            payload: Vec::new(),
            failed: false,
        })
    }

    pub fn pin(&self) -> PlanetView {
        self.pin
    }
    pub fn section_count(&self) -> u64 {
        self.count
    }

    /// Read through None to verify the end of this standalone stream.
    pub fn next_section(&mut self) -> DeepTimeResult<Option<Section<'_>>> {
        let Some((frame, len)) = self.begin_frame()? else {
            return Ok(None);
        };
        self.payload.resize(len, 0);
        read_bytes(&mut self.reader, &mut self.payload)?;
        let section = verified_section(
            &frame,
            &self.payload,
            exact(&mut self.reader)?,
            self.pin_hash,
            self.ordinal,
        )?;
        self.ordinal += 1;
        self.failed = false;
        Ok(Some(section))
    }

    fn begin_frame(&mut self) -> DeepTimeResult<Option<([u8; FRAME], usize)>> {
        if self.failed {
            return Err(DeepTimeError::corrupt_archive("failed DTVA reader"));
        }
        self.failed = true;
        if self.ordinal == self.count {
            if self.reader.read(&mut [0])? != 0 {
                return Err(DeepTimeError::corrupt_archive("trailing DTVA data"));
            }
            self.failed = false;
            return Ok(None);
        }
        let frame: [u8; FRAME] = exact(&mut self.reader)?;
        let len = u64::from_le_bytes(frame[25..].try_into().unwrap());
        let valid_length = match frame[24] {
            0 => len == 0,
            1 => len == WORD as u64,
            2 => (8 + SECTION_VOLUME as u64 + 2 * WORD as u64
                ..=8 + SECTION_VOLUME as u64 + 256 * WORD as u64)
                .contains(&len),
            3 => len == (SECTION_VOLUME * WORD) as u64,
            _ => false,
        };
        if !valid_length {
            return Err(DeepTimeError::corrupt_archive(
                "invalid DTVA tag or frame length",
            ));
        }
        Ok(Some((frame, len as usize)))
    }
}

impl<'a> DtvaReader<&'a [u8]> {
    /// Borrow encoded voxel records directly from an in-memory or mapped file.
    /// Previous sections can be retained while advancing to the next frame.
    pub fn next_borrowed_section(&mut self) -> DeepTimeResult<Option<Section<'a>>> {
        let Some((frame, len)) = self.begin_frame()? else {
            return Ok(None);
        };
        let payload = self
            .reader
            .split_off(..len)
            .ok_or_else(|| DeepTimeError::corrupt_archive("truncated DTVA payload"))?;
        let section = verified_section(
            &frame,
            payload,
            exact(&mut self.reader)?,
            self.pin_hash,
            self.ordinal,
        )?;
        self.ordinal += 1;
        self.failed = false;
        Ok(Some(section))
    }
}

fn verified_section<'a>(
    frame: &[u8; FRAME],
    payload: &'a [u8],
    expected: [u8; 32],
    pin: ContentHash,
    ordinal: u64,
) -> DeepTimeResult<Section<'a>> {
    if expected != frame_hash(pin, ordinal, frame, payload).0 {
        return Err(DeepTimeError::corrupt_archive(
            "DTVA section digest mismatch",
        ));
    }
    let mut words = &frame[..24];
    let coords = [
        i64::from_le_bytes(exact(&mut words)?),
        i64::from_le_bytes(exact(&mut words)?),
        i64::from_le_bytes(exact(&mut words)?),
    ];
    Ok(Section {
        coords,
        blocks: parse_blocks(frame[24], payload)?,
        payload,
    })
}

fn parse_blocks(tag: u8, data: &[u8]) -> DeepTimeResult<Blocks<'_>> {
    fn words(data: &[u8]) -> DeepTimeResult<&[[u8; WORD]]> {
        let (words, rest) = data.as_chunks::<WORD>();
        if !rest.is_empty() || words.iter().any(|v| v[6] > 1) {
            return Err(DeepTimeError::corrupt_archive("invalid DTVA voxel record"));
        }
        Ok(words)
    }
    match tag {
        0 => Ok(Blocks::Empty),
        1 => Ok(Blocks::Uniform(Voxel::decode(&words(data)?[0]))),
        2 => {
            let count = u64::from_le_bytes(data[..8].try_into().unwrap());
            let (entries, indices) = data[8..].split_at(data.len() - 8 - SECTION_VOLUME);
            let palette = words(entries)?;
            if count != palette.len() as u64 || indices.iter().any(|&i| u64::from(i) >= count) {
                return Err(DeepTimeError::corrupt_archive("invalid DTVA palette"));
            }
            Ok(Blocks::Paletted(palette, indices))
        }
        3 => Ok(Blocks::Dense(words(data)?)),
        _ => Err(DeepTimeError::corrupt_archive("unknown DTVA frame tag")),
    }
}
