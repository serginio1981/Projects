//! Small-step XPBD kernel: one substep = predict, one Gauss-Seidel pass over every
//! constraint, position and velocity update.
//!
//! The kernel works on plain slices so that it can be exercised on systems that are not
//! tetrahedral meshes (see the analytic chain test below). [`crate::XpbdTissue`] calls
//! [`substep`] and nothing else to advance its state.
//!
//! Constraint order inside a substep is fixed: distances, volumes, attachments, each in the
//! order of its slice. Changing that order changes the results bit-for-bit.
//!
//! The order is a modelling decision, not a detail. A single Gauss-Seidel pass does not
//! converge, and at rest the constraints solved last are the ones best satisfied: whatever an
//! earlier constraint corrected is partly undone by the later ones. Attachments go last so
//! that grabbed nodes actually reach their targets (a rigid attachment is met exactly at the
//! end of every substep), and volumes go after distances so that volume is conserved better
//! than edge lengths.
//!
//! # Displacement formulation
//!
//! During a substep the positions are not modified. The kernel accumulates, per particle, the
//! displacement `d` of the substep (prediction plus constraint corrections) and evaluates the
//! constraints on `x + d` written as `(x_i - x_j) + (d_i - d_j)`. At the end it applies
//! `x += d` (a single rounding) and sets `v = d / h`.
//!
//! This is algebraically the textbook scheme `v = (x_new - x_old) / h`, but it keeps the part
//! of the displacement that is smaller than the `f32` spacing of the coordinates. Deriving the
//! velocity from rounded positions instead creates a dead band: any net acceleration below
//! `ulp(x) / (2 h^2)` is rounded away every substep and the particle never starts moving,
//! which for the small `h` of this scheme is a visible fraction of gravity (see the test
//! `velocity_keeps_sub_ulp_displacements`).

use glam::Vec3;

/// Edge-length constraint `C = |x_i - x_j| - rest` with XPBD compliance `compliance` (m/N).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DistanceConstraint {
    pub i: u32,
    pub j: u32,
    pub rest: f32,
    pub compliance: f32,
}

/// Volume constraint `C = V - rest` on a tetrahedron, with XPBD compliance in m^5/N.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct VolumeConstraint {
    pub nodes: [u32; 4],
    pub rest: f32,
    pub compliance: f32,
}

/// Zero-length attachment `C = |x - target|` of one node to a kinematic point (m/N).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AttachConstraint {
    pub node: u32,
    pub target: Vec3,
    pub compliance: f32,
}

/// Particle arrays. `inv_mass == 0` marks a kinematic particle (fixed or inactive).
pub(crate) struct Particles<'a> {
    pub pos: &'a mut [Vec3],
    pub vel: &'a mut [Vec3],
    /// Scratch: displacement accumulated during the substep.
    pub disp: &'a mut [Vec3],
    pub inv_mass: &'a [f32],
}

/// Constraint lists. They are solved in the order distance, volume, attach.
pub(crate) struct ConstraintSet<'a> {
    pub distance: &'a [DistanceConstraint],
    pub volume: &'a [VolumeConstraint],
    pub attach: &'a [AttachConstraint],
}

/// Per-substep parameters.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SubstepParams {
    /// Substep length in seconds.
    pub h: f32,
    /// Gravity in m/s^2.
    pub gravity: Vec3,
    /// Factor applied to the velocities at the end of the substep (`1` = no damping).
    pub velocity_scale: f32,
}

/// Edges shorter than this (m) have no usable direction and are skipped.
const MIN_LENGTH: f32 = 1.0e-12;
/// Volume constraints whose denominator is below this are skipped (collapsed element with
/// rigid compliance: there is no gradient to follow).
const MIN_DENOMINATOR: f32 = 1.0e-30;

/// Gradients of the tetrahedron volume with respect to nodes 1, 2 and 3, and the volume
/// itself, from the edge vectors `e_k = x_k - x_0`:
/// `V = (e1 x e2) . e3 / 6`, `dV/dx1 = e2 x e3 / 6`, `dV/dx2 = e3 x e1 / 6`,
/// `dV/dx3 = e1 x e2 / 6` (and `dV/dx0` is minus their sum).
///
/// This is the only place where the solver evaluates a volume. The rest volume of a
/// constraint must be computed with [`tet_volume`], which calls this function, so that the
/// constraint is exactly zero in the rest configuration (see [`tet_volume`]).
#[inline]
fn volume_terms(e1: Vec3, e2: Vec3, e3: Vec3) -> ([Vec3; 3], f32) {
    let g1 = e2.cross(e3) * (1.0 / 6.0);
    let g2 = e3.cross(e1) * (1.0 / 6.0);
    let g3 = e1.cross(e2) * (1.0 / 6.0);
    let volume = g3.dot(e3);
    ([g1, g2, g3], volume)
}

/// Signed volume of the tetrahedron `(p0, p1, p2, p3)` in `f32`, rounded exactly as the
/// volume constraint of [`substep`] rounds it.
///
/// A rest volume obtained in any other way (for instance in `f64` and then cast) differs from
/// the value the constraint sees by a few units in the last place. That difference acts as a
/// permanent residual: a body at rest never stops moving and its state hash changes at every
/// step. With this function the rest configuration is a bit-exact fixed point of the solver.
pub(crate) fn tet_volume(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3) -> f32 {
    volume_terms(p1 - p0, p2 - p0, p3 - p0).1
}

/// Advances the particles by one substep of length `params.h`.
pub(crate) fn substep(p: &mut Particles<'_>, c: &ConstraintSet<'_>, params: SubstepParams) {
    let h = params.h;
    let inv_h = 1.0 / h;
    let inv_h2 = inv_h * inv_h;
    let dv = params.gravity * h;

    // Prediction (semi-implicit Euler): d = (v + g h) h.
    for ((v, d), &w) in p
        .vel
        .iter_mut()
        .zip(p.disp.iter_mut())
        .zip(p.inv_mass.iter())
    {
        if w > 0.0 {
            *v += dv;
            *d = *v * h;
        } else {
            *v = Vec3::ZERO;
            *d = Vec3::ZERO;
        }
    }

    // Distances.
    for d in c.distance {
        let i = d.i as usize;
        let j = d.j as usize;
        let wi = p.inv_mass[i];
        let wj = p.inv_mass[j];
        let w_sum = wi + wj;
        if w_sum <= 0.0 {
            continue;
        }
        let delta = (p.pos[i] - p.pos[j]) + (p.disp[i] - p.disp[j]);
        let len = delta.length();
        if len <= MIN_LENGTH {
            continue;
        }
        let d_lambda = -(len - d.rest) / (w_sum + d.compliance * inv_h2);
        let corr = delta * (d_lambda / len);
        p.disp[i] += corr * wi;
        p.disp[j] -= corr * wj;
    }

    // Volumes: V = (p1 - p0) x (p2 - p0) . (p3 - p0) / 6, with
    // d_lambda = -(V - V0) / (sum_k w_k |dV/dx_k|^2 + alpha / h^2) over the four nodes.
    for vc in c.volume {
        let [i0, i1, i2, i3] = vc.nodes.map(|n| n as usize);
        let w = [
            p.inv_mass[i0],
            p.inv_mass[i1],
            p.inv_mass[i2],
            p.inv_mass[i3],
        ];
        let x0 = p.pos[i0];
        let d0 = p.disp[i0];
        let e1 = (p.pos[i1] - x0) + (p.disp[i1] - d0);
        let e2 = (p.pos[i2] - x0) + (p.disp[i2] - d0);
        let e3 = (p.pos[i3] - x0) + (p.disp[i3] - d0);
        let ([g1, g2, g3], volume) = volume_terms(e1, e2, e3);
        let g0 = -(g1 + g2 + g3);
        let denom = w[0] * g0.length_squared()
            + w[1] * g1.length_squared()
            + w[2] * g2.length_squared()
            + w[3] * g3.length_squared()
            + vc.compliance * inv_h2;
        if denom <= MIN_DENOMINATOR {
            continue;
        }
        let d_lambda = -(volume - vc.rest) / denom;
        p.disp[i0] += g0 * (w[0] * d_lambda);
        p.disp[i1] += g1 * (w[1] * d_lambda);
        p.disp[i2] += g2 * (w[2] * d_lambda);
        p.disp[i3] += g3 * (w[3] * d_lambda);
    }

    // Attachments, last: d += w / (w + alpha / h^2) * (target - (x + d)).
    for a in c.attach {
        let i = a.node as usize;
        let w = p.inv_mass[i];
        if w <= 0.0 {
            continue;
        }
        let k = w / (w + a.compliance * inv_h2);
        let gap = (a.target - p.pos[i]) - p.disp[i];
        p.disp[i] += gap * k;
    }

    // Apply the displacement, derive the velocity from it, then damp.
    let scale = inv_h * params.velocity_scale;
    for (((x, v), d), &w) in p
        .pos
        .iter_mut()
        .zip(p.vel.iter_mut())
        .zip(p.disp.iter())
        .zip(p.inv_mass.iter())
    {
        if w > 0.0 {
            *x += *d;
            *v = *d * scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    /// Vertical chain: node 0 fixed at the top, nodes 1..=n hanging below it, each joined to
    /// the previous one by a distance constraint of rest length `rest` and compliance `alpha`.
    struct Chain {
        pos: Vec<Vec3>,
        vel: Vec<Vec3>,
        disp: Vec<Vec3>,
        inv_mass: Vec<f32>,
        links: Vec<DistanceConstraint>,
    }

    impl Chain {
        fn new(n: usize, mass: f32, rest: f32, alpha: f32) -> Self {
            let pos: Vec<Vec3> = (0..=n)
                .map(|i| Vec3::new(0.0, -(i as f32) * rest, 0.0))
                .collect();
            let mut inv_mass = vec![1.0 / mass; n + 1];
            inv_mass[0] = 0.0;
            // Links listed from the top down: this is the order the kernel solves them in.
            let links = (1..=n)
                .map(|i| DistanceConstraint {
                    i: (i - 1) as u32,
                    j: i as u32,
                    rest,
                    compliance: alpha,
                })
                .collect();
            Self {
                vel: vec![Vec3::ZERO; n + 1],
                disp: vec![Vec3::ZERO; n + 1],
                pos,
                inv_mass,
                links,
            }
        }

        /// Runs until the kinetic state has died out and returns the tip elongation.
        fn settle(&mut self, h: f32, g: f32, damping: f32, seconds: f32) -> f64 {
            let n = self.pos.len() - 1;
            let rest_tip = self.pos[n].y;
            let params = SubstepParams {
                h,
                gravity: Vec3::new(0.0, -g, 0.0),
                velocity_scale: (1.0 - damping * h).max(0.0),
            };
            let steps = (seconds / h).ceil() as usize;
            for _ in 0..steps {
                let mut particles = Particles {
                    pos: &mut self.pos,
                    vel: &mut self.vel,
                    disp: &mut self.disp,
                    inv_mass: &self.inv_mass,
                };
                let constraints = ConstraintSet {
                    attach: &[],
                    distance: &self.links,
                    volume: &[],
                };
                substep(&mut particles, &constraints, params);
            }
            let speed = self.vel.iter().map(|v| v.length()).fold(0.0_f32, f32::max);
            assert!(speed < 2e-3, "chain did not settle: max speed {speed} m/s");
            assert!(
                self.pos.iter().all(|p| p.x == 0.0 && p.z == 0.0),
                "chain left its axis"
            );
            f64::from(rest_tip) - f64::from(self.pos[n].y)
        }
    }

    /// Required test 1: static solution of a hanging chain against the analytic value.
    ///
    /// Analytic solution. Link `j` (counted from the top, `j = 1..n`) carries the weight of
    /// the `n - j + 1` masses below its upper end, `F_j = (n - j + 1) m g`. A constraint of
    /// compliance `alpha` (m/N) is a linear spring of stiffness `1 / alpha`, so the link
    /// stretches by `alpha F_j` and the tip moves down by
    ///
    /// `delta = alpha m g (1 + 2 + ... + n) = alpha m g n (n + 1) / 2`.
    ///
    /// Bias of the discrete scheme. With one constraint pass per substep the steady state is
    /// not exactly the analytic one. In the steady state each free node is moved down by
    /// `h^2 g` in the prediction and must be moved back by the same amount by the pass. Writing
    /// that balance for the top-down pass gives, per link, a multiplier `h^2 F_j` and a final
    /// extension `e_j = alpha F_j + h^2 g (n - j)`; summing over the links,
    ///
    /// `delta_discrete = delta + h^2 g n (n - 1) / 2`.
    ///
    /// The bias does not depend on the compliance or the mass and vanishes as `h^2`. The test
    /// checks (a) the simulated value against `delta` within the predicted bias plus a small
    /// margin, (b) the simulated value against `delta_discrete` tightly, and (c) that halving
    /// `h` twice reduces the error by the expected factor of about 16.
    #[test]
    fn hanging_chain_matches_analytic_elongation() {
        let n = 5usize;
        let mass = 0.5_f32; // kg
        let rest = 0.1_f32; // m
        let alpha = 2.0e-4_f32; // m/N  (5000 N/m)
        let g = 9.81_f32;
        let damping = 8.0_f32; // 1/s, only to reach the static state

        let nf = n as f64;
        let analytic = f64::from(alpha) * f64::from(mass) * f64::from(g) * nf * (nf + 1.0) / 2.0;
        // 14.715 mm for these values.
        assert!((analytic - 0.014715).abs() < 1e-6);

        let mut errors = Vec::new();
        for substeps in [8u32, 32] {
            let h = (1.0_f32 / 120.0) / substeps as f32;
            let mut chain = Chain::new(n, mass, rest, alpha);
            let simulated = chain.settle(h, g, damping, 6.0);
            let bias = f64::from(h) * f64::from(h) * f64::from(g) * nf * (nf - 1.0) / 2.0;
            let error = simulated - analytic;
            // (a) Within the predicted bias (plus 2 % of it and f32 resolution of a 0.5 m coordinate).
            assert!(
                error.abs() <= bias * 1.02 + 2e-6,
                "substeps {substeps}: simulated {simulated}, analytic {analytic}, bias {bias}"
            );
            // (b) The discrete steady state derived above is reproduced closely.
            assert!(
                (error - bias).abs() <= 0.02 * bias + 2e-6,
                "substeps {substeps}: error {error} vs predicted bias {bias}"
            );
            errors.push(error.abs());
        }
        // (a') In relative terms: below 1 % at 8 substeps and below 0.1 % at 32.
        assert!(
            errors[0] / analytic < 1.0e-2,
            "relative error {}",
            errors[0] / analytic
        );
        assert!(
            errors[1] / analytic < 1.0e-3,
            "relative error {}",
            errors[1] / analytic
        );
        // (c) Second-order convergence in h: 4x smaller h gives ~16x smaller error.
        assert!(
            errors[1] < errors[0] / 8.0,
            "errors {errors:?} do not shrink as h^2"
        );
    }

    /// The same chain with a wrong compliance must NOT pass the analytic comparison: guards
    /// against a test that would accept anything.
    #[test]
    fn hanging_chain_detects_a_wrong_compliance() {
        let h = (1.0_f32 / 120.0) / 32.0;
        let mut chain = Chain::new(5, 0.5, 0.1, 2.2e-4); // 10 % too compliant
        let simulated = chain.settle(h, 9.81, 8.0, 6.0);
        let analytic_for_nominal = 2.0e-4 * 0.5 * 9.81 * 15.0;
        assert!((simulated - analytic_for_nominal).abs() / analytic_for_nominal > 0.05);
    }

    /// The reason for the displacement formulation (see the module documentation): a
    /// particle at 1 m with an acceleration of 1 m/s^2 and h = 0.1 ms moves 1e-8 m in the
    /// first substep, six times less than half the spacing of `f32` near 1 (6e-8 m).
    #[test]
    fn velocity_keeps_sub_ulp_displacements() {
        let (h, g, steps) = (1.0e-4_f32, 1.0_f32, 2000u32);
        let start = Vec3::new(0.0, 1.0, 0.0);
        let mut pos = vec![start];
        let mut vel = vec![Vec3::ZERO];
        let mut disp = vec![Vec3::ZERO];
        let inv_mass = [1.0_f32];
        for _ in 0..steps {
            let mut particles = Particles {
                pos: &mut pos,
                vel: &mut vel,
                disp: &mut disp,
                inv_mass: &inv_mass,
            };
            let set = ConstraintSet {
                attach: &[],
                distance: &[],
                volume: &[],
            };
            substep(
                &mut particles,
                &set,
                SubstepParams {
                    h,
                    gravity: Vec3::new(0.0, -g, 0.0),
                    velocity_scale: 1.0,
                },
            );
        }
        // Semi-implicit Euler free fall: g h^2 N (N + 1) / 2 = 20.01 mm.
        let n = f64::from(steps);
        let expected = f64::from(g) * f64::from(h) * f64::from(h) * n * (n + 1.0) / 2.0;
        let drop = f64::from(start.y) - f64::from(pos[0].y);
        assert!(
            (drop - expected).abs() < 1e-3 * expected,
            "drop {drop} vs {expected}"
        );
        assert!((f64::from(vel[0].y) + f64::from(g) * f64::from(h) * n).abs() < 1e-5);

        // The textbook update with the velocity taken from the rounded positions never
        // leaves the start: the first displacement is rounded away and so is every later one.
        let mut x = start.y;
        let mut v = 0.0_f32;
        for _ in 0..steps {
            let predicted = x + (v - g * h) * h;
            v = (predicted - x) / h;
            x = predicted;
        }
        assert_eq!(
            x, start.y,
            "the naive scheme was expected to stay in its dead band"
        );
    }

    #[test]
    fn kinematic_particles_never_move() {
        let mut chain = Chain::new(3, 0.2, 0.1, 1.0e-3);
        let top = chain.pos[0];
        chain.settle(1.0e-3, 9.81, 8.0, 3.0);
        assert_eq!(
            chain.pos[0].to_array().map(f32::to_bits),
            top.to_array().map(f32::to_bits)
        );
        assert_eq!(chain.vel[0], Vec3::ZERO);
    }

    #[test]
    fn rigid_constraint_between_two_kinematic_particles_is_skipped() {
        let mut pos = vec![Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0)];
        let mut vel = vec![Vec3::ZERO; 2];
        let mut disp = vec![Vec3::ZERO; pos.len()];
        let inv_mass = [0.0_f32, 0.0];
        let links = [DistanceConstraint {
            i: 0,
            j: 1,
            rest: 1.0,
            compliance: 0.0,
        }];
        let tets: [VolumeConstraint; 0] = [];
        let mut particles = Particles {
            pos: &mut pos,
            vel: &mut vel,
            disp: &mut disp,
            inv_mass: &inv_mass,
        };
        let set = ConstraintSet {
            attach: &[],
            distance: &links,
            volume: &tets,
        };
        substep(
            &mut particles,
            &set,
            SubstepParams {
                h: 1e-3,
                gravity: Vec3::new(0.0, -9.81, 0.0),
                velocity_scale: 1.0,
            },
        );
        assert_eq!(pos, vec![Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0)]);
    }

    #[test]
    fn infinite_compliance_disables_a_constraint_without_nan() {
        let mut pos = vec![Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0)];
        let mut vel = vec![Vec3::ZERO; 2];
        let mut disp = vec![Vec3::ZERO; pos.len()];
        let inv_mass = [1.0_f32, 1.0];
        let links = [DistanceConstraint {
            i: 0,
            j: 1,
            rest: 1.0,
            compliance: f32::INFINITY,
        }];
        let attach = [AttachConstraint {
            node: 0,
            target: Vec3::new(0.0, 5.0, 0.0),
            compliance: f32::INFINITY,
        }];
        let mut particles = Particles {
            pos: &mut pos,
            vel: &mut vel,
            disp: &mut disp,
            inv_mass: &inv_mass,
        };
        let set = ConstraintSet {
            attach: &attach,
            distance: &links,
            volume: &[],
        };
        substep(
            &mut particles,
            &set,
            SubstepParams {
                h: 1e-3,
                gravity: Vec3::ZERO,
                velocity_scale: 1.0,
            },
        );
        assert_eq!(pos, vec![Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0)]);
        assert!(vel.iter().all(|v| v.is_finite()));
    }

    /// A particle hanging from a compliant attachment. For a single constraint the steady
    /// state of the scheme is exact: the prediction moves the particle by `g h^2`, the
    /// attachment moves it back by `k (gap + g h^2)` with `k = w / (w + alpha / h^2)`, and
    /// setting the net displacement to zero gives `gap = alpha m g` whatever `h` is.
    #[test]
    fn compliant_attachment_sags_by_alpha_m_g() {
        let (mass, alpha, g) = (0.25_f32, 4.0e-3_f32, 9.81_f32);
        let target = Vec3::new(0.3, 0.2, -0.1);
        for h in [1.0e-3_f32, 2.5e-4] {
            let mut pos = vec![target];
            let mut vel = vec![Vec3::ZERO];
            let mut disp = vec![Vec3::ZERO];
            let inv_mass = [1.0 / mass];
            let attach = [AttachConstraint {
                node: 0,
                target,
                compliance: alpha,
            }];
            let params = SubstepParams {
                h,
                gravity: Vec3::new(0.0, -g, 0.0),
                velocity_scale: (1.0 - 20.0 * h).max(0.0),
            };
            for _ in 0..(3.0 / h) as usize {
                let mut particles = Particles {
                    pos: &mut pos,
                    vel: &mut vel,
                    disp: &mut disp,
                    inv_mass: &inv_mass,
                };
                let set = ConstraintSet {
                    attach: &attach,
                    distance: &[],
                    volume: &[],
                };
                substep(&mut particles, &set, params);
            }
            let sag = target.y - pos[0].y;
            let expected = alpha * mass * g; // 9.81 mm
            assert!(
                (sag - expected).abs() < 1e-3 * expected,
                "h {h}: sag {sag} vs {expected}"
            );
            assert!(pos[0].x == target.x && pos[0].z == target.z);
        }
    }

    /// Attachments are solved last: a rigidly attached particle is exactly at its target at
    /// the end of every substep, even while a spring to a fixed particle pulls it away.
    #[test]
    fn rigid_attachment_wins_over_the_other_constraints() {
        let target = Vec3::new(0.25, 0.0, 0.0);
        let mut pos = vec![Vec3::ZERO, Vec3::new(0.1, 0.0, 0.0)];
        let mut vel = vec![Vec3::ZERO; 2];
        let mut disp = vec![Vec3::ZERO; 2];
        let inv_mass = [0.0_f32, 10.0];
        let links = [DistanceConstraint {
            i: 0,
            j: 1,
            rest: 0.1,
            compliance: 1.0e-4,
        }];
        let attach = [AttachConstraint {
            node: 1,
            target,
            compliance: 0.0,
        }];
        for _ in 0..5 {
            let mut particles = Particles {
                pos: &mut pos,
                vel: &mut vel,
                disp: &mut disp,
                inv_mass: &inv_mass,
            };
            let set = ConstraintSet {
                attach: &attach,
                distance: &links,
                volume: &[],
            };
            substep(
                &mut particles,
                &set,
                SubstepParams {
                    h: 1.0e-3,
                    gravity: Vec3::new(0.0, -9.81, 0.0),
                    velocity_scale: 1.0,
                },
            );
            assert!(
                (pos[1] - target).length() < 1e-7,
                "particle at {:?}",
                pos[1]
            );
        }
        assert_eq!(pos[0], Vec3::ZERO);
    }

    #[test]
    fn rigid_volume_constraint_restores_the_rest_volume_of_a_free_tet() {
        // A tetrahedron squashed to half its height, with a rigid volume constraint and no
        // other force: one pass must bring the volume back to the rest value (the constraint
        // is linear in each node position, and a single constraint is solved exactly to
        // first order; a few passes remove the second-order remainder).
        let mut pos = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.1, 0.0, 0.0),
            Vec3::new(0.0, 0.1, 0.0),
            Vec3::new(0.0, 0.0, 0.05),
        ];
        let rest = 0.1_f32 * 0.1 * 0.1 / 6.0;
        let mut vel = vec![Vec3::ZERO; 4];
        let mut disp = vec![Vec3::ZERO; pos.len()];
        let inv_mass = [1.0_f32; 4];
        let tets = [VolumeConstraint {
            nodes: [0, 1, 2, 3],
            rest,
            compliance: 0.0,
        }];
        for _ in 0..20 {
            let mut particles = Particles {
                pos: &mut pos,
                vel: &mut vel,
                disp: &mut disp,
                inv_mass: &inv_mass,
            };
            let set = ConstraintSet {
                attach: &[],
                distance: &[],
                volume: &tets,
            };
            // velocity_scale 0 removes the momentum so that only the projection acts.
            substep(
                &mut particles,
                &set,
                SubstepParams {
                    h: 1e-3,
                    gravity: Vec3::ZERO,
                    velocity_scale: 0.0,
                },
            );
        }
        let volume = (pos[1] - pos[0])
            .cross(pos[2] - pos[0])
            .dot(pos[3] - pos[0])
            / 6.0;
        assert!(
            (volume - rest).abs() < 1e-5 * rest,
            "volume {volume} vs rest {rest}"
        );
        // Equal masses and no external force: the centroid must not move.
        let centroid = (pos[0] + pos[1] + pos[2] + pos[3]) * 0.25;
        assert!((centroid - Vec3::new(0.025, 0.025, 0.0125)).length() < 1e-6);
    }

    fn random_tet(rng: &mut ChaCha8Rng) -> [Vec3; 4] {
        loop {
            let mut p = [Vec3::ZERO; 4];
            for q in &mut p {
                *q = Vec3::new(
                    rng.gen_range(0.01..0.06),
                    rng.gen_range(0.01..0.06),
                    rng.gen_range(0.01..0.06),
                );
            }
            // Keep well-shaped, positively oriented elements only.
            if tet_volume(p[0], p[1], p[2], p[3]) > 2.0e-7 {
                return p;
            }
        }
    }

    fn volume_f64(p: &[DVec3; 4]) -> f64 {
        (p[1] - p[0]).cross(p[2] - p[0]).dot(p[3] - p[0]) / 6.0
    }

    /// Independent check of the volume constraint: gradients, multiplier and compliance
    /// scaling. For random tetrahedra, inverse masses (one node kinematic in some cases),
    /// compliances and substep lengths, one substep from rest velocity must move every node
    /// by `w_k * grad_k V * d_lambda` with
    ///
    /// `d_lambda = -(V - V0) / (sum_k w_k |grad_k V|^2 + alpha / h^2)`,
    ///
    /// where the gradients are obtained here by central finite differences of the volume in
    /// `f64`, not from the closed-form cross products the kernel uses.
    #[test]
    fn volume_projection_matches_the_xpbd_update_with_numerical_gradients() {
        let mut rng = ChaCha8Rng::seed_from_u64(2024);
        for case in 0..200 {
            let start = random_tet(&mut rng);
            let mut inv_mass = [0.0_f32; 4];
            for w in &mut inv_mass {
                *w = rng.gen_range(50.0..5000.0);
            }
            if case % 4 == 0 {
                inv_mass[rng.gen_range(0..4)] = 0.0;
            }
            let alpha = match case % 3 {
                0 => 0.0_f32,
                1 => 1.0e-13,
                _ => 1.0e-11,
            };
            let h = [1.0e-3_f32, 1.0 / 960.0, 1.0 / 1920.0][case % 3];
            // A rest volume 10 to 30 % away from the current one: the constraint value is
            // then a difference of f32 volumes that keeps about six significant digits.
            let factor = if rng.gen_bool(0.5) {
                rng.gen_range(0.7_f32..0.9)
            } else {
                rng.gen_range(1.1_f32..1.3)
            };
            let rest = tet_volume(start[0], start[1], start[2], start[3]) * factor;

            // Expected update in f64.
            let x: [DVec3; 4] = start.map(|q| q.as_dvec3());
            let mut grad = [DVec3::ZERO; 4];
            let eps = 1.0e-6;
            for k in 0..4 {
                for axis in 0..3 {
                    let mut plus = x;
                    let mut minus = x;
                    plus[k][axis] += eps;
                    minus[k][axis] -= eps;
                    grad[k][axis] = (volume_f64(&plus) - volume_f64(&minus)) / (2.0 * eps);
                }
            }
            let hd = f64::from(h);
            let denom: f64 = (0..4)
                .map(|k| f64::from(inv_mass[k]) * grad[k].length_squared())
                .sum::<f64>()
                + f64::from(alpha) / (hd * hd);
            let d_lambda = -(volume_f64(&x) - f64::from(rest)) / denom;

            let mut pos = start.to_vec();
            let mut vel = vec![Vec3::ZERO; 4];
            let mut disp = vec![Vec3::ZERO; 4];
            let tets = [VolumeConstraint {
                nodes: [0, 1, 2, 3],
                rest,
                compliance: alpha,
            }];
            let mut particles = Particles {
                pos: &mut pos,
                vel: &mut vel,
                disp: &mut disp,
                inv_mass: &inv_mass,
            };
            let set = ConstraintSet {
                attach: &[],
                distance: &[],
                volume: &tets,
            };
            substep(
                &mut particles,
                &set,
                SubstepParams {
                    h,
                    gravity: Vec3::ZERO,
                    velocity_scale: 1.0,
                },
            );
            // Compare through the velocity, which holds the unrounded displacement / h.
            let largest = (0..4)
                .map(|k| (grad[k] * (f64::from(inv_mass[k]) * d_lambda)).length())
                .fold(0.0_f64, f64::max);
            assert!(largest > 0.0, "case {case}: the constraint did nothing");
            for k in 0..4 {
                let expected = grad[k] * (f64::from(inv_mass[k]) * d_lambda);
                let actual = vel[k].as_dvec3() * hd;
                assert!(
                    (actual - expected).length() <= 1.0e-4 * largest,
                    "case {case}, node {k}: moved {actual:?}, expected {expected:?}"
                );
                if inv_mass[k] == 0.0 {
                    assert_eq!(pos[k], start[k], "case {case}: kinematic node {k} moved");
                }
            }
        }
    }

    /// A rigid volume constraint is solved to first order by one projection: for a small
    /// volume error the residual after one substep is second order in the correction, that
    /// is, far smaller than the initial error (a wrong multiplier leaves a first-order rest).
    #[test]
    fn one_rigid_volume_projection_leaves_a_second_order_residual() {
        let mut rng = ChaCha8Rng::seed_from_u64(77);
        for case in 0..50 {
            let start = random_tet(&mut rng);
            let inv_mass = [
                rng.gen_range(100.0_f32..1000.0),
                rng.gen_range(100.0_f32..1000.0),
                rng.gen_range(100.0_f32..1000.0),
                rng.gen_range(100.0_f32..1000.0),
            ];
            let initial = tet_volume(start[0], start[1], start[2], start[3]);
            let rest = initial * 1.01;
            let mut pos = start.to_vec();
            let mut vel = vec![Vec3::ZERO; 4];
            let mut disp = vec![Vec3::ZERO; 4];
            let tets = [VolumeConstraint {
                nodes: [0, 1, 2, 3],
                rest,
                compliance: 0.0,
            }];
            let mut particles = Particles {
                pos: &mut pos,
                vel: &mut vel,
                disp: &mut disp,
                inv_mass: &inv_mass,
            };
            let set = ConstraintSet {
                attach: &[],
                distance: &[],
                volume: &tets,
            };
            substep(
                &mut particles,
                &set,
                SubstepParams {
                    h: 1.0e-3,
                    gravity: Vec3::ZERO,
                    velocity_scale: 1.0,
                },
            );
            let after = tet_volume(pos[0], pos[1], pos[2], pos[3]);
            let before_error = (initial - rest).abs();
            let after_error = (after - rest).abs();
            assert!(
                after_error < 0.02 * before_error,
                "case {case}: error {before_error:e} -> {after_error:e}"
            );
        }
    }

    /// With the rest volume computed by `tet_volume` and the rest length computed as the
    /// solver computes the current length, the rest configuration is an exact fixed point:
    /// not a single bit of the positions changes and the velocities stay exactly zero.
    #[test]
    fn rest_values_make_the_rest_configuration_an_exact_fixed_point() {
        let mut rng = ChaCha8Rng::seed_from_u64(5);
        for case in 0..100 {
            let start = random_tet(&mut rng);
            let mut pos = start.to_vec();
            let mut vel = vec![Vec3::ZERO; 4];
            let mut disp = vec![Vec3::ZERO; 4];
            let inv_mass = [
                rng.gen_range(100.0_f32..1000.0),
                rng.gen_range(100.0_f32..1000.0),
                rng.gen_range(100.0_f32..1000.0),
                rng.gen_range(100.0_f32..1000.0),
            ];
            let tets = [VolumeConstraint {
                nodes: [0, 1, 2, 3],
                rest: tet_volume(start[0], start[1], start[2], start[3]),
                compliance: [0.0, 1.0e-13][case % 2],
            }];
            let links: Vec<DistanceConstraint> = crate::geom::TET_EDGES
                .iter()
                .map(|[a, b]| DistanceConstraint {
                    i: *a as u32,
                    j: *b as u32,
                    rest: (start[*a] - start[*b]).length(),
                    compliance: [0.0, 1.0e-2][case % 2],
                })
                .collect();
            for _ in 0..10 {
                let mut particles = Particles {
                    pos: &mut pos,
                    vel: &mut vel,
                    disp: &mut disp,
                    inv_mass: &inv_mass,
                };
                let set = ConstraintSet {
                    attach: &[],
                    distance: &links,
                    volume: &tets,
                };
                substep(
                    &mut particles,
                    &set,
                    SubstepParams {
                        h: 1.0 / 960.0,
                        gravity: Vec3::ZERO,
                        velocity_scale: 1.0,
                    },
                );
            }
            for k in 0..4 {
                assert_eq!(
                    pos[k].to_array().map(f32::to_bits),
                    start[k].to_array().map(f32::to_bits),
                    "case {case}: node {k} left its rest position"
                );
                assert_eq!(vel[k], Vec3::ZERO, "case {case}: node {k} has a velocity");
            }
        }
    }
}
