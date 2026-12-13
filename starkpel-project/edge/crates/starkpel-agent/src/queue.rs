//! Persistent store-and-forward queue (`specs/mqtt-topics.md`, section 7).
//!
//! Every message the table sends to the cloud through MQTT except `presence` and
//! `state/reported` (telemetry, events and command responses) goes through this queue, also
//! while connected: there is a single send path. A record leaves the queue only when the broker
//! acknowledges it (QoS 1 `PUBACK`), or when the size policy drops it.
//!
//! # Policy
//!
//! | Record kind | Dropped when the queue is full? |
//! |---|---|
//! | [`RecordKind::Telemetry`] | Yes, oldest first; the incoming one if no older telemetry is left |
//! | [`RecordKind::Event`] | Never |
//! | [`RecordKind::CommandResponse`] | Never |
//!
//! `max_bytes` bounds the telemetry. Events and command responses are always accepted, even
//! above the limit (the queue then only holds records that are never dropped); the only thing
//! that stops them is the disk itself, which surfaces as an I/O error to the caller.
//!
//! # On-disk format (internal to this agent)
//!
//! Directory of segment files `<first id, 20 digits>.seg`, append only. Each record:
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 2 | magic `SQ` |
//! | 2 | 1 | format version = 1 |
//! | 3 | 1 | kind (1 telemetry, 2 event, 3 command response) |
//! | 4 | 8 | record id, u64 LE, strictly increasing |
//! | 12 | 4 | topic length, u32 LE |
//! | 16 | 4 | payload length, u32 LE |
//! | 20 | 8 | first 8 bytes of SHA-256 over bytes 0..20, the topic and the payload |
//! | 28 | … | topic (UTF-8), then payload |
//!
//! Removals (acknowledged or dropped records) are appended to `<first id>.ack` next to their
//! segment: 12-byte entries, id u64 LE plus the first 4 bytes of SHA-256(`ACK` ‖ id). A segment
//! whose records are all removed is deleted with its `.ack` file (segment first).
//!
//! # Recovery
//!
//! On open, each segment is read up to its first record that does not decode (short header,
//! bad magic or version, impossible length, checksum mismatch). That record and everything
//! after it in the segment are ignored and the file is truncated there: this is what a power
//! cut in the middle of an append leaves. A torn `.ack` entry is cut off the end of its file
//! (so later entries stay aligned); the record it named is sent again (delivery is at least
//! once anyway). An `.ack` file without its segment (a crash between the two removals) is
//! deleted, so it can never hide records of a later segment that reuses its name.
//!
//! Every append first checks that the file has exactly the length the queue expects and cuts
//! off anything beyond it, and a failed append (a full disk, for example) is cut back at once:
//! a partial record never stays in front of later ones, which the recovery above would
//! otherwise discard with it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::persist::{ensure_dir, sync_dir, PersistError};

const MAGIC: [u8; 2] = *b"SQ";
const FORMAT_VERSION: u8 = 1;
/// Size of the fixed record header.
pub const RECORD_HEADER_BYTES: u64 = 28;
const ACK_ENTRY_BYTES: usize = 12;
/// Largest topic a record may carry (the longest topic of the contract is 194 bytes).
const MAX_TOPIC_BYTES: u32 = 1024;
/// Largest payload a record may carry: the MQTT payload limit of the contract.
const MAX_PAYLOAD_BYTES: u32 = starkpel_core::mqtt::MAX_PAYLOAD_BYTES as u32;

/// What a record carries; decides the drop policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RecordKind {
    /// `telemetry/metrics` or `telemetry/latency`: dropped (oldest first) when the queue is full.
    Telemetry,
    /// `events`: never dropped.
    Event,
    /// `cmd/res/{cmd_id}`: never dropped.
    CommandResponse,
}

impl RecordKind {
    const fn code(self) -> u8 {
        match self {
            RecordKind::Telemetry => 1,
            RecordKind::Event => 2,
            RecordKind::CommandResponse => 3,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(RecordKind::Telemetry),
            2 => Some(RecordKind::Event),
            3 => Some(RecordKind::CommandResponse),
            _ => None,
        }
    }

    /// Whether the size policy may drop a record of this kind.
    #[must_use]
    pub const fn droppable(self) -> bool {
        matches!(self, RecordKind::Telemetry)
    }
}

/// Size and durability parameters. The defaults are **provisional design values**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueConfig {
    /// Size above which telemetry is dropped, counting record headers, topics and payloads.
    pub max_bytes: u64,
    /// A new segment file is started when the current one would exceed this size.
    pub segment_max_bytes: u64,
    /// `fdatasync` after every append and every removal.
    pub fsync: bool,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            segment_max_bytes: 4 * 1024 * 1024,
            fsync: true,
        }
    }
}

/// A record waiting to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedRecord {
    /// Identifier, strictly increasing in creation order.
    pub id: u64,
    /// Kind.
    pub kind: RecordKind,
    /// MQTT topic.
    pub topic: String,
    /// MQTT payload (the complete envelope, as built when the message was created).
    pub payload: Vec<u8>,
}

impl QueuedRecord {
    fn stored_len(&self) -> u64 {
        RECORD_HEADER_BYTES + self.topic.len() as u64 + self.payload.len() as u64
    }
}

/// What [`DiskQueue::push`] did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PushOutcome {
    /// Identifier of the new record, or `None` if the record itself was dropped (telemetry that
    /// does not fit even after dropping all older telemetry).
    pub id: Option<u64>,
    /// Identifiers of older telemetry records dropped to make room.
    pub dropped: Vec<u64>,
}

impl PushOutcome {
    /// Number of telemetry records lost by this push (older ones plus, possibly, the new one).
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.dropped.len() as u64 + u64::from(self.id.is_none())
    }
}

/// What [`DiskQueue::open`] found on disk.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecoveryReport {
    /// Records still waiting.
    pub records: usize,
    /// Segments whose tail did not decode and were truncated.
    pub truncated_segments: usize,
    /// Bytes cut from those tails.
    pub truncated_bytes: u64,
    /// Removal entries that did not decode and were ignored.
    pub ignored_ack_entries: usize,
    /// `.ack` files without their segment, deleted.
    pub orphan_ack_files: usize,
}

/// Errors of the queue.
#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    /// File-system error.
    #[error(transparent)]
    Persist(#[from] PersistError),
    /// The record cannot be stored (topic or payload too long).
    #[error("record too large: {0}")]
    TooLarge(String),
}

#[derive(Debug)]
struct Segment {
    first_id: u64,
    len: u64,
    live: usize,
}

/// The persistent queue. One writer (the agent task).
#[derive(Debug)]
pub struct DiskQueue {
    dir: PathBuf,
    config: QueueConfig,
    /// Live records in id order.
    records: VecDeque<QueuedRecord>,
    /// Segment of each live record.
    segment_of: BTreeMap<u64, u64>,
    segments: BTreeMap<u64, Segment>,
    active: Option<u64>,
    next_id: u64,
    live_bytes: u64,
    dropped_total: u64,
}

fn checksum8(header20: &[u8], topic: &[u8], payload: &[u8]) -> [u8; 8] {
    let mut h = Sha256::new();
    h.update(header20);
    h.update(topic);
    h.update(payload);
    let digest = h.finalize();
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}

fn ack_check(id: u64) -> [u8; 4] {
    let mut h = Sha256::new();
    h.update(b"ACK");
    h.update(id.to_le_bytes());
    let digest = h.finalize();
    let mut out = [0u8; 4];
    out.copy_from_slice(&digest[..4]);
    out
}

fn encode_record(record: &QueuedRecord) -> Vec<u8> {
    let mut out = Vec::with_capacity(usize::try_from(record.stored_len()).unwrap_or(0));
    out.extend_from_slice(&MAGIC);
    out.push(FORMAT_VERSION);
    out.push(record.kind.code());
    out.extend_from_slice(&record.id.to_le_bytes());
    // Lengths were checked by `push` against limits far below u32::MAX.
    out.extend_from_slice(&(record.topic.len() as u32).to_le_bytes());
    out.extend_from_slice(&(record.payload.len() as u32).to_le_bytes());
    let check = checksum8(&out[..20], record.topic.as_bytes(), &record.payload);
    out.extend_from_slice(&check);
    out.extend_from_slice(record.topic.as_bytes());
    out.extend_from_slice(&record.payload);
    out
}

/// Decodes the record at the start of `bytes`; `None` if it is not a complete valid record.
fn decode_record(bytes: &[u8]) -> Option<(QueuedRecord, usize)> {
    let header = bytes.get(..RECORD_HEADER_BYTES as usize)?;
    if header[..2] != MAGIC || header[2] != FORMAT_VERSION {
        return None;
    }
    let kind = RecordKind::from_code(header[3])?;
    let id = u64::from_le_bytes(header[4..12].try_into().ok()?);
    let topic_len = u32::from_le_bytes(header[12..16].try_into().ok()?);
    let payload_len = u32::from_le_bytes(header[16..20].try_into().ok()?);
    if topic_len > MAX_TOPIC_BYTES || payload_len > MAX_PAYLOAD_BYTES {
        return None;
    }
    let start = RECORD_HEADER_BYTES as usize;
    let topic_end = start + topic_len as usize;
    let end = topic_end + payload_len as usize;
    let topic = bytes.get(start..topic_end)?;
    let payload = bytes.get(topic_end..end)?;
    if checksum8(&header[..20], topic, payload) != header[20..28] {
        return None;
    }
    let topic = String::from_utf8(topic.to_vec()).ok()?;
    Some((
        QueuedRecord {
            id,
            kind,
            topic,
            payload: payload.to_vec(),
        },
        end,
    ))
}

impl DiskQueue {
    fn segment_path(&self, first_id: u64) -> PathBuf {
        self.dir.join(format!("{first_id:020}.seg"))
    }

    fn ack_path(&self, first_id: u64) -> PathBuf {
        self.dir.join(format!("{first_id:020}.ack"))
    }

    /// Opens (creating if needed) the queue in `dir` and recovers its content.
    pub fn open(dir: &Path, config: QueueConfig) -> Result<(Self, RecoveryReport), QueueError> {
        ensure_dir(dir)?;
        let mut queue = Self {
            dir: dir.to_path_buf(),
            config,
            records: VecDeque::new(),
            segment_of: BTreeMap::new(),
            segments: BTreeMap::new(),
            active: None,
            next_id: 1,
            live_bytes: 0,
            dropped_total: 0,
        };
        let mut report = RecoveryReport::default();
        let mut firsts = Vec::new();
        let mut ack_files = Vec::new();
        for entry in fs::read_dir(dir).map_err(PersistError::io("list queue", dir))? {
            let entry = entry.map_err(PersistError::io("list queue", dir))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(stem) = name.strip_suffix(".seg") {
                if let Ok(first) = stem.parse::<u64>() {
                    firsts.push(first);
                }
            } else if let Some(stem) = name.strip_suffix(".ack") {
                if let Ok(first) = stem.parse::<u64>() {
                    ack_files.push((first, entry.path()));
                }
            }
        }
        firsts.sort_unstable();
        // An acknowledgement file whose segment is gone (crash between the two removals of
        // `delete_segment`) would apply to a later segment with the same name: delete it.
        let mut orphans = false;
        for (first, path) in ack_files {
            if firsts.binary_search(&first).is_err() {
                fs::remove_file(&path).map_err(PersistError::io("remove orphan ack", &path))?;
                report.orphan_ack_files += 1;
                orphans = true;
            }
        }
        if orphans && config.fsync {
            sync_dir(dir)?;
        }
        let mut max_id = 0u64;
        for first in firsts {
            let path = queue.segment_path(first);
            let mut bytes = Vec::new();
            File::open(&path)
                .and_then(|mut f| f.read_to_end(&mut bytes))
                .map_err(PersistError::io("read segment", &path))?;
            let mut offset = 0usize;
            let mut found = Vec::new();
            while offset < bytes.len() {
                match decode_record(&bytes[offset..]) {
                    Some((record, used)) => {
                        offset += used;
                        found.push(record);
                    }
                    None => break,
                }
            }
            if offset < bytes.len() {
                report.truncated_segments += 1;
                report.truncated_bytes += (bytes.len() - offset) as u64;
                let file = OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .map_err(PersistError::io("open segment", &path))?;
                file.set_len(offset as u64)
                    .and_then(|()| file.sync_all())
                    .map_err(PersistError::io("truncate segment", &path))?;
            }
            let removed = queue.read_acks(first, &mut report)?;
            let mut live = 0usize;
            for record in found {
                max_id = max_id.max(record.id);
                if removed.contains(&record.id) {
                    continue;
                }
                live += 1;
                queue.live_bytes += record.stored_len();
                queue.segment_of.insert(record.id, first);
                queue.records.push_back(record);
            }
            queue.segments.insert(
                first,
                Segment {
                    first_id: first,
                    len: offset as u64,
                    live,
                },
            );
        }
        // Ids must keep increasing; records are appended in id order, so sorting is only a
        // guard against hand-edited directories.
        queue.records.make_contiguous().sort_by_key(|r| r.id);
        queue.next_id = max_id.saturating_add(1).max(1);
        queue.active = queue.segments.keys().next_back().copied();
        // Segments without live records are garbage, except the active one when it still has
        // content (new records are appended after it). An empty file is always removed, so a
        // segment file is always named after the first record it holds.
        let empty: Vec<u64> = queue
            .segments
            .values()
            .filter(|s| s.live == 0 && (Some(s.first_id) != queue.active || s.len == 0))
            .map(|s| s.first_id)
            .collect();
        for first in empty {
            queue.delete_segment(first)?;
        }
        queue.active = queue.segments.keys().next_back().copied();
        report.records = queue.records.len();
        Ok((queue, report))
    }

    fn read_acks(
        &self,
        first: u64,
        report: &mut RecoveryReport,
    ) -> Result<BTreeSet<u64>, QueueError> {
        let path = self.ack_path(first);
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
            Err(e) => {
                return Err(PersistError::Io {
                    op: "read acknowledgements",
                    path,
                    source: e,
                }
                .into())
            }
        };
        let whole = bytes.len() - bytes.len() % ACK_ENTRY_BYTES;
        if whole < bytes.len() {
            // A torn last entry: cut it off so that the next entries stay aligned.
            report.ignored_ack_entries += 1;
            let file = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(PersistError::io("open acknowledgements", &path))?;
            file.set_len(whole as u64)
                .and_then(|()| file.sync_all())
                .map_err(PersistError::io("truncate acknowledgements", &path))?;
        }
        let mut removed = BTreeSet::new();
        for chunk in bytes[..whole].chunks(ACK_ENTRY_BYTES) {
            let id = u64::from_le_bytes(chunk[..8].try_into().unwrap_or([0; 8]));
            if chunk[8..12] == ack_check(id) {
                removed.insert(id);
            } else {
                report.ignored_ack_entries += 1;
            }
        }
        Ok(removed)
    }

    fn delete_segment(&mut self, first: u64) -> Result<(), QueueError> {
        let seg = self.segment_path(first);
        let ack = self.ack_path(first);
        for path in [&seg, &ack] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(PersistError::Io {
                        op: "remove segment",
                        path: path.clone(),
                        source: e,
                    }
                    .into())
                }
            }
        }
        self.segments.remove(&first);
        if self.active == Some(first) {
            self.active = None;
        }
        if self.config.fsync {
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// Appends `bytes` to `path`. `expected_len` is the length the queue knows the file has
    /// (segments); without it (acknowledgement files) the file must hold whole entries. Bytes
    /// beyond that length are the remains of an earlier failed append and are cut off first;
    /// a failed append is cut back before returning the error.
    fn append_bytes(
        &self,
        path: &Path,
        bytes: &[u8],
        expected_len: Option<u64>,
    ) -> Result<(), QueueError> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(PersistError::io("open for append", path))?;
        let actual = file
            .metadata()
            .map_err(PersistError::io("stat for append", path))?
            .len();
        let keep = expected_len.unwrap_or(actual - actual % ACK_ENTRY_BYTES as u64);
        if actual < keep {
            return Err(PersistError::Corrupt {
                path: path.to_path_buf(),
                message: format!("file has {actual} bytes, the queue wrote {keep}"),
            }
            .into());
        }
        if actual > keep {
            file.set_len(keep)
                .map_err(PersistError::io("cut partial append", path))?;
        }
        if let Err(e) = file.write_all(bytes) {
            // Never leave part of a record behind: the next appends would follow it, and the
            // recovery discards everything after a record that does not decode.
            let _ = file.set_len(keep);
            return Err(PersistError::Io {
                op: "append",
                path: path.to_path_buf(),
                source: e,
            }
            .into());
        }
        if self.config.fsync {
            file.sync_data().map_err(PersistError::io("sync", path))?;
        }
        Ok(())
    }

    /// Appends a message. Applies the drop policy first: while the queue would exceed
    /// `max_bytes`, the oldest telemetry record is dropped; a telemetry record that still does
    /// not fit is itself dropped. Events and command responses are always stored.
    pub fn push(
        &mut self,
        kind: RecordKind,
        topic: &str,
        payload: &[u8],
    ) -> Result<PushOutcome, QueueError> {
        if topic.len() > MAX_TOPIC_BYTES as usize {
            return Err(QueueError::TooLarge(format!(
                "topic of {} bytes",
                topic.len()
            )));
        }
        if payload.len() > MAX_PAYLOAD_BYTES as usize {
            return Err(QueueError::TooLarge(format!(
                "payload of {} bytes",
                payload.len()
            )));
        }
        let record = QueuedRecord {
            id: self.next_id,
            kind,
            topic: topic.to_owned(),
            payload: payload.to_vec(),
        };
        let size = record.stored_len();
        let mut outcome = PushOutcome::default();
        while self.live_bytes + size > self.config.max_bytes {
            let Some(oldest) = self
                .records
                .iter()
                .find(|r| r.kind.droppable())
                .map(|r| r.id)
            else {
                break;
            };
            self.remove(oldest)?;
            self.dropped_total += 1;
            outcome.dropped.push(oldest);
        }
        if kind.droppable() && self.live_bytes + size > self.config.max_bytes {
            self.dropped_total += 1;
            return Ok(outcome);
        }

        // Segment rotation.
        let rotate = match self.active.and_then(|a| self.segments.get(&a)) {
            Some(seg) => seg.len > 0 && seg.len + size > self.config.segment_max_bytes,
            None => true,
        };
        if rotate {
            self.segments.insert(
                record.id,
                Segment {
                    first_id: record.id,
                    len: 0,
                    live: 0,
                },
            );
            self.active = Some(record.id);
        }
        let active = self.active.unwrap_or(record.id);
        let path = self.segment_path(active);
        let known_len = self.segments.get(&active).map_or(0, |s| s.len);
        let new_file = known_len == 0;
        self.append_bytes(&path, &encode_record(&record), Some(known_len))?;
        if new_file && self.config.fsync {
            sync_dir(&self.dir)?;
        }
        if let Some(seg) = self.segments.get_mut(&active) {
            seg.len += size;
            seg.live += 1;
        }
        self.next_id += 1;
        self.live_bytes += size;
        self.segment_of.insert(record.id, active);
        outcome.id = Some(record.id);
        self.records.push_back(record);
        Ok(outcome)
    }

    fn remove(&mut self, id: u64) -> Result<bool, QueueError> {
        let Some(position) = self.records.iter().position(|r| r.id == id) else {
            return Ok(false);
        };
        let Some(first) = self.segment_of.get(&id).copied() else {
            return Ok(false);
        };
        let mut entry = [0u8; ACK_ENTRY_BYTES];
        entry[..8].copy_from_slice(&id.to_le_bytes());
        entry[8..].copy_from_slice(&ack_check(id));
        self.append_bytes(&self.ack_path(first), &entry, None)?;
        if let Some(record) = self.records.remove(position) {
            self.live_bytes -= record.stored_len();
        }
        self.segment_of.remove(&id);
        let now_empty = match self.segments.get_mut(&first) {
            Some(seg) => {
                seg.live = seg.live.saturating_sub(1);
                seg.live == 0
            }
            None => false,
        };
        if now_empty {
            self.delete_segment(first)?;
        }
        Ok(true)
    }

    /// Removes an acknowledged record. Returns `false` if it was not in the queue (already
    /// acknowledged or dropped).
    pub fn ack(&mut self, id: u64) -> Result<bool, QueueError> {
        self.remove(id)
    }

    /// The waiting records, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &QueuedRecord> {
        self.records.iter()
    }

    /// The first `n` waiting records whose id is greater than `after` (or from the head when
    /// `after` is `None`), oldest first.
    pub fn next_after(&self, after: Option<u64>, n: usize) -> Vec<QueuedRecord> {
        self.records
            .iter()
            .filter(|r| after.is_none_or(|a| r.id > a))
            .take(n)
            .cloned()
            .collect()
    }

    /// Records waiting.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// True when nothing waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Bytes of the waiting records (headers, topics and payloads).
    #[must_use]
    pub fn live_bytes(&self) -> u64 {
        self.live_bytes
    }

    /// Telemetry records dropped by the size policy since this queue was opened.
    #[must_use]
    pub fn dropped_total(&self) -> u64 {
        self.dropped_total
    }

    /// Segment files present (for tests and diagnostics).
    #[must_use]
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// Bytes on disk (segment files only).
    #[must_use]
    pub fn disk_bytes(&self) -> u64 {
        self.segments.values().map(|s| s.len).sum()
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &QueueConfig {
        &self.config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::test_dir::TestDir;

    fn config(max_bytes: u64) -> QueueConfig {
        QueueConfig {
            max_bytes,
            segment_max_bytes: 256,
            fsync: false,
        }
    }

    fn rec_size(topic: &str, payload: &[u8]) -> u64 {
        RECORD_HEADER_BYTES + topic.len() as u64 + payload.len() as u64
    }

    fn ids(q: &DiskQueue) -> Vec<u64> {
        q.iter().map(|r| r.id).collect()
    }

    fn kinds(q: &DiskQueue) -> Vec<RecordKind> {
        q.iter().map(|r| r.kind).collect()
    }

    #[test]
    fn records_come_back_in_order_after_reopen() {
        let dir = TestDir::new("queue-order");
        {
            let (mut q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
            assert_eq!(report, RecoveryReport::default());
            for i in 0..50u32 {
                let kind = if i % 3 == 0 {
                    RecordKind::Event
                } else {
                    RecordKind::Telemetry
                };
                q.push(kind, "t/x", format!("payload-{i}").as_bytes())
                    .unwrap();
            }
            assert!(q.segment_count() > 1, "segments rotate");
        }
        let (q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(report.records, 50);
        assert_eq!(report.truncated_segments, 0);
        let payloads: Vec<String> = q
            .iter()
            .map(|r| String::from_utf8(r.payload.clone()).unwrap())
            .collect();
        let expected: Vec<String> = (0..50).map(|i| format!("payload-{i}")).collect();
        assert_eq!(payloads, expected);
        assert_eq!(ids(&q), (1..=50).collect::<Vec<_>>());
    }

    #[test]
    fn acknowledged_records_do_not_come_back_and_segments_are_deleted() {
        let dir = TestDir::new("queue-ack");
        {
            let (mut q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
            for i in 0..20u32 {
                q.push(RecordKind::Event, "e", &i.to_le_bytes()).unwrap();
            }
            // Out-of-order acknowledgement is allowed.
            for id in [3, 1, 2, 10, 20] {
                assert!(q.ack(id).unwrap());
            }
            assert!(!q.ack(3).unwrap(), "second ack of the same record");
            assert!(!q.ack(999).unwrap(), "unknown id");
        }
        let (mut q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        let expected: Vec<u64> = (1..=20)
            .filter(|i| ![1, 2, 3, 10, 20].contains(i))
            .collect();
        assert_eq!(ids(&q), expected);
        for id in expected {
            q.ack(id).unwrap();
        }
        assert!(q.is_empty());
        assert_eq!(q.live_bytes(), 0);
        let files = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(
            files, 0,
            "no segment survives when everything is acknowledged"
        );
        // Ids keep increasing within the process.
        let out = q.push(RecordKind::Event, "e", b"x").unwrap();
        assert_eq!(out.id, Some(21));
    }

    #[test]
    fn full_queue_drops_oldest_telemetry_and_never_events() {
        let dir = TestDir::new("queue-drop");
        let size = rec_size("t", b"0123456789");
        // Room for exactly four records.
        let (mut q, _) = DiskQueue::open(dir.path(), config(4 * size)).unwrap();
        q.push(RecordKind::Telemetry, "t", b"0123456789").unwrap(); // 1
        q.push(RecordKind::Event, "t", b"0123456789").unwrap(); // 2
        q.push(RecordKind::Telemetry, "t", b"0123456789").unwrap(); // 3
        q.push(RecordKind::CommandResponse, "t", b"0123456789")
            .unwrap(); // 4
        assert_eq!(q.live_bytes(), 4 * size);

        // A new telemetry record evicts the oldest telemetry (1).
        let out = q.push(RecordKind::Telemetry, "t", b"0123456789").unwrap();
        assert_eq!(out.id, Some(5));
        assert_eq!(out.dropped, vec![1]);
        assert_eq!(ids(&q), vec![2, 3, 4, 5]);

        // A new event evicts telemetry too (3, the oldest telemetry left).
        let out = q.push(RecordKind::Event, "t", b"0123456789").unwrap();
        assert_eq!(out.dropped, vec![3]);
        assert_eq!(ids(&q), vec![2, 4, 5, 6]);

        // Two more events: 5 is dropped, then no telemetry is left and the event is stored
        // above the limit.
        q.push(RecordKind::Event, "t", b"0123456789").unwrap();
        let out = q.push(RecordKind::Event, "t", b"0123456789").unwrap();
        assert_eq!(out.dropped, Vec::<u64>::new());
        assert_eq!(out.id, Some(8));
        assert_eq!(
            kinds(&q),
            vec![
                RecordKind::Event,
                RecordKind::CommandResponse,
                RecordKind::Event,
                RecordKind::Event,
                RecordKind::Event
            ]
        );
        assert!(q.live_bytes() > 4 * size, "events are kept above the limit");

        // Telemetry that cannot fit is itself dropped.
        let out = q.push(RecordKind::Telemetry, "t", b"0123456789").unwrap();
        assert_eq!(out.id, None);
        assert_eq!(out.lost(), 1);
        assert_eq!(q.dropped_total(), 4);
        assert!(q.iter().all(|r| !r.kind.droppable()));
    }

    #[test]
    fn size_limit_is_respected_by_telemetry_alone() {
        let dir = TestDir::new("queue-limit");
        let max = 1000;
        let (mut q, _) = DiskQueue::open(dir.path(), config(max)).unwrap();
        for i in 0..500u32 {
            q.push(
                RecordKind::Telemetry,
                "telemetry",
                format!("m{i}").as_bytes(),
            )
            .unwrap();
            assert!(q.live_bytes() <= max);
        }
        // The newest records survive, in order.
        let payloads: Vec<String> = q
            .iter()
            .map(|r| String::from_utf8(r.payload.clone()).unwrap())
            .collect();
        assert_eq!(payloads.last().unwrap(), "m499");
        let n = payloads.len();
        assert!(n > 1);
        for (k, p) in payloads.iter().enumerate() {
            assert_eq!(p, &format!("m{}", 500 - n + k));
        }
        assert_eq!(q.dropped_total(), 500 - n as u64);
    }

    #[test]
    fn torn_tail_is_ignored_and_truncated() {
        let dir = TestDir::new("queue-torn");
        {
            let (mut q, _) = DiskQueue::open(
                dir.path(),
                QueueConfig {
                    segment_max_bytes: 1 << 20,
                    ..config(1 << 20)
                },
            )
            .unwrap();
            for i in 0..5u32 {
                q.push(
                    RecordKind::Event,
                    "e/topic",
                    format!("event-{i}").as_bytes(),
                )
                .unwrap();
            }
        }
        let seg = dir.path().join(format!("{:020}.seg", 1));
        let full = fs::read(&seg).unwrap();
        // Simulate a power cut in the middle of appending a sixth record: half a record.
        let sixth = encode_record(&QueuedRecord {
            id: 6,
            kind: RecordKind::Event,
            topic: "e/topic".into(),
            payload: b"event-5".to_vec(),
        });
        let mut torn = full.clone();
        torn.extend_from_slice(&sixth[..sixth.len() / 2]);
        fs::write(&seg, &torn).unwrap();

        let (mut q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(report.records, 5);
        assert_eq!(report.truncated_segments, 1);
        assert_eq!(report.truncated_bytes, (sixth.len() / 2) as u64);
        assert_eq!(fs::read(&seg).unwrap(), full, "the file is cut back");
        // New appends continue cleanly after the cut.
        q.push(RecordKind::Event, "e/topic", b"event-new").unwrap();
        drop(q);
        let (q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(report.truncated_segments, 0);
        assert_eq!(q.len(), 6);
        assert_eq!(q.iter().last().unwrap().payload, b"event-new");
    }

    #[test]
    fn corrupt_last_record_is_ignored() {
        let dir = TestDir::new("queue-corrupt");
        {
            let (mut q, _) = DiskQueue::open(
                dir.path(),
                QueueConfig {
                    segment_max_bytes: 1 << 20,
                    ..config(1 << 20)
                },
            )
            .unwrap();
            for i in 0..3u32 {
                q.push(RecordKind::Telemetry, "t", format!("rec-{i}").as_bytes())
                    .unwrap();
            }
        }
        let seg = dir.path().join(format!("{:020}.seg", 1));
        let mut bytes = fs::read(&seg).unwrap();
        // Flip one bit in the payload of the last record: its checksum no longer matches.
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        fs::write(&seg, &bytes).unwrap();
        let (q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(report.records, 2);
        assert_eq!(report.truncated_segments, 1);
        let payloads: Vec<&[u8]> = q.iter().map(|r| r.payload.as_slice()).collect();
        assert_eq!(payloads, vec![&b"rec-0"[..], &b"rec-1"[..]]);
    }

    #[test]
    fn torn_acknowledgement_resends_the_record() {
        let dir = TestDir::new("queue-torn-ack");
        {
            let (mut q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
            q.push(RecordKind::Event, "e", b"a").unwrap();
            q.push(RecordKind::Event, "e", b"b").unwrap();
            q.ack(1).unwrap();
        }
        let ack = dir.path().join(format!("{:020}.ack", 1));
        let mut bytes = fs::read(&ack).unwrap();
        bytes.truncate(7);
        fs::write(&ack, &bytes).unwrap();
        let (q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(report.ignored_ack_entries, 1);
        assert_eq!(ids(&q), vec![1, 2], "at least once: record 1 is sent again");
    }

    #[test]
    fn garbage_files_and_bad_records_are_tolerated() {
        let dir = TestDir::new("queue-garbage");
        fs::write(dir.path().join("README"), b"not a segment").unwrap();
        fs::write(
            dir.path().join(format!("{:020}.seg", 5)),
            b"\x00\x01garbage",
        )
        .unwrap();
        let (mut q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(report.records, 0);
        assert_eq!(report.truncated_segments, 1);
        assert_eq!(q.segment_count(), 0, "the emptied segment is removed");
        let out = q.push(RecordKind::Event, "e", b"x").unwrap();
        assert_eq!(out.id, Some(1));
        assert!(dir.path().join(format!("{:020}.seg", 1)).exists());
        assert!(matches!(
            q.push(RecordKind::Event, &"x".repeat(2000), b"x"),
            Err(QueueError::TooLarge(_))
        ));
        assert!(matches!(
            q.push(RecordKind::Event, "e", &vec![0u8; 70_000]),
            Err(QueueError::TooLarge(_))
        ));
    }

    #[test]
    fn orphan_ack_file_does_not_hide_new_records() {
        let dir = TestDir::new("queue-orphan-ack");
        {
            let (mut q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
            for i in 0..3u32 {
                q.push(RecordKind::Event, "e", &i.to_le_bytes()).unwrap();
            }
        }
        // Simulate a crash between removing 1.seg and 1.ack: the .ack survives alone.
        let ack = dir.path().join(format!("{:020}.ack", 1));
        let mut bytes = Vec::new();
        for id in 1..=3u64 {
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.extend_from_slice(&ack_check(id));
        }
        fs::remove_file(dir.path().join(format!("{:020}.seg", 1))).unwrap();
        fs::write(&ack, &bytes).unwrap();
        {
            let (mut q, report) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
            assert_eq!(report.orphan_ack_files, 1);
            assert!(!ack.exists(), "the orphan acknowledgement file is deleted");
            assert!(q.is_empty());
            for i in 0..3u32 {
                q.push(RecordKind::Event, "e", &(100 + i).to_le_bytes())
                    .unwrap();
            }
            assert_eq!(q.len(), 3);
        }
        let (q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(
            q.len(),
            3,
            "events lost behind a stale acknowledgement file"
        );
    }

    #[test]
    fn acks_after_a_torn_entry_still_count() {
        let dir = TestDir::new("queue-torn-ack2");
        {
            let (mut q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
            for b in [b"a", b"b", b"c"] {
                q.push(RecordKind::Event, "e", b).unwrap();
            }
            q.ack(1).unwrap();
        }
        let ack = dir.path().join(format!("{:020}.ack", 1));
        let mut bytes = fs::read(&ack).unwrap();
        bytes.truncate(7);
        fs::write(&ack, &bytes).unwrap();
        {
            let (mut q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
            assert_eq!(ids(&q), vec![1, 2, 3]);
            q.ack(2).unwrap();
            q.ack(3).unwrap();
        }
        let (q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        assert_eq!(
            ids(&q),
            vec![1],
            "acks written after a torn entry must still count"
        );
    }

    #[test]
    fn partial_append_does_not_swallow_later_records() {
        let dir = TestDir::new("queue-partial");
        {
            let (mut q, _) = DiskQueue::open(
                dir.path(),
                QueueConfig {
                    segment_max_bytes: 1 << 20,
                    ..config(1 << 20)
                },
            )
            .unwrap();
            q.push(RecordKind::Event, "e", b"one").unwrap();
            // A failed append (e.g. ENOSPC) leaves part of a record behind.
            let seg = dir.path().join(format!("{:020}.seg", 1));
            let mut f = OpenOptions::new().append(true).open(&seg).unwrap();
            f.write_all(b"SQ\x01\x02partial").unwrap();
            drop(f);
            q.push(RecordKind::Event, "e", b"two").unwrap();
            q.push(RecordKind::Event, "e", b"three").unwrap();
        }
        let (q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        let payloads: Vec<&[u8]> = q.iter().map(|r| r.payload.as_slice()).collect();
        assert_eq!(payloads, vec![&b"one"[..], &b"two"[..], &b"three"[..]]);
    }

    #[test]
    fn next_after_pages_through_the_queue() {
        let dir = TestDir::new("queue-page");
        let (mut q, _) = DiskQueue::open(dir.path(), config(1 << 20)).unwrap();
        for i in 0..10u32 {
            q.push(RecordKind::Event, "e", &i.to_le_bytes()).unwrap();
        }
        let first: Vec<u64> = q.next_after(None, 3).iter().map(|r| r.id).collect();
        assert_eq!(first, vec![1, 2, 3]);
        let next: Vec<u64> = q.next_after(Some(3), 3).iter().map(|r| r.id).collect();
        assert_eq!(next, vec![4, 5, 6]);
        assert!(q.next_after(Some(10), 3).is_empty());
    }
}
