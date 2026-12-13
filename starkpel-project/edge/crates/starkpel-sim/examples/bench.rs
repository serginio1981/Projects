//! Step-time benchmark of the XPBD tissue model.
//!
//! Usage: `cargo run --release -p starkpel-sim --example bench [-- <measured steps>]`
//!
//! For several block sizes and the three quality levels it measures the wall-clock time of
//! `XpbdTissue::step` (mean, 95th percentile and maximum over the measured steps) and prints
//! a Markdown table. The scenario is a block clamped at its base, under gravity, with one grab
//! that moves along a small circle, so every constraint type is active.
//!
//! The numbers describe the machine the benchmark runs on and nothing else.

use std::time::Instant;

use glam::Vec3;
use starkpel_sim::{Material, Quality, SimConfig, TetMesh, TissueModel, XpbdTissue};

const WARM_UP_STEPS: usize = 30;
const DEFAULT_MEASURED_STEPS: usize = 300;
const BLOCK_SIZE: f32 = 0.06;

fn cpu_model() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("model name"))
                .and_then(|line| line.split(':').nth(1))
                .map(|name| name.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

struct Row {
    cells: u32,
    nodes: usize,
    tets: usize,
    edges: usize,
    quality: Quality,
    mean_ms: f64,
    p95_ms: f64,
    max_ms: f64,
    checksum: u8,
}

fn measure(cells: u32, quality: Quality, measured_steps: usize) -> Row {
    let mesh = TetMesh::block([cells; 3], Vec3::splat(BLOCK_SIZE), Vec3::ZERO)
        .expect("block parameters are valid");
    let config = SimConfig {
        gravity: Vec3::new(0.0, -9.81, 0.0),
        ..SimConfig::default()
    }
    .with_quality(quality);
    let mut tissue =
        XpbdTissue::new(&mesh, Material::default(), config).expect("default parameters are valid");
    let base: Vec<u32> = mesh
        .nodes()
        .iter()
        .enumerate()
        .filter(|(_, p)| p.y < 1e-6)
        .map(|(i, _)| i as u32)
        .collect();
    tissue.fix_nodes(&base).expect("node indices are in range");
    let centre = Vec3::new(BLOCK_SIZE / 2.0, BLOCK_SIZE, BLOCK_SIZE / 2.0);
    let grab = tissue
        .grab_begin(centre, 0.012)
        .expect("the top face has nodes within reach");

    let mut times_ms = Vec::with_capacity(measured_steps);
    for step in 0..WARM_UP_STEPS + measured_steps {
        let angle = step as f32 * 0.05;
        let target = centre + Vec3::new(0.004 * angle.cos(), 0.003, 0.004 * angle.sin());
        tissue.grab_move(grab, target).expect("the grab is active");
        let start = Instant::now();
        let result = tissue.step();
        let elapsed = start.elapsed();
        result.expect("the benchmark scenario must not diverge");
        if step >= WARM_UP_STEPS {
            times_ms.push(elapsed.as_secs_f64() * 1.0e3);
        }
    }
    let mean_ms = times_ms.iter().sum::<f64>() / times_ms.len() as f64;
    times_ms.sort_by(f64::total_cmp);
    let p95_index = ((times_ms.len() as f64 * 0.95).ceil() as usize).clamp(1, times_ms.len()) - 1;
    Row {
        cells,
        nodes: tissue.node_count(),
        tets: tissue.tet_count(),
        edges: tissue.edge_count(),
        quality,
        mean_ms,
        p95_ms: times_ms[p95_index],
        max_ms: times_ms[times_ms.len() - 1],
        // Depends on the simulated state, so the work cannot be optimised away; it also lets
        // two runs be compared (same binary and machine => same value).
        checksum: tissue.state_hash()[0],
    }
}

fn main() {
    let measured_steps = match std::env::args().nth(1) {
        None => DEFAULT_MEASURED_STEPS,
        Some(text) => match text.parse::<usize>() {
            Ok(n) if n >= 20 => n,
            _ => {
                eprintln!("usage: bench [<measured steps, at least 20>]");
                std::process::exit(2);
            }
        },
    };
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let step_period_ms = f64::from(SimConfig::default().dt) * 1.0e3;

    println!("starkpel-sim step-time benchmark");
    println!("cpu model: {}", cpu_model());
    println!("logical cpus available: {threads} (the solver uses one thread)");
    println!(
        "profile: {}",
        if cfg!(debug_assertions) {
            "debug (not representative)"
        } else {
            "release"
        }
    );
    println!(
        "scenario: {BLOCK_SIZE} m block, base clamped, gravity on, one moving grab; {WARM_UP_STEPS} warm-up steps, {measured_steps} measured steps; step period {step_period_ms:.3} ms"
    );
    println!();
    println!("| cells | nodes | tetrahedra | edges | quality | substeps | mean ms | p95 ms | max ms | p95 / step period | hash byte |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    for cells in [6u32, 10, 16, 24] {
        for quality in Quality::ALL {
            let row = measure(cells, quality, measured_steps);
            println!(
                "| {c}x{c}x{c} | {} | {} | {} | {} | {} | {:.3} | {:.3} | {:.3} | {:.2} | {:02x} |",
                row.nodes,
                row.tets,
                row.edges,
                format!("{:?}", row.quality).to_lowercase(),
                row.quality.substeps(),
                row.mean_ms,
                row.p95_ms,
                row.max_ms,
                row.p95_ms / step_period_ms,
                row.checksum,
                c = row.cells,
            );
        }
    }
}
