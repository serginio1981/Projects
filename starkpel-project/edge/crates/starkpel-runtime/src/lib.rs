//! StarkPel edge runtime. Part A: the deterministic engine, the session recorder, replay,
//! latency probes and the single-threaded runner. Part B ([`edge`]): the real-time thread,
//! the HTTP/WebSocket server, the peripheral link, the IoT agent integration and the
//! `starkpel-edge` command-line tool.

pub mod adapters;
pub mod config;
pub mod edge;
pub mod engine;
pub mod inputs;
pub mod latency;
pub mod recorder;
pub mod replay;
pub mod runner;
pub mod supervisor;
pub mod thickness;
pub mod tissue;

pub use adapters::{
    CommandSource, FrameOutput, HandInput, LightFieldDisplay, MemoryOutput, NullOutput,
    PeripheralInput, ReplayInput, ScriptInput, SplitInputs, TickSource,
};
pub use config::{ConfigError, RuntimeConfig};
pub use engine::{
    CaseIdentity, Engine, EngineError, EngineIdentity, EngineMode, SessionPermit, TickPhase,
};
pub use inputs::{
    CommandInput, Frame, IngressFrame, LatencyObservation, SimConfigChange, TickInputs, TickOutputs,
};
pub use latency::{LatencyProbes, LogHistogram, SlidingHistogram};
pub use recorder::{
    DirSinkFactory, FileSink, LogSink, MemoryLogs, MemorySinkFactory, RecorderError,
    SessionRecorder, SinkFactory,
};
pub use replay::{replay, replay_with_factory, ReplayError, ReplayReport};
pub use runner::{Runner, StepReport};
pub use tissue::{BoxedTissue, TissueFactory, XpbdFactory};
