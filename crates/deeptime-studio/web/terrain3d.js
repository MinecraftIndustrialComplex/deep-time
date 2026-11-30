// In-game 3D terrain diorama: voxel (Minecraft) or smooth (Distant Horizons) rendering of a
// synthesized /terrain patch, with daylight sky, shadows, water, trees and geological cutaway walls.
//
// World units are Minecraft blocks: x = east, z = south, y = up. Vertical exaggeration is
// applied in the vertex shaders around sea level, so the slider never rebuilds geometry.

import { createProgram, resizeCanvas, mat4, hexToRgb, clamp } from './gl.js';
import { b64ToBytes, b64ToF32 } from './api.js';

export const KOPPEN_NAMES = [
  'Ocean', 'Tropical Rainforest', 'Tropical Savanna', 'Arid Desert', 'Semi-Arid Steppe',
  'Temperate Oceanic', 'Mediterranean', 'Continental', 'Subarctic Taiga', 'Tundra', 'Ice Cap', 'Barren',
];

// Minecraft-ish top colors per Koppen code (sRGB).
const BIOME_TOP = [
  [196, 182, 140], // 0 ocean (seabed)
  [62, 150, 44], // 1 rainforest
  [168, 166, 74], // 2 savanna
  [222, 204, 142], // 3 desert
  [160, 160, 86], // 4 steppe
  [92, 164, 58], // 5 oceanic
  [142, 166, 76], // 6 mediterranean
  [104, 158, 60], // 7 continental
  [78, 122, 64], // 8 taiga
  [140, 150, 108], // 9 tundra
  [234, 242, 248], // 10 ice cap
  [138, 126, 118], // 11 barren
];
// Tree density (expected trees per 40 blocks^2) and kind per Koppen code.
const BIOME_TREES = [
  [0, null], [0.95, 'jungle'], [0.12, 'acacia'], [0.035, 'cactus'], [0.06, 'shrub'],
  [0.5, 'oak'], [0.2, 'oak'], [0.55, 'birchoak'], [0.65, 'spruce'], [0.04, 'shrub'], [0, null], [0, null],
];

export const TIMES = {
  morning: { label: 'Morning', elev: 16, az: 112, sun: [1.0, 0.86, 0.7], int: 2.5, zenith: [0.3, 0.52, 0.84], horizon: [0.9, 0.86, 0.82], skyAmb: [0.5, 0.6, 0.78], ground: [0.36, 0.32, 0.27] },
  noon: { label: 'Noon', elev: 52, az: 200, sun: [1.0, 0.97, 0.92], int: 2.9, zenith: [0.2, 0.45, 0.86], horizon: [0.78, 0.87, 0.96], skyAmb: [0.5, 0.62, 0.82], ground: [0.36, 0.33, 0.28] },
  golden: { label: 'Golden Hour', elev: 9, az: 245, sun: [1.0, 0.72, 0.44], int: 2.6, zenith: [0.27, 0.43, 0.74], horizon: [1.0, 0.8, 0.58], skyAmb: [0.46, 0.5, 0.68], ground: [0.4, 0.3, 0.22] },
  dusk: { label: 'Dusk', elev: 3, az: 272, sun: [1.0, 0.5, 0.32], int: 1.7, zenith: [0.14, 0.19, 0.4], horizon: [0.95, 0.58, 0.44], skyAmb: [0.3, 0.32, 0.5], ground: [0.22, 0.17, 0.16] },
};

const SEA = 128;
const BLOCKS_PER_DEG = 65536 / 360;
const STRIDE = 28; // pos(3f) top(1f) col(4ub) col2(4ub) nrm(4b)

// ---------------------------------------------------------------- shaders
const COMMON_FS_HEAD = `#version 300 es
precision highp float;
precision highp sampler2DShadow;
uniform vec3 uSunDir, uSunCol, uSkyAmb, uGroundAmb, uHorizon;
uniform float uFogDen, uTime, uVoxel, uCutaway, uExposure;
uniform sampler2DShadow uShadowMap;
float h3(vec3 p){ p = fract(p*0.1031); p += dot(p, p.yzx + 33.33); return fract((p.x + p.y) * p.z); }
float vnoise(vec2 p){ vec2 i=floor(p), f=fract(p); f=f*f*(3.0-2.0*f);
  float a=h3(vec3(i,1.7)), b=h3(vec3(i+vec2(1,0),1.7)), c=h3(vec3(i+vec2(0,1),1.7)), d=h3(vec3(i+vec2(1,1),1.7));
  return mix(mix(a,b,f.x), mix(c,d,f.x), f.y); }
vec3 aces(vec3 x){ return clamp((x*(2.51*x+0.03))/(x*(2.43*x+0.59)+0.14), 0.0, 1.0); }
vec3 fogColor(vec3 vd){ float s = pow(max(dot(vd, uSunDir), 0.0), 6.0); return mix(uHorizon, uHorizon*0.6 + uSunCol*0.45, s*0.6); }
float shadowAt(vec4 sp){
  vec3 s = sp.xyz / sp.w * 0.5 + 0.5;
  if (s.x < 0.0 || s.x > 1.0 || s.y < 0.0 || s.y > 1.0 || s.z > 1.0) return 1.0;
  vec2 ts = 1.0 / vec2(textureSize(uShadowMap, 0));
  float acc = 0.0;
  for (int i = -1; i <= 1; i++) for (int j = -1; j <= 1; j++)
    acc += texture(uShadowMap, vec3(s.xy + vec2(float(i), float(j)) * ts * 1.2, s.z - 0.0012));
  return acc / 9.0;
}
vec3 finish(vec3 lin, vec3 eyeVec){
  vec3 c = pow(aces(lin * uExposure), vec3(1.0/2.2));
  float d = length(eyeVec);
  float f = 1.0 - exp(-pow(d * uFogDen, 1.6));
  return mix(c, fogColor(eyeVec / max(d, 1e-3)), clamp(f, 0.0, 0.92));
}
`;

const SURFACE_FS = COMMON_FS_HEAD + `
in vec3 v_world; in vec3 v_nrm; in vec4 v_col; in vec4 v_col2; in float v_top; in float v_ao;
in vec3 v_eyeVec; in vec4 v_shadow;
out vec4 o;
void main(){
  int mat = int(v_col.a * 255.0 + 0.5);
  vec3 N = normalize(v_nrm);
  vec3 an = abs(N);
  vec2 fp = an.y > 0.5 ? v_world.xz : (an.x > an.z ? v_world.zy : v_world.xy);
  vec3 bp = floor(v_world - N * 0.02);
  float pxb = 1.0 / max(length(fwidth(fp)), 1e-4); // screen pixels per block
  vec3 alb = v_col.rgb;
  vec3 emis = vec3(0.0);
  float spec = 0.0;

  if (mat == 1) { // cliff / column side
    float d = v_top - v_world.y;
    int soil = int(v_col2.a * 255.0 + 0.5);
    float band = h3(vec3(3.1, floor(v_world.y / 3.0), 7.0));
    vec3 rock = v_col.rgb * (0.8 + 0.3 * band);
    alb = rock;
    if (soil == 1) { if (d < 1.0) alb = v_col2.rgb; else if (d < 4.0) alb = vec3(0.53, 0.38, 0.26); }
    else if (soil == 2) { if (d < 4.0) alb = v_col2.rgb * 0.96; else if (d < 7.0) alb = v_col2.rgb * 0.82; }
    else if (soil == 3) { if (d < 1.0) alb = v_col2.rgb; else if (d < 2.0) alb = mix(v_col2.rgb, rock, 0.55); }
  } else if (mat == 6) { // cutaway strata wall
    float band = h3(vec3(1.3, floor(v_world.y / 2.0), 5.0));
    alb = (uCutaway > 0.5 ? v_col.rgb : v_col2.rgb) * (0.84 + 0.22 * band);
  } else if (mat == 7) { // cave void in cutaway
    if (uCutaway > 0.5) {
      float r = vnoise(fp * 0.35);
      alb = mix(vec3(0.04, 0.035, 0.04), vec3(0.12, 0.1, 0.1), r);
    } else alb = v_col2.rgb * 0.9;
  } else if (mat == 2) { // river surface
    float w = vnoise(fp * 0.5 + vec2(uTime * 0.6, uTime * 0.25));
    alb = mix(vec3(0.16, 0.42, 0.66), vec3(0.32, 0.62, 0.82), w);
    spec = 0.6;
    emis = vec3(0.02, 0.05, 0.08);
  } else if (mat == 3) { // fantasy vein
    float pulse = 0.55 + 0.45 * sin(uTime * 2.0 + h3(bp) * 6.28);
    emis = v_col.rgb * v_col.rgb * 1.4 * pulse;
  } else if (mat == 8) { // snow / ice
    spec = 0.25;
  } else if (mat == 4) { // leaves
    float holes = h3(floor(v_world * 4.0) + 0.5);
    alb *= mix(1.0, 0.72 + 0.4 * holes, smoothstep(6.0, 18.0, pxb));
  } else if (mat == 5) { // bark
    float streak = h3(vec3(floor(fp.x * 8.0), 0.0, bp.x + bp.z));
    alb *= mix(1.0, 0.8 + 0.3 * streak, smoothstep(6.0, 18.0, pxb));
  }

  // Minecraft-style block texture: per-block tone, 8x8 texel noise and subtle block seams.
  if (uVoxel > 0.5) {
    float hb = h3(bp + 0.37);
    alb *= 0.94 + 0.12 * hb * smoothstep(1.0, 3.0, pxb);
    float tx = h3(vec3(floor(fp * 8.0), dot(bp, vec3(1.0, 57.0, 113.0))));
    alb *= mix(1.0, 0.9 + 0.2 * tx, smoothstep(14.0, 30.0, pxb));
    vec2 f = fract(fp);
    float e = min(min(f.x, 1.0 - f.x), min(f.y, 1.0 - f.y));
    alb *= 1.0 - 0.13 * (1.0 - smoothstep(0.0, 0.07, e)) * smoothstep(4.0, 10.0, pxb);
  } else {
    alb *= 0.93 + 0.14 * vnoise(v_world.xz * 0.12);
  }

  vec3 lin = pow(clamp(alb, 0.0, 1.0), vec3(2.2));
  float sh = shadowAt(v_shadow);
  float diff = max(dot(N, uSunDir), 0.0);
  vec3 hemi = mix(uGroundAmb, uSkyAmb, N.y * 0.5 + 0.5);
  vec3 c = lin * (hemi * (0.35 + 0.65 * v_ao) + uSunCol * diff * sh);
  if (spec > 0.0) {
    vec3 V = normalize(-v_eyeVec);
    vec3 H = normalize(V + uSunDir);
    c += uSunCol * spec * pow(max(dot(N, H), 0.0), 60.0) * sh;
  }
  c += emis;
  o = vec4(finish(c, v_eyeVec), 1.0);
}
`;

const TERRAIN_VS = `#version 300 es
precision highp float;
layout(location=0) in vec3 a_pos;
layout(location=1) in float a_top;
layout(location=2) in vec4 a_col;
layout(location=3) in vec4 a_col2;
layout(location=4) in vec4 a_nrm;
uniform mat4 uViewProj, uLightVP;
uniform vec3 uEye;
uniform float uSea, uExag, uBias;
out vec3 v_world; out vec3 v_nrm; out vec4 v_col; out vec4 v_col2; out float v_top; out float v_ao;
out vec3 v_eyeVec; out vec4 v_shadow;
void main(){
  vec3 p = vec3(a_pos.x, uSea + (a_pos.y - uSea) * uExag, a_pos.z);
  vec3 n = normalize(vec3(a_nrm.x, a_nrm.y / uExag, a_nrm.z));
  v_world = a_pos; v_nrm = n; v_col = a_col; v_col2 = a_col2; v_top = a_top;
  v_ao = clamp(a_nrm.w, 0.0, 1.0);
  v_eyeVec = p - uEye;
  v_shadow = uLightVP * vec4(p + n * uBias, 1.0);
  gl_Position = uViewProj * vec4(p, 1.0);
}
`;

const TREE_VS = `#version 300 es
precision highp float;
layout(location=0) in vec3 a_pos;
layout(location=1) in vec3 a_nrm;
layout(location=2) in vec3 i_base;
layout(location=3) in vec3 i_center;
layout(location=4) in vec3 i_size;
layout(location=5) in vec4 i_col;
uniform mat4 uViewProj, uLightVP;
uniform vec3 uEye;
uniform float uSea, uExag, uBias;
out vec3 v_world; out vec3 v_nrm; out vec4 v_col; out vec4 v_col2; out float v_top; out float v_ao;
out vec3 v_eyeVec; out vec4 v_shadow;
void main(){
  vec3 local = i_center + a_pos * i_size;
  vec3 p = vec3(i_base.x + local.x, uSea + (i_base.y - uSea) * uExag + local.y, i_base.z + local.z);
  v_world = vec3(i_base.x + local.x, i_base.y + local.y, i_base.z + local.z);
  v_nrm = a_nrm; v_col = i_col; v_col2 = i_col; v_top = 1e5;
  v_ao = clamp(0.55 + local.y * 0.06, 0.55, 1.0);
  v_eyeVec = p - uEye;
  v_shadow = uLightVP * vec4(p + a_nrm * uBias, 1.0);
  gl_Position = uViewProj * vec4(p, 1.0);
}
`;

const DEPTH_TERRAIN_VS = `#version 300 es
layout(location=0) in vec3 a_pos;
uniform mat4 uLightVP; uniform float uSea, uExag;
void main(){ gl_Position = uLightVP * vec4(a_pos.x, uSea + (a_pos.y - uSea) * uExag, a_pos.z, 1.0); }
`;
const DEPTH_TREE_VS = `#version 300 es
layout(location=0) in vec3 a_pos;
layout(location=2) in vec3 i_base;
layout(location=3) in vec3 i_center;
layout(location=4) in vec3 i_size;
uniform mat4 uLightVP; uniform float uSea, uExag;
void main(){ vec3 l = i_center + a_pos * i_size;
  gl_Position = uLightVP * vec4(i_base.x + l.x, uSea + (i_base.y - uSea) * uExag + l.y, i_base.z + l.z, 1.0); }
`;
const DEPTH_FS = `#version 300 es
precision mediump float;
void main(){}
`;

const WATER_VS = `#version 300 es
precision highp float;
layout(location=0) in vec4 a_pos; // xyz + kind (0 = surface, 1..4 = edge wall N,S,W,E)
uniform mat4 uViewProj, uLightVP;
uniform vec3 uEye;
uniform float uSea, uExag;
out vec3 v_world; out vec3 v_eyeVec; out vec4 v_shadow; flat out int v_kind;
void main(){
  vec3 p = vec3(a_pos.x, uSea + (a_pos.y - uSea) * uExag, a_pos.z);
  v_world = a_pos.xyz; v_kind = int(a_pos.w + 0.5);
  v_eyeVec = p - uEye;
  v_shadow = uLightVP * vec4(p, 1.0);
  gl_Position = uViewProj * vec4(p, 1.0);
}
`;
const WATER_FS = COMMON_FS_HEAD + `
in vec3 v_world; in vec3 v_eyeVec; in vec4 v_shadow; flat in int v_kind;
uniform sampler2D uWaterTex;
uniform vec4 uPatch; // x0, z0, size, unused
uniform vec3 uZenith;
uniform float uSea;
out vec4 o;
void main(){
  vec2 uv = (v_world.xz - uPatch.xy) / uPatch.z;
  vec2 t = texture(uWaterTex, uv).rg;
  float depth = t.r * 255.0;
  float ice = t.g;
  vec3 shallow = vec3(0.12, 0.62, 0.64), deep = vec3(0.02, 0.13, 0.34);
  if (v_kind > 0) {
    float dd = uSea - v_world.y;
    vec3 col = mix(shallow, deep, 1.0 - exp(-dd / 18.0));
    vec3 lin = pow(col, vec3(2.2)) * (uSkyAmb * 0.9 + uSunCol * 0.25);
    o = vec4(finish(lin, v_eyeVec), 0.82);
    return;
  }
  if (depth < 0.25 && ice < 0.5) discard;
  float sh = shadowAt(v_shadow);
  vec3 V = normalize(-v_eyeVec);
  if (ice > 0.5) {
    float cr = vnoise(v_world.xz * 0.15);
    float crack = smoothstep(0.47, 0.5, cr) * (1.0 - smoothstep(0.5, 0.53, cr));
    vec3 alb = mix(vec3(0.86, 0.92, 0.97), vec3(0.62, 0.74, 0.86), crack * 0.8);
    vec3 lin = pow(alb, vec3(2.2)) * (uSkyAmb + uSunCol * max(uSunDir.y, 0.0) * sh);
    o = vec4(finish(lin, v_eyeVec), 1.0);
    return;
  }
  vec2 p = v_world.xz;
  float tt = uTime;
  vec3 N = normalize(vec3(
    0.06 * sin(p.x * 0.21 + tt * 1.3) + 0.04 * sin(p.x * 0.53 - p.y * 0.31 + tt * 2.1) + 0.03 * (vnoise(p * 0.4 + tt * 0.4) - 0.5),
    1.0,
    0.06 * cos(p.y * 0.19 + tt * 1.1) + 0.04 * cos(p.y * 0.47 + p.x * 0.27 + tt * 1.7) + 0.03 * (vnoise(p * 0.4 - tt * 0.3) - 0.5)));
  float fres = 0.02 + 0.98 * pow(1.0 - max(dot(N, V), 0.0), 5.0);
  vec3 R = reflect(-V, N);
  vec3 sky = mix(uHorizon, uZenith, clamp(R.y * 1.6, 0.0, 1.0));
  float absorb = 1.0 - exp(-depth / 16.0);
  vec3 body = pow(mix(shallow, deep, absorb), vec3(2.2)) * (uSkyAmb * 0.8 + uSunCol * max(uSunDir.y, 0.05) * 0.6 * sh);
  vec3 lin = mix(body, pow(sky, vec3(2.2)) * 1.1, fres * 0.85);
  lin += uSunCol * pow(max(dot(R, uSunDir), 0.0), 220.0) * 3.0 * sh;
  float foam = (1.0 - smoothstep(0.0, 1.6, depth)) * (0.6 + 0.4 * sin(tt * 2.0 + p.x * 0.3 + p.y * 0.2));
  lin = mix(lin, vec3(0.9), foam * 0.5);
  float alpha = mix(0.5, 0.93, absorb);
  alpha = max(alpha, fres);
  o = vec4(finish(lin, v_eyeVec), alpha);
}
`;

const SKY_VS = `#version 300 es
layout(location=0) in vec2 a_pos;
out vec2 v_ndc;
void main(){ v_ndc = a_pos; gl_Position = vec4(a_pos, 0.9999, 1.0); }
`;
const SKY_FS = `#version 300 es
precision highp float;
in vec2 v_ndc;
uniform mat4 uInvViewProj;
uniform vec3 uSunDir, uSunCol, uZenith, uHorizon, uGroundAmb;
uniform float uTime;
out vec4 o;
float h2(vec2 p){ vec3 q = fract(vec3(p.xyx) * 0.1031); q += dot(q, q.yzx + 33.33); return fract((q.x + q.y) * q.z); }
float vn(vec2 p){ vec2 i=floor(p), f=fract(p); f=f*f*(3.0-2.0*f);
  return mix(mix(h2(i),h2(i+vec2(1,0)),f.x), mix(h2(i+vec2(0,1)),h2(i+vec2(1,1)),f.x), f.y); }
float fbm(vec2 p){ float a=0.5, s=0.0; for(int i=0;i<5;i++){ s+=a*vn(p); p=p*2.03+vec2(1.7,9.2); a*=0.5; } return s; }
void main(){
  vec4 a = uInvViewProj * vec4(v_ndc, -1.0, 1.0);
  vec4 b = uInvViewProj * vec4(v_ndc, 1.0, 1.0);
  vec3 d = normalize(b.xyz / b.w - a.xyz / a.w);
  float up = clamp(d.y, -1.0, 1.0);
  vec3 col = mix(uHorizon, uZenith, pow(clamp(up, 0.0, 1.0), 0.55));
  if (up < 0.0) col = mix(uHorizon, uHorizon * 0.55 + uGroundAmb * 0.3, clamp(-up * 3.0, 0.0, 1.0));
  float sd = max(dot(d, uSunDir), 0.0);
  col += uSunCol * (pow(sd, 8.0) * 0.25 + pow(sd, 64.0) * 0.35);
  // clouds on a virtual plane
  if (up > 0.02) {
    vec2 cp = d.xz / (up + 0.08) * 1.6 + vec2(uTime * 0.012, uTime * 0.004);
    float c = smoothstep(0.52, 0.78, fbm(cp));
    vec3 cc = mix(vec3(1.0), uHorizon, 0.25) * (0.75 + 0.35 * pow(sd, 4.0)) + uSunCol * 0.12;
    col = mix(col, cc, c * smoothstep(0.02, 0.25, up) * 0.85);
  }
  float disc = smoothstep(0.99985, 0.99993, sd);
  col = mix(col, vec3(1.0, 0.98, 0.92) * 1.15 + uSunCol * 0.2, disc);
  o = vec4(col, 1.0);
}
`;

// ---------------------------------------------------------------- helpers
function hash(ix, iz, s) {
  let h = (Math.imul(ix, 374761393) + Math.imul(iz, 668265263) + Math.imul(s, 1442695041)) | 0;
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  h ^= h >>> 16;
  return (h >>> 0) / 4294967296;
}

class VertexWriter {
  constructor(capVerts = 65536) {
    this.alloc(capVerts);
    this.n = 0;
  }
  alloc(cap) {
    const buf = new ArrayBuffer(cap * STRIDE);
    if (this.buf) new Uint8Array(buf).set(new Uint8Array(this.buf, 0, this.n * STRIDE));
    this.buf = buf;
    this.f = new Float32Array(buf);
    this.u = new Uint8Array(buf);
    this.i = new Int8Array(buf);
    this.cap = cap;
  }
  v(x, y, z, top, c, mat, c2, soil, nx, ny, nz, ao) {
    if (this.n >= this.cap) this.alloc(this.cap * 2);
    const o = this.n * STRIDE;
    const fo = o >> 2;
    this.f[fo] = x; this.f[fo + 1] = y; this.f[fo + 2] = z; this.f[fo + 3] = top;
    this.u[o + 16] = c[0]; this.u[o + 17] = c[1]; this.u[o + 18] = c[2]; this.u[o + 19] = mat;
    this.u[o + 20] = c2[0]; this.u[o + 21] = c2[1]; this.u[o + 22] = c2[2]; this.u[o + 23] = soil;
    this.i[o + 24] = nx * 127; this.i[o + 25] = ny * 127; this.i[o + 26] = nz * 127; this.i[o + 27] = ao * 127;
    this.n++;
  }
  // Quad with per-corner positions p[i] = [x,y,z] and AO; flips diagonal to hide AO anisotropy.
  quad(p, ao, top, c, mat, c2, soil, n) {
    const flip = ao[0] + ao[2] < ao[1] + ao[3];
    const order = flip ? [1, 2, 3, 1, 3, 0] : [0, 1, 2, 0, 2, 3];
    for (const k of order) this.v(p[k][0], p[k][1], p[k][2], top, c, mat, c2, soil, n[0], n[1], n[2], ao[k]);
  }
  result() {
    return new Uint8Array(this.buf, 0, this.n * STRIDE);
  }
}

// Unit cube for instanced tree boxes: 36 verts (pos3 + nrm3).
function cubeGeometry() {
  const faces = [
    [[1, 0, 0], [[0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5], [0.5, -0.5, 0.5]]],
    [[-1, 0, 0], [[-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, 0.5, -0.5], [-0.5, -0.5, -0.5]]],
    [[0, 1, 0], [[-0.5, 0.5, -0.5], [-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5]]],
    [[0, -1, 0], [[-0.5, -0.5, 0.5], [-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, -0.5, 0.5]]],
    [[0, 0, 1], [[0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, -0.5, 0.5]]],
    [[0, 0, -1], [[-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [0.5, 0.5, -0.5], [0.5, -0.5, -0.5]]],
  ];
  const out = [];
  for (const [n, q] of faces) for (const k of [0, 1, 2, 0, 2, 3]) out.push(...q[k], ...n);
  return new Float32Array(out);
}

const TREE_COL = {
  oakLeaf: [74, 127, 44], birchLeaf: [108, 154, 58], spruceLeaf: [47, 85, 48], jungleLeaf: [59, 126, 34],
  acaciaLeaf: [115, 130, 43], shrub: [93, 122, 52], cactus: [75, 139, 59],
  oakWood: [107, 79, 46], birchWood: [217, 213, 201], spruceWood: [74, 53, 32], jungleWood: [93, 74, 38], acaciaWood: [122, 90, 58],
};

// Boxes as [dx, y0, dz, sx, sy, sz, color, material]; y0 is the box bottom above the ground block.
function treeBoxes(kind, r) {
  const L = 4, W = 5;
  const b = [];
  const box = (dx, y0, dz, sx, sy, sz, col, mat) => b.push([dx, y0, dz, sx, sy, sz, col, mat]);
  if (kind === 'oak' || kind === 'birchoak') {
    const birch = kind === 'birchoak' && r > 0.55;
    const h = 4 + Math.floor(r * 3);
    const leaf = birch ? TREE_COL.birchLeaf : TREE_COL.oakLeaf;
    box(0, 0, 0, 1, h, 1, birch ? TREE_COL.birchWood : TREE_COL.oakWood, W);
    box(0, h - 2, 0, 5, 2, 5, leaf, L);
    box(0, h, 0, 3, 1, 3, leaf, L);
    box(0, h + 1, 0, 1, 1, 1, leaf, L);
  } else if (kind === 'spruce') {
    const h = 7 + Math.floor(r * 4);
    box(0, 0, 0, 1, h, 1, TREE_COL.spruceWood, W);
    let w = 5;
    for (let y = 2; y < h; y += 2) {
      box(0, y, 0, w, 1, w, TREE_COL.spruceLeaf, L);
      if (w > 3) box(0, y + 1, 0, w - 2, 1, w - 2, TREE_COL.spruceLeaf, L);
      w = w === 5 ? 3 : w === 3 ? (y < h - 3 ? 5 : 1) : 1;
    }
    box(0, h, 0, 1, 2, 1, TREE_COL.spruceLeaf, L);
  } else if (kind === 'jungle') {
    const h = 9 + Math.floor(r * 6);
    box(0.5, 0, 0.5, 2, h, 2, TREE_COL.jungleWood, W);
    box(0.5, h - 3, 0.5, 7, 3, 7, TREE_COL.jungleLeaf, L);
    box(0.5, h, 0.5, 5, 2, 5, TREE_COL.jungleLeaf, L);
    box(r > 0.5 ? 3 : -2, Math.floor(h * 0.5), 0.5, 3, 2, 3, TREE_COL.jungleLeaf, L);
  } else if (kind === 'acacia') {
    const dir = r > 0.5 ? 1 : -1;
    box(0, 0, 0, 1, 4, 1, TREE_COL.acaciaWood, W);
    box(dir, 4, 0, 1, 2, 1, TREE_COL.acaciaWood, W);
    box(dir, 6, 0, 6, 1, 6, TREE_COL.acaciaLeaf, L);
    box(dir, 7, 0, 4, 1, 4, TREE_COL.acaciaLeaf, L);
  } else if (kind === 'cactus') {
    const h = 2 + Math.floor(r * 2);
    box(0, 0, 0, 0.9, h, 0.9, TREE_COL.cactus, W);
  } else if (kind === 'shrub') {
    box(0, 0, 0, 2, 1, 2, TREE_COL.shrub, L);
  }
  return b;
}

// ---------------------------------------------------------------- view
export class TerrainView {
  constructor(canvas, { onHud, onError } = {}) {
    this.canvas = canvas;
    this.onHud = onHud || (() => {});
    this.onError = onError || ((e) => console.error(e));
    const gl = canvas.getContext('webgl2', { antialias: true, alpha: false, powerPreference: 'high-performance' });
    if (!gl) throw new Error('WebGL2 is not available in this browser.');
    this.gl = gl;
    this.style = 'voxel';
    this.timeKey = 'noon';
    this.exag = 1.0;
    this.showTrees = true;
    this.showCutaway = true;
    this.camMode = 'orbit';
    this.active = false;
    this.data = null;
    this.meshes = {};
    this.shadowDirty = true;
    this.keys = new Set();
    this.orbit = { target: [0, SEA, 0], dist: 900, yaw: 0.65, pitch: 0.5 };
    this.fly = { pos: [0, 400, 0], yaw: 0, pitch: -0.2, speed: 60 };
    this.lastHud = 0;
    this.t0 = performance.now();
    this._initGL();
    this._bindInput();
    this._loop = this._loop.bind(this);
  }

  _initGL() {
    const gl = this.gl;
    this.progSurface = createProgram(gl, TERRAIN_VS, SURFACE_FS);
    this.progTree = createProgram(gl, TREE_VS, SURFACE_FS);
    this.progDepth = createProgram(gl, DEPTH_TERRAIN_VS, DEPTH_FS);
    this.progDepthTree = createProgram(gl, DEPTH_TREE_VS, DEPTH_FS);
    this.progWater = createProgram(gl, WATER_VS, WATER_FS);
    this.progSky = createProgram(gl, SKY_VS, SKY_FS);

    this.skyVao = gl.createVertexArray();
    gl.bindVertexArray(this.skyVao);
    this.skyBuf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, this.skyBuf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

    this.cubeBuf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, this.cubeBuf);
    gl.bufferData(gl.ARRAY_BUFFER, cubeGeometry(), gl.STATIC_DRAW);
    gl.bindVertexArray(null);

    this.shadowSize = 2048;
    this.shadowTex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, this.shadowTex);
    gl.texStorage2D(gl.TEXTURE_2D, 1, gl.DEPTH_COMPONENT24, this.shadowSize, this.shadowSize);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_COMPARE_MODE, gl.COMPARE_REF_TO_TEXTURE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_COMPARE_FUNC, gl.LEQUAL);
    this.shadowFbo = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.shadowFbo);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.TEXTURE_2D, this.shadowTex, 0);
    gl.drawBuffers([gl.NONE]);
    gl.readBuffer(gl.NONE);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);

    this.waterTex = gl.createTexture();
    this.lightVP = mat4.create();
  }

  // ------------------------------------------------------------ public API
  setActive(on) {
    if (on === this.active) return;
    this.active = on;
    if (on) requestAnimationFrame(this._loop);
    else this.keys.clear();
  }
  setStyle(s) { this.style = s; this._rebuild(); }
  setTimeOfDay(k) { this.timeKey = k; this.shadowDirty = true; }
  setExaggeration(v) { this.exag = v; this.shadowDirty = true; }
  setShowTrees(b) { this.showTrees = b; this.shadowDirty = true; }
  setShowCutaway(b) { this.showCutaway = b; }
  setCameraMode(m) {
    if (m === this.camMode) return;
    if (m === 'fly') {
      const eye = this._orbitEye();
      const t = this._exTarget();
      const d = [t[0] - eye[0], t[1] - eye[1], t[2] - eye[2]];
      const len = Math.hypot(...d) || 1;
      this.fly.pos = eye;
      this.fly.yaw = Math.atan2(d[0], -d[2]);
      this.fly.pitch = Math.asin(clamp(d[1] / len, -1, 1));
      this.fly.speed = this.data ? Math.max(20, this.data.size / 14) : 60;
    } else {
      // orbit around the point in front of the flyer
      const f = this._flyForward();
      const dist = Math.max(60, this.orbit.dist * 0.5);
      const t = [this.fly.pos[0] + f[0] * dist, 0, this.fly.pos[2] + f[2] * dist];
      t[1] = this._groundY(t[0], t[2]);
      this.orbit.target = t;
      this.orbit.dist = dist;
      this.orbit.yaw = Math.atan2(-f[0], -f[2]);
      this.orbit.pitch = clamp(-this.fly.pitch, 0.08, 1.45);
    }
    this.camMode = m;
    this.keys.clear();
  }
  dropToGround() {
    if (this.camMode !== 'fly' || !this.data) return;
    const p = this.fly.pos;
    p[1] = this._ex(this._groundY(p[0], p[2]) + 1.62);
    this.fly.pitch = 0;
    this.fly.speed = 12;
  }
  resetCamera() {
    if (!this.data) return;
    const d = this.data;
    const c = this._groundY(0, 0);
    this.orbit.target = [0, Math.max(c, SEA), 0];
    this.orbit.dist = d.size * 0.95;
    this.orbit.yaw = 0.65;
    this.orbit.pitch = 0.52;
  }

  setData(json, { keepCamera = false } = {}) {
    const res = json.res;
    const n = res * res;
    const d = {
      json,
      res,
      size: json.size_blocks,
      cw: json.size_blocks / res,
      x0: -json.size_blocks / 2,
      z0: -json.size_blocks / 2,
      lat: json.lat,
      lon: json.lon,
      H: b64ToF32(json.heights_y_f32_b64),
      F: b64ToF32(json.ocean_floor_y_f32_b64),
      R: b64ToBytes(json.rock_id_u8_b64),
      K: b64ToBytes(json.koppen_u8_b64),
      FL: b64ToBytes(json.flags_u8_b64),
      rocks: (json.rocks || []).map((r) => ({ ...r, rgb: hexToRgb(r.hex) })),
      cut: null,
    };
    if (d.H.length < n) throw new Error('terrain payload is truncated');
    if (json.cutaway && json.cutaway.north_rock_u8_b64) {
      const c = json.cutaway;
      d.cut = {
        steps: c.depth_steps,
        depth: c.depth_blocks,
        N: b64ToBytes(c.north_rock_u8_b64),
        S: b64ToBytes(c.south_rock_u8_b64),
        E: b64ToBytes(c.east_rock_u8_b64),
        W: b64ToBytes(c.west_rock_u8_b64),
      };
    }
    // Quantized voxel tops + slopes.
    d.T = new Float32Array(n);
    for (let i = 0; i < n; i++) d.T[i] = Math.round(d.H[i]);
    const sameSpot = this.data && Math.abs(this.data.lat - d.lat) < 1e-6 && Math.abs(this.data.lon - d.lon) < 1e-6 && this.data.size === d.size;
    this.data = d;
    this._uploadWater();
    this._rebuild();
    if (!(keepCamera && sameSpot)) {
      this.resetCamera();
      if (this.camMode === 'fly') {
        this.camMode = 'orbit';
        this.setCameraMode('fly');
      }
    }
  }

  // Lat/lon + surface facts at the current focus point (orbit target / under flyer).
  focusInfo() {
    const d = this.data;
    if (!d) return null;
    const p = this.camMode === 'orbit' ? this.orbit.target : this.fly.pos;
    const { ix, iz } = this._cell(p[0], p[2]);
    const i = iz * d.res + ix;
    const y = d.H[i];
    const lat = d.lat - p[2] / BLOCKS_PER_DEG;
    const lon = d.lon + p[0] / (BLOCKS_PER_DEG * Math.max(0.05, Math.cos((d.lat * Math.PI) / 180)));
    const rock = d.rocks[d.R[i]];
    const flags = d.FL[i];
    const elevM = y >= SEA ? (y - SEA) * 10.5 : (y - SEA) * 30;
    return {
      y: Math.round(y),
      elevM,
      biome: KOPPEN_NAMES[d.K[i]] || 'Unknown',
      rock: rock ? rock.key.replace(/_/g, ' ') : '?',
      lat,
      lon: ((lon + 540) % 360) - 180,
      underwater: y < SEA - 0.5,
      flags,
      eyeY: this.camMode === 'fly' ? Math.round(SEA + (this.fly.pos[1] - SEA) / this.exag) : null,
    };
  }

  dispose() {
    this.setActive(false);
    this._freeMeshes();
    const gl = this.gl;
    gl.deleteTexture(this.shadowTex);
    gl.deleteTexture(this.waterTex);
    gl.deleteFramebuffer(this.shadowFbo);
    gl.deleteBuffer(this.skyBuf);
    gl.deleteBuffer(this.cubeBuf);
    gl.deleteVertexArray(this.skyVao);
    window.removeEventListener('keydown', this._kd);
    window.removeEventListener('keyup', this._ku);
  }

  // ------------------------------------------------------------ geometry
  _ex(y) { return SEA + (y - SEA) * this.exag; }
  _exTarget() { const t = this.orbit.target; return [t[0], this._ex(t[1]), t[2]]; }

  _cell(x, z) {
    const d = this.data;
    const ix = clamp(Math.floor((x - d.x0) / d.cw), 0, d.res - 1);
    const iz = clamp(Math.floor((z - d.z0) / d.cw), 0, d.res - 1);
    return { ix, iz };
  }

  _groundY(x, z) {
    const d = this.data;
    if (!d) return SEA;
    if (this.style === 'voxel') {
      const { ix, iz } = this._cell(x, z);
      return d.T[iz * d.res + ix];
    }
    const fx = clamp((x - d.x0) / d.cw - 0.5, 0, d.res - 1.001);
    const fz = clamp((z - d.z0) / d.cw - 0.5, 0, d.res - 1.001);
    const ix = Math.floor(fx), iz = Math.floor(fz);
    const tx = fx - ix, tz = fz - iz;
    const r = d.res, H = d.H;
    const a = H[iz * r + ix], b = H[iz * r + ix + 1], c = H[(iz + 1) * r + ix], e = H[(iz + 1) * r + ix + 1];
    return (a * (1 - tx) + b * tx) * (1 - tz) + (c * (1 - tx) + e * tx) * tz;
  }

  _surface(ix, iz) {
    // Returns [rgb, material, soil] for the top of a column.
    const d = this.data;
    const r = d.res;
    const i = iz * r + ix;
    const h = d.H[i];
    const k = d.K[i];
    const fl = d.FL[i];
    const rock = (d.rocks[d.R[i]] || { rgb: [130, 130, 130] }).rgb;
    const hN = d.H[Math.max(iz - 1, 0) * r + ix], hS = d.H[Math.min(iz + 1, r - 1) * r + ix];
    const hW = d.H[iz * r + Math.max(ix - 1, 0)], hE = d.H[iz * r + Math.min(ix + 1, r - 1)];
    const slope = Math.max(Math.abs(hN - h), Math.abs(hS - h), Math.abs(hW - h), Math.abs(hE - h)) / d.cw;
    let col, mat = 0, soil = 1;
    if (h < SEA - 0.5) {
      const depth = SEA - h;
      const t = clamp(depth / 40, 0, 1);
      col = [214 - 100 * t, 200 - 84 * t, 150 - 40 * t];
      soil = 2;
    } else if (fl & 1) {
      col = [60, 130, 190]; mat = 2; soil = 0;
    } else if (fl & 2 || k === 10 || h > 960) {
      col = slope > 1.6 ? rock.map((v) => v * 0.6 + 240 * 0.4) : [242, 246, 250];
      mat = 8; soil = 3;
    } else if (slope > 1.15 || k === 11) {
      col = rock; soil = 0;
    } else if (h < SEA + 3 && Math.min(hN, hS, hW, hE) < SEA - 0.5) {
      col = [224, 208, 152]; soil = 2;
    } else {
      col = BIOME_TOP[k] || BIOME_TOP[5];
      if (k === 3) soil = 2;
      // slightly cooler, sparser grass high up; rockier on moderate slopes
      const alt = clamp((h - 520) / 400, 0, 1);
      const sl = clamp((slope - 0.6) / 0.55, 0, 1);
      col = col.map((v, j) => v * (1 - alt * 0.35) + [128, 132, 118][j] * alt * 0.35);
      col = col.map((v, j) => v * (1 - sl * 0.6) + rock[j] * sl * 0.6);
    }
    if (fl & 8) col = col.map((v, j) => v * 0.55 + [176, 188, 64][j] * 0.45);
    if (fl & 16 && hash(ix, iz, 77) < 0.55) {
      col = hash(ix, iz, 78) < 0.5 ? [90, 230, 255] : [190, 110, 255];
      mat = 3;
    }
    return [col.map((v) => clamp(Math.round(v), 0, 255)), mat, soil, slope];
  }

  _freeMeshes() {
    const gl = this.gl;
    for (const m of Object.values(this.meshes)) {
      if (!m) continue;
      if (m.vao) gl.deleteVertexArray(m.vao);
      if (m.buf) gl.deleteBuffer(m.buf);
    }
    this.meshes = {};
  }

  _rebuild() {
    if (!this.data) return;
    this._freeMeshes();
    const t0 = performance.now();
    const w = new VertexWriter(this.data.res * this.data.res * 12);
    if (this.style === 'voxel') this._buildVoxel(w);
    else this._buildSmooth(w);
    this._buildWalls(w);
    this.meshes.terrain = this._uploadSurface(w.result(), w.n);
    this.meshes.water = this._buildWater();
    this.meshes.trees = this._buildTrees();
    this.shadowDirty = true;
    this.buildMs = performance.now() - t0;
  }

  _uploadSurface(bytes, count) {
    const gl = this.gl;
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, bytes, gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.FLOAT, false, STRIDE, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 1, gl.FLOAT, false, STRIDE, 12);
    gl.enableVertexAttribArray(2); gl.vertexAttribPointer(2, 4, gl.UNSIGNED_BYTE, true, STRIDE, 16);
    gl.enableVertexAttribArray(3); gl.vertexAttribPointer(3, 4, gl.UNSIGNED_BYTE, true, STRIDE, 20);
    gl.enableVertexAttribArray(4); gl.vertexAttribPointer(4, 4, gl.BYTE, true, STRIDE, 24);
    gl.bindVertexArray(null);
    return { vao, buf, count };
  }

  _buildVoxel(w) {
    const d = this.data;
    const { res, cw, x0, z0, T } = d;
    const top = (ix, iz) => T[clamp(iz, 0, res - 1) * res + clamp(ix, 0, res - 1)];
    for (let iz = 0; iz < res; iz++) {
      for (let ix = 0; ix < res; ix++) {
        const y = T[iz * res + ix];
        const [col, mat, soil] = this._surface(ix, iz);
        const rock = (d.rocks[d.R[iz * res + ix]] || { rgb: [130, 130, 130] }).rgb;
        const xa = x0 + ix * cw, xb = xa + cw, za = z0 + iz * cw, zb = za + cw;
        // AO per corner from neighbours rising above this top.
        const occ = (dx, dz) => (top(ix + dx, iz + dz) > y ? 1 : 0);
        const cAO = (sx, sz) => {
          const a = occ(sx, 0), b = occ(0, sz), c = occ(sx, sz);
          const v = a && b ? 3 : a + b + c;
          return 1 - v * 0.2;
        };
        w.quad(
          [[xa, y, za], [xa, y, zb], [xb, y, zb], [xb, y, za]],
          [cAO(-1, -1), cAO(-1, 1), cAO(1, 1), cAO(1, -1)],
          y, col, mat, col, soil, [0, 1, 0],
        );
        // Side faces where an interior neighbour is lower.
        const sides = [
          [ix, iz - 1, [[xb, 0, za], [xa, 0, za]], [0, 0, -1]],
          [ix, iz + 1, [[xa, 0, zb], [xb, 0, zb]], [0, 0, 1]],
          [ix - 1, iz, [[xa, 0, za], [xa, 0, zb]], [-1, 0, 0]],
          [ix + 1, iz, [[xb, 0, zb], [xb, 0, za]], [1, 0, 0]],
        ];
        const sideMat = mat === 3 ? 3 : 1;
        const sideCol = mat === 3 ? col : rock;
        for (const [nx, nz, e, nrm] of sides) {
          if (nx < 0 || nz < 0 || nx >= res || nz >= res) continue;
          const ny = T[nz * res + nx];
          if (ny >= y) continue;
          const lo = ny;
          const aoLo = clamp(0.55 + (y - lo) * 0.004, 0.55, 0.8);
          w.quad(
            [[e[0][0], lo, e[0][2]], [e[0][0], y, e[0][2]], [e[1][0], y, e[1][2]], [e[1][0], lo, e[1][2]]],
            [aoLo, 1, 1, aoLo],
            y, sideCol, sideMat, col, soil, nrm,
          );
        }
      }
    }
  }

  _buildSmooth(w) {
    const d = this.data;
    const { res, cw, x0, z0, H } = d;
    const n = res * res;
    const cols = new Array(n);
    const mats = new Uint8Array(n);
    const nrm = new Float32Array(n * 3);
    const ao = new Float32Array(n);
    for (let iz = 0; iz < res; iz++) {
      for (let ix = 0; ix < res; ix++) {
        const i = iz * res + ix;
        const s = this._surface(ix, iz);
        cols[i] = s[0];
        mats[i] = s[1] === 2 || s[1] === 3 || s[1] === 8 ? s[1] : 0;
        const hl = H[iz * res + Math.max(ix - 1, 0)], hr = H[iz * res + Math.min(ix + 1, res - 1)];
        const hu = H[Math.max(iz - 1, 0) * res + ix], hd = H[Math.min(iz + 1, res - 1) * res + ix];
        const nx = (hl - hr) / (2 * cw), nz = (hu - hd) / (2 * cw);
        const l = Math.hypot(nx, 1, nz);
        nrm[i * 3] = nx / l; nrm[i * 3 + 1] = 1 / l; nrm[i * 3 + 2] = nz / l;
        const avg = (hl + hr + hu + hd) / 4;
        ao[i] = clamp(1 - (avg - H[i]) / (cw * 2.5), 0.45, 1);
      }
    }
    const P = (ix, iz) => {
      const i = iz * res + ix;
      return [x0 + (ix + 0.5) * cw, H[i], z0 + (iz + 0.5) * cw];
    };
    for (let iz = 0; iz < res - 1; iz++) {
      for (let ix = 0; ix < res - 1; ix++) {
        const ids = [iz * res + ix, (iz + 1) * res + ix, (iz + 1) * res + ix + 1, iz * res + ix + 1];
        const ps = [P(ix, iz), P(ix, iz + 1), P(ix + 1, iz + 1), P(ix + 1, iz)];
        const order = [0, 1, 2, 0, 2, 3];
        for (const k of order) {
          const i = ids[k];
          const p = ps[k];
          const c = cols[i];
          w.v(p[0], p[1], p[2], p[1], c, mats[i], c, 0, nrm[i * 3], nrm[i * 3 + 1], nrm[i * 3 + 2], ao[i]);
        }
      }
    }
  }

  // Four vertical cutaway walls with 24 strata slices + flat base.
  _buildWalls(w) {
    const d = this.data;
    const { res, cw, x0, z0 } = d;
    const voxel = this.style === 'voxel';
    const steps = d.cut ? d.cut.steps : 12;
    const depth = d.cut ? d.cut.depth : 220;
    const dz = depth / steps;
    const topArr = voxel ? d.T : d.H;
    let minTop = Infinity;
    for (let i = 0; i < topArr.length; i++) minTop = Math.min(minTop, topArr[i]);
    const baseY = Math.floor(minTop - depth - 8);
    const lo = voxel ? 0 : 0.5;
    const hi = voxel ? res : res - 0.5;
    const edges = [
      // [wall key, normal, cell(s), position(s along)]
      ['N', [0, 0, -1], (s) => [s, 0], (t) => [x0 + t * cw, z0 + lo * cw]],
      ['S', [0, 0, 1], (s) => [s, res - 1], (t) => [x0 + t * cw, z0 + hi * cw]],
      ['W', [-1, 0, 0], (s) => [0, s], (t) => [x0 + lo * cw, z0 + t * cw]],
      ['E', [1, 0, 0], (s) => [res - 1, s], (t) => [x0 + hi * cw, z0 + t * cw]],
    ];
    const cave = [10, 9, 10];
    for (const [key, nrm, cellOf, posOf] of edges) {
      const ids = d.cut ? d.cut[key] : null;
      for (let s = 0; s < res; s++) {
        const [ix, iz] = cellOf(s);
        const ci = iz * res + ix;
        const surfRock = (d.rocks[d.R[ci]] || { rgb: [120, 110, 100] }).rgb;
        // segment along the edge
        let ta, tb, ya, yb;
        if (voxel) {
          ta = s; tb = s + 1; ya = yb = d.T[ci];
        } else {
          if (s === res - 1) continue;
          const [ix2, iz2] = cellOf(s + 1);
          ta = s + 0.5; tb = s + 1.5; ya = d.H[ci]; yb = d.H[iz2 * res + ix2];
        }
        const pa = posOf(ta), pb = posOf(tb);
        let deepest = surfRock;
        for (let k = 0; k < steps; k++) {
          const id = ids ? ids[k * res + s] : 254;
          const isCave = id === 255;
          const rk = !isCave && ids ? d.rocks[id] : null;
          const col = isCave ? cave : rk ? rk.rgb : surfRock;
          if (!isCave) deepest = col;
          let a0 = ya - k * dz, a1 = ya - (k + 1) * dz, b0 = yb - k * dz, b1 = yb - (k + 1) * dz;
          if (voxel) { a0 = Math.round(a0); a1 = Math.round(a1); b0 = Math.round(b0); b1 = Math.round(b1); }
          const sh = 1 - (k / steps) * 0.25;
          w.quad(
            [[pa[0], a1, pa[1]], [pa[0], a0, pa[1]], [pb[0], b0, pb[1]], [pb[0], b1, pb[1]]],
            [sh, sh, sh, sh],
            ya, col, isCave ? 7 : 6, surfRock, 0, nrm,
          );
        }
        // filler down to flat base
        const fa = voxel ? Math.round(ya - depth) : ya - depth;
        const fb = voxel ? Math.round(yb - depth) : yb - depth;
        const dark = deepest.map((v) => v * 0.72);
        w.quad(
          [[pa[0], baseY, pa[1]], [pa[0], fa, pa[1]], [pb[0], fb, pb[1]], [pb[0], baseY, pb[1]]],
          [0.55, 0.7, 0.7, 0.55],
          ya, dark, 6, dark, 0, nrm,
        );
      }
    }
    // base plate
    const bx0 = x0 + lo * cw, bx1 = x0 + hi * cw, bz0 = z0 + lo * cw, bz1 = z0 + hi * cw;
    const bc = [46, 40, 38];
    w.quad([[bx0, baseY, bz0], [bx1, baseY, bz0], [bx1, baseY, bz1], [bx0, baseY, bz1]], [0.5, 0.5, 0.5, 0.5], baseY, bc, 6, bc, 0, [0, -1, 0]);
  }

  _uploadWater() {
    const d = this.data;
    const gl = this.gl;
    const n = d.res * d.res;
    const px = new Uint8Array(n * 2);
    let any = false;
    for (let i = 0; i < n; i++) {
      const floor = Math.min(d.F[i], d.H[i]);
      const depth = floor < SEA - 0.25 ? clamp(SEA - floor, 0, 255) : 0;
      px[i * 2] = depth;
      px[i * 2 + 1] = d.FL[i] & 4 && floor < SEA + 0.5 ? 255 : 0;
      if (depth > 0 || px[i * 2 + 1]) any = true;
    }
    d.hasWater = any;
    gl.bindTexture(gl.TEXTURE_2D, this.waterTex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RG8, d.res, d.res, 0, gl.RG, gl.UNSIGNED_BYTE, px);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  }

  _buildWater() {
    const d = this.data;
    if (!d.hasWater) return null;
    const { res, cw, x0, z0 } = d;
    const voxel = this.style === 'voxel';
    const lo = voxel ? 0 : 0.5, hi = voxel ? res : res - 0.5;
    const X0 = x0 + lo * cw, X1 = x0 + hi * cw, Z0 = z0 + lo * cw, Z1 = z0 + hi * cw;
    const v = [X0, SEA, Z0, 0, X0, SEA, Z1, 0, X1, SEA, Z1, 0, X0, SEA, Z0, 0, X1, SEA, Z1, 0, X1, SEA, Z0, 0];
    const floorAt = (ix, iz) => {
      const i = iz * res + ix;
      const f = Math.min(d.F[i], d.H[i]);
      return voxel ? Math.round(f) : f;
    };
    const edges = [
      [1, (s) => [s, 0], (t) => [x0 + t * cw, Z0]],
      [2, (s) => [s, res - 1], (t) => [x0 + t * cw, Z1]],
      [3, (s) => [0, s], (t) => [X0, z0 + t * cw]],
      [4, (s) => [res - 1, s], (t) => [X1, z0 + t * cw]],
    ];
    for (const [kind, cellOf, posOf] of edges) {
      for (let s = 0; s < res; s++) {
        const [ix, iz] = cellOf(s);
        const f = floorAt(ix, iz);
        if (f >= SEA - 0.25) continue;
        const pa = posOf(voxel ? s : Math.max(s, 0.5)), pb = posOf(voxel ? s + 1 : Math.min(s + 1, res - 0.5));
        v.push(pa[0], f, pa[1], kind, pa[0], SEA, pa[1], kind, pb[0], SEA, pb[1], kind);
        v.push(pa[0], f, pa[1], kind, pb[0], SEA, pb[1], kind, pb[0], f, pb[1], kind);
      }
    }
    const gl = this.gl;
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(v), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 16, 0);
    gl.bindVertexArray(null);
    return { vao, buf, count: v.length / 4 };
  }

  _buildTrees() {
    const d = this.data;
    const { res, cw, x0, z0 } = d;
    const voxel = this.style === 'voxel';
    const MAX_BOXES = 48000;
    const perCellCap = cw >= 16 ? 2 : cw >= 6 ? 4 : 2;
    const inst = [];
    let boxes = 0;
    outer: for (let iz = 1; iz < res - 1; iz++) {
      for (let ix = 1; ix < res - 1; ix++) {
        const i = iz * res + ix;
        const [dens, kind] = BIOME_TREES[d.K[i]] || [0, null];
        if (!kind || dens <= 0) continue;
        const fl = d.FL[i];
        if (fl & (1 | 2 | 4 | 16)) continue;
        const h = d.H[i];
        if (h < SEA + 1 || h > 900) continue;
        const [, , , slope] = this._surface(ix, iz);
        if (slope > 0.75) continue;
        const expect = (dens * cw * cw) / 40;
        let count = Math.floor(expect) + (hash(ix, iz, 3) < expect - Math.floor(expect) ? 1 : 0);
        count = Math.min(count, perCellCap);
        for (let t = 0; t < count; t++) {
          const rx = hash(ix, iz, 11 + t * 7), rz = hash(ix, iz, 13 + t * 7), rr = hash(ix, iz, 17 + t * 7);
          let x = x0 + (ix + 0.15 + rx * 0.7) * cw;
          let z = z0 + (iz + 0.15 + rz * 0.7) * cw;
          if (voxel) { x = Math.floor(x) + 0.5; z = Math.floor(z) + 0.5; }
          const by = voxel ? d.T[i] : this._groundY(x, z) - 0.3;
          for (const [dx, y0, dzz, sx, sy, sz, col, mat] of treeBoxes(kind, rr)) {
            inst.push(x, by, z, dx, y0 + sy / 2, dzz, sx, sy, sz, col[0] / 255, col[1] / 255, col[2] / 255, mat / 255);
            if (++boxes >= MAX_BOXES) break outer;
          }
        }
      }
    }
    if (!boxes) return null;
    const gl = this.gl;
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.cubeBuf);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 24, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 24, 12);
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(inst), gl.STATIC_DRAW);
    const S = 13 * 4;
    const attr = (loc, size, off) => {
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, size, gl.FLOAT, false, S, off);
      gl.vertexAttribDivisor(loc, 1);
    };
    attr(2, 3, 0); attr(3, 3, 12); attr(4, 3, 24); attr(5, 4, 36);
    gl.bindVertexArray(null);
    return { vao, buf, count: boxes };
  }

  // ------------------------------------------------------------ camera
  _orbitEye() {
    const o = this.orbit;
    const t = this._exTarget();
    return [
      t[0] + o.dist * Math.cos(o.pitch) * Math.sin(o.yaw),
      t[1] + o.dist * Math.sin(o.pitch),
      t[2] + o.dist * Math.cos(o.pitch) * Math.cos(o.yaw),
    ];
  }
  _flyForward() {
    const f = this.fly;
    return [Math.sin(f.yaw) * Math.cos(f.pitch), Math.sin(f.pitch), -Math.cos(f.yaw) * Math.cos(f.pitch)];
  }

  _bindInput() {
    const c = this.canvas;
    const ptrs = new Map();
    let mode = null, lastPinch = 0;
    c.addEventListener('contextmenu', (e) => e.preventDefault());
    c.addEventListener('pointerdown', (e) => {
      c.setPointerCapture(e.pointerId);
      ptrs.set(e.pointerId, [e.clientX, e.clientY]);
      mode = e.button === 2 || e.shiftKey || e.button === 1 ? 'pan' : 'rotate';
      if (ptrs.size === 2) {
        const [a, b] = [...ptrs.values()];
        lastPinch = Math.hypot(a[0] - b[0], a[1] - b[1]);
      }
    });
    const end = (e) => { ptrs.delete(e.pointerId); if (!ptrs.size) mode = null; };
    c.addEventListener('pointerup', end);
    c.addEventListener('pointercancel', end);
    c.addEventListener('pointermove', (e) => {
      if (!ptrs.has(e.pointerId)) return;
      const prev = ptrs.get(e.pointerId);
      const dx = e.clientX - prev[0], dy = e.clientY - prev[1];
      ptrs.set(e.pointerId, [e.clientX, e.clientY]);
      if (ptrs.size === 2) {
        const [a, b] = [...ptrs.values()];
        const dist = Math.hypot(a[0] - b[0], a[1] - b[1]);
        if (lastPinch) this._zoom(lastPinch / dist);
        lastPinch = dist;
        return;
      }
      if (this.camMode === 'fly') {
        this.fly.yaw += dx * 0.0042;
        this.fly.pitch = clamp(this.fly.pitch - dy * 0.0042, -1.5, 1.5);
        return;
      }
      const o = this.orbit;
      if (mode === 'pan') {
        const s = o.dist * 0.0016;
        const cy = Math.cos(o.yaw), sy = Math.sin(o.yaw);
        o.target[0] -= (dx * cy + dy * sy) * s;
        o.target[2] -= (-dx * sy + dy * cy) * s;
        if (this.data) {
          const lim = this.data.size * 0.6;
          o.target[0] = clamp(o.target[0], -lim, lim);
          o.target[2] = clamp(o.target[2], -lim, lim);
          o.target[1] = Math.max(this._groundY(o.target[0], o.target[2]), SEA);
        }
      } else {
        o.yaw -= dx * 0.005;
        o.pitch = clamp(o.pitch + dy * 0.004, 0.04, 1.5);
      }
    });
    c.addEventListener('wheel', (e) => {
      e.preventDefault();
      if (this.camMode === 'fly') {
        this.fly.speed = clamp(this.fly.speed * Math.exp(-e.deltaY * 0.0015), 2, 3000);
        return;
      }
      this._zoom(Math.exp(e.deltaY * 0.0012));
    }, { passive: false });

    this._kd = (e) => {
      if (!this.active || this.camMode !== 'fly') return;
      const tag = (e.target && e.target.tagName) || '';
      if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return;
      const k = e.code;
      if (['KeyW', 'KeyA', 'KeyS', 'KeyD', 'Space', 'ShiftLeft', 'ShiftRight', 'KeyQ', 'KeyE', 'ControlLeft', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(k)) {
        this.keys.add(k);
        e.preventDefault();
      }
      if (k === 'KeyG') this.dropToGround();
    };
    this._ku = (e) => this.keys.delete(e.code);
    window.addEventListener('keydown', this._kd);
    window.addEventListener('keyup', this._ku);
    window.addEventListener('blur', () => this.keys.clear());
  }

  _zoom(f) {
    const o = this.orbit;
    const max = this.data ? this.data.size * 3 : 5000;
    o.dist = clamp(o.dist * f, 6, max);
  }

  _updateFly(dt) {
    const f = this.fly;
    const k = this.keys;
    if (!k.size) return;
    const fwd = [Math.sin(f.yaw), 0, -Math.cos(f.yaw)];
    const right = [Math.cos(f.yaw), 0, Math.sin(f.yaw)];
    let mx = 0, my = 0, mz = 0;
    const lookF = this._flyForward();
    if (k.has('KeyW') || k.has('ArrowUp')) { mx += lookF[0]; my += lookF[1]; mz += lookF[2]; }
    if (k.has('KeyS') || k.has('ArrowDown')) { mx -= lookF[0]; my -= lookF[1]; mz -= lookF[2]; }
    if (k.has('KeyD') || k.has('ArrowRight')) { mx += right[0]; mz += right[2]; }
    if (k.has('KeyA') || k.has('ArrowLeft')) { mx -= right[0]; mz -= right[2]; }
    if (k.has('Space') || k.has('KeyE')) my += 1;
    if (k.has('ShiftLeft') || k.has('ShiftRight') || k.has('KeyQ')) my -= 1;
    void fwd;
    const len = Math.hypot(mx, my, mz);
    if (!len) return;
    const sp = f.speed * (k.has('ControlLeft') ? 4 : 1) * dt;
    f.pos[0] += (mx / len) * sp;
    f.pos[1] += (my / len) * sp;
    f.pos[2] += (mz / len) * sp;
    if (this.data) {
      const lim = this.data.size * 1.5;
      f.pos[0] = clamp(f.pos[0], -lim, lim);
      f.pos[2] = clamp(f.pos[2], -lim, lim);
      const inside = Math.abs(f.pos[0]) < this.data.size / 2 && Math.abs(f.pos[2]) < this.data.size / 2;
      if (inside) {
        const g = this._ex(Math.max(this._groundY(f.pos[0], f.pos[2]), SEA - 2) + 1.62);
        if (f.pos[1] < g) f.pos[1] = g;
      }
      f.pos[1] = Math.min(f.pos[1], this._ex(1023) + this.data.size);
    }
  }

  // ------------------------------------------------------------ render
  _sun() {
    const T = TIMES[this.timeKey] || TIMES.golden;
    const el = (T.elev * Math.PI) / 180, az = (T.az * Math.PI) / 180;
    return { T, dir: [Math.sin(az) * Math.cos(el), Math.sin(el), -Math.cos(az) * Math.cos(el)] };
  }

  _renderShadow(sunDir) {
    const gl = this.gl;
    const d = this.data;
    let lo = Infinity, hi = -Infinity;
    for (let i = 0; i < d.H.length; i++) { lo = Math.min(lo, d.H[i]); hi = Math.max(hi, d.H[i]); }
    const cutDepth = d.cut ? d.cut.depth : 220;
    const yLo = this._ex(lo - cutDepth - 10), yHi = this._ex(hi + 20);
    const c = [0, (yLo + yHi) / 2, 0];
    const R = Math.hypot(d.size * 0.72, d.size * 0.72, (yHi - yLo) / 2) + 10;
    const eye = [c[0] + sunDir[0] * R * 2, c[1] + sunDir[1] * R * 2, c[2] + sunDir[2] * R * 2];
    const up = Math.abs(sunDir[1]) > 0.98 ? [0, 0, 1] : [0, 1, 0];
    const view = mat4.lookAt(mat4.create(), eye, c, up);
    const proj = mat4.ortho(mat4.create(), -R, R, -R, R, R * 0.5, R * 3.5);
    mat4.multiply(this.lightVP, proj, view);

    gl.bindFramebuffer(gl.FRAMEBUFFER, this.shadowFbo);
    gl.viewport(0, 0, this.shadowSize, this.shadowSize);
    gl.clear(gl.DEPTH_BUFFER_BIT);
    gl.enable(gl.DEPTH_TEST);
    gl.enable(gl.POLYGON_OFFSET_FILL);
    gl.polygonOffset(1.5, 3.0);
    const p = this.progDepth;
    gl.useProgram(p.program);
    gl.uniformMatrix4fv(p.u.uLightVP, false, this.lightVP);
    gl.uniform1f(p.u.uSea, SEA);
    gl.uniform1f(p.u.uExag, this.exag);
    const m = this.meshes.terrain;
    gl.bindVertexArray(m.vao);
    gl.drawArrays(gl.TRIANGLES, 0, m.count);
    if (this.showTrees && this.meshes.trees) {
      const q = this.progDepthTree;
      gl.useProgram(q.program);
      gl.uniformMatrix4fv(q.u.uLightVP, false, this.lightVP);
      gl.uniform1f(q.u.uSea, SEA);
      gl.uniform1f(q.u.uExag, this.exag);
      gl.bindVertexArray(this.meshes.trees.vao);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, 36, this.meshes.trees.count);
    }
    gl.disable(gl.POLYGON_OFFSET_FILL);
    gl.bindVertexArray(null);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    this.shadowDirty = false;
  }

  _setCommon(p, ctx) {
    const gl = this.gl;
    const { T, sunDir, viewProj, eye, time, fogDen } = ctx;
    const sc = T.sun.map((v) => v * T.int);
    gl.uniformMatrix4fv(p.u.uViewProj, false, viewProj);
    if (p.u.uLightVP) gl.uniformMatrix4fv(p.u.uLightVP, false, this.lightVP);
    gl.uniform3fv(p.u.uEye, eye);
    gl.uniform1f(p.u.uSea, SEA);
    gl.uniform1f(p.u.uExag, this.exag);
    if (p.u.uBias) gl.uniform1f(p.u.uBias, Math.max(0.6, this.data.cw * 0.35));
    gl.uniform3fv(p.u.uSunDir, sunDir);
    gl.uniform3fv(p.u.uSunCol, sc);
    gl.uniform3fv(p.u.uSkyAmb, T.skyAmb.map((v) => v * 0.9));
    gl.uniform3fv(p.u.uGroundAmb, T.ground);
    gl.uniform3fv(p.u.uHorizon, T.horizon);
    gl.uniform1f(p.u.uFogDen, fogDen);
    gl.uniform1f(p.u.uTime, time);
    if (p.u.uVoxel) gl.uniform1f(p.u.uVoxel, this.style === 'voxel' ? 1 : 0);
    if (p.u.uCutaway) gl.uniform1f(p.u.uCutaway, this.showCutaway ? 1 : 0);
    gl.uniform1f(p.u.uExposure, 0.95);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.shadowTex);
    gl.uniform1i(p.u.uShadowMap, 0);
  }

  _loop(now) {
    if (!this.active) return;
    requestAnimationFrame(this._loop);
    try {
      this._frame(now);
    } catch (e) {
      this.active = false;
      this.onError(e);
    }
  }

  _frame(now) {
    const gl = this.gl;
    resizeCanvas(this.canvas);
    const dt = Math.min(0.1, (now - (this._last || now)) / 1000);
    this._last = now;
    const time = (now - this.t0) / 1000;
    if (this.camMode === 'fly') this._updateFly(dt);

    const { T, dir: sunDir } = this._sun();
    const W = this.canvas.width, Hh = this.canvas.height;
    const d = this.data;

    let eye, center;
    if (this.camMode === 'orbit') {
      eye = this._orbitEye();
      center = this._exTarget();
    } else {
      eye = this.fly.pos.slice();
      const f = this._flyForward();
      center = [eye[0] + f[0], eye[1] + f[1], eye[2] + f[2]];
    }
    const size = d ? d.size : 1024;
    const camDist = this.camMode === 'orbit' ? this.orbit.dist : 50;
    const near = this.camMode === 'orbit' ? clamp(camDist / 400, 0.2, 20) : 0.15;
    const far = size * 8;
    const proj = mat4.perspective(mat4.create(), (55 * Math.PI) / 180, W / Hh, near, far);
    const view = mat4.lookAt(mat4.create(), eye, center, [0, 1, 0]);
    const viewProj = mat4.multiply(mat4.create(), proj, view);

    if (d && this.shadowDirty && this.meshes.terrain) this._renderShadow(sunDir);

    gl.viewport(0, 0, W, Hh);
    gl.clearColor(T.horizon[0], T.horizon[1], T.horizon[2], 1);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);

    // sky
    gl.disable(gl.DEPTH_TEST);
    gl.depthMask(false);
    const sky = this.progSky;
    gl.useProgram(sky.program);
    const inv = mat4.invert(mat4.create(), viewProj) || mat4.create();
    gl.uniformMatrix4fv(sky.u.uInvViewProj, false, inv);
    gl.uniform3fv(sky.u.uSunDir, sunDir);
    gl.uniform3fv(sky.u.uSunCol, T.sun);
    gl.uniform3fv(sky.u.uZenith, T.zenith);
    gl.uniform3fv(sky.u.uHorizon, T.horizon);
    gl.uniform3fv(sky.u.uGroundAmb, T.ground);
    gl.uniform1f(sky.u.uTime, time);
    gl.bindVertexArray(this.skyVao);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    gl.depthMask(true);

    if (!d || !this.meshes.terrain) return;
    const ctx = { T, sunDir, viewProj, eye, time, fogDen: 1 / (size * 2.4) };

    gl.enable(gl.DEPTH_TEST);
    gl.depthFunc(gl.LEQUAL);
    gl.disable(gl.CULL_FACE);
    const ps = this.progSurface;
    gl.useProgram(ps.program);
    this._setCommon(ps, ctx);
    gl.bindVertexArray(this.meshes.terrain.vao);
    gl.drawArrays(gl.TRIANGLES, 0, this.meshes.terrain.count);

    if (this.showTrees && this.meshes.trees) {
      const pt = this.progTree;
      gl.useProgram(pt.program);
      this._setCommon(pt, ctx);
      gl.enable(gl.CULL_FACE);
      gl.cullFace(gl.BACK);
      gl.bindVertexArray(this.meshes.trees.vao);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, 36, this.meshes.trees.count);
      gl.disable(gl.CULL_FACE);
    }

    if (this.meshes.water) {
      const pw = this.progWater;
      gl.useProgram(pw.program);
      this._setCommon(pw, ctx);
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, this.waterTex);
      gl.uniform1i(pw.u.uWaterTex, 1);
      gl.uniform4f(pw.u.uPatch, d.x0, d.z0, d.size, 0);
      gl.uniform3fv(pw.u.uZenith, T.zenith);
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
      gl.depthMask(false);
      gl.bindVertexArray(this.meshes.water.vao);
      gl.drawArrays(gl.TRIANGLES, 0, this.meshes.water.count);
      gl.depthMask(true);
      gl.disable(gl.BLEND);
      gl.activeTexture(gl.TEXTURE0);
    }
    gl.bindVertexArray(null);

    if (now - this.lastHud > 150) {
      this.lastHud = now;
      this.onHud(this.focusInfo());
    }
  }
}
