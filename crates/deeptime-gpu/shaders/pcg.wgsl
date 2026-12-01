// SPDX-License-Identifier: MPL-2.0
// Conjugate-gradient kernels on a Jacobi-scaled CSR matrix, written once against the `Real`
// interface supplied by a precision prelude (`df64.wgsl` or `f32.wgsl`).
//
// The host applies Jacobi preconditioning as the exact symmetric scaling
// `A_hat = D^-1/2 A D^-1/2` (unit diagonal), so preconditioned CG on `A` is plain CG on
// `A_hat` and the preconditioned residual equals the residual. Every device value stays near
// unit magnitude, far from the f32 exponent limits.
//
// Determinism: each invocation owns one row; each workgroup reduces its 256 contributions with
// a fixed binary tree in workgroup memory and writes one partial; the host adds the partials
// in index order in f64. No atomics, so the result never depends on scheduling.

struct Params {
    n: u32,
    // Offset of `col_idx` inside the packed `idx` buffer (`row_ptr` occupies `0..=n`).
    col_offset: u32,
    groups_x: u32,
    // Runtime zero: the df64 prelude's optimization barrier mask (see `df64.wgsl`).
    guard_mask: u32,
    alpha: vec2<f32>,
    beta: vec2<f32>,
}

const WG: u32 = 256u;

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> idx: array<u32>;
@group(0) @binding(2) var<storage, read> vals: array<Real>;
@group(0) @binding(3) var<storage, read_write> x: array<Real>;
@group(0) @binding(4) var<storage, read_write> r: array<Real>;
@group(0) @binding(5) var<storage, read_write> p: array<Real>;
@group(0) @binding(6) var<storage, read_write> q: array<Real>;
@group(0) @binding(7) var<storage, read_write> partials: array<vec2<f32>>;

var<workgroup> tree: array<Real, 256>;

fn df64_mask() -> u32 {
    return params.guard_mask;
}

fn group_index(wid: vec3<u32>) -> u32 {
    return wid.y * params.groups_x + wid.x;
}

// Fixed-shape tree reduction of one value per invocation into `partials[group]`.
fn reduce_store(lid: u32, group: u32, v: Real) {
    tree[lid] = v;
    workgroupBarrier();
    for (var s = WG / 2u; s > 0u; s = s >> 1u) {
        if (lid < s) {
            tree[lid] = r_add(tree[lid], tree[lid + s]);
        }
        workgroupBarrier();
    }
    if (lid == 0u) {
        partials[group] = r_to_pair(tree[0]);
    }
}

// q = A p, partial sums of p . q.
@compute @workgroup_size(256)
fn spmv_dot(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let group = group_index(wid);
    let i = group * WG + lid;
    var contrib = r_zero();
    if (i < params.n) {
        var acc = r_zero();
        let end = idx[i + 1u];
        for (var k = idx[i]; k < end; k = k + 1u) {
            let c = idx[params.col_offset + k];
            acc = r_add(acc, r_mul(vals[k], p[c]));
        }
        q[i] = acc;
        contrib = r_mul(acc, p[i]);
    }
    reduce_store(lid, group, contrib);
}

// x += alpha p, r -= alpha q, partial sums of r . r.
@compute @workgroup_size(256)
fn update_xr_dot(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let group = group_index(wid);
    let i = group * WG + lid;
    let alpha = r_from_pair(params.alpha);
    var contrib = r_zero();
    if (i < params.n) {
        x[i] = r_add(x[i], r_mul(alpha, p[i]));
        let ri = r_add(r[i], r_neg(r_mul(alpha, q[i])));
        r[i] = ri;
        contrib = r_mul(ri, ri);
    }
    reduce_store(lid, group, contrib);
}

// p = r + beta p (the preconditioned residual is r after Jacobi scaling).
@compute @workgroup_size(256)
fn update_p(
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let i = group_index(wid) * WG + lid;
    if (i < params.n) {
        p[i] = r_add(r[i], r_mul(r_from_pair(params.beta), p[i]));
    }
}
