//! Edge side of the link with the peripheral node (clutch pedal, normally-closed stop button,
//! auxiliary pedal, LED): serial protocol v1 of `contracts/specs/pedal-protocol.md`.
//!
//! Research prototype. Not a medical device. Do not use for clinical decisions.
//!
//! Layers, from the wire up:
//! - [`crc16`] and [`cobs`]: checksum and framing, without allocations;
//! - [`frame`]: frame types in both directions, encoding and decoding with typed errors in
//!   the order of the specification;
//! - [`stream`]: [`stream::StreamDecoder`], frames from a byte stream cut anywhere, with a
//!   fixed 32-byte buffer;
//! - [`link`]: [`link::PeripheralLink`], the host state machine (heartbeat, `HELLO_REQ`,
//!   `seq` tracking, counters, the 100 ms fail-safe rule). Pure: no I/O, no clock;
//! - [`transport`]: the non-blocking [`transport::Transport`] trait, an in-memory pair and
//!   TCP (to talk to the firmware's `pedal-node-sim`); a real serial port is an extension
//!   point, not implemented;
//! - [`driver`]: [`driver::LinkDriver`], a link on a transport;
//! - [`sim_node`]: a node simulated in Rust, alone or behind the transport trait.

pub mod cobs;
pub mod crc16;
pub mod driver;
pub mod frame;
pub mod link;
pub mod sim_node;
pub mod stream;
pub mod transport;

pub use driver::LinkDriver;
pub use frame::{HostFrame, HostState, NodeFrame};
pub use link::{LinkConfig, LinkEvent, LinkOutput, PeripheralLink};
pub use sim_node::{SimNode, SimNodeConfig, SimNodeTransport};
pub use stream::StreamDecoder;
pub use transport::{MemoryTransport, TcpTransport, Transport, TransportError};
