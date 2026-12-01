// SPDX-License-Identifier: MPL-2.0
//! DTB3: magic, u64 raw length, then independent 1 MiB LZ4 blocks, each
//! prefixed by its u64 compressed length. All integers are little endian.
//!
//! Blobs are content addressed by the SHA-256 of their raw bytes and are
//! verified in full (header, every block length, decompressed size, trailing
//! bytes and digest) on every read.

use deeptime_model::{ContentHash, DeepTimeError, DeepTimeResult, Sha256};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 4] = b"DTB3";
/// Raw bytes per independently compressed block.
const BLOCK_SIZE: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BlobRef {
    sha256: String,
    uncompressed_len: u64,
}

pub(super) fn sync_dir(path: &Path) -> DeepTimeResult<()> {
    Ok(File::open(path)?.sync_all()?)
}

/// Atomically replace `path`: write a sibling temporary file, fsync it, rename
/// it over the target and fsync the parent directory so the rename is durable.
///
/// All calls run under the archive's exclusive writer lock. A crash may leave
/// the temporary name in place; the next write truncates it, so it is never
/// observed as content. A failed write removes it before returning the error.
pub(super) fn publish(
    path: &Path,
    write: impl FnOnce(&mut File) -> DeepTimeResult<()>,
) -> DeepTimeResult<()> {
    let parent = path.parent().ok_or_else(|| {
        DeepTimeError::invalid_config(format!("{} has no parent directory", path.display()))
    })?;
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    let tmp = PathBuf::from(name);
    let written = File::create(&tmp)
        .map_err(DeepTimeError::from)
        .and_then(|mut file| {
            write(&mut file)?;
            file.flush()?;
            Ok(file.sync_all()?)
        })
        .and_then(|()| Ok(fs::rename(&tmp, path)?));
    if let Err(error) = written {
        // The temporary file is unreferenced either way. Removal only keeps
        // the archive tidy, so its own failure must not mask the real error.
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    sync_dir(parent)
}

/// Returns the shard directory and the blob path for a content hash.
fn location(root: &Path, hash: ContentHash) -> (PathBuf, PathBuf) {
    let hex = hash.to_hex();
    let shard = root.join("blobs").join(&hex[..2]);
    let path = shard.join(format!("{hex}.blob"));
    (shard, path)
}

/// Store `raw` once. An existing blob with the same hash is fully re-verified
/// instead of trusted, so a corrupt prior copy fails loudly.
pub(super) fn put(root: &Path, raw: &[u8]) -> DeepTimeResult<BlobRef> {
    let hash = ContentHash::of_bytes(raw);
    let (shard, path) = location(root, hash);
    let reference = BlobRef {
        sha256: hash.to_hex(),
        uncompressed_len: raw.len() as u64,
    };
    if path.try_exists()? {
        read_verified(root, hash, Some(reference.uncompressed_len), io::sink())?;
        return Ok(reference);
    }
    fs::create_dir_all(&shard)?;
    sync_dir(&root.join("blobs"))?;
    publish(&path, |file| {
        file.write_all(MAGIC)?;
        file.write_all(&reference.uncompressed_len.to_le_bytes())?;
        for chunk in raw.chunks(BLOCK_SIZE) {
            let compressed = lz4_flex::block::compress(chunk);
            file.write_all(&(compressed.len() as u64).to_le_bytes())?;
            file.write_all(&compressed)?;
        }
        Ok(())
    })?;
    Ok(reference)
}

pub(super) fn hash(reference: &BlobRef) -> DeepTimeResult<ContentHash> {
    ContentHash::from_hex(&reference.sha256).map_err(DeepTimeError::corrupt_archive)
}

pub(super) fn get(root: &Path, reference: &BlobRef) -> DeepTimeResult<Vec<u8>> {
    let mut raw = Vec::new();
    read_verified(
        root,
        hash(reference)?,
        Some(reference.uncompressed_len),
        &mut raw,
    )?;
    Ok(raw)
}

pub(super) fn get_hash(root: &Path, hash: ContentHash) -> DeepTimeResult<Vec<u8>> {
    let mut raw = Vec::new();
    read_verified(root, hash, None, &mut raw)?;
    Ok(raw)
}

fn read_exact_or_truncated(reader: &mut impl Read, buf: &mut [u8]) -> DeepTimeResult<()> {
    reader.read_exact(buf).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => DeepTimeError::corrupt_archive("truncated DTB3 blob"),
        _ => e.into(),
    })
}

/// Stream-decode a blob into `out`. Every allocation is bounded by one block,
/// so a corrupt length can never request more than ~1 MiB of memory.
fn read_verified(
    root: &Path,
    hash: ContentHash,
    expected_len: Option<u64>,
    mut out: impl Write,
) -> DeepTimeResult<()> {
    let corrupt = |reason: &str| DeepTimeError::corrupt_archive(format!("blob {hash}: {reason}"));
    let file = File::open(location(root, hash).1).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            corrupt("missing")
        } else {
            e.into()
        }
    })?;
    let mut reader = BufReader::new(file);
    let mut magic = [0; 4];
    let mut word = [0; 8];
    read_exact_or_truncated(&mut reader, &mut magic)?;
    read_exact_or_truncated(&mut reader, &mut word)?;
    let mut remaining = u64::from_le_bytes(word);
    if &magic != MAGIC || expected_len.is_some_and(|n| remaining != n) {
        return Err(corrupt("bad header or uncompressed length"));
    }
    let mut digest = Sha256::new();
    let mut compressed = Vec::new();
    let mut raw = Vec::new();
    while remaining > 0 {
        // Bounded by BLOCK_SIZE, so the cast cannot truncate.
        let block_len = remaining.min(BLOCK_SIZE as u64) as usize;
        read_exact_or_truncated(&mut reader, &mut word)?;
        let packed_len = u64::from_le_bytes(word);
        let max_packed = lz4_flex::block::get_maximum_output_size(block_len) as u64;
        if packed_len == 0 || packed_len > max_packed {
            return Err(corrupt("invalid LZ4 block length"));
        }
        compressed.resize(packed_len as usize, 0);
        read_exact_or_truncated(&mut reader, &mut compressed)?;
        raw.resize(block_len, 0);
        let actual = lz4_flex::block::decompress_into(&compressed, &mut raw)
            .map_err(|e| corrupt(&e.to_string()))?;
        if actual != block_len {
            return Err(corrupt("wrong decompressed block length"));
        }
        digest.update(&raw);
        out.write_all(&raw)?;
        remaining -= block_len as u64;
    }
    if reader.read(&mut word)? != 0 {
        return Err(corrupt("trailing data"));
    }
    if digest.finalize() != hash {
        return Err(corrupt("SHA-256 mismatch"));
    }
    Ok(())
}
