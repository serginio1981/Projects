//! 4D playback: exactness at recorded phases, periodicity, continuity and fixed-step advance.

mod common;

use common::phantom;
use glam::Vec3;
use starkpel_scene::{interpolate_phase, CyclePlayer, PlaybackError};

#[test]
fn recorded_phases_are_reproduced_exactly() {
    let case = phantom("play-exact").load().unwrap();
    for surface in case.surfaces() {
        let mut out = vec![Vec3::splat(f32::NAN); surface.vertex_count()];
        for k in 0..surface.phase_count() {
            surface.surface_at(k as f64, &mut out).unwrap();
            assert_eq!(&out[..], surface.phase_positions(k).unwrap(), "phase {k}");
        }
    }
}

#[test]
fn the_cycle_is_periodic() {
    let case = phantom("play-period").load().unwrap();
    let s = case.surface("endo").unwrap();
    let n = s.phase_count() as f64;
    let mut a = vec![Vec3::ZERO; s.vertex_count()];
    let mut b = vec![Vec3::ZERO; s.vertex_count()];
    s.surface_at(0.0, &mut a).unwrap();
    s.surface_at(n, &mut b).unwrap();
    assert_eq!(a, b, "phase count wraps to 0");
    s.surface_at(-1.0, &mut b).unwrap();
    let mut last = vec![Vec3::ZERO; s.vertex_count()];
    s.surface_at(n - 1.0, &mut last).unwrap();
    assert_eq!(b, last, "phase -1 is the last phase");

    // Between the last recorded phase and phase 0 the interpolation closes the loop.
    s.surface_at(n - 0.5, &mut b).unwrap();
    for i in 0..s.vertex_count() {
        let expected = (last[i] + a[i]) * 0.5;
        assert!((b[i] - expected).length() < 1e-7);
    }

    let mut player = CyclePlayer::new(3, 1000, 100).unwrap();
    player.seek_fraction(1.0).unwrap();
    assert_eq!(player.phase(), 0.0, "fraction 1 is fraction 0");
    player.seek_fraction(-0.25).unwrap();
    assert!((player.cycle_fraction() - 0.75).abs() < 1e-12);
}

#[test]
fn interpolation_is_continuous() {
    let case = phantom("play-cont").load().unwrap();
    let s = case.surface("endo").unwrap();
    let n = s.phase_count();
    // Largest displacement of a vertex between consecutive recorded phases (cyclic).
    let mut max_step = 0.0f32;
    for k in 0..n {
        let a = s.phase_positions(k).unwrap();
        let b = s.phase_positions((k + 1) % n).unwrap();
        for (p, q) in a.iter().zip(b) {
            max_step = max_step.max((*q - *p).length());
        }
    }
    let samples = 3000;
    let dt = n as f64 / samples as f64;
    let mut prev = vec![Vec3::ZERO; s.vertex_count()];
    let mut cur = vec![Vec3::ZERO; s.vertex_count()];
    s.surface_at(0.0, &mut prev).unwrap();
    for i in 1..=samples {
        s.surface_at(i as f64 * dt, &mut cur).unwrap();
        for (p, q) in prev.iter().zip(&cur) {
            let jump = (*q - *p).length();
            assert!(
                jump <= max_step * dt as f32 * 1.01 + 1e-7,
                "jump {jump} at sample {i}"
            );
        }
        std::mem::swap(&mut prev, &mut cur);
    }
}

#[test]
fn buffers_and_phases_are_checked() {
    let positions = vec![Vec3::ZERO; 2 * 3];
    let mut out = vec![Vec3::ZERO; 2];
    assert!(matches!(
        interpolate_phase(&positions, 2, 3, 0.0, &mut out),
        Err(PlaybackError::OutputLength {
            expected: 3,
            actual: 2
        })
    ));
    let mut out = vec![Vec3::ZERO; 3];
    assert!(interpolate_phase(&positions, 2, 3, f64::NAN, &mut out).is_err());
    assert!(interpolate_phase(&positions, 2, 3, f64::INFINITY, &mut out).is_err());
    assert!(interpolate_phase(&positions, 3, 3, 0.0, &mut out).is_err());
}

#[test]
fn fixed_step_advance() {
    // 3 phases, 1 s cycle, 100 Hz: 0.03 phase per tick at speed 1.
    let mut p = CyclePlayer::new(3, 1000, 100).unwrap();
    assert!((p.phase_per_tick() - 0.03).abs() < 1e-15);
    p.tick();
    assert!((p.phase() - 0.03).abs() < 1e-12);
    p.seek_phase(0.0).unwrap();
    p.advance_ticks(50);
    assert!((p.phase() - 1.5).abs() < 1e-9, "{}", p.phase());
    p.advance_ticks(50);
    assert!(
        p.phase() < 1e-9 || (3.0 - p.phase()) < 1e-9,
        "one cycle: {}",
        p.phase()
    );

    // advance_ticks(n) is n ticks.
    let mut a = CyclePlayer::new(20, 900, 90).unwrap();
    let mut b = a.clone();
    a.set_speed(1.7).unwrap();
    b.set_speed(1.7).unwrap();
    a.advance_ticks(1234);
    for _ in 0..1234 {
        b.tick();
    }
    assert_eq!(a.phase(), b.phase());
}

#[test]
fn negative_and_zero_speed() {
    let mut p = CyclePlayer::new(3, 1000, 100).unwrap();
    p.set_speed(-1.0).unwrap();
    p.tick();
    assert!((p.phase() - 2.97).abs() < 1e-12, "{}", p.phase());
    assert!(p.phase() >= 0.0 && p.phase() < 3.0);
    p.advance_ticks(99);
    assert!(p.phase() < 1e-9 || 3.0 - p.phase() < 1e-9);
    // The DTO only carries [0.05, 4]: a negative speed cannot be published.
    assert!(p.playback_state().is_err());

    p.seek_phase(1.25).unwrap();
    p.set_speed(0.0).unwrap();
    p.advance_ticks(1000);
    assert_eq!(p.phase(), 1.25);

    p.set_speed(1.0).unwrap();
    p.set_playing(false);
    p.advance_ticks(10);
    assert_eq!(p.phase(), 1.25, "paused");
    p.set_playing(true);
    let state = p.playback_state().unwrap();
    assert_eq!(
        (state.phase, state.speed, state.phase_count),
        (1.25, 1.0, 3)
    );

    assert!(p.set_speed(4.5).is_err());
    assert!(p.set_speed(f64::NAN).is_err());
    assert_eq!(p.speed(), 1.0);
}

#[test]
fn seek_follows_the_playback_command() {
    let mut p = CyclePlayer::new(20, 1000, 90).unwrap();
    p.seek_phase(19.999).unwrap();
    for bad in [20.0, -0.001, f64::NAN, f64::INFINITY] {
        assert!(p.seek_phase(bad).is_err(), "{bad}");
        assert_eq!(p.phase(), 19.999, "nothing changes");
    }
    p.seek_phase(-0.0).unwrap();
    assert!(p.phase().is_sign_positive());
    assert!(p.on_recorded_phase());
    p.seek_phase(7.5).unwrap();
    assert!(!p.on_recorded_phase());
}

#[test]
fn static_case_never_advances() {
    let mut p = CyclePlayer::new(1, 1000, 90).unwrap();
    assert!(p.is_static());
    p.advance_ticks(1000);
    assert_eq!(p.phase(), 0.0);
    assert!(p.seek_phase(0.5).is_ok());
    assert!(p.seek_phase(1.0).is_err());
}

/// Timing of `surface_at` on a surface the size of the contract example (2562 vertices,
/// 20 phases). Run with `cargo test -p starkpel-scene --release --test playback --
/// --ignored --nocapture`; it prints, it asserts nothing about speed.
#[test]
#[ignore = "timing report; run explicitly with --ignored --nocapture"]
fn surface_at_timing_report() {
    let phases = 20usize;
    let vertices = 2562usize;
    let positions: Vec<Vec3> = (0..phases * vertices)
        .map(|i| Vec3::new(i as f32 * 1e-6, 0.01, -0.02))
        .collect();
    let mut out = vec![Vec3::ZERO; vertices];
    let calls = 20_000u32;
    let start = std::time::Instant::now();
    for i in 0..calls {
        let phase = f64::from(i) * 0.0137;
        interpolate_phase(&positions, phases, vertices, phase, &mut out).unwrap();
        std::hint::black_box(&out);
    }
    let per_call = start.elapsed() / calls;
    println!("surface_at: {vertices} vertices x {phases} phases: {per_call:?} per call");
}
