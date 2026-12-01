// SPDX-License-Identifier: MPL-2.0
// Exact DataView decoder for DTVA v2 streams (deeptime-format v3 dtva.rs, deeptime-studio wire.rs).
//
// Layout (all integers and IEEE floats little endian):
//   header  "DTVA" | u16 version = 2 | planet_id[32] | realization_id[32] | catalog_digest[32]
//           | u64 base_epoch | u64 overlay_epoch | u64 section_count          (126 bytes)
//   pin     SHA-256 of the 126 header bytes                                    (32 bytes)
//   frame*  i64 cx | i64 cy | i64 cz | u8 tag | u64 payload_len | payload | digest[32]
//           digest = SHA-256(pin | u64 ordinal | 33 frame-header bytes | payload)
//   tags    0 Empty (len 0), 1 Uniform (one word), 2 Paletted (u64 count | count words |
//           4096 u8 indices), 3 Dense (4096 words)
//   word    u16 material_id | f32 ore_grade | u8 is_cave (0 or 1) | u64 formation_id  (15 bytes)
// Voxel order inside a section is x + 16 * (z + 16 * y). Empty is distinct from material 0.
// Section coordinates are [cx, y_base / 16, cz]. Material codes at or above FIRST_RESERVED_CODE
// are voxels without a catalog material (wire.rs RESERVED_CODES, also published in the schema).

export const MAGIC = "DTVA";
export const VERSION = 2;
export const HEADER_BYTES = 4 + 2 + 3 * 32 + 3 * 8;
export const FRAME_BYTES = 3 * 8 + 1 + 8;
export const WORD_BYTES = 15;
export const SECTION_VOLUME = 16 * 16 * 16;
export const ENCODING = Object.freeze({ EMPTY: 0, UNIFORM: 1, PALETTED: 2, DENSE: 3 });
export const ENCODING_NAMES = ["empty", "uniform", "paletted", "dense"];

/** Reserved non-catalog codes (wire.rs). The schema's voxel_wire_codes overrides names. */
export const RESERVED = Object.freeze({
  AIR: 0xffff,
  WATER: 0xfffe,
  FLUID_ICE: 0xfffd,
  SNOW: 0xfffc,
  BASEMENT: 0xfffb,
  MANTLE: 0xfffa,
  OUTER_CORE: 0xfff9,
  INNER_CORE: 0xfff8,
});
export const FIRST_RESERVED_CODE = RESERVED.INNER_CORE;

export class DtvaError extends Error {
  constructor(message) {
    super(message);
    this.name = "DtvaError";
  }
}

// ---------------------------------------------------------------------------------------------
// SHA-256 (FIPS 180-4), synchronous so digests are checked while decoding.
// ---------------------------------------------------------------------------------------------

const K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

/** SHA-256 of the concatenation of the given Uint8Array parts. */
export function sha256(...parts) {
  const total = parts.reduce((n, p) => n + p.length, 0);
  const padded = new Uint8Array((((total + 9 + 63) >> 6) << 6));
  let off = 0;
  for (const p of parts) {
    padded.set(p, off);
    off += p.length;
  }
  padded[total] = 0x80;
  const bits = total * 8;
  const dv = new DataView(padded.buffer);
  dv.setUint32(padded.length - 8, Math.floor(bits / 0x100000000));
  dv.setUint32(padded.length - 4, bits >>> 0);
  const h = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ]);
  const w = new Uint32Array(64);
  for (let blk = 0; blk < padded.length; blk += 64) {
    for (let t = 0; t < 16; t++) w[t] = dv.getUint32(blk + t * 4);
    for (let t = 16; t < 64; t++) {
      const a = w[t - 15];
      const b = w[t - 2];
      const s0 = ((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3);
      const s1 = ((b >>> 17) | (b << 15)) ^ ((b >>> 19) | (b << 13)) ^ (b >>> 10);
      w[t] = (w[t - 16] + s0 + w[t - 7] + s1) | 0;
    }
    let [a, b, c, d, e, f, g, hh] = h;
    for (let t = 0; t < 64; t++) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
      const ch = (e & f) ^ (~e & g);
      const t1 = (hh + S1 + ch + K[t] + w[t]) | 0;
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const t2 = (S0 + maj) | 0;
      hh = g;
      g = f;
      f = e;
      e = (d + t1) | 0;
      d = c;
      c = b;
      b = a;
      a = (t1 + t2) | 0;
    }
    h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
  }
  const out = new Uint8Array(32);
  const odv = new DataView(out.buffer);
  for (let i = 0; i < 8; i++) odv.setUint32(i * 4, h[i]);
  return out;
}

export const toHex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");

const equalBytes = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);

// ---------------------------------------------------------------------------------------------
// Voxel words and sections
// ---------------------------------------------------------------------------------------------

/** Decodes the 15-byte voxel word at byte offset off of a DataView. */
export function decodeWord(dv, off) {
  const cave = dv.getUint8(off + 6);
  if (cave > 1) throw new DtvaError("invalid DTVA voxel record");
  return {
    materialId: dv.getUint16(off, true),
    oreGrade: dv.getFloat32(off + 2, true),
    isCave: cave === 1,
    formationId: dv.getBigUint64(off + 7, true).toString(16).padStart(16, "0"),
  };
}

/** One decoded section. voxel(index) returns null for Empty or an out-of-range index. */
export class DtvaSection {
  constructor(coords, encoding, palette, indices) {
    this.coords = coords;
    this.encoding = encoding;
    this.palette = palette;
    this.indices = indices;
  }
  get yBase() {
    return this.coords[1] * 16;
  }
  voxel(index) {
    if (index < 0 || index >= SECTION_VOLUME || this.encoding === ENCODING.EMPTY) return null;
    if (this.encoding === ENCODING.UNIFORM) return this.palette[0];
    if (this.encoding === ENCODING.PALETTED) return this.palette[this.indices[index]];
    return this.palette[index];
  }
  voxelAt(x, y, z) {
    return this.voxel(x + 16 * (z + 16 * y));
  }
}

function readCoord(dv, off) {
  const v = dv.getBigInt64(off, true);
  if (v > BigInt(Number.MAX_SAFE_INTEGER) || v < BigInt(Number.MIN_SAFE_INTEGER)) {
    throw new DtvaError("DTVA section coordinate exceeds the exact JavaScript integer range");
  }
  return Number(v);
}

function validLength(tag, len) {
  switch (tag) {
    case 0: return len === 0;
    case 1: return len === WORD_BYTES;
    case 2: return len >= 8 + SECTION_VOLUME + 2 * WORD_BYTES && len <= 8 + SECTION_VOLUME + 256 * WORD_BYTES;
    case 3: return len === SECTION_VOLUME * WORD_BYTES;
    default: return false;
  }
}

/**
 * Decodes a complete standalone DTVA v2 stream. Every check of the Rust reader is applied:
 * magic, version, header digest, tag and payload length, frame digests, palette consistency,
 * voxel-record validity, exact section count and no trailing bytes. Throws DtvaError.
 */
export function decodeDtva(buffer, { verify = true } = {}) {
  const bytes = buffer instanceof Uint8Array ? buffer : new Uint8Array(buffer);
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (bytes.length < HEADER_BYTES + 32) throw new DtvaError("truncated DTVA stream");
  if (String.fromCharCode(...bytes.subarray(0, 4)) !== MAGIC) throw new DtvaError("invalid DTVA magic");
  const version = dv.getUint16(4, true);
  if (version !== VERSION) throw new DtvaError(`unsupported DTVA version ${version}`);
  const header = bytes.subarray(0, HEADER_BYTES);
  const pinHash = bytes.subarray(HEADER_BYTES, HEADER_BYTES + 32);
  if (verify && !equalBytes(sha256(header), pinHash)) throw new DtvaError("DTVA header digest mismatch");
  const count = dv.getBigUint64(6 + 96 + 16, true);
  if (count > 100000n) throw new DtvaError(`implausible DTVA section count ${count}`);
  const pin = {
    planetId: toHex(bytes.subarray(6, 38)),
    realizationId: toHex(bytes.subarray(38, 70)),
    catalogDigest: toHex(bytes.subarray(70, 102)),
    baseEpoch: dv.getBigUint64(102, true),
    overlayEpoch: dv.getBigUint64(110, true),
  };
  const sections = [];
  const tally = [0, 0, 0, 0];
  const ordinal = new Uint8Array(8);
  const odv = new DataView(ordinal.buffer);
  let off = HEADER_BYTES + 32;
  for (let n = 0; n < Number(count); n++) {
    if (off + FRAME_BYTES > bytes.length) throw new DtvaError("truncated DTVA stream");
    const coords = [readCoord(dv, off), readCoord(dv, off + 8), readCoord(dv, off + 16)];
    const tag = dv.getUint8(off + 24);
    const lenBig = dv.getBigUint64(off + 25, true);
    const len = Number(lenBig);
    if (!validLength(tag, len)) throw new DtvaError("invalid DTVA tag or frame length");
    const frame = bytes.subarray(off, off + FRAME_BYTES);
    const pStart = off + FRAME_BYTES;
    if (pStart + len + 32 > bytes.length) throw new DtvaError("truncated DTVA payload");
    const payload = bytes.subarray(pStart, pStart + len);
    const digest = bytes.subarray(pStart + len, pStart + len + 32);
    if (verify) {
      odv.setBigUint64(0, BigInt(n), true);
      if (!equalBytes(sha256(pinHash, ordinal, frame, payload), digest)) {
        throw new DtvaError(`DTVA section digest mismatch at ordinal ${n}`);
      }
    }
    let palette = [];
    let indices = null;
    if (tag === ENCODING.UNIFORM) {
      palette = [decodeWord(dv, pStart)];
    } else if (tag === ENCODING.PALETTED) {
      const pc = dv.getBigUint64(pStart, true);
      const entries = len - 8 - SECTION_VOLUME;
      if (entries % WORD_BYTES !== 0) throw new DtvaError("invalid DTVA voxel record");
      if (pc !== BigInt(entries / WORD_BYTES)) throw new DtvaError("invalid DTVA palette");
      for (let k = 0; k < entries / WORD_BYTES; k++) palette.push(decodeWord(dv, pStart + 8 + k * WORD_BYTES));
      indices = payload.subarray(8 + entries);
      for (let k = 0; k < SECTION_VOLUME; k++) {
        if (indices[k] >= palette.length) throw new DtvaError("invalid DTVA palette");
      }
    } else if (tag === ENCODING.DENSE) {
      for (let k = 0; k < SECTION_VOLUME; k++) palette.push(decodeWord(dv, pStart + k * WORD_BYTES));
    }
    tally[tag]++;
    sections.push(new DtvaSection(coords, tag, palette, indices));
    off = pStart + len + 32;
  }
  if (off !== bytes.length) throw new DtvaError("trailing DTVA data");
  return new DtvaChunk(version, pin, sections, tally, verify);
}

/** A decoded chunk column: sections ordered bottom to top as the server writes them. */
export class DtvaChunk {
  constructor(version, pin, sections, tally, verified) {
    this.version = version;
    this.pin = pin;
    this.sections = sections;
    this.sectionCount = sections.length;
    this.encodingTally = {
      empty: tally[0],
      uniform: tally[1],
      paletted: tally[2],
      dense: tally[3],
    };
    this.verified = verified;
    this.byYSection = new Map(sections.map((s) => [s.coords[1], s]));
    const ys = sections.map((s) => s.coords[1]);
    this.minY = ys.length ? Math.min(...ys) * 16 : 0;
    this.maxY = ys.length ? Math.max(...ys) * 16 + 15 : -1;
    this.cx = sections.length ? sections[0].coords[0] : 0;
    this.cz = sections.length ? sections[0].coords[2] : 0;
  }
  /**
   * Voxel at chunk-local (x, z) and absolute y. Returns null outside the column; an Empty
   * section yields { empty: true } so callers can draw air without inventing a material.
   */
  voxel(x, y, z) {
    const s = this.byYSection.get(Math.floor(y / 16));
    if (!s) return null;
    if (s.encoding === ENCODING.EMPTY) return EMPTY_VOXEL;
    return s.voxelAt(x, y - s.yBase, z);
  }
}

export const EMPTY_VOXEL = Object.freeze({ empty: true, materialId: RESERVED.AIR, oreGrade: 0, isCave: false, formationId: "0000000000000000" });

/** True when code is a reserved non-catalog code. */
export const isReserved = (code) => code >= FIRST_RESERVED_CODE;
