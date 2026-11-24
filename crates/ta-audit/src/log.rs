// log.rs — Append-only JSONL audit log.
//
// The audit log is stored as a JSONL (JSON Lines) file: one JSON object per
// line. This format is simple, append-friendly, and easy to parse with
// standard tools (jq, grep, etc.).
//
// Each event is linked to the previous one via `previous_hash`, forming a
// hash chain. This means any tampering (inserting, deleting, or modifying
// events) can be detected by verifying the chain.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use crate::attestation::AttestationBackend;
use crate::error::AuditError;
use crate::event::AuditEvent;
use crate::fsutil::AppendLock;
use crate::hasher;

/// An append-only audit log backed by a JSONL file.
///
/// Each event is written with a single write to a file opened for appending,
/// under an exclusive lock, so the log is durable as far as the operating
/// system's page cache.
///
/// An optional `AttestationBackend` can be attached via `with_attestation()`.
/// When set, every appended event is cryptographically signed before writing.
pub struct AuditLog {
    /// Opened for reading and appending. The chain head is re-read and the
    /// event appended under an exclusive lock on this file.
    file: File,
    path: PathBuf,
    /// Hash of the last event written — used to set `previous_hash` on the next event.
    last_hash: Option<String>,
    /// Length of the file that `last_hash` describes. A different length means
    /// another writer appended, and `last_hash` is re-read before the next append.
    synced_len: u64,
    /// Optional cryptographic attestation backend.
    attestation: Option<Box<dyn AttestationBackend>>,
}

impl AuditLog {
    /// Open (or create) an audit log at the given path.
    ///
    /// If the file already exists, it reads the last event to recover the
    /// hash chain state so new events link correctly.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AuditError> {
        let path = path.as_ref().to_path_buf();

        // Open in append mode — this ensures we never overwrite existing data.
        // `create(true)` creates the file if it doesn't exist.
        let file = crate::fsutil::open_append(&path).map_err(|source| AuditError::OpenFailed {
            path: path.clone(),
            source,
        })?;

        let mut log = Self {
            file,
            path,
            last_hash: None,
            synced_len: 0,
            attestation: None,
        };

        // Recover the last hash from any existing log content.
        {
            let _lock =
                AppendLock::acquire(&log.file).map_err(|source| AuditError::LockFailed {
                    path: log.path.clone(),
                    source,
                })?;
            log.resync()?;
        }
        Ok(log)
    }

    /// Attach an attestation backend.  When set, every event appended after
    /// this call will be signed before writing.
    pub fn with_attestation(mut self, backend: Box<dyn AttestationBackend>) -> Self {
        self.attestation = Some(backend);
        self
    }

    /// Append an event to the log.
    ///
    /// Automatically sets the `previous_hash` field to chain this event
    /// to the last one.  If an attestation backend is configured, the event
    /// is signed (canonical form → signature) before serialization.
    ///
    /// The chain head is re-read from the file under an exclusive lock when
    /// another handle or process has appended since this one last looked, so
    /// concurrent writers extend one chain instead of forking it. The
    /// in-memory chain head only moves once the event is written.
    pub fn append(&mut self, event: &mut AuditEvent) -> Result<(), AuditError> {
        let _lock = AppendLock::acquire(&self.file).map_err(|source| AuditError::LockFailed {
            path: self.path.clone(),
            source,
        })?;
        if self.file.metadata()?.len() != self.synced_len {
            self.resync()?;
        }

        // Link this event to the previous one.
        event.previous_hash = self.last_hash.clone();

        // If attestation is configured, sign the canonical form of the event
        // (with attestation = None) before writing.
        if let Some(backend) = &self.attestation {
            // Produce canonical bytes: event JSON with attestation = null.
            event.attestation = None;
            let canonical = serde_json::to_string(event)?;
            let record = backend
                .sign(canonical.as_bytes())
                .map_err(|e| AuditError::AttestationFailed(e.to_string()))?;
            event.attestation = Some(record);
        }

        // Serialize to a single JSON line (no pretty-printing).
        let json = serde_json::to_string(event)?;
        let line = format!("{json}\n");

        // One write of the whole line. A partial line is cut back off so it
        // cannot break the chain for the events written after it.
        if let Err(e) = self.file.write_all(line.as_bytes()) {
            let _ = self.file.set_len(self.synced_len);
            return Err(e.into());
        }

        // Only now does the chain head move to this event.
        self.last_hash = Some(hasher::hash_str(&json));
        self.synced_len += line.len() as u64;

        Ok(())
    }

    /// Read all events from a log file.
    ///
    /// Returns them in order (oldest first). Skips blank lines gracefully.
    pub fn read_all(path: impl AsRef<Path>) -> Result<Vec<AuditEvent>, AuditError> {
        let file = File::open(path.as_ref()).map_err(|source| AuditError::OpenFailed {
            path: path.as_ref().to_path_buf(),
            source,
        })?;
        let reader = BufReader::new(file);
        let mut events = Vec::new();

        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let event: AuditEvent = serde_json::from_str(&line)?;
            events.push(event);
        }

        Ok(events)
    }

    /// Verify the integrity of a log file's hash chain.
    ///
    /// Reads all events and checks that each event's `previous_hash` matches
    /// the hash of the preceding event's JSON. Returns `Ok(true)` if valid,
    /// or an `IntegrityViolation` error if tampered.
    pub fn verify_chain(path: impl AsRef<Path>) -> Result<bool, AuditError> {
        let file = File::open(path.as_ref()).map_err(|source| AuditError::OpenFailed {
            path: path.as_ref().to_path_buf(),
            source,
        })?;
        let reader = BufReader::new(file);
        let mut previous_hash: Option<String> = None;

        for (line_num, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }

            // Parse the event to check its previous_hash field.
            let event: AuditEvent = serde_json::from_str(&line)?;

            // Verify the chain link.
            if event.previous_hash != previous_hash {
                return Err(AuditError::IntegrityViolation {
                    line: line_num + 1,
                    expected: previous_hash.unwrap_or_else(|| "None".to_string()),
                    actual: event.previous_hash.unwrap_or_else(|| "None".to_string()),
                });
            }

            // Compute the hash of this line for the next iteration.
            // Important: we hash the raw JSON line, not the re-serialized event,
            // because re-serialization might change field order.
            previous_hash = Some(hasher::hash_str(&line));
        }

        Ok(true)
    }

    /// Return the path to the log file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Re-read the hash of the last event from the file. The caller holds the
    /// append lock, so the file cannot change under it.
    fn resync(&mut self) -> Result<(), AuditError> {
        let len = self.file.metadata()?.len();
        self.last_hash =
            crate::fsutil::last_nonblank_line(&mut self.file)?.map(|line| hasher::hash_str(&line));
        self.synced_len = len;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::AuditAction;
    use tempfile::tempdir;

    #[test]
    fn append_and_read_round_trip() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");

        // Write two events
        {
            let mut log = AuditLog::open(&log_path).unwrap();
            let mut e1 = AuditEvent::new("agent-1", AuditAction::ToolCall)
                .with_target("fs://workspace/file.txt");
            let mut e2 = AuditEvent::new("agent-1", AuditAction::PolicyDecision);
            log.append(&mut e1).unwrap();
            log.append(&mut e2).unwrap();
        }

        // Read them back
        let events = AuditLog::read_all(&log_path).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].action, AuditAction::ToolCall);
        assert_eq!(events[1].action, AuditAction::PolicyDecision);
    }

    #[test]
    fn hash_chain_is_valid() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");

        {
            let mut log = AuditLog::open(&log_path).unwrap();
            for i in 0..5 {
                let mut event = AuditEvent::new(format!("agent-{}", i), AuditAction::ToolCall);
                log.append(&mut event).unwrap();
            }
        }

        // Chain verification should succeed
        assert!(AuditLog::verify_chain(&log_path).unwrap());
    }

    #[test]
    fn first_event_has_no_previous_hash() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");

        {
            let mut log = AuditLog::open(&log_path).unwrap();
            let mut event = AuditEvent::new("agent-1", AuditAction::ToolCall);
            log.append(&mut event).unwrap();
        }

        let events = AuditLog::read_all(&log_path).unwrap();
        assert!(events[0].previous_hash.is_none());
    }

    #[test]
    fn second_event_links_to_first() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");

        {
            let mut log = AuditLog::open(&log_path).unwrap();
            let mut e1 = AuditEvent::new("agent-1", AuditAction::ToolCall);
            let mut e2 = AuditEvent::new("agent-1", AuditAction::Approval);
            log.append(&mut e1).unwrap();
            log.append(&mut e2).unwrap();
        }

        let events = AuditLog::read_all(&log_path).unwrap();
        // Second event should have a previous_hash that is not None.
        assert!(events[1].previous_hash.is_some());
    }

    #[test]
    fn reopen_log_continues_chain() {
        // Verify that closing and reopening the log maintains the hash chain.
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");

        // Write first event
        {
            let mut log = AuditLog::open(&log_path).unwrap();
            let mut event = AuditEvent::new("agent-1", AuditAction::ToolCall);
            log.append(&mut event).unwrap();
        }

        // Reopen and write second event
        {
            let mut log = AuditLog::open(&log_path).unwrap();
            let mut event = AuditEvent::new("agent-1", AuditAction::Approval);
            log.append(&mut event).unwrap();
        }

        // Chain should still be valid
        assert!(AuditLog::verify_chain(&log_path).unwrap());
        assert_eq!(AuditLog::read_all(&log_path).unwrap().len(), 2);
    }

    #[test]
    fn two_open_handles_keep_one_linear_chain() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");
        let mut a = AuditLog::open(&log_path).unwrap();
        let mut b = AuditLog::open(&log_path).unwrap();
        for i in 0..3 {
            let mut e = AuditEvent::new(format!("a{i}"), AuditAction::ToolCall);
            a.append(&mut e).unwrap();
            let mut e = AuditEvent::new(format!("b{i}"), AuditAction::ToolCall);
            b.append(&mut e).unwrap();
        }
        assert!(AuditLog::verify_chain(&log_path).unwrap());
        assert_eq!(AuditLog::read_all(&log_path).unwrap().len(), 6);
    }

    #[test]
    fn concurrent_writers_keep_one_linear_chain() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.jsonl");
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let path = log_path.clone();
                std::thread::spawn(move || {
                    let mut log = AuditLog::open(&path).unwrap();
                    for i in 0..25 {
                        let mut e = AuditEvent::new(format!("t{t}-{i}"), AuditAction::ToolCall);
                        log.append(&mut e).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert!(AuditLog::verify_chain(&log_path).unwrap());
        assert_eq!(AuditLog::read_all(&log_path).unwrap().len(), 100);
    }
}
