//! The `recorder` thread of `docs/07` (section 1): the only writer of the session files.
//!
//! The loop keeps the hash chain ([`crate::SessionRecorder`] computes `seq` and `prev` on the
//! loop thread, which is pure computation) and hands the finished bytes to this thread through
//! a bounded queue, without waiting. The thread creates `<session_id>.jsonl` exclusively,
//! appends, flushes and syncs when the recorder asks for it.
//!
//! Failures cannot be returned to the loop at the moment they happen. They are reported on the
//! next call of the session's sink, which then fails, so the runner raises the integrity
//! incident (`docs/07`; part A, `Runner`). A full queue is a failure too: a dropped line would
//! break the chain, so from then on nothing more of that session is written (the file stays
//! verifiable up to its last line, verdict `incomplete`).

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;

use starkpel_core::ids::SessionId;
use tracing::{error, warn};

use crate::recorder::{LogSink, SinkFactory};

/// Lines (and flush / sync requests) the queue holds. At 120 ticks per second and a few records
/// per tick this is several seconds of a disk that does not answer (provisional design value).
pub const RECORDER_QUEUE: usize = 8192;

/// Counters of the recorder thread.
#[derive(Debug, Default)]
pub struct RecorderStats {
    /// Bytes written to session files.
    pub bytes_written: AtomicU64,
    /// Sessions whose file could not be written completely.
    pub failed_sessions: AtomicU64,
}

enum Op {
    Open {
        path: PathBuf,
        failed: Arc<AtomicBool>,
    },
    Append(Vec<u8>),
    Flush,
    Sync,
}

/// Opens one sink per session; every sink sends to the recorder thread.
pub struct ThreadSinkFactory {
    dir: PathBuf,
    tx: SyncSender<Op>,
}

struct ThreadSink {
    tx: SyncSender<Op>,
    failed: Arc<AtomicBool>,
}

impl ThreadSink {
    fn send(&self, op: Op) -> io::Result<()> {
        if self.failed.load(Ordering::Acquire) {
            return Err(io::Error::other("the session file could not be written"));
        }
        match self.tx.try_send(op) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.failed.store(true, Ordering::Release);
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "recorder queue full: the disk does not keep up",
                ))
            }
            Err(TrySendError::Disconnected(_)) => {
                self.failed.store(true, Ordering::Release);
                Err(io::Error::other("the recorder thread has ended"))
            }
        }
    }
}

impl LogSink for ThreadSink {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send(Op::Append(bytes.to_vec()))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.send(Op::Flush)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.send(Op::Sync)
    }
}

impl SinkFactory for ThreadSinkFactory {
    fn open(&mut self, session_id: SessionId) -> io::Result<Box<dyn LogSink>> {
        let failed = Arc::new(AtomicBool::new(false));
        let sink = ThreadSink {
            tx: self.tx.clone(),
            failed: Arc::clone(&failed),
        };
        sink.send(Op::Open {
            path: self.dir.join(format!("{session_id}.jsonl")),
            failed,
        })?;
        Ok(Box::new(sink))
    }
}

/// The open file of the current session.
struct Current {
    file: Option<BufWriter<File>>,
    failed: Arc<AtomicBool>,
}

impl Current {
    fn fail(&mut self, stats: &RecorderStats, what: &str, e: &io::Error) {
        if !self.failed.swap(true, Ordering::AcqRel) {
            stats.failed_sessions.fetch_add(1, Ordering::Relaxed);
        }
        error!(error = %e, "session log {what} failed; the rest of this session is not written");
        self.file = None;
    }
}

fn open(path: &PathBuf) -> io::Result<BufWriter<File>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    Ok(BufWriter::with_capacity(64 * 1024, file))
}

fn run(rx: &Receiver<Op>, stats: &RecorderStats) {
    let mut current: Option<Current> = None;
    // Ends when every sender (factory and sinks) is gone: the loop has closed the recorder.
    while let Ok(op) = rx.recv() {
        match op {
            Op::Open { path, failed } => {
                if let Some(mut old) = current.take() {
                    if let Some(f) = old.file.as_mut() {
                        if let Err(e) = f.flush() {
                            old.fail(stats, "flush", &e);
                        }
                    }
                }
                let mut next = Current { file: None, failed };
                match open(&path) {
                    Ok(f) => next.file = Some(f),
                    Err(e) => next.fail(stats, "creation", &e),
                }
                current = Some(next);
            }
            Op::Append(bytes) => {
                let Some(cur) = current.as_mut() else {
                    warn!("session log line without an open session dropped");
                    continue;
                };
                if let Some(f) = cur.file.as_mut() {
                    match f.write_all(&bytes) {
                        Ok(()) => {
                            stats
                                .bytes_written
                                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        }
                        Err(e) => cur.fail(stats, "write", &e),
                    }
                }
            }
            Op::Flush => {
                if let Some(cur) = current.as_mut() {
                    if let Some(f) = cur.file.as_mut() {
                        if let Err(e) = f.flush() {
                            cur.fail(stats, "flush", &e);
                        }
                    }
                }
            }
            Op::Sync => {
                if let Some(cur) = current.as_mut() {
                    if let Some(f) = cur.file.as_mut() {
                        if let Err(e) = f.flush().and_then(|()| f.get_ref().sync_data()) {
                            cur.fail(stats, "sync", &e);
                        }
                    }
                }
            }
        }
    }
    if let Some(mut cur) = current {
        if let Some(f) = cur.file.as_mut() {
            if let Err(e) = f.flush().and_then(|()| f.get_ref().sync_data()) {
                cur.fail(stats, "final sync", &e);
            }
        }
    }
}

/// Starts the recorder thread for session files in `dir`. The thread ends once the returned
/// factory and every sink it opened are dropped (the loop closed its recorder), after writing
/// and syncing what was queued.
///
/// # Errors
/// The thread could not be spawned.
pub fn spawn(
    dir: PathBuf,
    stats: Arc<RecorderStats>,
) -> io::Result<(ThreadSinkFactory, JoinHandle<()>)> {
    let (tx, rx) = sync_channel(RECORDER_QUEUE);
    let handle = std::thread::Builder::new()
        .name("recorder".to_owned())
        .spawn(move || run(&rx, &stats))?;
    Ok((ThreadSinkFactory { dir, tx }, handle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use starkpel_core::ids::CanonicalUuid;

    fn session() -> SessionId {
        SessionId::random()
    }

    #[test]
    fn lines_reach_the_file_and_an_existing_file_fails_the_session() {
        let dir = std::env::temp_dir().join(format!("starkpel-rec-{}", CanonicalUuid::random()));
        let stats = Arc::new(RecorderStats::default());
        let (mut factory, handle) = spawn(dir.clone(), Arc::clone(&stats)).unwrap();
        let id = session();
        let mut sink = factory.open(id).unwrap();
        sink.append(b"{\"a\":1}\n").unwrap();
        sink.sync().unwrap();
        // The same session again: the file exists, creation fails on the thread, and the sink
        // reports it on a later call.
        let mut again = factory.open(id).unwrap();
        let mut failed = false;
        for _ in 0..200 {
            if again.append(b"x\n").is_err() {
                failed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(failed, "the failure was never reported");
        drop((sink, again, factory));
        handle.join().unwrap();
        let text = std::fs::read_to_string(dir.join(format!("{id}.jsonl"))).unwrap();
        assert_eq!(text, "{\"a\":1}\n");
        assert_eq!(stats.failed_sessions.load(Ordering::Relaxed), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
