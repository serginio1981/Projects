//! `SessionRecorder`: stores the session-log lines the engine produces.
//!
//! The engine owns the hash chain (it is pure computation); the recorder only appends bytes:
//! one line + LF per record in a single write, a flush every `flush_interval_ms`, a sync to
//! disk every `sync_interval_ms` and at `session_end`. A new session always opens a new file
//! (`<session_id>.jsonl`, created exclusively); a file left without `session_end` by an abrupt
//! stop is never continued. After an abrupt stop the file verifies up to its last complete
//! line (a partial last line is a truncated tail, verdict `incomplete`).

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use starkpel_core::ids::SessionId;
use thiserror::Error;

use crate::config::RecordingConfig;
use crate::inputs::TickOutputs;

/// Where the bytes of one session log go.
pub trait LogSink: Send {
    /// Appends bytes (one or more complete lines).
    ///
    /// # Errors
    /// The underlying write error.
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Pushes buffered bytes to the operating system.
    ///
    /// # Errors
    /// The underlying write error.
    fn flush(&mut self) -> io::Result<()>;
    /// Pushes everything to stable storage.
    ///
    /// # Errors
    /// The underlying error.
    fn sync(&mut self) -> io::Result<()>;
}

/// Opens one sink per session.
pub trait SinkFactory: Send {
    /// Opens the sink of a new session.
    ///
    /// # Errors
    /// The error of creating the destination (it must not exist yet).
    fn open(&mut self, session_id: SessionId) -> io::Result<Box<dyn LogSink>>;
}

/// A log file with a write buffer.
pub struct FileSink {
    file: BufWriter<File>,
}

impl FileSink {
    /// Creates `path`; fails if it exists.
    ///
    /// # Errors
    /// The error of creating the file.
    pub fn create(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Self {
            file: BufWriter::with_capacity(64 * 1024, file),
        })
    }
}

impl LogSink for FileSink {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
    fn sync(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.get_ref().sync_data()
    }
}

/// One `<session_id>.jsonl` file per session in a directory.
pub struct DirSinkFactory {
    dir: PathBuf,
}

impl DirSinkFactory {
    /// Sessions go to `dir` (created if missing).
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Path of a session's file.
    #[must_use]
    pub fn path_of(&self, session_id: SessionId) -> PathBuf {
        self.dir.join(format!("{session_id}.jsonl"))
    }
}

impl SinkFactory for DirSinkFactory {
    fn open(&mut self, session_id: SessionId) -> io::Result<Box<dyn LogSink>> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(Box::new(FileSink::create(&self.path_of(session_id))?))
    }
}

/// Every session log kept in memory: the session and its bytes, in opening order.
pub type MemoryLogs = Arc<Mutex<Vec<(SessionId, Vec<u8>)>>>;

/// In-memory logs, shared with the test that inspects them.
#[derive(Clone, Default)]
pub struct MemorySinkFactory {
    /// Every session opened, in order, with its bytes.
    pub logs: MemoryLogs,
    /// When set, every append fails (to exercise the integrity path).
    pub fail_writes: Arc<Mutex<bool>>,
}

struct MemorySink {
    logs: MemoryLogs,
    index: usize,
    fail: Arc<Mutex<bool>>,
}

impl LogSink for MemorySink {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.fail.lock().map(|f| *f).unwrap_or(true) {
            return Err(io::Error::other("injected write failure"));
        }
        let mut logs = self.logs.lock().map_err(|_| io::Error::other("poisoned"))?;
        if let Some((_, buf)) = logs.get_mut(self.index) {
            buf.extend_from_slice(bytes);
        }
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SinkFactory for MemorySinkFactory {
    fn open(&mut self, session_id: SessionId) -> io::Result<Box<dyn LogSink>> {
        let mut logs = self.logs.lock().map_err(|_| io::Error::other("poisoned"))?;
        logs.push((session_id, Vec::new()));
        Ok(Box::new(MemorySink {
            logs: self.logs.clone(),
            index: logs.len() - 1,
            fail: self.fail_writes.clone(),
        }))
    }
}

impl MemorySinkFactory {
    /// Bytes of the n-th session opened.
    #[must_use]
    pub fn bytes(&self, index: usize) -> Option<Vec<u8>> {
        self.logs.lock().ok()?.get(index).map(|(_, b)| b.clone())
    }
}

/// Recorder errors. Any of them means the session log is no longer reliable: the caller
/// raises `integrity_incident` in the next tick.
#[derive(Debug, Error)]
pub enum RecorderError {
    /// The log of a new session could not be created.
    #[error("cannot open the session log: {0}")]
    Open(io::Error),
    /// A write, flush or sync failed.
    #[error("session log write failed: {0}")]
    Write(io::Error),
    /// Lines arrived for a session whose log is not open (an earlier error).
    #[error("records without an open session log")]
    NotOpen,
    /// Lines arrived after a failed append: the log stopped at its last complete line so that
    /// its chain still verifies (`incomplete`) instead of skipping a line (`broken`).
    #[error("the session log stopped at an earlier write failure")]
    Stopped,
}

/// Writes the session logs.
pub struct SessionRecorder {
    factory: Box<dyn SinkFactory>,
    current: Option<(SessionId, Box<dyn LogSink>)>,
    /// An append of the current session failed: no more lines are appended to it.
    stopped: bool,
    flush_every_ns: u64,
    sync_every_ns: u64,
    last_flush_ns: u64,
    last_sync_ns: u64,
    records: u64,
    bytes: u64,
    errors: u64,
}

impl SessionRecorder {
    /// A recorder with the flush and sync intervals of the configuration.
    #[must_use]
    pub fn new(factory: Box<dyn SinkFactory>, config: &RecordingConfig) -> Self {
        Self {
            factory,
            current: None,
            stopped: false,
            flush_every_ns: u64::from(config.flush_interval_ms) * 1_000_000,
            sync_every_ns: u64::from(config.sync_interval_ms) * 1_000_000,
            last_flush_ns: 0,
            last_sync_ns: 0,
            records: 0,
            bytes: 0,
            errors: 0,
        }
    }

    /// Stores what one tick produced; `now_ns` drives the periodic flush and sync.
    ///
    /// # Errors
    /// The first failure of this call. After a failed append, the session's later lines are
    /// not appended ([`RecorderError::Stopped`]): a line missing in the middle would break the
    /// chain of everything after it, while stopping keeps a prefix that verifies.
    pub fn write(&mut self, outputs: &TickOutputs, now_ns: u64) -> Result<(), RecorderError> {
        let mut first_error = None;
        if let Some(id) = outputs.session_started {
            if let Some((_, mut old)) = self.current.take() {
                // A session never continues a previous file: close what was open.
                let _ = old.sync();
            }
            match self.factory.open(id) {
                Ok(sink) => {
                    self.current = Some((id, sink));
                    self.stopped = false;
                    self.last_flush_ns = now_ns;
                    self.last_sync_ns = now_ns;
                }
                Err(e) => first_error = Some(RecorderError::Open(e)),
            }
        }
        for record in &outputs.records {
            let Some((_, sink)) = self.current.as_mut() else {
                first_error.get_or_insert(RecorderError::NotOpen);
                break;
            };
            if self.stopped {
                first_error.get_or_insert(RecorderError::Stopped);
                break;
            }
            let mut line = Vec::with_capacity(record.line.len() + 1);
            line.extend_from_slice(record.line.as_bytes());
            line.push(b'\n');
            match sink.append(&line) {
                Ok(()) => {
                    self.records += 1;
                    self.bytes += line.len() as u64;
                }
                Err(e) => {
                    self.stopped = true;
                    first_error.get_or_insert(RecorderError::Write(e));
                    break;
                }
            }
        }
        if outputs.session_ended.is_some() {
            if let Some((_, mut sink)) = self.current.take() {
                if let Err(e) = sink.sync() {
                    first_error.get_or_insert(RecorderError::Write(e));
                }
            }
        } else if let Some((_, sink)) = self.current.as_mut() {
            if now_ns.saturating_sub(self.last_sync_ns) >= self.sync_every_ns {
                self.last_sync_ns = now_ns;
                self.last_flush_ns = now_ns;
                if let Err(e) = sink.sync() {
                    first_error.get_or_insert(RecorderError::Write(e));
                }
            } else if now_ns.saturating_sub(self.last_flush_ns) >= self.flush_every_ns {
                self.last_flush_ns = now_ns;
                if let Err(e) = sink.flush() {
                    first_error.get_or_insert(RecorderError::Write(e));
                }
            }
        }
        match first_error {
            Some(e) => {
                self.errors += 1;
                Err(e)
            }
            None => Ok(()),
        }
    }

    /// Flushes and syncs the open log, if any (orderly shutdown).
    ///
    /// # Errors
    /// The sync error.
    pub fn close(&mut self) -> Result<(), RecorderError> {
        if let Some((_, mut sink)) = self.current.take() {
            sink.sync().map_err(RecorderError::Write)?;
        }
        Ok(())
    }

    /// Session whose log is open.
    #[must_use]
    pub fn open_session(&self) -> Option<SessionId> {
        self.current.as_ref().map(|(id, _)| *id)
    }

    /// Lines written, bytes written, failed calls.
    #[must_use]
    pub const fn counters(&self) -> (u64, u64, u64) {
        (self.records, self.bytes, self.errors)
    }
}
