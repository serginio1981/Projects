//! Cross test: a bundle written by the Python pipeline (`cloud/pipeline`) loads here.
//!
//! It runs when `STARKPEL_PIPELINE_BUNDLE` names a bundle directory at build and run time:
//!
//! ```text
//! STARKPEL_PIPELINE_BUNDLE=/path/to/bundle \
//! STARKPEL_PIPELINE_PUBLIC_KEY_HEX=<64 hex chars> \
//!     cargo test -p starkpel-scene --test pipeline_bundle
//! ```
//!
//! With `STARKPEL_PIPELINE_PUBLIC_KEY_HEX` the signature is verified with that key under the
//! `key_id` of the manifest; without it the bundle is loaded with the development policy
//! `AllowUnsigned` and the test says that the signature was not checked. Without
//! `STARKPEL_PIPELINE_BUNDLE` the test is reported as ignored, with the reason.

use std::path::PathBuf;

use glam::Vec3;
use starkpel_core::crypto::{KeyRing, KeyUsage};
use starkpel_core::manifest::signing_key_id;
use starkpel_core::Validate;
use starkpel_scene::{load_bundle, CyclePlayer, LoadPolicy, ScaleLimits, SceneState};

#[test]
#[cfg_attr(
    not(starkpel_pipeline_bundle),
    ignore = "set STARKPEL_PIPELINE_BUNDLE to a bundle written by cloud/pipeline to run this test"
)]
fn pipeline_bundle_loads() {
    let Some(dir) = std::env::var_os("STARKPEL_PIPELINE_BUNDLE").filter(|v| !v.is_empty()) else {
        panic!("STARKPEL_PIPELINE_BUNDLE was set at build time but is not set now");
    };
    let dir = PathBuf::from(dir);
    let manifest = std::fs::read(dir.join("manifest.json"))
        .unwrap_or_else(|e| panic!("{}: manifest.json cannot be read: {e}", dir.display()));
    let mut ring = KeyRing::new();
    let policy = match std::env::var("STARKPEL_PIPELINE_PUBLIC_KEY_HEX") {
        Ok(hex) if !hex.is_empty() => {
            let key_id = signing_key_id(&manifest).expect("manifest names its key");
            ring.insert_hex(key_id, hex.trim(), &[KeyUsage::Bundle])
                .expect("STARKPEL_PIPELINE_PUBLIC_KEY_HEX is a valid Ed25519 public key");
            LoadPolicy::signed()
        }
        _ => {
            eprintln!(
                "STARKPEL_PIPELINE_PUBLIC_KEY_HEX is not set: loading with AllowUnsigned; \
                 the signature is NOT checked by this run"
            );
            LoadPolicy::allow_unsigned()
        }
    };
    let case = load_bundle(&dir, &ring, &policy)
        .unwrap_or_else(|e| panic!("pipeline bundle refused at step {}: {e:?}", e.step()));
    case.case_summary()
        .validate()
        .expect("case summary conforms");
    for surface in case.surfaces() {
        let mut out = vec![Vec3::ZERO; surface.vertex_count()];
        for k in 0..surface.phase_count() {
            surface.surface_at(k as f64 + 0.5, &mut out).unwrap();
            assert!(out.iter().all(|p| p.is_finite()));
        }
    }
    CyclePlayer::for_case(&case, 90).expect("playable");
    let scene = SceneState::new(&case, ScaleLimits::DEFAULT, 90).expect("scene state");
    scene.to_pieces().expect("publishable scene state");
    eprintln!(
        "pipeline bundle {} loaded: {} surfaces, sim region: {}, {} landmarks, signature verified: {}",
        case.manifest_sha256(),
        case.surfaces().len(),
        case.sim_region().is_some(),
        case.landmarks().len(),
        case.signature_verified()
    );
}
