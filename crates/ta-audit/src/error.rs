// error.rs — Error types for the audit subsystem.
//
// Uses `thiserror` to derive the standard Rust `Error` trait automatically.
// Each variant maps to a specific failure mode in the audit pipeline.

use std::path::PathBuf;
use thiserror::Error;

/// Errors that can occur during audit operations.
#[derive(Debug, Error)]
pub enum AuditError {
    /// Failed to open or create the audit log file.
    #[error("failed to open audit log at {path}: {source}")]
    OpenFailed {
        path: PathBuf,
        source: std::io::Error,
    },

    /// Failed to write an event to the log.
    #[error("failed to append event: {0}")]
    WriteFailed(#[from] std::io::Error),

    /// Failed to serialize or deserialize an event (malformed JSON).
    #[error("serialization error: {0}")]
    SerializationError(#[from] serde_json::Error),

    /// The audit log has been tampered with — hash chain is broken.
    #[error("integrity check failed at line {line}: expected hash {expected}, got {actual}")]
    IntegrityViolation {
        line: usize,
        expected: String,
        actual: String,
    },

    /// Failed to read a file for hashing.
    #[error("failed to hash file at {path}: {source}")]
    HashFileFailed {
        path: PathBuf,
        source: std::io::Error,
    },

    /// An agent id cannot be used as a single file name.
    #[error(
        "agent id {agent_id:?} cannot be used as a baseline file name: it must be a single \
         file name with no path separators or drive prefix. Use a plain identifier such as \
         'claude-code'"
    )]
    InvalidAgentId { agent_id: String },

    /// Attestation signing or verification failed.
    #[error("attestation failed: {0}")]
    AttestationFailed(String),

    /// Audit ledger has out-of-order timestamps — integrity violation.
    #[error(
        "audit ledger ordering violation at entry {index}: \
         recorded_at {entry_ts} < previous {prev_ts} — \
         ledger may have been tampered with or written out of order"
    )]
    OutOfOrderTimestamp {
        index: usize,
        prev_ts: String,
        entry_ts: String,
    },

    /// The audit file could not be locked for appending.
    #[error(
        "failed to lock {path} for appending: {source}. Appends are serialised with a file lock \
         so concurrent writers keep one hash chain; retry, and check that no other process is \
         holding the file"
    )]
    LockFailed {
        path: PathBuf,
        source: std::io::Error,
    },
}
