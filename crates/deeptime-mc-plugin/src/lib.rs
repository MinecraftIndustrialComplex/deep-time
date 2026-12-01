// SPDX-License-Identifier: MPL-2.0
//! Tier 3 `mic-native` plugin bridging Deep Time V2 to Minecraft 1.21.1 via `mic-native-rt` and
//! `mic-native-bridge` (`MNR1` registry tables, `MNC1` zero-copy tall chunk columns, lock-free
//! `SnapshotCell` C-ABI services).

pub mod chunk_fill;
pub mod services;
pub mod v3;

use chunk_fill::{DhLodColumn, RuntimePalette, fill_chunk_column_mnc1, fill_dh_lod_grid};
use deeptime_core::{Executor, PlanetSpec, PlanetWorld, SimSession};
use deeptime_synth::HeightMapping;
use mic_native_bridge::{BridgeError, RegistryTable};
use mic_native_rt::{self as rt, Pool};
use services::{
    DYNAMICS_SERVICE_V1, PLANET_SERVICE_V1, SERVICE_DYNAMICS, SERVICE_PLANET, SERVICE_SITES,
    SITES_SERVICE_V1, publish_world,
};
use std::sync::{Arc, RwLock};

/// Adapts a `mic-native` thread pool (`Pool::Foreground` or `Pool::Background`) to `deeptime-core`'s
/// `Executor` trait so Deep Time owns zero private thread pools inside Minecraft.
#[derive(Clone, Copy, Debug)]
pub struct MicNativeExecutor {
    pub pool: Pool,
}

impl MicNativeExecutor {
    pub fn foreground() -> Self {
        Self {
            pool: Pool::Foreground,
        }
    }

    pub fn background() -> Self {
        Self {
            pool: Pool::Background,
        }
    }
}

impl Executor for MicNativeExecutor {
    fn num_threads(&self) -> usize {
        rt::governor::pool_info(self.pool)
            .map(|info| info.threads.max(1) as usize)
            .unwrap_or(1)
    }

    fn par_range(&self, len: usize, min_chunk: usize, f: &(dyn Fn(usize, usize) + Sync)) {
        if len == 0 {
            return;
        }
        let chunk = min_chunk.max(1);
        let num_chunks = len.div_ceil(chunk);
        if num_chunks <= 1 {
            f(0, len);
            return;
        }
        let res = rt::scope(self.pool, |s| -> rt::Result<()> {
            for c in 0..num_chunks {
                let start = c * chunk;
                let end = (start + chunk).min(len);
                s.spawn(move || f(start, end))?;
            }
            Ok(())
        });
        if res.is_err() {
            // Safe fallback if called outside an active host or on priority-inversion refusal
            f(0, len);
        }
    }
}

/// High-level session handle used by the Java adapter (via JNI) or Rust integration tests.
pub struct McWorldBridge {
    pub world: Arc<PlanetWorld>,
    pub palette: RwLock<RuntimePalette>,
    pub mapping: HeightMapping,
    pub circumference_blocks: f64,
}

impl McWorldBridge {
    pub fn generate(spec: PlanetSpec, circumference_blocks: f64, exec: &dyn Executor) -> Self {
        let world = SimSession::new(spec).run_to_completion(exec);
        let mapping = HeightMapping::minecraft_tall();
        publish_world(world.clone(), circumference_blocks, mapping);
        let palette = RuntimePalette::default_synthetic(&world);
        Self {
            world: Arc::new(world),
            palette: RwLock::new(palette),
            mapping,
            circumference_blocks,
        }
    }

    /// Ingests `MNR1` block-state and biome registry tables sent by Java once per world load.
    pub fn set_registries(
        &self,
        block_mnr1_bytes: &[u8],
        biome_mnr1_bytes: &[u8],
    ) -> Result<(), BridgeError> {
        let blocks = RegistryTable::decode(block_mnr1_bytes)?;
        let biomes = RegistryTable::decode(biome_mnr1_bytes)?;
        let pal = RuntimePalette::from_registry_tables(&self.world, &blocks, &biomes);
        if let Ok(mut guard) = self.palette.write() {
            *guard = pal;
        }
        Ok(())
    }

    /// Fills a full tall chunk column (`y = -256..1023`, 80 sections) directly into an off-heap
    /// `MNC1` slab buffer.
    pub fn fill_chunk_column(
        &self,
        chunk_x: i32,
        chunk_z: i32,
        out_slab: &mut [u8],
    ) -> Result<usize, BridgeError> {
        let pal = self
            .palette
            .read()
            .map_err(|_| BridgeError::InvalidData("palette lock poisoned"))?;
        fill_chunk_column_mnc1(
            &self.world,
            &pal,
            self.mapping,
            self.circumference_blocks,
            chunk_x,
            chunk_z,
            out_slab,
        )
    }

    pub fn fill_dh_lod(
        &self,
        origin_x: i32,
        origin_z: i32,
        step_blocks: i32,
        grid_size: usize,
    ) -> Result<Vec<DhLodColumn>, BridgeError> {
        let pal = self
            .palette
            .read()
            .map_err(|_| BridgeError::InvalidData("palette lock poisoned"))?;
        Ok(fill_dh_lod_grid(
            &self.world,
            &pal,
            self.mapping,
            self.circumference_blocks,
            origin_x,
            origin_z,
            step_blocks,
            grid_size,
        ))
    }
}

fn plugin_init(host: &'static rt::Host) -> rt::Result<()> {
    v3::services::publish()?;
    rt::services::publish(
        SERVICE_PLANET,
        rt::services::version(1, 0),
        &PLANET_SERVICE_V1,
    )?;
    rt::services::publish(
        SERVICE_DYNAMICS,
        rt::services::version(1, 0),
        &DYNAMICS_SERVICE_V1,
    )?;
    rt::services::publish(
        SERVICE_SITES,
        rt::services::version(1, 0),
        &SITES_SERVICE_V1,
    )?;
    rt::info(&format!(
        "{}: Deep Time V2 plugin initialized (services: {}, {}, {})",
        host.plugin_name(),
        SERVICE_PLANET,
        SERVICE_DYNAMICS,
        SERVICE_SITES
    ));
    Ok(())
}

mic_native_rt::plugin!(plugin_init);

#[cfg(test)]
mod tests {
    use super::*;
    use deeptime_core::SerialExecutor;
    use mic_native_bridge::{DecodedSection, decode_chunk_column};
    use std::time::Instant;

    #[test]
    fn tall_world_mnc1_chunk_fill_and_throughput() {
        let mut spec = PlanetSpec::earthlike(2026);
        spec.face_res = 16;
        spec.duration_myr = 60.0;
        spec.dt_myr = 4.0;
        let bridge = McWorldBridge::generate(spec, 32_768.0, &SerialExecutor);

        // Sync MNR1 block & biome registry tables exactly as Java will
        let mut block_reg = RegistryTable::new(mic_native_bridge::KIND_BLOCK_STATE);
        for name in [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:water",
            "minecraft:packed_ice",
            "minecraft:snow_block",
            "minecraft:grass_block",
            "minecraft:dirt",
            "minecraft:sand",
            "minecraft:gravel",
            "minecraft:bedrock",
            "minecraft:granite",
            "minecraft:basalt",
            "minecraft:deepslate",
        ] {
            block_reg.intern(name).unwrap();
        }
        let mut biome_reg = RegistryTable::new(mic_native_bridge::KIND_BIOME);
        for name in [
            "minecraft:ocean",
            "minecraft:jungle",
            "minecraft:plains",
            "minecraft:desert",
            "minecraft:taiga",
            "minecraft:snowy_plains",
        ] {
            biome_reg.intern(name).unwrap();
        }
        let mut block_buf = vec![0u8; 4096];
        let block_len = block_reg.encode(&mut block_buf).unwrap();
        let mut biome_buf = vec![0u8; 4096];
        let biome_len = biome_reg.encode(&mut biome_buf).unwrap();
        bridge
            .set_registries(&block_buf[..block_len], &biome_buf[..biome_len])
            .unwrap();

        // Fill 32 tall chunks (80 sections each = 327,680 blocks/chunk) and verify roundtrip + speed!
        let mut slab = vec![0u8; 512 * 1024];
        let t0 = Instant::now();
        let mut total_bytes = 0usize;
        let mut empty_air_sections = 0usize;
        for cz in 0..4 {
            for cx in 0..8 {
                let n = bridge.fill_chunk_column(cx * 8, cz * 8, &mut slab).unwrap();
                total_bytes += n;
                let dec = decode_chunk_column(&slab[..n]).unwrap();
                assert_eq!(dec.sections.len(), 80);
                for (sec, _) in &dec.sections {
                    if matches!(sec, DecodedSection::EmptyAir) {
                        empty_air_sections += 1;
                    }
                }
            }
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let avg_bytes = total_bytes / 32;
        assert!(
            empty_air_sections > 32 * 30,
            "expected massive EmptyAir sky compaction, got {empty_air_sections}"
        );
        assert!(
            avg_bytes < 50_000,
            "expected compact MNC1 frames (<50 KB/chunk), got {avg_bytes} bytes"
        );
        eprintln!(
            "32 tall 80-section chunks filled in {elapsed_ms:.2} ms ({:.2} ms/chunk), avg {avg_bytes} bytes/chunk",
            elapsed_ms / 32.0
        );

        // Verify DH LOD grid synthesis
        let lod = bridge.fill_dh_lod(0, 0, 16, 16).unwrap();
        assert_eq!(lod.len(), 256);

        // Verify lock-free service query
        unsafe {
            let snap = (PLANET_SERVICE_V1.acquire_snapshot)();
            assert!(!snap.is_null());
            let _e = (PLANET_SERVICE_V1.query_elevation_m)(snap, 1.0, 0.0, 0.0);
            (PLANET_SERVICE_V1.release_snapshot)(snap);
            assert_eq!((DYNAMICS_SERVICE_V1.step_days)(10.0), 0);
        }
    }
}
