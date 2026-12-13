//! Build script: decides whether the cross test against a bundle written by the Python
//! pipeline runs or is reported as ignored.
//!
//! When `STARKPEL_PIPELINE_BUNDLE` is set at build time, the cfg `starkpel_pipeline_bundle` is
//! enabled and `tests/pipeline_bundle.rs` runs normally; otherwise that test is marked
//! `#[ignore]` with a message that names the variable. Changing the variable rebuilds.

fn main() {
    println!("cargo:rustc-check-cfg=cfg(starkpel_pipeline_bundle)");
    println!("cargo:rerun-if-env-changed=STARKPEL_PIPELINE_BUNDLE");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("STARKPEL_PIPELINE_BUNDLE").is_some_and(|v| !v.is_empty()) {
        println!("cargo:rustc-cfg=starkpel_pipeline_bundle");
    }
}
