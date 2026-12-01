// SPDX-License-Identifier: MPL-2.0
//! A directory is one container. The root manifest is its only publication
//! point. A run retains the previous root before replacing it, so a historical
//! reference can never expose a snapshot that was only partially published.

use super::blob::{self, BlobRef};
use deeptime_model::{
    AnchoredHeader, CatalogDigest, CausalEvent, ContentHash, DeepTimeError, DeepTimeResult,
    DenseFieldPlane, FailureBundleHeader, FieldBuffer, FieldCatalog, FieldDType, FieldId,
    InteriorProfile, MaterialCatalog, PlanetBodyParams, PlanetId, PlanetSpec, ProvinceGraph,
    ReadModel, RunId, SimEra, StableId, StrataStack,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContainerProfile {
    Run,
    Planet,
    PlanetClient,
    Export,
}

#[derive(Debug, Clone, Copy)]
pub enum ProfileOrEpoch {
    Profile(ContainerProfile),
    Epoch(u64),
}
impl From<ContainerProfile> for ProfileOrEpoch {
    fn from(value: ContainerProfile) -> Self {
        Self::Profile(value)
    }
}
impl From<u64> for ProfileOrEpoch {
    fn from(value: u64) -> Self {
        Self::Epoch(value)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct FailureBundle {
    pub header: FailureBundleHeader,
    pub payload: Value,
}

#[derive(Serialize, Deserialize)]
struct Plane {
    field_id: FieldId,
    dtype: FieldDType,
    face_res: u32,
    values_le: BlobRef,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Metadata {
    run_id: RunId,
    era: SimEra,
    sim_time_s: f64,
    face_res: u32,
    spec: PlanetSpec,
    body_params: PlanetBodyParams,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format_version: u32,
    profile: ContainerProfile,
    epoch: u64,
    planet_id: PlanetId,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_planet_id: Option<PlanetId>,
    catalog_digest: CatalogDigest,
    metadata: BlobRef,
    field_catalog: BlobRef,
    material_catalog: BlobRef,
    fields: Vec<Plane>,
    strata: Vec<BlobRef>,
    interior: Vec<BlobRef>,
    anchored_headers: Vec<BlobRef>,
    anchored_payloads: BlobRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    events: Option<Vec<BlobRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provinces: Option<BlobRef>,
}

#[derive(Debug, Clone)]
pub struct ContainerStore {
    root: PathBuf,
}

impl ContainerStore {
    pub fn create(root: impl AsRef<Path>) -> DeepTimeResult<Self> {
        let root = root.as_ref();
        fs::create_dir_all(root.join("blobs"))?;
        blob::sync_dir(root)?;
        if let Some(parent) = root.parent().filter(|p| !p.as_os_str().is_empty()) {
            blob::sync_dir(parent)?;
        }
        Ok(Self {
            root: root.to_owned(),
        })
    }

    pub fn open(root: impl AsRef<Path>) -> DeepTimeResult<Self> {
        let store = Self {
            root: root.as_ref().to_owned(),
        };
        store.read_manifest(&store.root.join("manifest.json"))?;
        Ok(store)
    }

    fn lock(&self) -> DeepTimeResult<File> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(".writer.lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn read_manifest(&self, path: &Path) -> DeepTimeResult<Manifest> {
        let manifest: Manifest = serde_json::from_reader(File::open(path)?)?;
        if manifest.format_version != 3 {
            return Err(DeepTimeError::unsupported_version(format!(
                "container version {}",
                manifest.format_version
            )));
        }
        Ok(manifest)
    }

    fn dir(&self, name: &str) -> DeepTimeResult<PathBuf> {
        let path = self.root.join(name);
        fs::create_dir_all(&path)?;
        blob::sync_dir(&self.root)?;
        Ok(path)
    }

    fn json<T: Serialize + DeserializeOwned + PartialEq>(
        &self,
        value: &T,
    ) -> DeepTimeResult<BlobRef> {
        let bytes = serde_json::to_vec(value)?;
        // JSON represents non-finite floats as null, including Some(NaN).
        // Reject a lossy encoding before it can replace a loadable root.
        if serde_json::from_slice::<T>(&bytes).as_ref().ok() != Some(value) {
            return Err(DeepTimeError::invalid_config(
                "value is not losslessly representable in archive JSON",
            ));
        }
        blob::put(&self.root, &bytes)
    }

    fn get<T: DeserializeOwned>(&self, reference: &BlobRef) -> DeepTimeResult<T> {
        Ok(serde_json::from_slice(&blob::get(&self.root, reference)?)?)
    }

    fn rows<T: Serialize + DeserializeOwned + PartialEq>(
        &self,
        rows: &[T],
    ) -> DeepTimeResult<Vec<BlobRef>> {
        rows.chunks(4096)
            .map(|chunk| {
                let bytes = serde_json::to_vec(chunk)?;
                if serde_json::from_slice::<Vec<T>>(&bytes).as_deref().ok() != Some(chunk) {
                    return Err(DeepTimeError::invalid_config(
                        "table row is not losslessly representable in archive JSON",
                    ));
                }
                blob::put(&self.root, &bytes)
            })
            .collect()
    }

    fn read_rows<T: DeserializeOwned>(&self, chunks: &[BlobRef]) -> DeepTimeResult<Vec<T>> {
        let mut rows = Vec::new();
        for chunk in chunks {
            rows.extend(self.get::<Vec<T>>(chunk)?);
        }
        Ok(rows)
    }

    pub fn save_read_model(
        &self,
        profile: ContainerProfile,
        model: &ReadModel,
    ) -> DeepTimeResult<PlanetId> {
        let _lock = self.lock()?;
        self.save(profile, model, None)
    }

    /// Write a new, standalone client container. The caller supplies the exact
    /// field dependencies of its synthesis program, including extension fields.
    /// The returned ID pins this projection. The source ID records its origin.
    pub fn export_planet_client(
        &self,
        source: &ReadModel,
        synth_fields: &[FieldId],
    ) -> DeepTimeResult<PlanetId> {
        let _lock = self.lock()?;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_name() == ".writer.lock" {
                continue;
            }
            if entry.file_name() == "blobs" && fs::read_dir(entry.path())?.next().is_none() {
                continue;
            }
            return Err(DeepTimeError::invalid_config(
                "export_planet_client requires an empty destination",
            ));
        }
        let mut fields = BTreeMap::new();
        for &id in synth_fields {
            let field = source
                .fields
                .get(&id)
                .ok_or_else(|| DeepTimeError::unknown_field(&id.0.to_string()))?;
            if fields.insert(id, field.clone()).is_some() {
                return Err(DeepTimeError::invalid_config("duplicate client field"));
            }
        }
        let model = ReadModel {
            run_id: source.run_id,
            era: source.era.clone(),
            epoch: source.epoch,
            sim_time_s: source.sim_time_s,
            face_res: source.face_res,
            spec: source.spec.clone(),
            body_params: source.body_params.clone(),
            field_catalog: source.field_catalog.clone(),
            material_catalog: source.material_catalog.clone(),
            fields,
            strata: source.strata.clone(),
            interior: source.interior.clone(),
            anchored_headers: source.anchored_headers.clone(),
            anchored_payloads: source.anchored_payloads.clone(),
            events: Vec::new(),
            provinces: ProvinceGraph::default(),
        };
        self.save(
            ContainerProfile::PlanetClient,
            &model,
            Some(source.compute_planet_id()),
        )
    }

    /// The source ID is provenance declared by the exporter. Check it against
    /// the trusted server pin independently of the local projection's ID.
    pub fn source_planet_id(&self) -> DeepTimeResult<Option<PlanetId>> {
        Ok(self
            .read_manifest(&self.root.join("manifest.json"))?
            .source_planet_id)
    }

    fn save(
        &self,
        profile: ContainerProfile,
        model: &ReadModel,
        source_id: Option<PlanetId>,
    ) -> DeepTimeResult<PlanetId> {
        let root = self.root.join("manifest.json");
        let prior = match fs::read(&root) {
            Ok(bytes) => Some((serde_json::from_slice::<Manifest>(&bytes)?, bytes)),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some((previous, _)) = &prior {
            if previous.format_version != 3 {
                return Err(DeepTimeError::unsupported_version(
                    "existing manifest version",
                ));
            }
            if previous.profile != profile
                || (profile == ContainerProfile::Run && previous.epoch > model.epoch)
            {
                return Err(DeepTimeError::invalid_config(
                    "profile change or decreasing run epoch",
                ));
            }
        }
        if profile != ContainerProfile::Run && self.root.join("checkpoints").try_exists()? {
            return Err(DeepTimeError::invalid_config(
                "checkpoints require the run profile",
            ));
        }
        let metadata = Metadata {
            run_id: model.run_id,
            era: model.era.clone(),
            sim_time_s: model.sim_time_s,
            face_res: model.face_res,
            spec: model.spec.clone(),
            body_params: model.body_params.clone(),
        };
        let fields = model
            .fields
            .iter()
            .map(|(&id, plane)| {
                let (dtype, bytes) = encode_values(&plane.buffer);
                validate_plane(model.face_res, &model.field_catalog, id, plane, dtype)?;
                Ok(Plane {
                    field_id: id,
                    dtype,
                    face_res: plane.face_res,
                    values_le: blob::put(&self.root, &bytes)?,
                })
            })
            .collect::<DeepTimeResult<_>>()?;
        let id = model.compute_planet_id();
        let manifest = Manifest {
            format_version: 3,
            profile,
            epoch: model.epoch,
            planet_id: id,
            source_planet_id: source_id,
            catalog_digest: model.catalog_digest(),
            metadata: self.json(&metadata)?,
            field_catalog: blob::put(&self.root, &serde_json::to_vec(&model.field_catalog)?)?,
            material_catalog: blob::put(&self.root, &serde_json::to_vec(&model.material_catalog)?)?,
            fields,
            strata: self.rows(&model.strata)?,
            interior: self.rows(&model.interior)?,
            anchored_headers: self.rows(&model.anchored_headers)?,
            anchored_payloads: self.json(&model.anchored_payloads)?,
            events: if source_id.is_none() {
                Some(self.rows(&model.events)?)
            } else {
                None
            },
            provinces: if source_id.is_none() {
                Some(self.json(&model.provinces)?)
            } else {
                None
            },
        };
        let (fc, mc) = self.catalogs(&manifest)?;
        if fc != model.field_catalog || mc != model.material_catalog {
            return Err(DeepTimeError::invalid_config(
                "catalog indices or JSON values do not round trip",
            ));
        }
        let bytes = serde_json::to_vec_pretty(&manifest)?;
        if let Some((previous, old)) = prior
            && profile == ContainerProfile::Run
        {
            if previous.epoch == model.epoch && old != bytes {
                return Err(DeepTimeError::invalid_config(
                    "run epoch already committed with different data",
                ));
            }
            if previous.epoch < model.epoch {
                immutable(
                    &self
                        .dir("epochs")?
                        .join(format!("epoch_{}.json", previous.epoch)),
                    &old,
                )?;
            }
        }
        blob::publish(&root, |f| Ok(f.write_all(&bytes)?))?;
        Ok(id)
    }

    pub fn load_read_model(
        &self,
        selector: impl Into<ProfileOrEpoch>,
    ) -> DeepTimeResult<ReadModel> {
        let mut m = self.read_manifest(&self.root.join("manifest.json"))?;
        match selector.into() {
            ProfileOrEpoch::Profile(p) if p != m.profile => {
                return Err(DeepTimeError::invalid_config("container profile mismatch"));
            }
            ProfileOrEpoch::Epoch(epoch) if epoch != m.epoch => {
                if m.profile != ContainerProfile::Run || epoch > m.epoch {
                    return Err(DeepTimeError::invalid_config("unpublished epoch"));
                }
                m = self
                    .read_manifest(&self.root.join("epochs").join(format!("epoch_{epoch}.json")))?;
                if m.profile != ContainerProfile::Run || m.epoch != epoch {
                    return Err(DeepTimeError::corrupt_archive(
                        "wrong immutable epoch reference",
                    ));
                }
            }
            _ => {}
        }
        self.decode(m)
    }

    /// Verify the advertised source and projection pins against the expected
    /// pair supplied by the server before loading the selected client bundle.
    pub fn load_planet_client(
        &self,
        source: PlanetId,
        projection: PlanetId,
    ) -> DeepTimeResult<ReadModel> {
        let m = self.read_manifest(&self.root.join("manifest.json"))?;
        if m.profile != ContainerProfile::PlanetClient
            || m.source_planet_id != Some(source)
            || m.planet_id != projection
        {
            return Err(DeepTimeError::corrupt_archive(
                "client source or projection pin mismatch",
            ));
        }
        self.decode(m)
    }

    fn decode(&self, m: Manifest) -> DeepTimeResult<ReadModel> {
        let meta: Metadata = self.get(&m.metadata)?;
        let (field_catalog, material_catalog) = self.catalogs(&m)?;
        let mut fields = BTreeMap::new();
        for p in m.fields {
            let plane = DenseFieldPlane {
                field_id: p.field_id,
                face_res: p.face_res,
                buffer: decode_values(p.dtype, &blob::get(&self.root, &p.values_le)?)?,
            };
            validate_plane(meta.face_res, &field_catalog, p.field_id, &plane, p.dtype)?;
            if fields.insert(p.field_id, plane).is_some() {
                return Err(DeepTimeError::corrupt_archive("duplicate field plane"));
            }
        }
        let (events, provinces) = match (m.source_planet_id, m.events, m.provinces) {
            (None, Some(events), Some(provinces)) => (
                self.read_rows::<CausalEvent>(&events)?,
                self.get(&provinces)?,
            ),
            (Some(_), None, None) if m.profile == ContainerProfile::PlanetClient => {
                (Vec::new(), ProvinceGraph::default())
            }
            _ => return Err(DeepTimeError::corrupt_archive("incomplete profile tables")),
        };
        let model = ReadModel {
            run_id: meta.run_id,
            era: meta.era,
            epoch: m.epoch,
            sim_time_s: meta.sim_time_s,
            face_res: meta.face_res,
            spec: meta.spec,
            body_params: meta.body_params,
            field_catalog,
            material_catalog,
            fields,
            strata: self.read_rows::<StrataStack>(&m.strata)?,
            interior: self.read_rows::<InteriorProfile>(&m.interior)?,
            anchored_headers: self.read_rows::<AnchoredHeader>(&m.anchored_headers)?,
            anchored_payloads: self.get::<BTreeMap<StableId, Value>>(&m.anchored_payloads)?,
            events,
            provinces,
        };
        if model.compute_planet_id() != m.planet_id {
            return Err(DeepTimeError::corrupt_archive("planet ID mismatch"));
        }
        Ok(model)
    }

    fn catalogs(&self, m: &Manifest) -> DeepTimeResult<(FieldCatalog, MaterialCatalog)> {
        let mut field_catalog: FieldCatalog = self.get(&m.field_catalog)?;
        field_catalog.rebuild_indices()?;
        let mut material_catalog: MaterialCatalog = self.get(&m.material_catalog)?;
        material_catalog.rebuild_index()?;
        if material_catalog.digest(&field_catalog) != m.catalog_digest {
            return Err(DeepTimeError::corrupt_archive(
                "embedded catalog digest mismatch",
            ));
        }
        Ok((field_catalog, material_catalog))
    }

    pub fn save_checkpoint(&self, epoch: u64, raw: &[u8]) -> DeepTimeResult<ContentHash> {
        let _lock = self.lock()?;
        let path = self.root.join("manifest.json");
        if path.try_exists()? && self.read_manifest(&path)?.profile != ContainerProfile::Run {
            return Err(DeepTimeError::invalid_config(
                "checkpoint requires run profile",
            ));
        }
        let reference = blob::put(&self.root, raw)?;
        immutable(
            &self.dir("checkpoints")?.join(format!("epoch_{epoch}.json")),
            &serde_json::to_vec(&reference)?,
        )?;
        blob::hash(&reference)
    }

    pub fn load_checkpoint(&self, hash: ContentHash) -> DeepTimeResult<Vec<u8>> {
        blob::get_hash(&self.root, hash)
    }

    pub fn write_failure_bundle(
        &self,
        header: &FailureBundleHeader,
        payload_json: &Value,
    ) -> DeepTimeResult<PathBuf> {
        let _lock = self.lock()?;
        let bytes = serde_json::to_vec(&FailureBundle {
            header: header.clone(),
            payload: payload_json.clone(),
        })?;
        let path = self
            .dir("failures")?
            .join(format!("{}.json", ContentHash::of_bytes(&bytes)));
        immutable(&path, &bytes)?;
        Ok(path)
    }

    pub fn read_failure_bundle(&self, path: impl AsRef<Path>) -> DeepTimeResult<FailureBundle> {
        let path = path.as_ref();
        let bytes = fs::read(path)?;
        if path.file_stem().and_then(|s| s.to_str())
            != Some(&ContentHash::of_bytes(&bytes).to_hex())
        {
            return Err(DeepTimeError::corrupt_archive(
                "failure bundle digest mismatch",
            ));
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn immutable(path: &Path, bytes: &[u8]) -> DeepTimeResult<()> {
    match fs::read(path) {
        Ok(old) if old == bytes => Ok(()),
        Ok(_) => Err(DeepTimeError::invalid_config(format!(
            "immutable reference conflict at {}",
            path.display()
        ))),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            blob::publish(path, |f| Ok(f.write_all(bytes)?))
        }
        Err(e) => Err(e.into()),
    }
}

fn validate_plane(
    res: u32,
    catalog: &FieldCatalog,
    id: FieldId,
    plane: &DenseFieldPlane,
    dtype: FieldDType,
) -> DeepTimeResult<()> {
    let cells = (res as u64).pow(2).checked_mul(6);
    if plane.face_res != res
        || plane.field_id != id
        || cells != Some(plane.buffer.len() as u64)
        || catalog.get_by_id(id)?.dtype != dtype
    {
        return Err(DeepTimeError::corrupt_archive(format!(
            "invalid dimensions, id or dtype of field {}",
            id.0
        )));
    }
    Ok(())
}

fn encode_values(buffer: &FieldBuffer) -> (FieldDType, Vec<u8>) {
    match buffer {
        FieldBuffer::F32(v) => (
            FieldDType::F32,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        ),
        FieldBuffer::F64(v) => (
            FieldDType::F64,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        ),
        FieldBuffer::U16(v) => (
            FieldDType::U16,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        ),
        FieldBuffer::U32(v) => (
            FieldDType::U32,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        ),
    }
}

fn decode_values(dtype: FieldDType, raw: &[u8]) -> DeepTimeResult<FieldBuffer> {
    macro_rules! decode {
        ($variant:ident, $ty:ty) => {{
            let (words, rest) = raw.as_chunks::<{ size_of::<$ty>() }>();
            if !rest.is_empty() {
                return Err(DeepTimeError::corrupt_archive("partial field value"));
            }
            FieldBuffer::$variant(words.iter().map(|w| <$ty>::from_le_bytes(*w)).collect())
        }};
    }
    Ok(match dtype {
        FieldDType::F32 => decode!(F32, f32),
        FieldDType::F64 => decode!(F64, f64),
        FieldDType::U16 => decode!(U16, u16),
        FieldDType::U32 => decode!(U32, u32),
        _ => {
            return Err(DeepTimeError::corrupt_archive(
                "unsupported scalar field dtype",
            ));
        }
    })
}
