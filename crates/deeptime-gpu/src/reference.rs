// SPDX-License-Identifier: MPL-2.0
//! Host emulation of the WGSL kernels, compiled only under `cfg(test)` so it can never be
//! selected as a runtime backend (D-04). It reproduces the device arithmetic (df64 or f32),
//! the one-row-per-invocation SpMV, the 256-wide fixed tree reductions, and the host f64
//! partial sums, which lets the headless tests run the complete refinement driver.

use crate::backend::GpuPrecisionMode;
use crate::df64::Df64;
use crate::pcg_gpu::{CgDevice, ScaledSystem};
use crate::shaders::WORKGROUP_SIZE;
use deeptime_model::DeepTimeResult;

/// Device scalar arithmetic, mirroring a WGSL prelude.
pub trait RealOps: Copy {
    const MODE: GpuPrecisionMode;
    fn zero() -> Self;
    fn from_f64(v: f64) -> Self;
    fn from_pair(v: [f32; 2]) -> Self;
    fn to_f64(self) -> f64;
    fn add(self, b: Self) -> Self;
    fn neg(self) -> Self;
    fn mul(self, b: Self) -> Self;
}

impl RealOps for Df64 {
    const MODE: GpuPrecisionMode = GpuPrecisionMode::DoubleFloatEmulated;
    fn zero() -> Self {
        Df64::ZERO
    }
    fn from_f64(v: f64) -> Self {
        Df64::from_f64(v)
    }
    fn from_pair(v: [f32; 2]) -> Self {
        Df64::from_pair(v)
    }
    fn to_f64(self) -> f64 {
        Df64::to_f64(self)
    }
    fn add(self, b: Self) -> Self {
        Df64::add(self, b)
    }
    fn neg(self) -> Self {
        Df64::neg(self)
    }
    fn mul(self, b: Self) -> Self {
        Df64::mul(self, b)
    }
}

impl RealOps for f32 {
    const MODE: GpuPrecisionMode = GpuPrecisionMode::F32Fast;
    fn zero() -> Self {
        0.0
    }
    fn from_f64(v: f64) -> Self {
        v as f32
    }
    fn from_pair(v: [f32; 2]) -> Self {
        v[0]
    }
    fn to_f64(self) -> f64 {
        f64::from(self)
    }
    fn add(self, b: Self) -> Self {
        self + b
    }
    fn neg(self) -> Self {
        -self
    }
    fn mul(self, b: Self) -> Self {
        self * b
    }
}

pub struct HostCg<R: RealOps> {
    n: usize,
    idx: Vec<u32>,
    vals: Vec<R>,
    x: Vec<R>,
    r: Vec<R>,
    p: Vec<R>,
    q: Vec<R>,
}

/// Fixed-shape workgroup tree reduction + host f64 partial sum, exactly as on the device.
pub fn tree_dot<R: RealOps>(contrib: impl Fn(usize) -> R, n: usize) -> f64 {
    let wg = WORKGROUP_SIZE as usize;
    let mut total = 0.0;
    let mut tree = vec![R::zero(); wg];
    for g in 0..n.div_ceil(wg) {
        for (lid, slot) in tree.iter_mut().enumerate() {
            let i = g * wg + lid;
            *slot = if i < n { contrib(i) } else { R::zero() };
        }
        let mut s = wg / 2;
        while s > 0 {
            for lid in 0..s {
                tree[lid] = tree[lid].add(tree[lid + s]);
            }
            s >>= 1;
        }
        total += tree[0].to_f64();
    }
    total
}

impl<R: RealOps> HostCg<R> {
    pub fn new(sys: &ScaledSystem) -> Self {
        let n = sys.n;
        Self {
            n,
            idx: sys.idx.clone(),
            vals: sys.vals.iter().map(|&v| R::from_f64(v)).collect(),
            x: vec![R::zero(); n],
            r: vec![R::zero(); n],
            p: vec![R::zero(); n],
            q: vec![R::zero(); n],
        }
    }

    fn scalar(v: f64) -> R {
        R::from_pair(Df64::from_f64(v).to_pair())
    }
}

impl<R: RealOps> CgDevice for HostCg<R> {
    fn load_rhs(&mut self, rhs: &[f64]) -> DeepTimeResult<()> {
        self.r = rhs.iter().map(|&v| R::from_f64(v)).collect();
        self.p = self.r.clone();
        self.x = vec![R::zero(); self.n];
        Ok(())
    }

    fn spmv_dot(&mut self, beta: Option<f64>) -> DeepTimeResult<f64> {
        if let Some(beta) = beta {
            let beta = Self::scalar(beta);
            for (pi, ri) in self.p.iter_mut().zip(&self.r) {
                *pi = ri.add(beta.mul(*pi));
            }
        }
        let off = self.n + 1;
        for i in 0..self.n {
            let mut acc = R::zero();
            for k in self.idx[i] as usize..self.idx[i + 1] as usize {
                let c = self.idx[off + k] as usize;
                acc = acc.add(self.vals[k].mul(self.p[c]));
            }
            self.q[i] = acc;
        }
        Ok(tree_dot(|i| self.q[i].mul(self.p[i]), self.n))
    }

    fn update_xr_dot(&mut self, alpha: f64) -> DeepTimeResult<f64> {
        let alpha = Self::scalar(alpha);
        for i in 0..self.n {
            self.x[i] = self.x[i].add(alpha.mul(self.p[i]));
            self.r[i] = self.r[i].add(alpha.mul(self.q[i]).neg());
        }
        Ok(tree_dot(|i| self.r[i].mul(self.r[i]), self.n))
    }

    fn read_x(&mut self) -> DeepTimeResult<Vec<f64>> {
        Ok(self.x.iter().map(|v| v.to_f64()).collect())
    }
}
