//! Test-only bundle writer (feature `test-support`). Never enabled in production builds.
//!
//! Keys are generated at run time from the operating system's random source and live only
//! in memory; no private key is stored in the repository.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signer, SigningKey};
use rand::RngCore;
use serde_json::{json, Value};
use starkpel_core::crypto::{sha256_hex, KeyRing, KeyUsage};
use starkpel_core::ids::KeyId;

use crate::case::tet_signed_volume6;

/// An ephemeral Ed25519 key for bundle signatures.
pub struct TestSigner {
    key: SigningKey,
    key_id: KeyId,
}

impl TestSigner {
    /// A fresh random key with this identifier.
    ///
    /// # Panics
    /// If `key_id` is not a valid `common.key_id` (test code only).
    #[must_use]
    pub fn generate(key_id: &str) -> Self {
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);
        Self {
            key: SigningKey::from_bytes(&seed),
            key_id: KeyId::new(key_id).expect("test key id must be valid"),
        }
    }

    /// Key identifier.
    #[must_use]
    pub fn key_id(&self) -> &KeyId {
        &self.key_id
    }

    /// Public key bytes.
    #[must_use]
    pub fn public_key(&self) -> [u8; 32] {
        self.key.verifying_key().to_bytes()
    }

    /// Ed25519 signature of `message`.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.key.sign(message).to_bytes()
    }

    /// A key ring that trusts this key for bundles.
    ///
    /// # Panics
    /// Never in practice: one key with one usage is always accepted.
    #[must_use]
    pub fn key_ring(&self) -> KeyRing {
        let mut ring = KeyRing::new();
        ring.insert(self.key_id.clone(), &self.public_key(), &[KeyUsage::Bundle])
            .expect("a single bundle key is accepted");
        ring
    }
}

/// A unique directory under the system temporary directory, removed on drop.
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    /// Creates a fresh, empty directory.
    ///
    /// # Panics
    /// If the directory cannot be created (test code only).
    #[must_use]
    pub fn new(tag: &str) -> Self {
        let mut nonce = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut nonce);
        let name = format!(
            "starkpel-scene-{tag}-{}-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed),
            hex::encode(nonce)
        );
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).expect("create temporary directory");
        Self { path }
    }

    /// Its path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `path/relative`.
    #[must_use]
    pub fn join(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Little-endian bytes of `f32` values.
#[must_use]
pub fn f32_bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Little-endian bytes of `u32` values.
#[must_use]
pub fn u32_bytes(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Vertex `i` of a cube of side `side` with a corner at `origin`: bit 0 is x, bit 1 y, bit 2 z.
#[must_use]
pub fn cube_vertex(i: u32, origin: [f32; 3], side: f32) -> [f32; 3] {
    [
        origin[0] + side * (i & 1) as f32,
        origin[1] + side * ((i >> 1) & 1) as f32,
        origin[2] + side * ((i >> 2) & 1) as f32,
    ]
}

/// The 12 triangles of the cube of [`cube_vertex`].
pub const CUBE_TRIANGLES: [[u32; 3]; 12] = [
    [0, 2, 1],
    [1, 2, 3],
    [4, 5, 6],
    [5, 7, 6],
    [0, 1, 4],
    [1, 5, 4],
    [2, 6, 3],
    [3, 6, 7],
    [0, 4, 2],
    [2, 4, 6],
    [1, 3, 5],
    [3, 7, 5],
];

/// Six positively oriented tetrahedra filling the cube of [`cube_vertex`] (Kuhn split).
#[must_use]
pub fn cube_tetrahedra(nodes: &[[f32; 3]]) -> Vec<[u32; 4]> {
    let mut tets = Vec::new();
    for (a, b) in [(0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)] {
        let mut tet = [0u32, 1 << a, (1 << a) | (1 << b), 7];
        let v = |i: u32| glam::Vec3::from_array(nodes[i as usize]);
        if tet_signed_volume6(v(tet[0]), v(tet[1]), v(tet[2]), v(tet[3])) < 0.0 {
            tet.swap(2, 3);
        }
        tets.push(tet);
    }
    tets
}

/// Phases of the test phantom.
pub const PHANTOM_PHASES: u32 = 3;
/// Side of the simulation cube of the phantom, metres. Its corner is at the origin.
pub const PHANTOM_SIM_SIDE: f32 = 0.02;

/// Endocardium vertex `i` at `phase` of the phantom: a cube centred at the origin with half
/// side `0.01 × (1 + 0.1 × phase)`.
#[must_use]
pub fn phantom_endo_vertex(i: u32, phase: u32) -> [f32; 3] {
    let h = 0.01 * (1.0 + 0.1 * phase as f32);
    cube_vertex(i, [-h, -h, -h], 2.0 * h)
}

/// A bundle under construction: the manifest as JSON and the blob contents by name.
#[derive(Debug, Clone)]
pub struct BundleBuilder {
    /// The manifest. Edit freely; call [`Self::refresh_descriptors`] after changing blobs.
    pub manifest: Value,
    /// Blob contents by blob name; written to `blobs/<name>.bin`.
    pub blobs: BTreeMap<String, Vec<u8>>,
}

fn template_full() -> Value {
    json!({
        "template_format": 1,
        "template_id": "septal_myectomy",
        "template_version": 1,
        "title": "Septal myectomy rehearsal (test template)",
        "clinically_validated": false,
        "tools_enabled": ["navigate", "clip", "measure", "annotate", "retract", "resect", "incise"],
        "rehearsal": {"allowed": true, "recommended_phase_index": 0, "motion_scale": 0.5},
        "views": [{
            "id": "default",
            "label": "Default",
            "model_transform": {
                "translation": [0.0, 0.15, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": 1.0
            }
        }],
        "default_view": "default",
        "steps": [{
            "id": "review_motion",
            "title": "Review the motion",
            "mode": "function",
            "tool": "navigate",
            "instructions": "Play the cycle."
        }],
        "measurement_definitions": [{
            "id": "distance_to_conduction_zone",
            "label": "Distance to the conduction zone",
            "kind": "distance_to_landmark",
            "landmark_id": "conduction_zone",
            "required_for_plan": false
        }],
        "annotation_vocabulary": [{"id": "planned_entry", "label": "Planned entry point", "kind": "marker"}],
        "plan_approaches": [{"id": "other", "label": "Other"}],
        "warning_thresholds": {"min_residual_thickness_mm": 8.0, "demo_values": true}
    })
}

fn deid_attestation() -> Value {
    json!({
        "attestation_format": 1,
        "attestation_id": "6f1d2c3b-4a5e-4f60-8172-93a4b5c6d7e8",
        "performed_at": "2026-01-10T09:12:44Z",
        "performed_on_premises": true,
        "tool": {"name": "starkpel-pipeline", "version": "0.1.0"},
        "profile": {"name": "starkpel-basic-subset", "version": "1", "validated": false},
        "input": {"series_count": 1, "instance_count": 10},
        "actions": {
            "attributes_removed": 10,
            "attributes_replaced": 5,
            "uids_remapped": 2,
            "private_attributes_removed": true,
            "dates_shifted": true
        },
        "burned_in_annotations": {"check": "declared_attribute_only", "instances_rejected": 0},
        "report_sha256": "2a6b71f504ae08c07bcf7695628c7476a2f387cf6ca527437eb3263bed0b67b3",
        "limitations": ["This attestation is not a guarantee of anonymity."]
    })
}

impl BundleBuilder {
    /// A small synthetic phantom that uses every blob shape: two animated surfaces
    /// (`[3, V, 3]` positions, `[T, 3]` indices), a simulation region (`[8, 3]` nodes,
    /// `[6, 4]` tetrahedra, `[4]` fixed nodes) and three landmarks (closed polyline, solid
    /// sphere `hard_limit`, point).
    #[must_use]
    pub fn phantom(key_id: &str) -> Self {
        let mut builder = Self {
            manifest: json!({
                "bundle_format": 1,
                "case_id": "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f",
                "case_version": 1,
                "title": "Test phantom",
                "created_at": "2026-01-12T10:00:00Z",
                "synthetic": true,
                "source": {
                    "kind": "synthetic_phantom",
                    "generator": "starkpel-scene test-support",
                    "generator_version": "0.1.0"
                },
                "deid_attestation": null,
                "units": "m",
                "anatomy": {
                    "cycle": {
                        "phase_count": PHANTOM_PHASES,
                        "cycle_duration_ms": 1000,
                        "phase_labels": [{"phase_index": 0, "label": "end_diastole"}]
                    },
                    "surfaces": [
                        {
                            "id": "endo",
                            "label": "Endocardium",
                            "positions": "endo_positions",
                            "indices": "endo_indices",
                            "display": {"color": [0.8, 0.25, 0.25], "opacity": 1.0}
                        },
                        {
                            "id": "wall_outer",
                            "label": "Outer wall",
                            "positions": "wall_positions",
                            "indices": "wall_indices",
                            "display": {"color": [0.85, 0.6, 0.55], "opacity": 0.35}
                        }
                    ]
                },
                "sim_region": {
                    "nodes": "sim_nodes",
                    "tetrahedra": "sim_tets",
                    "fixed_nodes": "sim_fixed",
                    "rest_phase_index": 0,
                    "replaces_surfaces": ["wall_outer"],
                    "material": {
                        "model": "xpbd_isotropic",
                        "density_kg_m3": 1060.0,
                        "distance_compliance": 1e-7,
                        "volume_compliance": 1e-9,
                        "validated": false,
                        "note": "Placeholder values for tests."
                    }
                },
                "landmarks": [
                    {
                        "id": "annulus_ref",
                        "label": "Annulus (reference)",
                        "role": "reference",
                        "kind": "advisory",
                        "geometry": {
                            "type": "polyline",
                            "points": [[0.01, 0.03, 0.0], [0.0, 0.03, 0.01], [-0.01, 0.03, 0.0], [0.0, 0.03, -0.01]],
                            "closed": true
                        },
                        "uncertainty_margin_m": 0.0,
                        "origin": "synthetic",
                        "demo_value": true
                    },
                    {
                        "id": "conduction_zone",
                        "label": "Conduction zone",
                        "role": "risk_structure",
                        "kind": "hard_limit",
                        "geometry": {"type": "sphere", "center": [0.03, 0.0, 0.0], "radius_m": 0.004},
                        "uncertainty_margin_m": 0.003,
                        "origin": "synthetic",
                        "demo_value": true
                    },
                    {
                        "id": "mitral_point",
                        "label": "Mitral point",
                        "role": "risk_structure",
                        "kind": "advisory",
                        "geometry": {"type": "point", "position": [-0.01, -0.005, 0.015]},
                        "uncertainty_margin_m": 0.008,
                        "origin": "synthetic",
                        "demo_value": true
                    }
                ],
                "procedure_template": template_full(),
                "blobs": {},
                "signing": {"key_id": key_id, "algorithm": "ed25519"}
            }),
            blobs: BTreeMap::new(),
        };

        let mut endo = Vec::new();
        let mut wall = Vec::new();
        for phase in 0..PHANTOM_PHASES {
            for i in 0..8 {
                endo.extend(phantom_endo_vertex(i, phase));
            }
            let dx = 0.001 * phase as f32;
            for v in [
                [0.0, 0.0, 0.0],
                [0.02, 0.0, 0.0],
                [0.0, 0.02, 0.0],
                [0.0, 0.0, 0.02],
            ] {
                wall.extend([v[0] + dx, v[1], v[2]]);
            }
        }
        builder.set_blob_f32("endo_positions", &[PHANTOM_PHASES, 8, 3], &endo);
        builder.set_blob_u32("endo_indices", &[12, 3], CUBE_TRIANGLES.as_flattened());
        builder.set_blob_f32("wall_positions", &[PHANTOM_PHASES, 4, 3], &wall);
        builder.set_blob_u32(
            "wall_indices",
            &[4, 3],
            &[0, 1, 2, 0, 1, 3, 0, 2, 3, 1, 2, 3],
        );
        let nodes: Vec<[f32; 3]> = (0..8)
            .map(|i| cube_vertex(i, [0.0; 3], PHANTOM_SIM_SIDE))
            .collect();
        let tets = cube_tetrahedra(&nodes);
        builder.set_blob_f32("sim_nodes", &[8, 3], nodes.as_flattened());
        builder.set_blob_u32("sim_tets", &[6, 4], tets.as_flattened());
        builder.set_blob_u32("sim_fixed", &[4], &[0, 1, 2, 3]);
        builder
    }

    /// A static de-identified study for viewing only: one surface, one phase, no simulation
    /// region, no landmarks, with its de-identification attestation.
    #[must_use]
    pub fn view_only_study(key_id: &str) -> Self {
        let mut builder = Self::phantom(key_id);
        let m = &mut builder.manifest;
        m["synthetic"] = json!(false);
        m["source"]["kind"] = json!("deidentified_study");
        m["deid_attestation"] = deid_attestation();
        m["anatomy"]["cycle"] =
            json!({"phase_count": 1, "cycle_duration_ms": 1000, "phase_labels": []});
        m["anatomy"]["surfaces"] = json!([m["anatomy"]["surfaces"][0].clone()]);
        m["sim_region"] = Value::Null;
        m["landmarks"] = json!([]);
        m["procedure_template"] = json!({
            "template_format": 1,
            "template_id": "anatomy_review",
            "template_version": 2,
            "title": "Anatomy review without rehearsal",
            "clinically_validated": false,
            "tools_enabled": ["navigate", "clip", "measure", "annotate"],
            "rehearsal": {"allowed": false, "recommended_phase_index": 0, "motion_scale": 1.0},
            "views": [],
            "default_view": null,
            "steps": [],
            "measurement_definitions": [],
            "annotation_vocabulary": [],
            "plan_approaches": [],
            "warning_thresholds": {"min_residual_thickness_mm": null, "demo_values": true}
        });
        builder.blobs.clear();
        builder.manifest["blobs"] = json!({});
        let endo: Vec<f32> = (0..8).flat_map(|i| phantom_endo_vertex(i, 0)).collect();
        builder.set_blob_f32("endo_positions", &[1, 8, 3], &endo);
        builder.set_blob_u32("endo_indices", &[12, 3], CUBE_TRIANGLES.as_flattened());
        builder
    }

    fn set_blob(&mut self, name: &str, dtype: &str, shape: &[u32], bytes: Vec<u8>) {
        self.manifest["blobs"][name] = json!({
            "path": format!("blobs/{name}.bin"),
            "dtype": dtype,
            "shape": shape,
            "byte_length": bytes.len(),
            "sha256": sha256_hex(&bytes)
        });
        self.blobs.insert(name.to_owned(), bytes);
    }

    /// Sets an `f32` blob and its descriptor.
    pub fn set_blob_f32(&mut self, name: &str, shape: &[u32], values: &[f32]) {
        self.set_blob(name, "f32", shape, f32_bytes(values));
    }

    /// Sets a `u32` blob and its descriptor.
    pub fn set_blob_u32(&mut self, name: &str, shape: &[u32], values: &[u32]) {
        self.set_blob(name, "u32", shape, u32_bytes(values));
    }

    /// Recomputes `byte_length` and `sha256` of every descriptor from the blob contents
    /// (dtype, shape and path are left as they are).
    pub fn refresh_descriptors(&mut self) {
        for (name, bytes) in &self.blobs {
            if let Some(d) = self.manifest["blobs"].get_mut(name) {
                d["byte_length"] = json!(bytes.len());
                d["sha256"] = json!(sha256_hex(bytes));
            }
        }
    }

    /// The manifest as written (`serde_json`, pretty, keys sorted).
    ///
    /// # Panics
    /// Never: a `serde_json::Value` always serialises.
    #[must_use]
    pub fn manifest_bytes(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(&self.manifest).expect("a JSON value serialises")
    }

    /// Writes `manifest.json`, `manifest.sig` (when a signer is given) and every blob to
    /// `blobs/<name>.bin` under `dir`, creating it.
    pub fn write(&self, dir: &Path, signer: Option<&TestSigner>) -> io::Result<()> {
        let bytes = self.manifest_bytes();
        let signature = signer.map(|s| s.sign(&bytes));
        write_bundle(dir, &bytes, signature.as_ref().map(|s| &s[..]), &self.blobs)
    }
}

/// Writes a bundle from raw parts, for tampering tests.
pub fn write_bundle(
    dir: &Path,
    manifest: &[u8],
    signature: Option<&[u8]>,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> io::Result<()> {
    fs::create_dir_all(dir.join("blobs"))?;
    fs::write(dir.join("manifest.json"), manifest)?;
    if let Some(sig) = signature {
        fs::write(dir.join("manifest.sig"), sig)?;
    }
    for (name, bytes) in blobs {
        fs::write(dir.join("blobs").join(format!("{name}.bin")), bytes)?;
    }
    Ok(())
}
