//! Command admission and idempotency (`specs/mqtt-topics.md`, section 9).
//!
//! [`CommandMemory`] remembers the last response of the most recent `cmd_id`s on disk (at
//! least 256, as the contract requires), so a re-delivered request is never executed twice:
//! the agent republishes the remembered response instead. [`gate`] applies the checks that
//! come before any execution (clock, expiry, immediate `ping`).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use starkpel_core::ids::CanonicalUuid;
use starkpel_core::mqtt::{
    detail_code, CommandRequest, CommandResponse, CommandResponseStatus, DeviceCommand,
    DeviceCommandName,
};
use starkpel_core::time::Timestamp;

use crate::clock::ClockStatus;
use crate::persist::{self, PersistError};

/// Minimum number of remembered commands (contract: at least the last 256).
pub const MIN_REMEMBERED: usize = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Remembered {
    cmd_id: CanonicalUuid,
    /// Command name when the request could be read.
    name: Option<DeviceCommandName>,
    /// Last response published for it.
    last: CommandResponse,
}

/// Persistent record of recent commands and their last response.
#[derive(Debug)]
pub struct CommandMemory {
    path: Option<PathBuf>,
    capacity: usize,
    entries: VecDeque<Remembered>,
}

impl CommandMemory {
    /// Opens `dir/memory.json`. `capacity` is raised to [`MIN_REMEMBERED`] if lower. An
    /// unreadable file is reported as an error (the caller decides whether to start empty).
    pub fn open(dir: &Path, capacity: usize) -> Result<Self, PersistError> {
        persist::ensure_dir(dir)?;
        let path = dir.join("memory.json");
        let entries: VecDeque<Remembered> = persist::load_json(&path)?.unwrap_or_default();
        let mut memory = Self {
            path: Some(path),
            capacity: capacity.max(MIN_REMEMBERED),
            entries,
        };
        memory.trim();
        Ok(memory)
    }

    /// A memory without persistence (tests).
    #[must_use]
    pub fn in_memory(capacity: usize) -> Self {
        Self {
            path: None,
            capacity: capacity.max(MIN_REMEMBERED),
            entries: VecDeque::new(),
        }
    }

    /// The last response for `cmd_id`, if the command is known.
    #[must_use]
    pub fn lookup(&self, cmd_id: &CanonicalUuid) -> Option<&CommandResponse> {
        self.entries
            .iter()
            .find(|e| &e.cmd_id == cmd_id)
            .map(|e| &e.last)
    }

    /// Records the response just published for a command. A terminal response is final: a
    /// later non-terminal one for the same command is ignored (at most one `accepted`, then
    /// exactly one terminal).
    pub fn record(
        &mut self,
        name: Option<DeviceCommandName>,
        response: &CommandResponse,
    ) -> Result<(), PersistError> {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.cmd_id == response.cmd_id)
        {
            if entry.last.status.is_terminal() {
                return Ok(());
            }
            entry.last = response.clone();
            if entry.name.is_none() {
                entry.name = name;
            }
        } else {
            self.entries.push_back(Remembered {
                cmd_id: response.cmd_id,
                name,
                last: response.clone(),
            });
            self.trim();
        }
        self.save()
    }

    /// Commands left `accepted` by a previous run (the agent stopped while executing them).
    #[must_use]
    pub fn interrupted(&self) -> Vec<(CanonicalUuid, Option<DeviceCommandName>)> {
        self.entries
            .iter()
            .filter(|e| !e.last.status.is_terminal())
            .map(|e| (e.cmd_id, e.name))
            .collect()
    }

    /// Number of remembered commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when nothing is remembered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn trim(&mut self) {
        // Evict the oldest terminal entries first; an in-flight command is kept so its
        // terminal response can still be recorded.
        while self.entries.len() > self.capacity {
            match self
                .entries
                .iter()
                .position(|e| e.last.status.is_terminal())
            {
                Some(index) => {
                    self.entries.remove(index);
                }
                None => {
                    self.entries.pop_front();
                }
            }
        }
    }

    fn save(&self) -> Result<(), PersistError> {
        match &self.path {
            Some(path) => persist::save_json(path, &self.entries),
            None => Ok(()),
        }
    }
}

/// What to do with a new (not remembered) request.
#[derive(Debug, Clone, PartialEq)]
pub enum Gate {
    /// Answer with this terminal response and do nothing else.
    Respond(CommandResponse),
    /// Proceed with command-specific checks and execution.
    Proceed,
}

/// Checks that precede any execution, in contract order: clock reliability (an unreliable
/// clock cannot evaluate expiry), expiry (`now >= expires_at`), then `ping`, which succeeds
/// immediately without `accepted`.
#[must_use]
pub fn gate(request: &CommandRequest, now: &Timestamp, clock: ClockStatus) -> Gate {
    if !clock.is_reliable() {
        return Gate::Respond(CommandResponse::terminal(
            request.cmd_id,
            CommandResponseStatus::Rejected,
            detail_code::CLOCK_UNSYNCHRONISED,
            "the table clock is not synchronised; expiry cannot be evaluated",
            now.clone(),
        ));
    }
    if request.is_expired_at(now) {
        return Gate::Respond(CommandResponse::terminal(
            request.cmd_id,
            CommandResponseStatus::Expired,
            detail_code::EXPIRED,
            "received at or after expires_at",
            now.clone(),
        ));
    }
    if matches!(request.command, DeviceCommand::Ping) {
        return Gate::Respond(CommandResponse::terminal(
            request.cmd_id,
            CommandResponseStatus::Succeeded,
            detail_code::OK,
            "pong",
            now.clone(),
        ));
    }
    Gate::Proceed
}

/// Terminal `failed` response.
#[must_use]
pub fn failed(
    cmd_id: CanonicalUuid,
    code: &str,
    message: &str,
    now: &Timestamp,
) -> CommandResponse {
    CommandResponse::terminal(
        cmd_id,
        CommandResponseStatus::Failed,
        code,
        message,
        now.clone(),
    )
}

/// Terminal `rejected` response with any detail code.
#[must_use]
pub fn rejected(
    cmd_id: CanonicalUuid,
    code: &str,
    message: &str,
    now: &Timestamp,
) -> CommandResponse {
    CommandResponse::terminal(
        cmd_id,
        CommandResponseStatus::Rejected,
        code,
        message,
        now.clone(),
    )
}

/// Terminal `succeeded` response.
#[must_use]
pub fn succeeded(cmd_id: CanonicalUuid, message: &str, now: &Timestamp) -> CommandResponse {
    CommandResponse::terminal(
        cmd_id,
        CommandResponseStatus::Succeeded,
        detail_code::OK,
        message,
        now.clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::test_dir::TestDir;

    fn ts(text: &str) -> Timestamp {
        Timestamp::parse(text).unwrap()
    }

    fn request(command: DeviceCommand, expires_at: &str) -> CommandRequest {
        CommandRequest {
            cmd_id: CanonicalUuid::random(),
            command,
            issued_at: ts("2026-03-02T10:00:00Z"),
            expires_at: ts(expires_at),
        }
    }

    #[test]
    fn expiry_boundary_and_clock() {
        let req = request(
            DeviceCommand::RunSelfTest { tests: vec![] },
            "2026-03-02T10:05:00Z",
        );
        assert_eq!(
            gate(&req, &ts("2026-03-02T10:04:59Z"), ClockStatus::Reliable),
            Gate::Proceed
        );
        let Gate::Respond(r) = gate(&req, &ts("2026-03-02T10:05:00Z"), ClockStatus::Reliable)
        else {
            panic!("expected expiry at expires_at");
        };
        assert_eq!(r.status, CommandResponseStatus::Expired);
        assert_eq!(r.detail.code, detail_code::EXPIRED);
        let Gate::Respond(r) = gate(
            &req,
            &ts("2026-03-02T10:00:00Z"),
            ClockStatus::NeverSynchronised,
        ) else {
            panic!("expected clock rejection");
        };
        assert_eq!(r.status, CommandResponseStatus::Rejected);
        assert_eq!(r.detail.code, detail_code::CLOCK_UNSYNCHRONISED);
        // Ping succeeds at once, but not after expiry.
        let ping = request(DeviceCommand::Ping, "2026-03-02T10:05:00Z");
        let Gate::Respond(r) = gate(&ping, &ts("2026-03-02T10:01:00Z"), ClockStatus::Reliable)
        else {
            panic!("ping must answer immediately");
        };
        assert_eq!(r.status, CommandResponseStatus::Succeeded);
        assert!(r.finished_at.is_some());
    }

    #[test]
    fn duplicates_return_the_last_response_and_terminal_is_final() {
        let now = ts("2026-03-02T10:00:00Z");
        let mut memory = CommandMemory::in_memory(0);
        let id = CanonicalUuid::random();
        assert!(memory.lookup(&id).is_none());
        memory
            .record(
                Some(DeviceCommandName::RunSelfTest),
                &CommandResponse::accepted(id),
            )
            .unwrap();
        assert_eq!(
            memory.lookup(&id).unwrap().status,
            CommandResponseStatus::Accepted
        );
        assert_eq!(
            memory.interrupted(),
            vec![(id, Some(DeviceCommandName::RunSelfTest))]
        );
        memory.record(None, &succeeded(id, "done", &now)).unwrap();
        // A late or repeated `accepted` never overrides the terminal response.
        memory.record(None, &CommandResponse::accepted(id)).unwrap();
        assert_eq!(
            memory.lookup(&id).unwrap().status,
            CommandResponseStatus::Succeeded
        );
        assert!(memory.interrupted().is_empty());
    }

    #[test]
    fn remembers_at_least_256_and_survives_restart() {
        let dir = TestDir::new("commands");
        let now = ts("2026-03-02T10:00:00Z");
        let ids: Vec<CanonicalUuid> = (0..300).map(|_| CanonicalUuid::random()).collect();
        {
            let mut memory = CommandMemory::open(dir.path(), 10).unwrap();
            for id in &ids {
                memory.record(None, &succeeded(*id, "ok", &now)).unwrap();
            }
            assert_eq!(memory.len(), MIN_REMEMBERED);
        }
        let memory = CommandMemory::open(dir.path(), 10).unwrap();
        assert_eq!(memory.len(), MIN_REMEMBERED);
        // The oldest 44 were evicted, the last 256 are remembered.
        assert!(memory.lookup(&ids[43]).is_none());
        for id in &ids[44..] {
            assert_eq!(
                memory.lookup(id).unwrap().status,
                CommandResponseStatus::Succeeded
            );
        }
    }

    #[test]
    fn eviction_prefers_terminal_entries() {
        let now = ts("2026-03-02T10:00:00Z");
        let mut memory = CommandMemory::in_memory(MIN_REMEMBERED);
        let in_flight = CanonicalUuid::random();
        memory
            .record(
                Some(DeviceCommandName::StartOta),
                &CommandResponse::accepted(in_flight),
            )
            .unwrap();
        for _ in 0..MIN_REMEMBERED + 5 {
            memory
                .record(None, &succeeded(CanonicalUuid::random(), "ok", &now))
                .unwrap();
        }
        assert!(memory.lookup(&in_flight).is_some());
    }
}
