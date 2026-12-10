//! Validated tetrahedral mesh and test-mesh constructors.

use glam::Vec3;
use sha2::{Digest, Sha256};

use crate::error::MeshError;
use crate::geom::{signed_volume, TET_EDGES, TET_FACES};

/// Marker used in the face-adjacency table for "no tetrahedron on the other side".
pub const NO_TET: u32 = u32::MAX;

/// Tetrahedra whose scale-free volume `6 |V| / L_max^3` is below this value are rejected as
/// degenerate. For reference, a regular tetrahedron has 0.707 and the tetrahedra produced by
/// [`TetMesh::block`] on a cubic grid have 0.192.
pub const MIN_TET_QUALITY: f64 = 1.0e-6;

/// A validated tetrahedral mesh in its rest configuration (metres).
///
/// Invariants guaranteed by [`TetMesh::new`]:
/// - every node coordinate is finite;
/// - every tetrahedron references four distinct, existing nodes;
/// - every tetrahedron has strictly positive signed volume (negative ones are re-oriented by
///   swapping their last two nodes; see [`TetMesh::flipped_count`]);
/// - no two tetrahedra use the same four nodes;
/// - every triangular face belongs to at most two tetrahedra, lying on opposite sides of it.
///
/// Not checked: geometric self-intersection between tetrahedra that do not share a face, and
/// connectivity (the mesh may have several components and unreferenced nodes).
#[derive(Debug, Clone, PartialEq)]
pub struct TetMesh {
    nodes: Vec<Vec3>,
    tets: Vec<[u32; 4]>,
    neighbors: Vec<[u32; 4]>,
    flipped: u32,
}

impl TetMesh {
    /// Validates the mesh and builds the face-adjacency table.
    pub fn new(nodes: Vec<Vec3>, mut tets: Vec<[u32; 4]>) -> Result<Self, MeshError> {
        if nodes.is_empty() {
            return Err(MeshError::NoNodes);
        }
        if tets.is_empty() {
            return Err(MeshError::NoTets);
        }
        // `tet * 6 + slot` and `tet * 4 + face` must fit in a u32, and NO_TET must stay free.
        if nodes.len() >= u32::MAX as usize || tets.len() > (u32::MAX / 6) as usize {
            return Err(MeshError::TooLarge);
        }
        for (i, p) in nodes.iter().enumerate() {
            if !p.is_finite() {
                return Err(MeshError::NonFiniteNode { node: i as u32 });
            }
        }
        let node_count = nodes.len() as u32;
        let mut flipped = 0u32;
        for (t, tet) in tets.iter_mut().enumerate() {
            let t = t as u32;
            for &node in tet.iter() {
                if node >= node_count {
                    return Err(MeshError::IndexOutOfRange {
                        tet: t,
                        node,
                        node_count,
                    });
                }
            }
            for [a, b] in TET_EDGES {
                if tet[a] == tet[b] {
                    return Err(MeshError::RepeatedNode { tet: t });
                }
            }
            let p = tet.map(|n| nodes[n as usize].as_dvec3());
            let volume = signed_volume(p[0], p[1], p[2], p[3]);
            let mut longest_sq = 0.0_f64;
            for [a, b] in TET_EDGES {
                longest_sq = longest_sq.max((p[a] - p[b]).length_squared());
            }
            let longest = longest_sq.sqrt();
            let quality = 6.0 * volume.abs() / (longest * longest * longest);
            if quality.is_nan() || quality < MIN_TET_QUALITY {
                return Err(MeshError::Degenerate { tet: t, quality });
            }
            if volume < 0.0 {
                tet.swap(2, 3);
                flipped += 1;
            }
        }
        check_duplicates(&tets)?;
        let neighbors = build_neighbors(&tets)?;
        Ok(Self {
            nodes,
            tets,
            neighbors,
            flipped,
        })
    }

    /// Structured block of `cells[0] x cells[1] x cells[2]` hexahedra spanning `size` metres
    /// from the corner `origin`, each hexahedron split into six tetrahedra around one of its
    /// body diagonals.
    ///
    /// Inside a cell the six tetrahedra are the six monotone lattice paths between the two
    /// ends of the chosen body diagonal (one per ordering of the three axes). The diagonal
    /// alternates from cell to cell: the pattern of cell `(i, j, k)` is the mirror image, along
    /// every axis whose cell index is odd, of the pattern of cell `(0, 0, 0)`. Neighbouring
    /// cells are therefore mirror images of each other across their shared face, which makes
    /// the face diagonals coincide (the mesh is conforming) and, when every cell count is even,
    /// makes the whole block symmetric under reflection in its three mid-planes. A block with
    /// equal cell counts and sizes along two axes is also symmetric under their exchange.
    ///
    /// Node `(i, j, k)` has index [`TetMesh::block_node`]`(cells, i, j, k)`; the tetrahedra of
    /// cell `(i, j, k)` occupy indices `6 * c .. 6 * c + 6` with
    /// `c = i + cells[0] * (j + cells[1] * k)`. All tetrahedra are generated with positive
    /// orientation and have one sixth of the cell volume. The centroid of each one lies at the
    /// middle of its cell along one axis and at one or three quarters along the other two.
    pub fn block(cells: [u32; 3], size: Vec3, origin: Vec3) -> Result<Self, MeshError> {
        if cells.contains(&0) {
            return Err(MeshError::InvalidBlock(
                "every cell count must be at least 1",
            ));
        }
        if !size.is_finite() || size.min_element() <= 0.0 {
            return Err(MeshError::InvalidBlock("size must be finite and positive"));
        }
        if !origin.is_finite() {
            return Err(MeshError::InvalidBlock("origin must be finite"));
        }
        let [nx, ny, nz] = cells.map(u64::from);
        let node_total = (nx + 1) * (ny + 1) * (nz + 1);
        let tet_total = 6 * nx * ny * nz;
        if node_total >= u64::from(u32::MAX) || tet_total > u64::from(u32::MAX / 6) {
            return Err(MeshError::TooLarge);
        }
        let mut nodes = Vec::with_capacity(node_total as usize);
        for k in 0..=cells[2] {
            for j in 0..=cells[1] {
                for i in 0..=cells[0] {
                    let frac = Vec3::new(
                        i as f32 / cells[0] as f32,
                        j as f32 / cells[1] as f32,
                        k as f32 / cells[2] as f32,
                    );
                    nodes.push(origin + size * frac);
                }
            }
        }
        // Axis orderings; in the unmirrored cell the odd permutations get their two middle
        // nodes swapped so that every tetrahedron is generated with positive orientation.
        const ORDERS: [([usize; 3], bool); 6] = [
            ([0, 1, 2], false),
            ([1, 2, 0], false),
            ([2, 0, 1], false),
            ([0, 2, 1], true),
            ([2, 1, 0], true),
            ([1, 0, 2], true),
        ];
        let mut tets = Vec::with_capacity(tet_total as usize);
        for k in 0..cells[2] {
            for j in 0..cells[1] {
                for i in 0..cells[0] {
                    let base = [i, j, k];
                    // Mirror flag per axis, and whether the cell pattern is an odd number of
                    // reflections away from the reference pattern (which flips orientation).
                    let mirror = base.map(|c| c % 2);
                    let reflected = (mirror[0] + mirror[1] + mirror[2]) % 2 == 1;
                    // Maps a corner of the reference cell (bits 0/1 per axis) to a grid node.
                    let corner = |bits: [u32; 3]| {
                        Self::block_node(
                            cells,
                            base[0] + (bits[0] ^ mirror[0]),
                            base[1] + (bits[1] ^ mirror[1]),
                            base[2] + (bits[2] ^ mirror[2]),
                        )
                    };
                    let v0 = corner([0, 0, 0]);
                    let far = corner([1, 1, 1]);
                    for (order, odd) in ORDERS {
                        let mut c1 = [0u32; 3];
                        c1[order[0]] = 1;
                        let mut c2 = c1;
                        c2[order[1]] = 1;
                        let (v1, v2) = (corner(c1), corner(c2));
                        tets.push(if odd != reflected {
                            [v0, v2, v1, far]
                        } else {
                            [v0, v1, v2, far]
                        });
                    }
                }
            }
        }
        Self::new(nodes, tets)
    }

    /// Index of grid node `(i, j, k)` of a block built with [`TetMesh::block`].
    pub fn block_node(cells: [u32; 3], i: u32, j: u32, k: u32) -> u32 {
        i + (cells[0] + 1) * (j + (cells[1] + 1) * k)
    }

    /// Node positions in the rest configuration (metres).
    pub fn nodes(&self) -> &[Vec3] {
        &self.nodes
    }

    /// Tetrahedra as node-index quadruples with positive orientation.
    pub fn tets(&self) -> &[[u32; 4]] {
        &self.tets
    }

    /// Face adjacency: `neighbors()[t][f]` is the tetrahedron sharing local face `f` of `t`
    /// (the face opposite local node `f`), or [`NO_TET`] on the boundary.
    pub fn neighbors(&self) -> &[[u32; 4]] {
        &self.neighbors
    }

    /// Number of tetrahedra whose orientation was corrected during validation.
    pub fn flipped_count(&self) -> u32 {
        self.flipped
    }

    /// SHA-256 fingerprint of the validated mesh: the node count and the tetrahedron count as
    /// little-endian `u64`, then every node coordinate as little-endian `f32` (`x`, `y`, `z`
    /// in node order), then every tetrahedron as four little-endian `u32` node indices in the
    /// validated (positive) orientation.
    ///
    /// Tissue models store it in their snapshots so that a snapshot taken on one mesh is not
    /// restored on another one that happens to have the same number of nodes and tetrahedra.
    /// It is not part of any contract of the `contracts/` folder.
    pub fn fingerprint(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update((self.nodes.len() as u64).to_le_bytes());
        hasher.update((self.tets.len() as u64).to_le_bytes());
        for p in &self.nodes {
            for c in p.to_array() {
                hasher.update(c.to_le_bytes());
            }
        }
        for tet in &self.tets {
            for n in tet {
                hasher.update(n.to_le_bytes());
            }
        }
        hasher.finalize().into()
    }

    /// Rest volume of tetrahedron `tet` in cubic metres, or `None` if out of range.
    pub fn tet_volume(&self, tet: usize) -> Option<f64> {
        let nodes = self.tets.get(tet)?;
        let p = nodes.map(|n| self.nodes[n as usize].as_dvec3());
        Some(signed_volume(p[0], p[1], p[2], p[3]))
    }

    /// Sum of the rest volumes of all tetrahedra, in cubic metres.
    pub fn total_volume(&self) -> f64 {
        (0..self.tets.len())
            .filter_map(|t| self.tet_volume(t))
            .sum()
    }
}

fn check_duplicates(tets: &[[u32; 4]]) -> Result<(), MeshError> {
    let mut keys: Vec<([u32; 4], u32)> = tets
        .iter()
        .enumerate()
        .map(|(t, tet)| {
            let mut key = *tet;
            key.sort_unstable();
            (key, t as u32)
        })
        .collect();
    keys.sort_unstable();
    for pair in keys.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(MeshError::DuplicateTet {
                first: pair[0].1,
                second: pair[1].1,
            });
        }
    }
    Ok(())
}

/// Sorts a triple and reports whether the sorting permutation is odd.
fn sorted_with_parity(mut f: [u32; 3]) -> ([u32; 3], bool) {
    let mut odd = false;
    if f[0] > f[1] {
        f.swap(0, 1);
        odd = !odd;
    }
    if f[1] > f[2] {
        f.swap(1, 2);
        odd = !odd;
    }
    if f[0] > f[1] {
        f.swap(0, 1);
        odd = !odd;
    }
    (f, odd)
}

fn build_neighbors(tets: &[[u32; 4]]) -> Result<Vec<[u32; 4]>, MeshError> {
    // (sorted face, tet * 4 + local face, orientation parity of the outward face)
    let mut faces: Vec<([u32; 3], u32, bool)> = Vec::with_capacity(tets.len() * 4);
    for (t, tet) in tets.iter().enumerate() {
        for (f, idx) in TET_FACES.iter().enumerate() {
            let (key, odd) = sorted_with_parity([tet[idx[0]], tet[idx[1]], tet[idx[2]]]);
            faces.push((key, (t * 4 + f) as u32, odd));
        }
    }
    faces.sort_unstable();
    let mut neighbors = vec![[NO_TET; 4]; tets.len()];
    let mut start = 0;
    while start < faces.len() {
        let key = faces[start].0;
        let mut end = start + 1;
        while end < faces.len() && faces[end].0 == key {
            end += 1;
        }
        match end - start {
            1 => {}
            2 => {
                let (_, a, a_odd) = faces[start];
                let (_, b, b_odd) = faces[start + 1];
                // Both faces are outward for positively oriented tetrahedra, so two
                // tetrahedra on opposite sides see the shared face with opposite winding.
                if a_odd == b_odd {
                    return Err(MeshError::FoldedFace {
                        first: a / 4,
                        second: b / 4,
                    });
                }
                neighbors[(a / 4) as usize][(a % 4) as usize] = b / 4;
                neighbors[(b / 4) as usize][(b % 4) as usize] = a / 4;
            }
            _ => {
                return Err(MeshError::NonManifoldFace {
                    a: key[0],
                    b: key[1],
                    c: key[2],
                });
            }
        }
        start = end;
    }
    Ok(neighbors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corner_tet_nodes() -> Vec<Vec3> {
        vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        ]
    }

    #[test]
    fn accepts_a_single_positive_tet() {
        let mesh = TetMesh::new(corner_tet_nodes(), vec![[0, 1, 2, 3]]).unwrap();
        assert_eq!(mesh.flipped_count(), 0);
        assert_eq!(mesh.tets(), &[[0, 1, 2, 3]]);
        assert_eq!(mesh.neighbors(), &[[NO_TET; 4]]);
        assert!((mesh.total_volume() - 1.0 / 6.0).abs() < 1e-12);
    }

    #[test]
    fn reorients_negative_tets_to_positive_volume() {
        let mesh = TetMesh::new(corner_tet_nodes(), vec![[0, 2, 1, 3]]).unwrap();
        assert_eq!(mesh.flipped_count(), 1);
        assert!(mesh.tet_volume(0).unwrap() > 0.0);
        assert!((mesh.tet_volume(0).unwrap() - 1.0 / 6.0).abs() < 1e-12);
        // Same node set, different order.
        let mut nodes = mesh.tets()[0];
        nodes.sort_unstable();
        assert_eq!(nodes, [0, 1, 2, 3]);
    }

    #[test]
    fn rejects_invalid_input() {
        let nodes = corner_tet_nodes();
        assert_eq!(
            TetMesh::new(vec![], vec![[0, 1, 2, 3]]),
            Err(MeshError::NoNodes)
        );
        assert_eq!(TetMesh::new(nodes.clone(), vec![]), Err(MeshError::NoTets));
        assert_eq!(
            TetMesh::new(nodes.clone(), vec![[0, 1, 2, 4]]),
            Err(MeshError::IndexOutOfRange {
                tet: 0,
                node: 4,
                node_count: 4
            })
        );
        assert_eq!(
            TetMesh::new(nodes.clone(), vec![[0, 1, 2, 2]]),
            Err(MeshError::RepeatedNode { tet: 0 })
        );
        let mut bad = nodes.clone();
        bad[2].y = f32::NAN;
        assert_eq!(
            TetMesh::new(bad, vec![[0, 1, 2, 3]]),
            Err(MeshError::NonFiniteNode { node: 2 })
        );
        // Four coplanar nodes: zero volume.
        let mut flat = nodes.clone();
        flat[3] = Vec3::new(1.0, 1.0, 0.0);
        assert!(matches!(
            TetMesh::new(flat, vec![[0, 1, 2, 3]]),
            Err(MeshError::Degenerate { tet: 0, .. })
        ));
        // The same tetrahedron listed twice (in a different node order).
        assert_eq!(
            TetMesh::new(nodes, vec![[0, 1, 2, 3], [1, 0, 3, 2]]),
            Err(MeshError::DuplicateTet {
                first: 0,
                second: 1
            })
        );
    }

    #[test]
    fn rejects_non_manifold_and_folded_faces() {
        // Three tetrahedra on the same base triangle (0, 1, 2).
        let mut nodes = corner_tet_nodes();
        nodes.push(Vec3::new(0.0, 0.0, -1.0));
        nodes.push(Vec3::new(0.2, 0.2, 2.0));
        assert_eq!(
            TetMesh::new(
                nodes.clone(),
                vec![[0, 1, 2, 3], [0, 1, 2, 4], [0, 1, 2, 5]]
            ),
            Err(MeshError::NonManifoldFace { a: 0, b: 1, c: 2 })
        );
        // Two tetrahedra on the same side of the shared face overlap each other.
        assert_eq!(
            TetMesh::new(nodes.clone(), vec![[0, 1, 2, 3], [0, 1, 2, 5]]),
            Err(MeshError::FoldedFace {
                first: 0,
                second: 1
            })
        );
        // On opposite sides they form a valid two-element mesh with mutual adjacency.
        let mesh = TetMesh::new(nodes, vec![[0, 1, 2, 3], [0, 1, 2, 4]]).unwrap();
        assert_eq!(mesh.flipped_count(), 1);
        assert_eq!(
            mesh.neighbors()[0][3],
            1,
            "face opposite local node 3 of tet 0"
        );
        let shared: Vec<u32> = mesh.neighbors()[1]
            .iter()
            .copied()
            .filter(|&n| n != NO_TET)
            .collect();
        assert_eq!(shared, vec![0]);
    }

    #[test]
    fn block_has_expected_counts_volume_and_orientation() {
        let cells = [3, 2, 4];
        let size = Vec3::new(0.03, 0.05, 0.02);
        let mesh = TetMesh::block(cells, size, Vec3::new(-0.01, 0.2, 0.3)).unwrap();
        assert_eq!(mesh.nodes().len(), 4 * 3 * 5);
        assert_eq!(mesh.tets().len(), 6 * 3 * 2 * 4);
        assert_eq!(
            mesh.flipped_count(),
            0,
            "block tetrahedra must be generated positive"
        );
        let expected = f64::from(size.x) * f64::from(size.y) * f64::from(size.z);
        assert!(
            (mesh.total_volume() - expected).abs() < 1e-6 * expected,
            "volume {} vs {expected}",
            mesh.total_volume()
        );
        // Every tetrahedron has one sixth of a cell volume.
        let cell_volume = expected / 24.0;
        for t in 0..mesh.tets().len() {
            let v = mesh.tet_volume(t).unwrap();
            assert!(
                (v - cell_volume / 6.0).abs() < 1e-4 * cell_volume,
                "tet {t}: {v}"
            );
        }
        // Corner nodes are where the indexing helper says they are.
        let far = TetMesh::block_node(cells, 3, 2, 4) as usize;
        assert!((mesh.nodes()[far] - Vec3::new(0.02, 0.25, 0.32)).length() < 1e-6);
    }

    #[test]
    fn block_is_conforming() {
        // In a conforming split every interior face is shared by exactly two tetrahedra, so
        // the number of boundary faces equals the triangulated box surface: 2 triangles per
        // cell face on the boundary.
        let cells = [3u32, 4, 2];
        let mesh = TetMesh::block(cells, Vec3::splat(0.1), Vec3::ZERO).unwrap();
        let boundary = mesh
            .neighbors()
            .iter()
            .flatten()
            .filter(|&&n| n == NO_TET)
            .count();
        let [nx, ny, nz] = cells.map(|c| c as usize);
        assert_eq!(boundary, 2 * 2 * (nx * ny + ny * nz + nx * nz));
        // Adjacency is symmetric.
        for (t, nb) in mesh.neighbors().iter().enumerate() {
            for &other in nb {
                if other != NO_TET {
                    assert!(mesh.neighbors()[other as usize].contains(&(t as u32)));
                }
            }
        }
    }

    /// Sorted list of the tetrahedra after mapping every node through `map` (node sets only).
    fn mapped_tet_sets(mesh: &TetMesh, map: impl Fn(u32) -> u32) -> Vec<[u32; 4]> {
        let mut out: Vec<[u32; 4]> = mesh
            .tets()
            .iter()
            .map(|tet| {
                let mut t = tet.map(&map);
                t.sort_unstable();
                t
            })
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn block_with_even_cell_counts_is_mirror_and_exchange_symmetric() {
        let cells = [4u32, 2, 4];
        let mesh = TetMesh::block(cells, Vec3::new(0.04, 0.02, 0.04), Vec3::ZERO).unwrap();
        let grid = |n: u32| {
            let i = n % 5;
            let j = (n / 5) % 3;
            let k = n / 15;
            assert_eq!(TetMesh::block_node(cells, i, j, k), n);
            (i, j, k)
        };
        let identity = mapped_tet_sets(&mesh, |n| n);
        // Reflection in each mid-plane maps the set of tetrahedra onto itself.
        let mirror_x = mapped_tet_sets(&mesh, |n| {
            let (i, j, k) = grid(n);
            TetMesh::block_node(cells, 4 - i, j, k)
        });
        let mirror_y = mapped_tet_sets(&mesh, |n| {
            let (i, j, k) = grid(n);
            TetMesh::block_node(cells, i, 2 - j, k)
        });
        let mirror_z = mapped_tet_sets(&mesh, |n| {
            let (i, j, k) = grid(n);
            TetMesh::block_node(cells, i, j, 4 - k)
        });
        assert_eq!(mirror_x, identity);
        assert_eq!(mirror_y, identity);
        assert_eq!(mirror_z, identity);
        // So does the exchange of the two axes that have the same number of cells.
        let exchange = mapped_tet_sets(&mesh, |n| {
            let (i, j, k) = grid(n);
            TetMesh::block_node(cells, k, j, i)
        });
        assert_eq!(exchange, identity);

        // With an odd count the reflection along that axis is not a symmetry (documented).
        let odd = TetMesh::block([3, 2, 2], Vec3::new(0.03, 0.02, 0.02), Vec3::ZERO).unwrap();
        let odd_grid = |n: u32| (n % 4, (n / 4) % 3, n / 12);
        let flipped = mapped_tet_sets(&odd, |n| {
            let (i, j, k) = odd_grid(n);
            TetMesh::block_node([3, 2, 2], 3 - i, j, k)
        });
        assert_ne!(flipped, mapped_tet_sets(&odd, |n| n));
    }

    #[test]
    fn block_tet_centroids_sit_at_quarters_of_their_cell() {
        let cells = [2u32, 3, 2];
        let mesh = TetMesh::block(cells, Vec3::new(2.0, 3.0, 2.0), Vec3::ZERO).unwrap();
        for (t, tet) in mesh.tets().iter().enumerate() {
            let cell = t / 6;
            let base = Vec3::new(
                (cell % 2) as f32,
                ((cell / 2) % 3) as f32,
                (cell / 6) as f32,
            );
            let centroid = tet.iter().map(|n| mesh.nodes()[*n as usize]).sum::<Vec3>() / 4.0 - base;
            let fractions = centroid.to_array();
            let middles = fractions.iter().filter(|f| **f == 0.5).count();
            let quarters = fractions
                .iter()
                .filter(|f| **f == 0.25 || **f == 0.75)
                .count();
            assert_eq!(
                (middles, quarters),
                (1, 2),
                "tet {t} of cell {cell}: {fractions:?}"
            );
        }
        // The six centroids of a cell are distinct.
        for cell in mesh.tets().chunks(6) {
            let mut centroids: Vec<[u32; 3]> = cell
                .iter()
                .map(|tet| {
                    let c = tet.iter().map(|n| mesh.nodes()[*n as usize]).sum::<Vec3>() / 4.0;
                    c.to_array().map(f32::to_bits)
                })
                .collect();
            centroids.sort_unstable();
            centroids.dedup();
            assert_eq!(centroids.len(), 6);
        }
    }

    #[test]
    fn fingerprint_identifies_the_mesh() {
        let a = TetMesh::block([4, 3, 4], Vec3::new(0.04, 0.03, 0.04), Vec3::ZERO).unwrap();
        let same = TetMesh::block([4, 3, 4], Vec3::new(0.04, 0.03, 0.04), Vec3::ZERO).unwrap();
        assert_eq!(a.fingerprint(), same.fingerprint());
        // Same node and tetrahedron counts, different mesh.
        let b = TetMesh::block([3, 4, 4], Vec3::new(0.03, 0.04, 0.04), Vec3::ZERO).unwrap();
        assert_eq!(a.nodes().len(), b.nodes().len());
        assert_eq!(a.tets().len(), b.tets().len());
        assert_ne!(a.fingerprint(), b.fingerprint());
        // Same connectivity, one coordinate moved by one unit in the last place.
        let mut nodes = a.nodes().to_vec();
        nodes[17].y = f32::from_bits(nodes[17].y.to_bits() + 1);
        let moved = TetMesh::new(nodes, a.tets().to_vec()).unwrap();
        assert_ne!(a.fingerprint(), moved.fingerprint());
        // Same nodes, the tetrahedra listed in another order.
        let mut tets = a.tets().to_vec();
        tets.swap(0, 1);
        let reordered = TetMesh::new(a.nodes().to_vec(), tets).unwrap();
        assert_ne!(a.fingerprint(), reordered.fingerprint());
        // The value is the documented preimage, recomputed here for a single tetrahedron.
        let single = TetMesh::new(corner_tet_nodes(), vec![[0, 1, 2, 3]]).unwrap();
        let mut preimage = Vec::new();
        preimage.extend_from_slice(&4u64.to_le_bytes());
        preimage.extend_from_slice(&1u64.to_le_bytes());
        for p in corner_tet_nodes() {
            for c in [p.x, p.y, p.z] {
                preimage.extend_from_slice(&c.to_le_bytes());
            }
        }
        for n in [0u32, 1, 2, 3] {
            preimage.extend_from_slice(&n.to_le_bytes());
        }
        let expected: [u8; 32] = Sha256::digest(&preimage).into();
        assert_eq!(single.fingerprint(), expected);
    }

    #[test]
    fn block_rejects_bad_parameters() {
        assert!(matches!(
            TetMesh::block([0, 1, 1], Vec3::ONE, Vec3::ZERO),
            Err(MeshError::InvalidBlock(_))
        ));
        assert!(matches!(
            TetMesh::block([1, 1, 1], Vec3::new(1.0, -1.0, 1.0), Vec3::ZERO),
            Err(MeshError::InvalidBlock(_))
        ));
        assert!(matches!(
            TetMesh::block([1, 1, 1], Vec3::ONE, Vec3::new(f32::INFINITY, 0.0, 0.0)),
            Err(MeshError::InvalidBlock(_))
        ));
        assert_eq!(
            TetMesh::block([2000, 2000, 2000], Vec3::ONE, Vec3::ZERO),
            Err(MeshError::TooLarge)
        );
    }
}
