//! Integration tests of the runtime engine (one test binary).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

#[path = "../common/mod.rs"]
pub mod common;

mod edge_cli;
mod edge_io;
mod edge_support;
mod edge_ws;
mod end_to_end;
mod records;
mod safety;
