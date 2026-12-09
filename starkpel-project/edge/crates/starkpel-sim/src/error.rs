//! Error types of the simulation crate.

use thiserror::Error;

/// Reasons why a tetrahedral mesh is rejected by [`crate::TetMesh::new`].
#[derive(Debug, Clone, PartialEq, Error)]
pub enum MeshError {
    /// The node list is empty.
    #[error("mesh has no nodes")]
    NoNodes,
    /// The tetrahedron list is empty.
    #[error("mesh has no tetrahedra")]
    NoTets,
    /// Node or tetrahedron counts do not fit the 32-bit index space used by the solver.
    #[error("mesh is too large for 32-bit indices")]
    TooLarge,
    /// A node coordinate is NaN or infinite.
    #[error("node {node} has a non-finite coordinate")]
    NonFiniteNode {
        /// Index of the offending node.
        node: u32,
    },
    /// A tetrahedron references a node that does not exist.
    #[error("tetrahedron {tet} references node {node}, but the mesh has {node_count} nodes")]
    IndexOutOfRange {
        /// Index of the offending tetrahedron.
        tet: u32,
        /// Node index found in the tetrahedron.
        node: u32,
        /// Number of nodes in the mesh.
        node_count: u32,
    },
    /// A tetrahedron uses the same node more than once.
    #[error("tetrahedron {tet} repeats a node index")]
    RepeatedNode {
        /// Index of the offending tetrahedron.
        tet: u32,
    },
    /// A tetrahedron has (numerically) zero volume.
    #[error("tetrahedron {tet} is degenerate (normalized volume {quality:e})")]
    Degenerate {
        /// Index of the offending tetrahedron.
        tet: u32,
        /// `6 |V| / L_max^3`, the scale-free volume measure that fell below the threshold.
        quality: f64,
    },
    /// Two tetrahedra use the same four nodes.
    #[error("tetrahedra {first} and {second} use the same four nodes")]
    DuplicateTet {
        /// Lower tetrahedron index.
        first: u32,
        /// Higher tetrahedron index.
        second: u32,
    },
    /// A triangular face belongs to more than two tetrahedra.
    #[error("face ({a}, {b}, {c}) is shared by more than two tetrahedra")]
    NonManifoldFace {
        /// Smallest node index of the face.
        a: u32,
        /// Middle node index of the face.
        b: u32,
        /// Largest node index of the face.
        c: u32,
    },
    /// Two tetrahedra share a face but lie on the same side of it (the mesh folds over itself).
    #[error("tetrahedra {first} and {second} lie on the same side of their shared face")]
    FoldedFace {
        /// One of the two tetrahedra.
        first: u32,
        /// The other tetrahedron.
        second: u32,
    },
    /// The parameters given to a test-mesh constructor are not usable.
    #[error("invalid block parameters: {0}")]
    InvalidBlock(&'static str),
}

/// Errors returned by tissue models.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum SimError {
    /// The mesh could not be used.
    #[error("invalid mesh: {0}")]
    Mesh(#[from] MeshError),
    /// A material, configuration or call parameter is out of its valid range.
    #[error("invalid parameter: {0}")]
    InvalidParameter(&'static str),
    /// A node index is outside the mesh.
    #[error("node index {0} is out of range")]
    NodeOutOfRange(u32),
    /// A kinematic position was given for a node that is not fixed.
    #[error("node {0} is not fixed")]
    NodeNotFixed(u32),
    /// The grab handle does not name an active grab.
    #[error("unknown grab id {0}")]
    UnknownGrab(u32),
    /// A position, velocity or stretch measure stopped being finite during the step.
    /// The state from before the step has been restored; nothing non-finite is kept.
    #[error("simulation diverged at step {step}; the state from before the step was restored")]
    Diverged {
        /// Index of the step that failed (the step counter is not advanced).
        step: u64,
    },
    /// The snapshot was not produced by a model with the same mesh, or its contents are corrupt.
    #[error("snapshot does not match this model: {0}")]
    SnapshotMismatch(&'static str),
}
