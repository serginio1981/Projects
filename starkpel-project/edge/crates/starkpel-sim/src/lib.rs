//! Pluggable soft-tissue simulation for the STARKPEL edge runtime.
//!
//! Research prototype. Not a medical device. Do not use for clinical decisions.
//!
//! The crate offers:
//! - [`TetMesh`]: a validated tetrahedral mesh and a structured test block;
//! - [`TissueModel`]: the plug-in interface the runtime uses to drive a tissue model;
//! - [`XpbdTissue`]: an implementation based on small-step XPBD with distance and volume
//!   constraints, grabbing through compliant attachments, incision and resection by element
//!   removal, boundary-surface extraction, snapshots and state hashing.
//!
//! Units are metres, kilograms and seconds. The simulated state is `f32`. The code is single
//! threaded and iterates in a fixed order, so that the same sequence of calls produces the
//! same state hashes on the same binary and architecture.
//!
//! The material parameters are placeholders: this model is isotropic and has no validated
//! biomechanical parameters. See the README of the crate for the list of limits.
//!
//! ```
//! use glam::Vec3;
//! use starkpel_sim::{Material, Region, SimConfig, TetMesh, TissueModel, XpbdTissue};
//!
//! let mesh = TetMesh::block([4, 4, 4], Vec3::splat(0.04), Vec3::ZERO).unwrap();
//! let mut tissue = XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
//! let stats = tissue.step().unwrap();
//! assert!(stats.max_stretch.is_finite());
//! let report = tissue.resect(&Region::sphere(Vec3::splat(0.02), 0.01));
//! assert!(report.tets_removed > 0);
//! assert_eq!(tissue.removed_volume(), report.rest_volume_removed);
//! ```

#![warn(missing_docs)]

mod config;
mod error;
mod geom;
mod kernel;
mod mesh;
mod model;
mod region;
mod xpbd;

pub use config::{Material, Quality, SimConfig};
pub use error::{MeshError, SimError};
pub use geom::{pack_bits, unpack_bits};
pub use mesh::{TetMesh, MIN_TET_QUALITY, NO_TET};
pub use model::{
    state_hash_of, total_thickness, GrabId, GrabNode, GrabState, NearestNode, RayInterval,
    RemovalReport, Snapshot, StepStats, SurfaceProximity, TissueModel,
};
pub use region::{BladeSweep, Region};
pub use xpbd::XpbdTissue;
