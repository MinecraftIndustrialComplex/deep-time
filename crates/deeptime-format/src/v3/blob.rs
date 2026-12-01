// SPDX-License-Identifier: MPL-2.0
//! DTB3: magic, u64 raw length, then independent 1 MiB LZ4 blocks, each
//! prefixed by its u64 compressed length. All integers are little endian.

use deeptime_model::{ContentHash, DeepTimeError, DeepTimeResult, Sha256};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const BLOCK: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BlobRef {
    sha256: String,
    uncompressed_len: u64,
}

pub(super) fn sync_dir(path: &Path) -> DeepTimeResult<()> {
    Ok(File::open(path)?.sync_all()?)
}

// All calls run under the archive's exclusive writer lock. A crash may leave
// the temporary name in place. Truncating it on the next write is safe.
pub(super) fn publish(
    path: &Path,
    write: impl FnOnce(&mut File) -> DeepTimeResult<()>,
) -> DeepTimeResult<()> {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    let tmp = PathBuf::from(name);
    let mut file = File::create(&tmp)?;
    write(&mut file)?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)?;
    sync_dir(path.parent().expect("archive file has a parent"))
}

fn location(root: &Path, hash: ContentHash) -> PathBuf {
    let hex = hash.to_hex();
    root.join("blobs")
        .join(&hex[..2])
        .join(format!("{hex}.blob"))
}

pub(super) fn put(root: &Path, raw: &[u8]) -> DeepTimeResult<BlobRef> {
    let hash = ContentHash::of_bytes(raw);
    let path = location(root, hash);
    let reference = BlobRef {
        sha256: hash.to_hex(),
        uncompressed_len: raw.len() as u64,
    };
    if path.try_exists()? {
        decode(root, hash, Some(reference.uncompressed_len), io::sink())?;
    } else {
        fs::create_dir_all(path.parent().unwrap())?;
        sync_dir(&root.join("blobs"))?;
        publish(&path, |file| {
            file.write_all(b"DTB3")?;
            file.write_all(&reference.uncompressed_len.to_le_bytes())?;
            for chunk in raw.chunks(BLOCK) {
                let compressed = lz4_flex::block::compress(chunk);
                file.write_all(&(compressed.len() as u64).to_le_bytes())?;
                file.write_all(&compressed)?;
            }
            Ok(())
        })?;
    }
    Ok(reference)
}

pub(super) fn hash(reference: &BlobRef) -> DeepTimeResult<ContentHash> {
    ContentHash::from_hex(&reference.sha256).map_err(DeepTimeError::corrupt_archive)
}

pub(super) fn get(root: &Path, reference: &BlobRef) -> DeepTimeResult<Vec<u8>> {
    let mut raw = Vec::new();
    decode(
        root,
        hash(reference)?,
        Some(reference.uncompressed_len),
        &mut raw,
    )?;
    Ok(raw)
}

pub(super) fn get_hash(root: &Path, hash: ContentHash) -> DeepTimeResult<Vec<u8>> {
    let mut raw = Vec::new();
    decode(root, hash, None, &mut raw)?;
    Ok(raw)
}

fn decode(
    root: &Path,
    hash: ContentHash,
    length: Option<u64>,
    mut out: impl Write,
) -> DeepTimeResult<()> {
    let corrupt = |reason: &str| DeepTimeError::corrupt_archive(format!("blob {hash}: {reason}"));
    let file = File::open(location(root, hash)).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            corrupt("missing")
        } else {
            e.into()
        }
    })?;
    let mut reader = BufReader::new(file);
    fn exact(reader: &mut impl Read, buf: &mut [u8]) -> DeepTimeResult<()> {
        reader.read_exact(buf).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => DeepTimeError::corrupt_archive("truncated DTB3 blob"),
            _ => e.into(),
        })
    }
    let mut magic = [0; 4];
    let mut word = [0; 8];
    exact(&mut reader, &mut magic)?;
    exact(&mut reader, &mut word)?;
    let mut remaining = u64::from_le_bytes(word);
    if &magic != b"DTB3" || length.is_some_and(|n| remaining != n) {
        return Err(corrupt("bad header or uncompressed length"));
    }
    let mut digest = Sha256::new();
    while remaining > 0 {
        let n = remaining.min(BLOCK as u64) as usize;
        exact(&mut reader, &mut word)?;
        let packed = u64::from_le_bytes(word);
        if packed == 0 || packed > lz4_flex::block::get_maximum_output_size(n) as u64 {
            return Err(corrupt("invalid LZ4 block length"));
        }
        let mut compressed = vec![0; packed as usize];
        exact(&mut reader, &mut compressed)?;
        let mut raw = vec![0; n];
        let actual = lz4_flex::block::decompress_into(&compressed, &mut raw)
            .map_err(|e| corrupt(&e.to_string()))?;
        if actual != n {
            return Err(corrupt("wrong decompressed block length"));
        }
        digest.update(&raw);
        out.write_all(&raw)?;
        remaining -= n as u64;
    }
    if reader.read(&mut word)? != 0 || digest.finalize() != hash {
        return Err(corrupt("trailing data or SHA-256 mismatch"));
    }
    Ok(())
}
