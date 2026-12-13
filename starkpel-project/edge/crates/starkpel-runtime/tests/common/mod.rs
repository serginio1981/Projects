//! Shared helpers of the integration tests: a signed test bundle with a block mesh, the engine
//! identity, permits, hand poses, the contract validators.
#![allow(
    dead_code,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used
)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use glam::{Quat, Vec3};
use serde_json::Value;
use starkpel_core::common::{SessionRole, SessionUser};
use starkpel_core::hand::{Hand, HandFrame, HandJoint, Handedness};
use starkpel_core::ids::{Slug, UserId};
use starkpel_core::peripheral::{PeripheralInputs, PeripheralSource};
use starkpel_core::session_log::RuntimeInfo;
use starkpel_core::synth_hand::{PoseKind, SynthHand};
use starkpel_runtime::{
    CommandInput, Engine, EngineIdentity, IngressFrame, RuntimeConfig, SessionPermit, TickInputs,
    TickOutputs,
};
use starkpel_scene::test_support::{BundleBuilder, TempDir, TestSigner};
use starkpel_scene::{load_bundle, CaseData, LoadPolicy};
use starkpel_sim::TetMesh;

pub const SCHEMA_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../contracts/jsonschema");

/// Table → case offset of the phantom's default view (translation [0, 0.15, 0], scale 1).
pub const VIEW_OFFSET: Vec3 = Vec3::new(0.0, 0.15, 0.0);

/// Where the right hand's pinch point lands for a hand placed at `position` (identity
/// orientation), table frame.
pub fn pinch_point(position: Vec3) -> Vec3 {
    let joints = SynthHand::embedded().pose_joints(
        PoseKind::Pinch,
        Handedness::Right,
        position,
        Quat::IDENTITY,
    );
    (joints[HandJoint::ThumbTip as usize] + joints[HandJoint::IndexTip as usize]) * 0.5
}

/// Hand position used by the scenarios for the resection (table frame).
pub const HAND_RESECT: Vec3 = Vec3::new(0.0, 0.25, 0.10);

/// A slab 60 x 60 x 6 mm (12 x 12 x 2 cells) whose mid-plane contains the pinch point of a
/// right hand at [`HAND_RESECT`]; the nodes on its four side faces are fixed.
pub fn slab_mesh() -> (TetMesh, Vec3) {
    let center = pinch_point(HAND_RESECT) - VIEW_OFFSET;
    let size = Vec3::new(0.06, 0.06, 0.006);
    let mesh = TetMesh::block([12, 12, 2], size, center - size * 0.5).expect("block mesh");
    (mesh, center)
}

pub struct TestCase {
    pub case: Arc<CaseData>,
    pub center: Vec3,
    pub dir: TempDir,
    /// Ed25519 public key of the signer (`key_id` = "test-key").
    pub public_key: [u8; 32],
}

/// Writes and loads a signed phantom bundle whose simulation region is [`slab_mesh`].
pub fn slab_case(tag: &str) -> TestCase {
    let signer = TestSigner::generate("test-key");
    let mut builder = BundleBuilder::phantom("test-key");
    let (mesh, center) = slab_mesh();
    let nodes: Vec<f32> = mesh.nodes().iter().flat_map(|v| v.to_array()).collect();
    let tets: Vec<u32> = mesh.tets().iter().flatten().copied().collect();
    let lo = center - Vec3::new(0.03, 0.03, 0.003);
    let hi = center + Vec3::new(0.03, 0.03, 0.003);
    let fixed: Vec<u32> = mesh
        .nodes()
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            (p.x - lo.x).abs() < 1e-6
                || (p.x - hi.x).abs() < 1e-6
                || (p.y - lo.y).abs() < 1e-6
                || (p.y - hi.y).abs() < 1e-6
        })
        .map(|(i, _)| u32::try_from(i).unwrap())
        .collect();
    builder.set_blob_f32(
        "sim_nodes",
        &[u32::try_from(mesh.nodes().len()).unwrap(), 3],
        &nodes,
    );
    builder.set_blob_u32(
        "sim_tets",
        &[u32::try_from(mesh.tets().len()).unwrap(), 4],
        &tets,
    );
    builder.set_blob_u32("sim_fixed", &[u32::try_from(fixed.len()).unwrap()], &fixed);
    let dir = TempDir::new(tag);
    builder
        .write(dir.path(), Some(&signer))
        .expect("bundle written");
    let case =
        load_bundle(dir.path(), &signer.key_ring(), &LoadPolicy::signed()).expect("bundle loads");
    TestCase {
        case: Arc::new(case),
        center,
        dir,
        public_key: signer.public_key(),
    }
}

pub fn identity() -> EngineIdentity {
    EngineIdentity {
        boot_id: "test-boot".to_owned(),
        runtime: RuntimeInfo {
            name: "starkpel-runtime".to_owned(),
            version: "0.1.0".parse().expect("semver"),
            target: "x86_64-unknown-linux-gnu".parse().expect("target"),
        },
        device: None,
        hands_source: Slug::new("script").expect("slug"),
        peripheral_source: PeripheralSource::SimScript,
    }
}

pub fn user(id: &str) -> UserId {
    UserId::new(id).expect("user id")
}

pub fn permit() -> SessionPermit {
    SessionPermit {
        ticket_id: None,
        authorized_users: vec![
            SessionUser {
                user_id: user("surgeon-a"),
                role: SessionRole::Surgeon,
            },
            SessionUser {
                user_id: user("surgeon-b"),
                role: SessionRole::Surgeon,
            },
        ],
        scope_note: Some("Rehearsal of the synthetic phantom".to_owned()),
    }
}

pub fn config() -> RuntimeConfig {
    RuntimeConfig::default()
}

/// An engine with the slab case loaded and a permit.
pub fn engine_with_case(tc: &TestCase) -> Engine {
    let mut e = Engine::new(config(), identity()).expect("engine");
    e.load_case(tc.case.clone()).expect("case loads");
    e.set_permit(Some(permit()));
    e
}

pub const TICK_NS: u64 = 8_333_333;

pub fn connected(clutch: bool) -> PeripheralInputs {
    PeripheralInputs {
        connected: true,
        clutch_pressed: clutch,
        stop_asserted: false,
        aux_pressed: false,
    }
}

/// Ticks an engine with inputs; the time is derived from the tick.
pub fn tick(e: &mut Engine, mut inputs: TickInputs) -> TickOutputs {
    inputs.t_ns = 1_000_000_000 + e.tick_count() * TICK_NS;
    e.tick(inputs)
}

pub fn idle(e: &mut Engine, n: u64) -> Vec<TickOutputs> {
    (0..n).map(|_| tick(e, TickInputs::default())).collect()
}

pub fn cmd(c: starkpel_core::command::RuntimeCommand) -> CommandInput {
    CommandInput::new(starkpel_core::common::CommandOrigin::Ws, c)
}

/// Opens a session with operator `surgeon-a` and a connected peripheral.
pub fn open_session(e: &mut Engine, tc: &TestCase) -> TickOutputs {
    use starkpel_core::command::RuntimeCommand as C;
    tick(
        e,
        TickInputs {
            peripheral: Some(connected(false)),
            commands: vec![
                cmd(C::ConfirmCaseIdentity(tc.case.case_ref())),
                cmd(C::SetOperator {
                    user_id: user("surgeon-a"),
                }),
                cmd(C::StartSession {}),
            ],
            ..TickInputs::default()
        },
    )
}

/// A hand frame with one right hand in `pose` at `position` (identity orientation).
pub fn hand_frame(frame_id: u64, t_capture_ns: u64, pose: PoseKind, position: Vec3) -> HandFrame {
    let hand: Hand = SynthHand::embedded().pose(pose, Handedness::Right, position, Quat::IDENTITY);
    HandFrame {
        frame_id,
        t_capture_ns,
        source: Slug::new("script").expect("slug"),
        hands: vec![hand],
    }
}

pub fn frame_input(e: &Engine, frame_id: u64, pose: PoseKind, position: Vec3) -> IngressFrame {
    let t = 1_000_000_000 + e.tick_count() * TICK_NS;
    IngressFrame {
        frame: hand_frame(frame_id, t, pose, position),
        t_ingress_ns: t,
    }
}

/// Every contract schema registered under its `$id`, compiled for `root`.
pub fn validator(root: &str) -> jsonschema::Validator {
    let mut schemas: BTreeMap<String, Value> = BTreeMap::new();
    for entry in std::fs::read_dir(Path::new(SCHEMA_DIR)).expect("schema directory") {
        let path = entry.expect("entry").path();
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".schema.json"))
        else {
            continue;
        };
        let text = std::fs::read_to_string(&path).expect("schema file");
        schemas.insert(
            name.to_owned(),
            serde_json::from_str(&text).expect("schema JSON"),
        );
    }
    let mut options = jsonschema::options();
    for (name, schema) in &schemas {
        let resource = jsonschema::Resource::from_contents(schema.clone()).expect("resource");
        options.with_resource(format!("urn:starkpel:contracts:v1:{name}"), resource);
    }
    options.build(&schemas[root]).expect("schema compiles")
}

pub fn schema_errors(v: &jsonschema::Validator, doc: &Value) -> Vec<String> {
    v.iter_errors(doc)
        .map(|e| format!("{} at {}", e, e.instance_path))
        .collect()
}

/// Every scene_state and event of the outputs validates as a `ws-server-message`.
pub fn assert_ws_valid(v: &jsonschema::Validator, outputs: &[TickOutputs]) -> (usize, usize) {
    let (mut frames, mut events) = (0, 0);
    for (seq, o) in outputs.iter().enumerate() {
        if let Some(f) = &o.frame {
            let doc = serde_json::json!({"type": "scene_state", "seq": seq, "t_ns": 1, "data": f.scene_state});
            let errors = schema_errors(v, &doc);
            assert!(errors.is_empty(), "scene_state invalid: {errors:?}");
            frames += 1;
        }
        for e in &o.events {
            let doc = serde_json::json!({"type": "event", "seq": seq, "t_ns": 1, "data": e});
            let errors = schema_errors(v, &doc);
            assert!(errors.is_empty(), "event invalid: {errors:?}\n{doc}");
            events += 1;
        }
    }
    (frames, events)
}

/// Concatenated log bytes of a run.
pub fn log_bytes(outputs: &[TickOutputs]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for o in outputs {
        for r in &o.records {
            bytes.extend_from_slice(r.line.as_bytes());
            bytes.push(b'\n');
        }
    }
    bytes
}

// ---- script-driven engine ---------------------------------------------------------------------

use starkpel_runtime::{ScriptInput, TickSource};

pub fn vec3(p: Vec3) -> Value {
    serde_json::json!([p.x, p.y, p.z])
}

/// Steps that open a session, enter rehearsal and select `tool`.
pub fn prefix(tool: &str) -> Vec<Value> {
    vec![
        serde_json::json!({"t_ms": 0, "action": "open_session", "operator_index": 0}),
        serde_json::json!({"t_ms": 0, "action": "peripheral", "connected": true, "clutch": false, "stop": false}),
        serde_json::json!({"t_ms": 50, "action": "command", "command": {"name": "set_mode", "params": {"mode": "rehearsal"}}}),
        serde_json::json!({"t_ms": 100, "action": "command", "command": {"name": "set_tool", "params": {"tool": tool}}}),
    ]
}

pub fn pose(t_ms: u32, pose: &str, p: Vec3, interpolation: &str) -> Value {
    serde_json::json!({"t_ms": t_ms, "action": "hand_pose", "hand": "right", "pose": pose, "position": vec3(p), "interpolation": interpolation})
}

pub fn periph(t_ms: u32, fields: Value) -> Value {
    let mut v = serde_json::json!({"t_ms": t_ms, "action": "peripheral"});
    if let (Some(o), Some(f)) = (v.as_object_mut(), fields.as_object()) {
        for (k, x) in f {
            o.insert(k.clone(), x.clone());
        }
    }
    v
}

pub fn command_step(t_ms: u32, name: &str, params: Value) -> Value {
    serde_json::json!({"t_ms": t_ms, "action": "command", "command": {"name": name, "params": params}})
}

/// A resection stroke at [`HAND_RESECT`] (12 mm hand travel), armed by command if `arm`.
pub fn resect_steps(arm: bool) -> Vec<Value> {
    let r = HAND_RESECT;
    let s2 = r + Vec3::new(0.012, 0.0, 0.0);
    let mut steps = prefix("resect");
    steps.push(pose(200, "point", r, "step"));
    if arm {
        steps.push(command_step(
            400,
            "arm_tool",
            serde_json::json!({"tool": "resect"}),
        ));
    }
    steps.push(periph(500, serde_json::json!({"clutch": true})));
    steps.push(pose(1100, "pinch", r, "linear"));
    steps.push(pose(2300, "pinch", s2, "smoothstep"));
    steps.push(pose(2900, "point", s2, "linear"));
    steps.push(periph(3200, serde_json::json!({"clutch": false})));
    steps
}

/// A retraction (grab) 15 mm beside [`HAND_RESECT`], pulled 20 mm up.
pub fn retract_steps(clutch: bool) -> Vec<Value> {
    let g = HAND_RESECT + Vec3::new(-0.015, 0.0, 0.0);
    let g2 = g + Vec3::new(0.0, 0.0, 0.02);
    let mut steps = prefix("retract");
    steps.push(pose(200, "point", g, "step"));
    if clutch {
        steps.push(periph(500, serde_json::json!({"clutch": true})));
    }
    steps.push(pose(1100, "pinch", g, "linear"));
    steps.push(pose(2300, "pinch", g2, "smoothstep"));
    steps.push(pose(2900, "point", g2, "linear"));
    steps
}

/// Engine + script, ticked by hand so that tests can add inputs.
pub struct Driver {
    pub engine: Engine,
    pub script: ScriptInput,
    pub outputs: Vec<TickOutputs>,
}

impl Driver {
    pub fn new(tc: &TestCase, engine: Engine, mut steps: Vec<Value>, duration_ms: u32) -> Self {
        steps.sort_by_key(|s| s["t_ms"].as_u64().unwrap_or(0));
        let doc = serde_json::json!({
            "script_format": 1, "name": "test", "description": "test",
            "hand_frame_rate_hz": 60, "duration_ms": duration_ms, "steps": steps
        });
        let script: starkpel_core::input_script::InputScript =
            serde_json::from_value(doc).expect("script");
        let t0 = 1_000_000_000 + engine.tick_count() * TICK_NS;
        let script = ScriptInput::new(
            &script,
            120,
            t0,
            &tc.case.case_ref(),
            &permit().authorized_users,
        )
        .expect("script compiles");
        Self {
            engine,
            script,
            outputs: Vec::new(),
        }
    }

    pub fn now(&self) -> u64 {
        1_000_000_000 + self.engine.tick_count() * TICK_NS
    }

    /// One tick with the script's inputs, modified by `f`.
    pub fn step_with(&mut self, f: impl FnOnce(&mut TickInputs)) -> &TickOutputs {
        let now = self.now();
        let mut inputs = self.script.poll(self.engine.tick_count(), now);
        f(&mut inputs);
        let out = self.engine.tick(inputs);
        self.outputs.push(out);
        self.outputs.last().expect("just pushed")
    }

    pub fn run(&mut self, n: u64) {
        for _ in 0..n {
            self.step_with(|_| {});
        }
    }

    /// Runs until script time `t_ms` (tick = ceil(t * 120 / 1000)).
    pub fn run_until_ms(&mut self, t_ms: u64) {
        let target = (t_ms * 120).div_ceil(1000);
        while self.engine.tick_count() < target {
            self.step_with(|_| {});
        }
    }

    pub fn last_frame(&self) -> &starkpel_core::ws::SceneState {
        &self
            .outputs
            .iter()
            .rev()
            .find_map(|o| o.frame.as_ref())
            .expect("a frame")
            .scene_state
    }

    pub fn events(&self) -> impl Iterator<Item = &starkpel_core::ws::WsEvent> {
        self.outputs.iter().flat_map(|o| o.events.iter())
    }

    pub fn log(&self) -> Vec<u8> {
        log_bytes(&self.outputs)
    }

    pub fn transitions(
        &self,
    ) -> Vec<(
        starkpel_core::common::SupervisorState,
        Vec<starkpel_core::common::SupervisorReason>,
    )> {
        self.events()
            .filter_map(|e| match e {
                starkpel_core::ws::WsEvent::SupervisorTransition(t) => {
                    Some((t.to, t.reasons.clone()))
                }
                _ => None,
            })
            .collect()
    }

    pub fn results(
        &self,
    ) -> Vec<(
        starkpel_core::command::CommandName,
        starkpel_core::common::CommandStatus,
        Option<starkpel_core::common::CommandRejectReason>,
    )> {
        self.events()
            .filter_map(|e| match e {
                starkpel_core::ws::WsEvent::CommandResult(r) => Some((r.name, r.status, r.reason)),
                _ => None,
            })
            .collect()
    }
}
