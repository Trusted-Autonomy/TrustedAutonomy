//! Workflow-defined business-metric budget guardrails (v0.17.5.2).
//!
//! A second, distinct budget concept alongside [`crate::document::BudgetConfig`]
//! (the existing LLM-token budget, unchanged by this module). Where
//! `BudgetConfig` tracks resource consumption (tokens spent), this module
//! tracks an arbitrary-unit business metric a workflow declares — dollars,
//! trade count, anything domain-specific — against a stated objective.
//!
//! Hard limits ([`BudgetCheckResult::HardLimitExceeded`]) are deterministic
//! pre-gate checks: no confidence score ever overrides one, and a violation
//! must reject the action before any probabilistic verify/approve pass runs.
//! Soft limits ([`BudgetCheckResult::SoftLimitCrossed`]) feed the Decision
//! gate as an escalation signal — the same "confidence/proximity-to-limit
//! downgrades autonomy" pattern already proven by
//! `ta-brain::route()`'s `AUTO_SECURITY_CONFIDENCE_THRESHOLD` downgrade.
//!
//! The running ledger is an append-only JSONL log, the same pattern used by
//! `.ta/human-verify-audit.jsonl` (`ta-mcp-gateway::tools::human_verify`): a
//! public owned reader record type, append-only writes, and a
//! missing-file-tolerant reader.
//!
//! # Enforcing the budget: reserve, then commit or release
//!
//! Checking the budget and recording the spend are one critical section, not
//! two steps. [`reserve`] takes an exclusive file lock on the ledger, re-reads
//! it, runs [`check_budget`] against the running total it just read and appends
//! a `reserve` entry before it lets go of the lock, so concurrent callers
//! (threads or processes) cannot each pass the check against the same
//! remaining budget. The caller then runs the action and settles the
//! reservation:
//!
//! * [`BudgetReservation::commit`] records the amount actually spent;
//! * [`BudgetReservation::release`] hands the amount back when the action did
//!   not run or failed.
//!
//! The running total counts every reservation that is not settled yet. A
//! process that stops between [`reserve`] and settling therefore leaves its
//! reservation counting against the budget: the budget errs towards refusing
//! spend, never towards allowing it twice. Such a reservation is a `reserve`
//! line with no matching `commit` or `release` line. [`outstanding_reservations`]
//! lists them, and once the operator has confirmed the action did not run,
//! [`BudgetReservation::release`] on a listed handle returns its budget.
//! [`reserve`] logs a warning while a reservation has been unsettled for over an
//! hour.
//!
//! Entries written before reservations existed have no `kind` and are read as
//! plain spends, so an existing ledger keeps counting and can be appended to.
//! The locks are advisory `flock`/`LockFileEx` locks, which only coordinate
//! writers that use this module.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A workflow's business-metric budget guardrail, resolved from
/// `ta-workflow::WorkflowBudget` (or hand-constructed by callers that don't
/// depend on `ta-workflow`, e.g. `ta-daemon`'s team-session runtime).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetGuardrails {
    /// Arbitrary label for the unit being budgeted (e.g. "usd", "trade_count").
    pub metric: String,
    /// Total budget available for the session's lifetime, in `metric` units.
    pub total: f64,
    /// Hard limit: no single action may exceed this percentage of `total`.
    #[serde(default)]
    pub per_action_max_pct: Option<f64>,
    /// Soft limit: cumulative spend crossing this percentage of `total`
    /// forces every subsequent action to `Escalate`.
    #[serde(default)]
    pub soft_threshold_pct: Option<f64>,
    /// Human-readable objective this budget serves.
    #[serde(default)]
    pub objective: Option<String>,
    /// JSON pointer (RFC 6901, e.g. `/amount`) into an action's payload that
    /// names the number the action spends, in `metric` units. When set, the
    /// gateway reads the amount from the payload of a `ta_external_action`
    /// call instead of trusting the amount the agent declares, and refuses
    /// the call when the two differ. Leave it unset for an action type whose
    /// payload does not carry its cost; the amount is then the agent's own
    /// declaration.
    #[serde(default)]
    pub amount_field: Option<String>,
}

/// Where a team session's budget ledger lives, relative to the real project
/// root: `.ta/team-sessions/<session_id>/budget-ledger.jsonl`. The gateway
/// computes this itself from the session that owns the calling goal and never
/// takes a path from an agent; the daemon uses the same function to render the
/// running total into a role's context.
pub fn team_session_ledger_path(project_root: &Path, session_id: &str) -> PathBuf {
    project_root
        .join(".ta")
        .join("team-sessions")
        .join(session_id)
        .join("budget-ledger.jsonl")
}

/// What a ledger entry records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerEntryKind {
    /// A spend recorded after the fact. Entries written before reservations
    /// existed carry no kind and are read as this.
    #[default]
    Spend,
    /// Budget set aside for an action that is about to run.
    Reserve,
    /// A reservation settled with the amount actually spent.
    Commit,
    /// A reservation handed back because the action did not run or failed.
    Release,
}

impl LedgerEntryKind {
    fn is_spend(&self) -> bool {
        *self == LedgerEntryKind::Spend
    }
}

/// One append-only entry in a session's business-budget ledger.
///
/// `running_total` of the last entry is the amount the ledger counts as used:
/// spends, commits and every reservation that has not been settled yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetLedgerEntry {
    /// Free-text description of the action that consumed budget.
    pub action: String,
    /// Amount in the guardrail's `metric` units. For a `spend` or `reserve` the
    /// amount added; for a `commit` the amount actually spent (it replaces what
    /// was reserved); for a `release` the reserved amount handed back.
    pub amount: f64,
    /// Cumulative total after this entry.
    pub running_total: f64,
    pub timestamp: DateTime<Utc>,
    /// What this entry records. Absent in entries written before reservations
    /// existed, which are spends.
    #[serde(default, skip_serializing_if = "LedgerEntryKind::is_spend")]
    pub kind: LedgerEntryKind,
    /// Ties a `commit` or `release` to its `reserve`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reservation_id: Option<String>,
}

/// Result of checking a proposed action against a [`BudgetGuardrails`].
#[derive(Debug, Clone, PartialEq)]
pub enum BudgetCheckResult {
    /// Within both hard and soft limits.
    Ok,
    /// Deterministic hard-limit violation — reject before any verify pass.
    HardLimitExceeded(String),
    /// Within hard limits but crosses the soft threshold — force `Escalate`.
    SoftLimitCrossed(String),
}

impl BudgetCheckResult {
    pub fn is_hard_limit_exceeded(&self) -> bool {
        matches!(self, BudgetCheckResult::HardLimitExceeded(_))
    }

    pub fn is_soft_limit_crossed(&self) -> bool {
        matches!(self, BudgetCheckResult::SoftLimitCrossed(_))
    }
}

/// Checks a proposed action of `amount` (in `guardrails.metric` units)
/// against the hard per-action cap, the total budget, and the soft
/// escalation threshold, given `ledger_total_before` (the running total
/// accumulated so far, from [`ledger_running_total`]).
///
/// Hard-limit checks (per-action cap, total budget) take priority over the
/// soft-limit check — an action that is rejected outright is never also
/// reported as merely crossing the soft threshold.
///
/// Inputs that are not finite non-negative numbers (a negative or NaN amount,
/// a NaN total, a negative percentage) cannot be compared meaningfully, so they
/// are a hard-limit violation rather than a pass.
pub fn check_budget(
    guardrails: &BudgetGuardrails,
    ledger_total_before: f64,
    amount: f64,
) -> BudgetCheckResult {
    if let Some(problem) = invalid_input(guardrails, ledger_total_before, amount) {
        return BudgetCheckResult::HardLimitExceeded(format!(
            "{problem}; the action is rejected because the budget cannot be enforced with that \
             value. Supply a finite, non-negative number"
        ));
    }
    if let Some(per_action_max_pct) = guardrails.per_action_max_pct {
        let cap = guardrails.total * per_action_max_pct / 100.0;
        if amount > cap {
            return BudgetCheckResult::HardLimitExceeded(format!(
                "action amount {amount:.2} {metric} exceeds the per-action cap of {cap:.2} \
                 {metric} ({per_action_max_pct:.1}% of the {total:.2} {metric} total budget)",
                metric = guardrails.metric,
                total = guardrails.total,
            ));
        }
    }

    let running_total_after = ledger_total_before + amount;
    if running_total_after > guardrails.total {
        return BudgetCheckResult::HardLimitExceeded(format!(
            "action would bring the running total to {running_total_after:.2} {metric}, \
             exceeding the {total:.2} {metric} total budget ({ledger_total_before:.2} \
             {metric} already spent)",
            metric = guardrails.metric,
            total = guardrails.total,
        ));
    }

    if let Some(soft_threshold_pct) = guardrails.soft_threshold_pct {
        let threshold = guardrails.total * soft_threshold_pct / 100.0;
        if running_total_after >= threshold {
            return BudgetCheckResult::SoftLimitCrossed(format!(
                "running total of {running_total_after:.2} {metric} crosses the soft \
                 threshold of {threshold:.2} {metric} ({soft_threshold_pct:.1}% of the \
                 {total:.2} {metric} total budget) — forcing escalation",
                metric = guardrails.metric,
                total = guardrails.total,
            ));
        }
    }

    BudgetCheckResult::Ok
}

fn is_finite_non_negative(v: f64) -> bool {
    v.is_finite() && v >= 0.0
}

/// Describes the first input of a budget check that is not a finite,
/// non-negative number, or `None` when all of them are.
fn invalid_input(
    guardrails: &BudgetGuardrails,
    ledger_total_before: f64,
    amount: f64,
) -> Option<String> {
    let named = [
        ("action amount", Some(amount)),
        ("amount already spent", Some(ledger_total_before)),
        ("total budget", Some(guardrails.total)),
        ("per_action_max_pct", guardrails.per_action_max_pct),
        ("soft_threshold_pct", guardrails.soft_threshold_pct),
    ];
    named.iter().find_map(|(name, value)| {
        let v = (*value)?;
        (!is_finite_non_negative(v)).then(|| {
            format!(
                "{name} is {v} for the {} budget, which is not a finite, non-negative number",
                guardrails.metric
            )
        })
    })
}

/// An open ledger file held under an exclusive lock for one read-modify-append
/// critical section. The lock is released on drop.
struct LockedLedger {
    path: PathBuf,
    file: File,
    locked: bool,
}

/// The entries of a ledger read under a lock, plus whether the last line ended
/// cleanly.
struct LedgerSnapshot {
    entries: Vec<BudgetLedgerEntry>,
    /// `false` when the file ends in a partial line (a write that stopped
    /// part-way): the next entry then starts on a new line.
    ends_cleanly: bool,
}

impl LedgerSnapshot {
    fn running_total(&self) -> f64 {
        self.entries.last().map(|e| e.running_total).unwrap_or(0.0)
    }
}

/// Takes a lock on `file`. `Ok(false)` means the filesystem cannot lock at all
/// (`Unsupported`); callers then still re-read before appending, which only
/// leaves a narrow window.
fn lock_file(file: &File, exclusive: bool) -> io::Result<bool> {
    let result = if exclusive {
        file.lock()
    } else {
        file.lock_shared()
    };
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(false),
        Err(e) => Err(e),
    }
}

fn ledger_io_error(path: &Path, attempted: &str, e: io::Error) -> io::Error {
    io::Error::new(
        e.kind(),
        format!(
            "could not {attempted} the business budget ledger {}: {e}. Check that the directory \
             is writable and that no other process is holding the ledger",
            path.display()
        ),
    )
}

fn parse_snapshot(bytes: &[u8]) -> LedgerSnapshot {
    let entries = String::from_utf8_lossy(bytes)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    LedgerSnapshot {
        entries,
        ends_cleanly: bytes.last().is_none_or(|b| *b == b'\n'),
    }
}

impl LockedLedger {
    /// Creates the ledger (and its parent directory) if needed and blocks until
    /// the exclusive lock is held.
    fn open(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ledger_io_error(path, "create the directory of", e))?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path)
            .map_err(|e| ledger_io_error(path, "open", e))?;
        let locked = lock_file(&file, true).map_err(|e| ledger_io_error(path, "lock", e))?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
            locked,
        })
    }

    /// Re-reads the whole ledger. An unreadable ledger is an error, not an empty
    /// one: treating it as empty would hand the budget back.
    fn snapshot(&mut self) -> io::Result<LedgerSnapshot> {
        let mut bytes = Vec::new();
        self.file
            .seek(SeekFrom::Start(0))
            .and_then(|_| self.file.read_to_end(&mut bytes))
            .map_err(|e| ledger_io_error(&self.path, "read", e))?;
        Ok(parse_snapshot(&bytes))
    }

    /// Appends `entry` with one write.
    fn append(&mut self, snapshot: &LedgerSnapshot, entry: &BudgetLedgerEntry) -> io::Result<()> {
        let json = serde_json::to_string(entry)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut line = String::with_capacity(json.len() + 2);
        if !snapshot.ends_cleanly {
            line.push('\n');
        }
        line.push_str(&json);
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .map_err(|e| ledger_io_error(&self.path, "append to", e))
    }
}

impl Drop for LockedLedger {
    fn drop(&mut self) {
        if self.locked {
            let _ = self.file.unlock();
        }
    }
}

/// Reads all entries from a business-budget ledger JSONL file, in append
/// order, under a shared lock so a reader never sees a writer part-way through
/// (on Windows a locked file cannot be read at all). Tolerant of a missing file
/// (returns empty) and of individual malformed lines (skipped), same as
/// `verify_audit::read_audit_entries`. A ledger that exists but cannot be read
/// is logged and read as empty; enforcement goes through [`reserve`], which
/// treats that as an error instead.
pub fn read_ledger_entries(log_path: &Path) -> Vec<BudgetLedgerEntry> {
    let mut file = match File::open(log_path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::warn!(path = %log_path.display(), error = %e, "could not open the business budget ledger; reading it as empty");
            return Vec::new();
        }
    };
    let locked = lock_file(&file, false).unwrap_or(false);
    let mut bytes = Vec::new();
    let read = file.read_to_end(&mut bytes);
    if locked {
        let _ = file.unlock();
    }
    if let Err(e) = read {
        tracing::warn!(path = %log_path.display(), error = %e, "could not read the business budget ledger; reading it as empty");
        return Vec::new();
    }
    parse_snapshot(&bytes).entries
}

/// The cumulative running total from a ledger file, or `0.0` if the ledger
/// is empty or missing (a session with no spend yet). Includes reservations
/// that are not settled yet.
pub fn ledger_running_total(log_path: &Path) -> f64 {
    read_ledger_entries(log_path)
        .last()
        .map(|e| e.running_total)
        .unwrap_or(0.0)
}

/// Appends a new spend entry for `amount` spent on `action`, computing the new
/// running total from the ledger's tail under the same exclusive lock
/// [`reserve`] uses. Returns the appended entry.
///
/// This records without checking any limit: it is for spend that has already
/// happened. To enforce a budget before an action runs, use [`reserve`].
///
/// An `amount` that is negative or not finite is refused with
/// [`io::ErrorKind::InvalidInput`]: a negative entry would lower the running
/// total and hand budget back, and a non-finite one cannot be stored.
pub fn record_ledger_spend(
    log_path: &Path,
    action: &str,
    amount: f64,
) -> io::Result<BudgetLedgerEntry> {
    if !is_finite_non_negative(amount) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot record spend of {amount} for action '{action}' in {}: the amount must be a \
                 finite, non-negative number",
                log_path.display()
            ),
        ));
    }
    let mut ledger = LockedLedger::open(log_path)?;
    let snapshot = ledger.snapshot()?;
    let entry = BudgetLedgerEntry {
        action: action.to_string(),
        amount,
        running_total: snapshot.running_total() + amount,
        timestamp: Utc::now(),
        kind: LedgerEntryKind::Spend,
        reservation_id: None,
    };
    ledger.append(&snapshot, &entry)?;
    Ok(entry)
}

/// Budget set aside by [`reserve`] for one action. Settle it with
/// [`commit`](Self::commit) or [`release`](Self::release). Dropping it without
/// settling leaves the reservation counting against the budget on purpose: the
/// action may have run, so the budget is never handed back automatically.
#[derive(Debug)]
#[must_use = "an unsettled reservation keeps counting against the budget; call commit() or release()"]
pub struct BudgetReservation {
    log_path: PathBuf,
    id: String,
    action: String,
    amount: f64,
    reserved_at: DateTime<Utc>,
}

impl BudgetReservation {
    fn from_entry(log_path: &Path, entry: &BudgetLedgerEntry) -> Option<Self> {
        Some(Self {
            log_path: log_path.to_path_buf(),
            id: entry.reservation_id.clone()?,
            action: entry.action.clone(),
            amount: entry.amount,
            reserved_at: entry.timestamp,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn action(&self) -> &str {
        &self.action
    }

    /// The amount set aside.
    pub fn amount(&self) -> f64 {
        self.amount
    }

    pub fn reserved_at(&self) -> DateTime<Utc> {
        self.reserved_at
    }

    /// Settles the reservation with the amount actually spent, which replaces
    /// the reserved amount in the running total. An `actual` above the reserved
    /// amount is recorded as it is, because the spend already happened; later
    /// reservations then see it and are refused once the budget is used up.
    ///
    /// An `actual` that is negative or not finite is refused with
    /// [`io::ErrorKind::InvalidInput`] and the reservation stays unsettled. A
    /// reservation that is missing from the ledger or already settled is an
    /// error too ([`io::ErrorKind::NotFound`] / [`io::ErrorKind::AlreadyExists`]).
    pub fn commit(self, actual: f64) -> io::Result<BudgetLedgerEntry> {
        if !is_finite_non_negative(actual) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "cannot commit budget reservation {} for action '{}' in {} with an actual \
                     amount of {actual}: it must be a finite, non-negative number. The \
                     reservation stays unsettled and keeps counting {} against the budget",
                    self.id,
                    self.action,
                    self.log_path.display(),
                    self.amount
                ),
            ));
        }
        self.settle(LedgerEntryKind::Commit, actual)
    }

    /// Settles the reservation without spending anything: the action did not
    /// run, or failed, so its amount goes back to the budget. Errors as
    /// [`commit`](Self::commit) does for a reservation that is missing from the
    /// ledger or already settled.
    pub fn release(self) -> io::Result<BudgetLedgerEntry> {
        self.settle(LedgerEntryKind::Release, 0.0)
    }

    fn settle(self, kind: LedgerEntryKind, actual: f64) -> io::Result<BudgetLedgerEntry> {
        let mut ledger = LockedLedger::open(&self.log_path)?;
        let snapshot = ledger.snapshot()?;
        let ties_to_this = |e: &BudgetLedgerEntry, kind: fn(LedgerEntryKind) -> bool| {
            kind(e.kind) && e.reservation_id.as_deref() == Some(self.id.as_str())
        };
        let reserved = snapshot
            .entries
            .iter()
            .find(|e| ties_to_this(e, |k| k == LedgerEntryKind::Reserve))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "budget reservation {} for action '{}' is not in the ledger {}; the \
                         ledger was replaced or truncated after it was reserved",
                        self.id,
                        self.action,
                        self.log_path.display()
                    ),
                )
            })?;
        if let Some(settled) = snapshot.entries.iter().find(|e| {
            ties_to_this(e, |k| {
                matches!(k, LedgerEntryKind::Commit | LedgerEntryKind::Release)
            })
        }) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "budget reservation {} for action '{}' in {} was already settled as {:?} at \
                     {}",
                    self.id,
                    self.action,
                    self.log_path.display(),
                    settled.kind,
                    settled.timestamp
                ),
            ));
        }
        // The reserved amount leaves the running total and what was actually
        // spent (nothing, for a release) takes its place. Clamped because the
        // add/subtract round trip can leave a tiny negative that would make
        // every later check reject the total as invalid.
        let running_total = (snapshot.running_total() - reserved.amount + actual).max(0.0);
        let entry = BudgetLedgerEntry {
            action: reserved.action.clone(),
            amount: if kind == LedgerEntryKind::Release {
                reserved.amount
            } else {
                actual
            },
            running_total,
            timestamp: Utc::now(),
            kind,
            reservation_id: Some(self.id.clone()),
        };
        ledger.append(&snapshot, &entry)?;
        Ok(entry)
    }
}

/// The reservations in `entries` that have no matching `commit` or `release`,
/// oldest first.
fn unsettled(entries: &[BudgetLedgerEntry]) -> Vec<&BudgetLedgerEntry> {
    entries
        .iter()
        .filter(|e| e.kind == LedgerEntryKind::Reserve && e.reservation_id.is_some())
        .filter(|reserve| {
            !entries.iter().any(|e| {
                matches!(e.kind, LedgerEntryKind::Commit | LedgerEntryKind::Release)
                    && e.reservation_id == reserve.reservation_id
            })
        })
        .collect()
}

/// Reservations in the ledger that were never settled, oldest first. While an
/// action is running its reservation is listed here too; one that stays listed
/// after the process that made it has stopped is counting against the budget
/// for an action that may or may not have run. After checking, settle it with
/// [`BudgetReservation::commit`] or [`BudgetReservation::release`].
pub fn outstanding_reservations(log_path: &Path) -> Vec<BudgetReservation> {
    let entries = read_ledger_entries(log_path);
    unsettled(&entries)
        .into_iter()
        .filter_map(|e| BudgetReservation::from_entry(log_path, e))
        .collect()
}

/// Result of [`reserve`].
#[derive(Debug)]
pub enum ReserveOutcome {
    /// The amount is reserved. `soft_limit` carries the reason when the
    /// reservation crosses the soft threshold, so the caller can force an
    /// escalation; the reservation is held either way.
    Reserved {
        reservation: BudgetReservation,
        soft_limit: Option<String>,
    },
    /// A hard limit would be exceeded (or an input is not a finite,
    /// non-negative number). Nothing was reserved or written.
    HardLimitExceeded(String),
}

/// Checks `amount` against `guardrails` and reserves it, as one critical
/// section under an exclusive lock on the ledger: the ledger is re-read after
/// the lock is taken, [`check_budget`] runs against the total it holds, and the
/// `reserve` entry is appended before the lock is released. Two callers can
/// therefore never both reserve the same remaining budget.
///
/// Settle the returned reservation with [`BudgetReservation::commit`] (the
/// action ran) or [`BudgetReservation::release`] (it did not). The call blocks
/// while another process holds the ledger lock, which is only for the length of
/// one read and append.
///
/// An error means nothing was reserved: the ledger could not be created,
/// locked, read or appended to. Callers that enforce a budget must not run the
/// action then.
pub fn reserve(
    log_path: &Path,
    guardrails: &BudgetGuardrails,
    action: &str,
    amount: f64,
) -> io::Result<ReserveOutcome> {
    // A request over a hard limit even against an empty ledger is over it
    // against any ledger, so it is rejected without creating the file.
    if !log_path.exists() {
        if let BudgetCheckResult::HardLimitExceeded(reason) = check_budget(guardrails, 0.0, amount)
        {
            return Ok(ReserveOutcome::HardLimitExceeded(reason));
        }
    }
    let mut ledger = LockedLedger::open(log_path)?;
    let snapshot = ledger.snapshot()?;
    let total_before = snapshot.running_total();

    let soft_limit = match check_budget(guardrails, total_before, amount) {
        BudgetCheckResult::HardLimitExceeded(reason) => {
            return Ok(ReserveOutcome::HardLimitExceeded(reason));
        }
        BudgetCheckResult::SoftLimitCrossed(reason) => Some(reason),
        BudgetCheckResult::Ok => None,
    };

    let stale_before = Utc::now() - chrono::Duration::hours(1);
    let stale: Vec<_> = unsettled(&snapshot.entries)
        .into_iter()
        .filter(|e| e.timestamp < stale_before)
        .collect();
    if let Some(oldest) = stale.first() {
        tracing::warn!(
            path = %log_path.display(),
            unsettled = stale.len(),
            oldest_reservation_id = oldest.reservation_id.as_deref().unwrap_or(""),
            oldest_action = %oldest.action,
            oldest_reserved_at = %oldest.timestamp,
            "business budget ledger has reservations unsettled for over an hour; they keep \
             counting against the budget. If those actions did not run, release them with \
             ta_policy::business_budget::outstanding_reservations() and \
             BudgetReservation::release()"
        );
    }

    let id = Uuid::new_v4().to_string();
    let entry = BudgetLedgerEntry {
        action: action.to_string(),
        amount,
        running_total: total_before + amount,
        timestamp: Utc::now(),
        kind: LedgerEntryKind::Reserve,
        reservation_id: Some(id.clone()),
    };
    ledger.append(&snapshot, &entry)?;
    Ok(ReserveOutcome::Reserved {
        reservation: BudgetReservation {
            log_path: log_path.to_path_buf(),
            id,
            action: action.to_string(),
            amount,
            reserved_at: entry.timestamp,
        },
        soft_limit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guardrails() -> BudgetGuardrails {
        BudgetGuardrails {
            metric: "usd".to_string(),
            total: 1000.0,
            per_action_max_pct: Some(10.0),
            soft_threshold_pct: Some(80.0),
            objective: Some("generate income > 2x within 6 months after fees".to_string()),
            amount_field: None,
        }
    }

    #[test]
    fn action_within_all_limits_is_ok() {
        let result = check_budget(&guardrails(), 0.0, 50.0);
        assert_eq!(result, BudgetCheckResult::Ok);
    }

    #[test]
    fn action_exceeding_per_action_cap_is_hard_rejected() {
        // 10% of 1000 = 100 cap; 150 exceeds it.
        let result = check_budget(&guardrails(), 0.0, 150.0);
        assert!(result.is_hard_limit_exceeded());
    }

    #[test]
    fn action_exceeding_total_budget_is_hard_rejected_even_under_per_action_cap() {
        // 90 is under the 100 per-action cap, but 950 already spent + 90 > 1000 total.
        let result = check_budget(&guardrails(), 950.0, 90.0);
        assert!(result.is_hard_limit_exceeded());
    }

    #[test]
    fn crossing_soft_threshold_is_reported_and_not_a_hard_rejection() {
        // 80% of 1000 = 800 threshold; 750 spent + 60 = 810 crosses it, but is
        // still within the 100 per-action cap and the 1000 total.
        let result = check_budget(&guardrails(), 750.0, 60.0);
        assert!(result.is_soft_limit_crossed());
        assert!(!result.is_hard_limit_exceeded());
    }

    #[test]
    fn hard_limit_takes_priority_over_soft_limit_reporting() {
        // Exceeds the per-action cap AND would cross the soft threshold —
        // must report as a hard rejection, not a soft crossing.
        let result = check_budget(&guardrails(), 750.0, 150.0);
        assert!(result.is_hard_limit_exceeded());
    }

    #[test]
    fn budget_without_thresholds_only_checks_total() {
        let g = BudgetGuardrails {
            metric: "usd".to_string(),
            total: 1000.0,
            per_action_max_pct: None,
            soft_threshold_pct: None,
            objective: None,
            amount_field: None,
        };
        assert_eq!(check_budget(&g, 0.0, 999.0), BudgetCheckResult::Ok);
        assert!(check_budget(&g, 0.0, 1001.0).is_hard_limit_exceeded());
    }

    #[test]
    fn ledger_accumulates_across_multiple_sequential_actions() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");

        assert_eq!(ledger_running_total(&log_path), 0.0);

        let e1 = record_ledger_spend(&log_path, "buy AAPL", 100.0).unwrap();
        assert_eq!(e1.running_total, 100.0);

        let e2 = record_ledger_spend(&log_path, "buy TSLA", 250.0).unwrap();
        assert_eq!(e2.running_total, 350.0);

        let e3 = record_ledger_spend(&log_path, "sell AAPL", 50.0).unwrap();
        assert_eq!(e3.running_total, 400.0);

        assert_eq!(ledger_running_total(&log_path), 400.0);

        let entries = read_ledger_entries(&log_path);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].action, "buy AAPL");
        assert_eq!(entries[1].action, "buy TSLA");
        assert_eq!(entries[2].action, "sell AAPL");
    }

    #[test]
    fn reading_a_missing_ledger_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("does-not-exist.jsonl");
        assert!(read_ledger_entries(&log_path).is_empty());
        assert_eq!(ledger_running_total(&log_path), 0.0);
    }

    #[test]
    fn negative_or_non_finite_amount_is_hard_rejected() {
        let g = guardrails();
        for amount in [-500.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                check_budget(&g, 900.0, amount).is_hard_limit_exceeded(),
                "amount {amount} must be rejected"
            );
        }
    }

    #[test]
    fn invalid_guardrails_or_ledger_total_hard_reject() {
        let mut g = guardrails();
        g.total = f64::NAN;
        assert!(check_budget(&g, 0.0, 1.0).is_hard_limit_exceeded());

        let mut g = guardrails();
        g.total = -1.0;
        assert!(check_budget(&g, 0.0, 0.0).is_hard_limit_exceeded());

        let mut g = guardrails();
        g.per_action_max_pct = Some(f64::NAN);
        assert!(check_budget(&g, 0.0, 50.0).is_hard_limit_exceeded());

        assert!(check_budget(&guardrails(), f64::NAN, 1.0).is_hard_limit_exceeded());
    }

    #[test]
    fn recording_a_negative_or_non_finite_spend_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        record_ledger_spend(&log_path, "buy AAPL", 100.0).unwrap();
        for amount in [-100.0, f64::NAN, f64::INFINITY] {
            let err = record_ledger_spend(&log_path, "bad", amount).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(ledger_running_total(&log_path), 100.0);
        assert_eq!(read_ledger_entries(&log_path).len(), 1);
    }

    fn plain_guardrails(total: f64) -> BudgetGuardrails {
        BudgetGuardrails {
            metric: "usd".to_string(),
            total,
            per_action_max_pct: None,
            soft_threshold_pct: None,
            objective: None,
            amount_field: None,
        }
    }

    fn reserved(outcome: ReserveOutcome) -> BudgetReservation {
        match outcome {
            ReserveOutcome::Reserved { reservation, .. } => reservation,
            other => panic!("expected a reservation, got {other:?}"),
        }
    }

    fn is_reserved(outcome: &ReserveOutcome) -> bool {
        matches!(outcome, ReserveOutcome::Reserved { .. })
    }

    /// Runs `reserve` for `amount` on `threads` threads released together.
    fn reserve_concurrently(
        log_path: &Path,
        guardrails: &BudgetGuardrails,
        threads: usize,
        amount: f64,
    ) -> usize {
        let barrier = std::sync::Barrier::new(threads);
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..threads)
                .map(|i| {
                    let barrier = &barrier;
                    s.spawn(move || {
                        barrier.wait();
                        reserve(log_path, guardrails, &format!("trade {i}"), amount).unwrap()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .filter(is_reserved)
                .count()
        })
    }

    #[test]
    fn concurrent_reservations_that_fit_the_budget_once_admit_exactly_one() {
        let g = plain_guardrails(100.0);
        for round in 0..10 {
            let dir = tempfile::tempdir().unwrap();
            let log_path = dir.path().join("budget-ledger.jsonl");
            let admitted = reserve_concurrently(&log_path, &g, 16, 60.0);
            assert_eq!(admitted, 1, "round {round}: only one 60 fits a 100 budget");
            assert_eq!(ledger_running_total(&log_path), 60.0);
            assert_eq!(read_ledger_entries(&log_path).len(), 1);
        }
    }

    #[test]
    fn concurrent_reservations_chain_their_running_totals() {
        let g = plain_guardrails(100.0);
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let admitted = reserve_concurrently(&log_path, &g, 24, 10.0);
        assert_eq!(admitted, 10, "ten reservations of 10 fill a 100 budget");
        let totals: Vec<f64> = read_ledger_entries(&log_path)
            .iter()
            .map(|e| e.running_total)
            .collect();
        let expected: Vec<f64> = (1..=10).map(|n| n as f64 * 10.0).collect();
        assert_eq!(totals, expected);
    }

    #[test]
    fn concurrent_spend_records_do_not_lose_each_others_running_total() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let barrier = std::sync::Barrier::new(16);
        std::thread::scope(|s| {
            for i in 0..16 {
                let (barrier, log_path) = (&barrier, &log_path);
                s.spawn(move || {
                    barrier.wait();
                    record_ledger_spend(log_path, &format!("buy {i}"), 5.0).unwrap();
                });
            }
        });
        let totals: Vec<f64> = read_ledger_entries(&log_path)
            .iter()
            .map(|e| e.running_total)
            .collect();
        let expected: Vec<f64> = (1..=16).map(|n| n as f64 * 5.0).collect();
        assert_eq!(totals, expected);
    }

    #[test]
    fn a_released_reservation_gives_its_budget_back() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(100.0);

        let first = reserved(reserve(&log_path, &g, "buy AAPL", 80.0).unwrap());
        assert_eq!(ledger_running_total(&log_path), 80.0);
        assert!(
            !is_reserved(&reserve(&log_path, &g, "buy TSLA", 30.0).unwrap()),
            "30 does not fit while 80 of 100 is reserved"
        );

        let entry = first.release().unwrap();
        assert_eq!(entry.kind, LedgerEntryKind::Release);
        assert_eq!(entry.amount, 80.0);
        assert_eq!(ledger_running_total(&log_path), 0.0);
        assert!(outstanding_reservations(&log_path).is_empty());

        reserved(reserve(&log_path, &g, "buy TSLA", 30.0).unwrap())
            .commit(30.0)
            .unwrap();
        assert_eq!(ledger_running_total(&log_path), 30.0);
    }

    #[test]
    fn commit_records_the_actual_amount_instead_of_the_reserved_one() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(100.0);

        let entry = reserved(reserve(&log_path, &g, "buy AAPL", 50.0).unwrap())
            .commit(35.0)
            .unwrap();
        assert_eq!(entry.kind, LedgerEntryKind::Commit);
        assert_eq!(entry.amount, 35.0);
        assert_eq!(entry.running_total, 35.0);
        assert_eq!(ledger_running_total(&log_path), 35.0);

        // An actual above the reservation is recorded as it is; later
        // reservations see it.
        let entry = reserved(reserve(&log_path, &g, "buy TSLA", 20.0).unwrap())
            .commit(70.0)
            .unwrap();
        assert_eq!(entry.running_total, 105.0);
        assert!(reserve(&log_path, &g, "buy MSFT", 1.0)
            .unwrap()
            .is_hard_limit());
    }

    #[test]
    fn commit_with_an_invalid_actual_is_refused_and_the_reservation_stays_counted() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(100.0);
        for actual in [-1.0, f64::NAN, f64::INFINITY] {
            let r = reserved(reserve(&log_path, &g, "buy AAPL", 20.0).unwrap());
            let err = r.commit(actual).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(ledger_running_total(&log_path), 60.0);
        assert_eq!(outstanding_reservations(&log_path).len(), 3);
    }

    #[test]
    fn a_reservation_cannot_be_settled_twice() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(100.0);
        let r = reserved(reserve(&log_path, &g, "buy AAPL", 40.0).unwrap());
        let again = outstanding_reservations(&log_path).remove(0);
        assert_eq!(again.id(), r.id());

        r.commit(40.0).unwrap();
        let err = again.release().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(ledger_running_total(&log_path), 40.0);
    }

    #[test]
    fn a_reservation_missing_from_the_ledger_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(100.0);
        let r = reserved(reserve(&log_path, &g, "buy AAPL", 40.0).unwrap());
        std::fs::write(&log_path, "").unwrap();
        let err = r.release().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("buy AAPL"), "{err}");
    }

    #[test]
    fn an_unsettled_reservation_keeps_counting_and_can_be_released_later() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(100.0);

        // The process stops after reserving: the handle is dropped unsettled.
        drop(reserved(reserve(&log_path, &g, "buy AAPL", 70.0).unwrap()));

        assert_eq!(ledger_running_total(&log_path), 70.0);
        assert!(reserve(&log_path, &g, "buy TSLA", 40.0)
            .unwrap()
            .is_hard_limit());
        let outstanding = outstanding_reservations(&log_path);
        assert_eq!(outstanding.len(), 1);
        assert_eq!(outstanding[0].action(), "buy AAPL");
        assert_eq!(outstanding[0].amount(), 70.0);

        outstanding.into_iter().next().unwrap().release().unwrap();
        assert_eq!(ledger_running_total(&log_path), 0.0);
        reserved(reserve(&log_path, &g, "buy TSLA", 40.0).unwrap())
            .commit(40.0)
            .unwrap();
    }

    #[test]
    fn outstanding_reservations_lists_only_unsettled_ones_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(1000.0);
        let a = reserved(reserve(&log_path, &g, "a", 1.0).unwrap());
        let b = reserved(reserve(&log_path, &g, "b", 2.0).unwrap());
        let c = reserved(reserve(&log_path, &g, "c", 3.0).unwrap());
        b.commit(2.0).unwrap();
        let names: Vec<String> = outstanding_reservations(&log_path)
            .iter()
            .map(|r| r.action().to_string())
            .collect();
        assert_eq!(names, ["a", "c"]);
        a.release().unwrap();
        c.release().unwrap();
        assert!(outstanding_reservations(&log_path).is_empty());
    }

    #[test]
    fn lines_from_before_reservations_existed_still_parse_and_count() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        std::fs::write(
            &log_path,
            concat!(
                r#"{"action":"buy AAPL","amount":100.0,"running_total":100.0,"timestamp":"2026-07-10T00:00:00Z"}"#,
                "\n",
                r#"{"action":"buy TSLA","amount":250.0,"running_total":350.0,"timestamp":"2026-07-10T00:01:00Z"}"#,
                "\n",
            ),
        )
        .unwrap();

        let entries = read_ledger_entries(&log_path);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.kind == LedgerEntryKind::Spend));
        assert!(entries.iter().all(|e| e.reservation_id.is_none()));
        assert_eq!(ledger_running_total(&log_path), 350.0);

        let g = plain_guardrails(400.0);
        assert!(
            reserve(&log_path, &g, "buy MSFT", 60.0)
                .unwrap()
                .is_hard_limit(),
            "350 already spent: 60 does not fit a 400 budget"
        );
        let entry = reserved(reserve(&log_path, &g, "buy MSFT", 50.0).unwrap())
            .commit(50.0)
            .unwrap();
        assert_eq!(entry.running_total, 400.0);
        assert_eq!(read_ledger_entries(&log_path).len(), 4);
    }

    #[test]
    fn plain_spend_lines_keep_the_original_format() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        record_ledger_spend(&log_path, "buy AAPL", 100.0).unwrap();
        let line = std::fs::read_to_string(&log_path).unwrap();
        let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["action", "amount", "running_total", "timestamp"]);
    }

    #[test]
    fn a_rejected_reservation_writes_nothing_and_a_soft_crossing_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = guardrails();

        let outcome = reserve(&log_path, &g, "buy AAPL", 150.0).unwrap();
        assert!(outcome.is_hard_limit(), "over the 100 per-action cap");
        assert!(!log_path.exists(), "a rejection does not create the ledger");

        record_ledger_spend(&log_path, "earlier", 750.0).unwrap();
        match reserve(&log_path, &g, "buy AAPL", 60.0).unwrap() {
            ReserveOutcome::Reserved {
                reservation,
                soft_limit,
            } => {
                assert!(soft_limit.is_some(), "810 crosses the 800 soft threshold");
                reservation.release().unwrap();
            }
            other => panic!("expected a reservation, got {other:?}"),
        }

        for amount in [-5.0, f64::NAN, f64::INFINITY] {
            assert!(reserve(&log_path, &g, "bad", amount)
                .unwrap()
                .is_hard_limit());
        }
        assert_eq!(ledger_running_total(&log_path), 750.0);
    }

    #[test]
    fn releasing_reservations_never_leaves_a_negative_total() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        let g = plain_guardrails(1000.0);
        let held: Vec<_> = [0.1, 0.2, 0.3, 0.7]
            .iter()
            .map(|a| reserved(reserve(&log_path, &g, "x", *a).unwrap()))
            .collect();
        for r in held {
            r.release().unwrap();
        }
        let total = ledger_running_total(&log_path);
        assert!((0.0..1e-9).contains(&total), "total was {total}");
        assert!(!reserve(&log_path, &g, "y", 5.0).unwrap().is_hard_limit());
    }

    #[test]
    fn an_entry_after_a_partial_last_line_starts_on_its_own_line() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("budget-ledger.jsonl");
        record_ledger_spend(&log_path, "buy AAPL", 100.0).unwrap();
        let mut content = std::fs::read_to_string(&log_path).unwrap();
        content.push_str(r#"{"action":"half-writ"#);
        std::fs::write(&log_path, content).unwrap();

        let g = plain_guardrails(1000.0);
        reserved(reserve(&log_path, &g, "buy TSLA", 25.0).unwrap())
            .commit(25.0)
            .unwrap();
        let entries = read_ledger_entries(&log_path);
        assert_eq!(entries.len(), 3, "the partial line is skipped, not merged");
        assert_eq!(ledger_running_total(&log_path), 125.0);
    }

    #[test]
    fn the_session_ledger_path_is_computed_under_the_session_state_directory() {
        let path = team_session_ledger_path(Path::new("/proj"), "desk-1");
        assert_eq!(
            path,
            Path::new("/proj")
                .join(".ta")
                .join("team-sessions")
                .join("desk-1")
                .join("budget-ledger.jsonl")
        );
    }

    #[test]
    fn guardrails_without_amount_field_still_deserialize() {
        let g: BudgetGuardrails = serde_json::from_str(r#"{"metric":"usd","total":10.0}"#).unwrap();
        assert_eq!(g.amount_field, None);
        let g: BudgetGuardrails =
            serde_json::from_str(r#"{"metric":"usd","total":10.0,"amount_field":"/amount"}"#)
                .unwrap();
        assert_eq!(g.amount_field.as_deref(), Some("/amount"));
    }

    #[test]
    fn an_unreadable_ledger_is_an_error_not_an_empty_budget() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the ledger file should be.
        let log_path = dir.path().join("budget-ledger.jsonl");
        std::fs::create_dir(&log_path).unwrap();
        let err = reserve(&log_path, &plain_guardrails(100.0), "buy AAPL", 10.0).unwrap_err();
        assert!(
            err.to_string().contains("budget-ledger.jsonl"),
            "the error names the ledger: {err}"
        );
    }

    impl ReserveOutcome {
        fn is_hard_limit(&self) -> bool {
            matches!(self, ReserveOutcome::HardLimitExceeded(_))
        }
    }
}
