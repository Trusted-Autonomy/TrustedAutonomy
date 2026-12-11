// audit.rs — Audit subcommands: verify, tail, show, export, drift, baseline,
//             verify-attestation (v0.14.1), ledger (v0.14.6).

use clap::Subcommand;
use ta_audit::{
    AttestationBackend, AuditDisposition, AuditEvent, AuditLog, BaselineStore, DraftSummary,
    DriftSeverity, GoalAuditLedger, LedgerFilter, SoftwareAttestationBackend,
};
use ta_goal::{MessagingAuditLog, SocialAuditLog};
use ta_mcp_gateway::GatewayConfig;

#[derive(Debug, Subcommand)]
pub enum AuditCommands {
    /// Verify the audit log hash chain integrity.
    Verify {
        /// Path to audit log (defaults to .ta/audit.jsonl).
        #[arg(long)]
        log: Option<String>,
    },
    /// Show recent audit events.
    Tail {
        /// Path to audit log (defaults to .ta/audit.jsonl).
        #[arg(long)]
        log: Option<String>,
        /// Number of events to show.
        #[arg(short, default_value = "10")]
        n: usize,
    },
    /// Display the decision trail for a goal with reasoning (v0.3.3).
    Show {
        /// Goal ID to display decision trail for.
        goal_id: String,
        /// Path to audit log (defaults to .ta/audit.jsonl).
        #[arg(long)]
        log: Option<String>,
    },
    /// Export structured audit data for compliance reporting (v0.3.3 / v0.14.8.2).
    ///
    /// Export a goal's audit trail, or a governed workflow run's stage audit trail.
    ///
    /// Examples:
    ///   ta audit export <goal-id>
    ///   ta audit export --workflow-run <run-id>
    Export {
        /// Goal ID to export. Required unless --workflow-run is specified.
        goal_id: Option<String>,
        /// Export the audit trail for a governed workflow run (v0.14.8.2).
        /// Use the full run ID or an 8-char prefix.
        #[arg(long)]
        workflow_run: Option<String>,
        /// Output format.
        #[arg(long, default_value = "json")]
        format: ExportFormat,
        /// Path to audit log (defaults to .ta/audit.jsonl).
        #[arg(long)]
        log: Option<String>,
    },
    /// Show behavioral drift report for an agent (v0.4.2).
    Drift {
        /// Agent ID to check (omit with --all for all agents).
        agent_id: Option<String>,
        /// Show drift summary for all agents with stored baselines.
        #[arg(long)]
        all: bool,
        /// Path to audit log (defaults to .ta/audit.jsonl).
        #[arg(long)]
        log: Option<String>,
        /// Number of recent goals to compare against baseline.
        #[arg(long, default_value = "5")]
        window: usize,
    },
    /// Compute and store a behavioral baseline for an agent (v0.4.2).
    Baseline {
        /// Agent ID to compute baseline for.
        agent_id: String,
        /// Path to audit log (defaults to .ta/audit.jsonl).
        #[arg(long)]
        log: Option<String>,
    },
    /// Verify cryptographic attestation signatures on audit events (v0.14.1).
    ///
    /// For each event that carries an attestation record, re-derives the
    /// canonical payload and verifies the Ed25519 signature.  Events without
    /// attestation are shown as "unsigned".
    VerifyAttestation {
        /// Path to audit log (defaults to .ta/audit.jsonl).
        #[arg(long)]
        log: Option<String>,
        /// Verify only the event with this ID (UUID).
        event_id: Option<String>,
        /// Path to keys directory (defaults to .ta/keys).
        #[arg(long)]
        keys: Option<String>,
    },
    /// Goal-level audit ledger operations (v0.14.6).
    Ledger {
        #[command(subcommand)]
        command: LedgerCommands,
    },
    /// Show the messaging draft audit log (v0.15.9).
    ///
    /// Prints all `DraftEmailRecord` entries from `.ta/messaging-audit.jsonl`.
    /// Each entry shows the draft ID, provider, recipient, subject, creation
    /// time, and current state (drafted / sent / discarded).
    ///
    /// Example:
    ///   ta audit messaging
    Messaging {
        /// Path to messaging audit log (defaults to .ta/messaging-audit.jsonl).
        #[arg(long)]
        log: Option<String>,
        /// Filter by provider (e.g., "gmail", "outlook", "imap").
        #[arg(long)]
        provider: Option<String>,
        /// Filter by draft state (drafted, sent, discarded, unknown).
        #[arg(long)]
        state: Option<String>,
        /// Number of most-recent records to show (0 = all).
        #[arg(short = 'n', long, default_value = "0")]
        limit: usize,
    },
    /// Show the social media draft audit log (v0.15.12).
    ///
    /// Prints all `DraftSocialRecord` entries from `.ta/social-audit.jsonl`.
    /// Each entry shows the post ID, platform, handle, body preview, creation
    /// time, current state (draft / published / deleted), and supervisor score.
    ///
    /// Example:
    ///   ta audit social
    ///   ta audit social --platform linkedin
    ///   ta audit social --state draft -n 10
    Social {
        /// Path to social audit log (defaults to .ta/social-audit.jsonl).
        #[arg(long)]
        log: Option<String>,
        /// Filter by platform (e.g., "linkedin", "x", "buffer").
        #[arg(long)]
        platform: Option<String>,
        /// Filter by state (draft, published, deleted, unknown).
        #[arg(long)]
        state: Option<String>,
        /// Number of most-recent records to show (0 = all).
        #[arg(short = 'n', long, default_value = "0")]
        limit: usize,
    },
    /// Show per-action telemetry recorded by the shared Decision gate (v0.17.0.12.15).
    ///
    /// Prints every `Write`/`Review`/`Decision`/`Commit`/`Reject` action recorded
    /// for a goal — cost, tokens, duration, confidence, and risk score, from
    /// `.ta/telemetry.jsonl`.
    ///
    /// Example:
    ///   ta audit telemetry <goal-id>
    Telemetry {
        /// Goal ID to show telemetry for.
        goal_id: String,
        /// Path to telemetry log (defaults to .ta/telemetry.jsonl).
        #[arg(long)]
        log: Option<String>,
    },
    /// Red-team adversarial review of `ta_human_verify`'s auto-confirmed
    /// decisions, and the resulting drift metrics (v0.17.0.12.27).
    HumanVerify {
        #[command(subcommand)]
        command: HumanVerifyAuditCommands,
    },
}

/// Subcommands for the red-team review of `ta_human_verify` auto-confirms.
#[derive(Debug, Subcommand)]
pub enum HumanVerifyAuditCommands {
    /// Sample unreviewed `Commit`-decision entries from
    /// `.ta/human-verify-audit.jsonl` and red-team-review each: an
    /// adversarial pass framed "assume this is wrong, find the failure the
    /// opinion+validator pair missed" -- never a second soundness check.
    /// Confirmed misses are appended to `.ta/verify-failures.jsonl` (a
    /// durable, committed calibration dataset) and folded into future
    /// `ta_human_verify` prompts for that workload as few-shot context.
    ///
    /// Example:
    ///   ta audit human-verify sample --sample 10 --workload docs
    Sample {
        /// Maximum number of unreviewed entries to review this run.
        #[arg(long)]
        sample: Option<usize>,
        /// Only review entries for this workload_type.
        #[arg(long)]
        workload: Option<String>,
    },
    /// Show per-workload_type auto-confirm rate, red-team-catch rate, and
    /// false-auto-confirm rate over time.
    ///
    /// Example:
    ///   ta audit human-verify metrics
    ///   ta audit human-verify metrics --workload docs
    Metrics {
        /// Only show metrics for this workload_type.
        #[arg(long)]
        workload: Option<String>,
    },
    /// List pending threshold-tightening proposals. Proposals are never
    /// auto-applied -- review the suggested values here, then edit
    /// `.ta/workflow.toml`'s `[human_verify.<workload>]` table by hand.
    ///
    /// Example:
    ///   ta audit human-verify proposals
    Proposals,
}

/// Subcommands for the goal audit ledger.
#[derive(Debug, Subcommand)]
pub enum LedgerCommands {
    /// Export the goal audit ledger as JSONL or CSV.
    Export {
        /// Output format: jsonl or csv.
        #[arg(long, default_value = "jsonl")]
        format: LedgerExportFormat,
        /// Filter by disposition (applied, denied, cancelled, abandoned, gc, timeout, crashed, closed).
        #[arg(long)]
        disposition: Option<String>,
        /// Filter by plan phase.
        #[arg(long)]
        phase: Option<String>,
        /// Filter by agent.
        #[arg(long)]
        agent: Option<String>,
        /// Filter entries recorded after this date (ISO 8601, e.g. 2026-01-01).
        #[arg(long)]
        since: Option<String>,
        /// Filter entries recorded before this date (ISO 8601).
        #[arg(long)]
        until: Option<String>,
        /// Path to ledger (defaults to .ta/goal-audit.jsonl).
        #[arg(long)]
        ledger: Option<String>,
    },
    /// Verify the goal audit ledger hash chain and its signed checkpoints.
    ///
    /// Fails when signed checkpoints exist (or the project has an audit key)
    /// but the audit key cannot be loaded, because the checkpoints then
    /// cannot be checked. Pass `--skip-checkpoints` to verify the hash chain
    /// only and knowingly leave the checkpoints (and any HMAC signatures
    /// that need the key) unverified.
    Verify {
        /// Path to ledger (defaults to .ta/goal-audit.jsonl).
        #[arg(long)]
        ledger: Option<String>,
        /// Do not verify signed checkpoints or key-dependent HMAC signatures;
        /// prints NOT VERIFIED. Use only when the audit key is unavailable and
        /// you accept that truncation or rewrite of the ledger goes undetected.
        #[arg(long)]
        skip_checkpoints: bool,
    },
    /// Sign the ledger's current head into the state directory (tamper evidence).
    ///
    /// Checkpoints are also recorded automatically every few entries when the
    /// project has an audit key. Use `--epoch` after a deliberate rewrite
    /// (`gc`) so the shorter ledger is accepted as the new baseline.
    Checkpoint {
        /// Mark this checkpoint as the start of a new epoch (a deliberate rewrite).
        #[arg(long)]
        epoch: bool,
        /// Create this project's audit key (in the state directory, never in
        /// the project) if it has none yet.
        #[arg(long)]
        create_key: bool,
        /// Path to ledger (defaults to .ta/goal-audit.jsonl).
        #[arg(long)]
        ledger: Option<String>,
    },
    /// Remove entries older than a retention period while preserving chain integrity.
    ///
    /// Needs a person (see `ta login`). The ledger is verified first (hash
    /// chain, signatures, signed checkpoints) and gc refuses to re-chain one
    /// that fails. Removed entries are written to a file under
    /// `goal-audit-archive/` next to the ledger before anything is deleted, and
    /// a signed epoch is recorded. A retention that would remove every entry is
    /// refused unless `--remove-all` is given.
    Gc {
        /// Remove entries older than this duration (e.g. "1y", "6m", "90d").
        #[arg(long, default_value = "1y")]
        older_than: String,
        /// Show what would be removed without making changes.
        #[arg(long)]
        dry_run: bool,
        /// Allow the retention to remove every entry (an empty ledger).
        #[arg(long)]
        remove_all: bool,
        /// Path to ledger (defaults to .ta/goal-audit.jsonl).
        #[arg(long)]
        ledger: Option<String>,
    },
    /// Migrate .ta/goal-history.jsonl entries to the goal audit ledger.
    Migrate {
        /// Path to source history file (defaults to .ta/goal-history.jsonl).
        #[arg(long)]
        history: Option<String>,
        /// Path to ledger (defaults to .ta/goal-audit.jsonl).
        #[arg(long)]
        ledger: Option<String>,
    },
}

#[derive(Debug, Clone, clap::ValueEnum)]
pub enum LedgerExportFormat {
    Jsonl,
    Csv,
}

#[derive(Debug, Clone, clap::ValueEnum)]
pub enum ExportFormat {
    Json,
}

pub fn execute(cmd: &AuditCommands, config: &GatewayConfig) -> anyhow::Result<()> {
    match cmd {
        AuditCommands::Verify { log } => {
            let path = log
                .as_ref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| config.audit_log.clone());

            if !path.exists() {
                println!("No audit log found at {}", path.display());
                return Ok(());
            }

            // Verify using the real hash-chain verification (recomputes hashes).
            match AuditLog::verify_chain(&path) {
                Ok(_) => {
                    let events = AuditLog::read_all(&path)?;
                    println!(
                        "Audit log verified: {} event(s), hash chain intact.",
                        events.len()
                    );
                }
                Err(ta_audit::AuditError::IntegrityViolation {
                    line,
                    expected,
                    actual,
                }) => {
                    println!("INTEGRITY VIOLATION at line {}:", line);
                    println!("  Expected previous_hash: {}", expected);
                    println!("  Actual previous_hash:   {}", actual);
                    println!();
                    println!("The audit log may have been tampered with.");
                    anyhow::bail!("Audit log integrity check failed");
                }
                Err(e) => return Err(e.into()),
            }
        }

        AuditCommands::Tail { log, n } => {
            let path = log
                .as_ref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| config.audit_log.clone());

            if !path.exists() {
                println!("No audit log found at {}", path.display());
                return Ok(());
            }

            let events = AuditLog::read_all(&path)?;
            let start = events.len().saturating_sub(*n);
            let recent = &events[start..];

            if recent.is_empty() {
                println!("No audit events.");
                return Ok(());
            }

            println!(
                "{:<26} {:<12} {:<14} TARGET",
                "TIMESTAMP", "AGENT", "ACTION"
            );
            println!("{}", "-".repeat(80));

            for event in recent {
                println!(
                    "{:<26} {:<12} {:<14} {}",
                    event.timestamp.format("%Y-%m-%d %H:%M:%S"),
                    event.agent_id,
                    format!("{:?}", event.action),
                    event.target_uri.as_deref().unwrap_or("-"),
                );
            }
        }

        AuditCommands::Show { goal_id, log } => {
            show_decision_trail(config, goal_id, log.as_deref())?;
        }

        AuditCommands::Export {
            goal_id,
            workflow_run,
            format,
            log,
        } => {
            if let Some(run_id) = workflow_run {
                let runs_dir = config.workspace_root.join(".ta").join("workflow-runs");
                super::governed_workflow::export_run_audit(&runs_dir, run_id)?;
            } else {
                let gid = goal_id.as_deref().ok_or_else(|| {
                    anyhow::anyhow!(
                        "Provide a goal ID or use --workflow-run <run-id>\n\
                         Examples:\n  \
                           ta audit export <goal-id>\n  \
                           ta audit export --workflow-run <run-id>"
                    )
                })?;
                export_audit(config, gid, format, log.as_deref())?;
            }
        }

        AuditCommands::Drift {
            agent_id,
            all,
            log,
            window,
        } => {
            execute_drift(config, agent_id.as_deref(), *all, log.as_deref(), *window)?;
        }

        AuditCommands::Baseline { agent_id, log } => {
            execute_baseline(config, agent_id, log.as_deref())?;
        }

        AuditCommands::VerifyAttestation {
            log,
            event_id,
            keys,
        } => {
            execute_verify_attestation(
                config,
                log.as_deref(),
                event_id.as_deref(),
                keys.as_deref(),
            )?;
        }

        AuditCommands::Ledger { command } => {
            execute_ledger(command, config)?;
        }

        AuditCommands::Messaging {
            log,
            provider,
            state,
            limit,
        } => {
            messaging_audit(
                config,
                log.as_deref(),
                provider.as_deref(),
                state.as_deref(),
                *limit,
            )?;
        }

        AuditCommands::Social {
            log,
            platform,
            state,
            limit,
        } => {
            social_audit(
                config,
                log.as_deref(),
                platform.as_deref(),
                state.as_deref(),
                *limit,
            )?;
        }

        AuditCommands::Telemetry { goal_id, log } => {
            show_telemetry(config, goal_id, log.as_deref())?;
        }

        AuditCommands::HumanVerify { command } => {
            execute_human_verify_audit(command, config)?;
        }
    }

    Ok(())
}

// ── Telemetry subcommand (v0.17.0.12.15) ──

fn show_telemetry(config: &GatewayConfig, goal_id: &str, log: Option<&str>) -> anyhow::Result<()> {
    let path = log
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.workspace_root.join(".ta/telemetry.jsonl"));
    let id = uuid::Uuid::parse_str(goal_id)
        .map_err(|e| anyhow::anyhow!("'{}' is not a valid goal ID (UUID): {}", goal_id, e))?;

    let meter = ta_decision::Meter::new(&path);
    let records = meter.query_by_goal(id).map_err(|e| {
        anyhow::anyhow!("Failed to read telemetry log at {}: {}", path.display(), e)
    })?;

    if records.is_empty() {
        println!(
            "No telemetry recorded for goal {} in {}.",
            goal_id,
            path.display()
        );
        return Ok(());
    }

    println!("Per-action telemetry for goal {}:\n", goal_id);
    for r in &records {
        println!(
            "  [{:?}] {} — recorded {}",
            r.action, r.label, r.recorded_at
        );
        if let Some(decision) = &r.decision {
            println!("    decision:   {:?}", decision);
        }
        if let Some(confidence) = r.confidence {
            println!("    confidence: {:.2}", confidence);
        }
        if let Some(risk_score) = r.risk_score {
            println!("    risk_score: {}", risk_score);
        }
        if r.cost_usd > 0.0 || r.input_tokens > 0 || r.output_tokens > 0 {
            println!(
                "    cost_usd:   {:.4}  (tokens in={} out={})",
                r.cost_usd, r.input_tokens, r.output_tokens
            );
        }
        if r.duration_secs > 0.0 {
            println!("    duration:   {:.2}s", r.duration_secs);
        }
        println!();
    }
    println!("{} action(s) total.", records.len());
    Ok(())
}

// ── HumanVerify red-team review subcommand (v0.17.0.12.27) ──

fn execute_human_verify_audit(
    cmd: &HumanVerifyAuditCommands,
    config: &GatewayConfig,
) -> anyhow::Result<()> {
    match cmd {
        HumanVerifyAuditCommands::Sample { sample, workload } => {
            let ta_bin = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("ta"));
            let pipeline = ta_mcp_gateway::verify_audit::HeadlessRedTeamPipeline::new(
                config.workspace_root.clone(),
                ta_bin,
            );
            let summary = ta_mcp_gateway::verify_audit::run_redteam_review(
                &config.workspace_root,
                &pipeline,
                *sample,
                workload.as_deref(),
            );

            if summary.reviewed == 0 && summary.errors.is_empty() {
                println!(
                    "No unreviewed auto-confirmed entries found in .ta/human-verify-audit.jsonl{}.",
                    workload
                        .as_deref()
                        .map(|w| format!(" for workload '{w}'"))
                        .unwrap_or_default()
                );
                return Ok(());
            }

            println!(
                "Red-team review: {} entr{} reviewed ({} confirmed correct, {} confirmed miss).",
                summary.reviewed,
                if summary.reviewed == 1 { "y" } else { "ies" },
                summary.confirmed_correct,
                summary.confirmed_miss
            );
            if summary.confirmed_miss > 0 {
                println!(
                    "  {} confirmed miss(es) appended to .ta/verify-failures.jsonl.",
                    summary.confirmed_miss
                );
            }
            for proposal in &summary.proposals {
                println!(
                    "\n[proposal] workload '{}': miss rate {:.0}% over {} reviewed entries exceeds \
                     the configured threshold.",
                    proposal.workload_type,
                    proposal.miss_rate * 100.0,
                    proposal.sample_size
                );
                println!(
                    "  current:  min_confidence={:.2} max_risk_score={}",
                    proposal.current_thresholds.min_confidence,
                    proposal.current_thresholds.max_risk_score
                );
                println!(
                    "  proposed: min_confidence={:.2} max_risk_score={}",
                    proposal.proposed_thresholds.min_confidence,
                    proposal.proposed_thresholds.max_risk_score
                );
                println!(
                    "  Not applied automatically. To adopt it, edit .ta/workflow.toml's \
                     [human_verify.{}] table by hand, or review it again later with \
                     `ta audit human-verify proposals`.",
                    proposal.workload_type
                );
            }
            for error in &summary.errors {
                println!("[warn] {error}");
            }
        }

        HumanVerifyAuditCommands::Metrics { workload } => {
            let metrics = ta_mcp_gateway::verify_audit::compute_metrics(&config.workspace_root);
            let filtered: Vec<_> = metrics
                .into_iter()
                .filter(|m| workload.as_deref().is_none_or(|w| m.workload_type == w))
                .collect();

            if filtered.is_empty() {
                println!(
                    "No ta_human_verify invocations recorded yet in \
                     .ta/human-verify-invocations.jsonl{}.",
                    workload
                        .as_deref()
                        .map(|w| format!(" for workload '{w}'"))
                        .unwrap_or_default()
                );
                return Ok(());
            }

            for m in &filtered {
                println!("workload_type: {}", m.workload_type);
                println!(
                    "  auto_confirm_rate:      {:.1}%  ({}/{} decisions)",
                    m.auto_confirm_rate * 100.0,
                    m.auto_confirm_count,
                    m.total_decisions
                );
                println!(
                    "  red_team_catch_rate:    {:.1}%  ({} confirmed miss / {} reviewed) [sampled]",
                    m.red_team_catch_rate * 100.0,
                    m.confirmed_miss_count,
                    m.reviewed_count
                );
                println!(
                    "  false_auto_confirm_rate: {:.1}%  ({} confirmed miss / {} auto-confirmed) [sampled]",
                    m.false_auto_confirm_rate * 100.0,
                    m.confirmed_miss_count,
                    m.auto_confirm_count
                );
                println!();
            }
        }

        HumanVerifyAuditCommands::Proposals => {
            let proposals =
                ta_mcp_gateway::verify_audit::load_all_proposals(&config.workspace_root);
            if proposals.is_empty() {
                println!(
                    "No threshold-tightening proposals recorded in \
                     .ta/verify-threshold-proposals.jsonl."
                );
                return Ok(());
            }
            for p in &proposals {
                println!(
                    "[{}] workload '{}': miss rate {:.0}% over {} reviewed entries",
                    p.generated_at,
                    p.workload_type,
                    p.miss_rate * 100.0,
                    p.sample_size
                );
                println!(
                    "  current:  min_confidence={:.2} max_risk_score={}",
                    p.current_thresholds.min_confidence, p.current_thresholds.max_risk_score
                );
                println!(
                    "  proposed: min_confidence={:.2} max_risk_score={}",
                    p.proposed_thresholds.min_confidence, p.proposed_thresholds.max_risk_score
                );
                println!(
                    "  Not applied automatically -- edit .ta/workflow.toml's \
                     [human_verify.{}] table by hand to adopt it.\n",
                    p.workload_type
                );
            }
        }
    }

    Ok(())
}

// ── Ledger subcommand (v0.14.6) ──

fn execute_ledger(cmd: &LedgerCommands, config: &GatewayConfig) -> anyhow::Result<()> {
    match cmd {
        LedgerCommands::Export {
            format,
            disposition,
            phase,
            agent,
            since,
            until,
            ledger,
        } => {
            ledger_export(
                config,
                format,
                LedgerExportParams {
                    disposition: disposition.as_deref(),
                    phase: phase.as_deref(),
                    agent: agent.as_deref(),
                    since: since.as_deref(),
                    until: until.as_deref(),
                    override_path: ledger.as_deref(),
                },
            )?;
        }

        LedgerCommands::Verify {
            ledger,
            skip_checkpoints,
        } => {
            ledger_verify(
                config,
                ledger.as_deref(),
                *skip_checkpoints,
                &mut std::io::stdout(),
            )?;
        }

        LedgerCommands::Checkpoint {
            epoch,
            create_key,
            ledger,
        } => {
            ledger_checkpoint(config, *epoch, *create_key, ledger.as_deref())?;
        }

        LedgerCommands::Gc {
            older_than,
            dry_run,
            remove_all,
            ledger,
        } => {
            if !*dry_run {
                super::human_auth::require_human_for("audit ledger gc")?;
            }
            ledger_gc(config, older_than, *dry_run, *remove_all, ledger.as_deref())?;
        }

        LedgerCommands::Migrate { history, ledger } => {
            ledger_migrate(config, history.as_deref(), ledger.as_deref())?;
        }
    }
    Ok(())
}

fn ledger_path(config: &GatewayConfig, override_path: Option<&str>) -> std::path::PathBuf {
    override_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| GoalAuditLedger::path_for(&config.workspace_root))
}

struct LedgerExportParams<'a> {
    disposition: Option<&'a str>,
    phase: Option<&'a str>,
    agent: Option<&'a str>,
    since: Option<&'a str>,
    until: Option<&'a str>,
    override_path: Option<&'a str>,
}

fn ledger_export(
    config: &GatewayConfig,
    format: &LedgerExportFormat,
    params: LedgerExportParams<'_>,
) -> anyhow::Result<()> {
    let LedgerExportParams {
        disposition,
        phase,
        agent,
        since,
        until,
        override_path,
    } = params;
    let path = ledger_path(config, override_path);

    if !path.exists() {
        println!("No goal audit ledger found at {}", path.display());
        println!("Ledger is populated as goals reach terminal states.");
        return Ok(());
    }

    let all = GoalAuditLedger::read_all(&path)?;

    let parsed_disp: Option<AuditDisposition> = disposition
        .map(|s| {
            s.parse::<AuditDisposition>()
                .map_err(|e| anyhow::anyhow!("Invalid disposition '{}': {}", s, e))
        })
        .transpose()?;

    let parsed_since = since
        .map(|s| {
            chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc())
                .or_else(|_| s.parse::<chrono::DateTime<chrono::Utc>>())
                .map_err(|e| anyhow::anyhow!("Invalid --since date '{}': {}", s, e))
        })
        .transpose()?;

    let parsed_until = until
        .map(|s| {
            chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map(|d| d.and_hms_opt(23, 59, 59).unwrap().and_utc())
                .or_else(|_| s.parse::<chrono::DateTime<chrono::Utc>>())
                .map_err(|e| anyhow::anyhow!("Invalid --until date '{}': {}", s, e))
        })
        .transpose()?;

    let filter = LedgerFilter {
        since: parsed_since,
        until: parsed_until,
        phase: phase.map(|s| s.to_string()),
        agent: agent.map(|s| s.to_string()),
        disposition: parsed_disp,
    };

    let entries: Vec<_> = all.iter().filter(|e| filter.matches(e)).collect();

    match format {
        LedgerExportFormat::Jsonl => {
            for entry in &entries {
                println!("{}", serde_json::to_string(entry)?);
            }
        }
        LedgerExportFormat::Csv => {
            println!(
                "goal_id,title,disposition,phase,agent,created_at,recorded_at,build_seconds,review_seconds,total_seconds,draft_id,artifact_count,lines_changed,denial_reason"
            );
            for entry in &entries {
                println!(
                    "{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                    entry.goal_id,
                    csv_escape(&entry.title),
                    entry.disposition,
                    entry.phase.as_deref().unwrap_or(""),
                    entry.agent,
                    entry.created_at.format("%Y-%m-%dT%H:%M:%SZ"),
                    entry.recorded_at.format("%Y-%m-%dT%H:%M:%SZ"),
                    entry.build_seconds,
                    entry.review_seconds,
                    entry.total_seconds,
                    entry.draft_id.map(|id| id.to_string()).unwrap_or_default(),
                    entry.artifact_count,
                    entry.lines_changed,
                    csv_escape(entry.denial_reason.as_deref().unwrap_or("")),
                );
            }
        }
    }

    eprintln!("{} entries exported.", entries.len());
    Ok(())
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// What `ledger verify` does about signed checkpoints.
enum CheckpointPlan {
    /// The user passed `--skip-checkpoints`.
    Skipped,
    /// A custom `--ledger` path: the project's checkpoints do not describe it.
    NotApplicable,
    /// Verify against the project's checkpoints.
    Check(ta_audit::checkpoint::CheckpointAccess),
}

fn ledger_verify(
    config: &GatewayConfig,
    override_path: Option<&str>,
    skip_checkpoints: bool,
    out: &mut impl std::io::Write,
) -> anyhow::Result<()> {
    let path = ledger_path(config, override_path);

    if !path.exists() {
        writeln!(out, "No goal audit ledger found at {}", path.display())?;
        return Ok(());
    }

    // Load the HMAC key if the project has one (high-security projects). It
    // lives in the state directory; an old in-project copy is refused with an
    // error that names `ta doctor --fix`.
    let hmac_key = ta_audit::AuditHmacKey::load_for_project(&config.workspace_root);

    let plan = if skip_checkpoints {
        CheckpointPlan::Skipped
    } else if override_path.is_some() {
        CheckpointPlan::NotApplicable
    } else {
        CheckpointPlan::Check(ta_audit::checkpoint::CheckpointSink::access_for_project(
            &config.workspace_root,
        ))
    };

    ledger_verify_with(&path, hmac_key, plan, out)
}

fn ledger_verify_with(
    path: &std::path::Path,
    hmac_key: Result<Option<ta_audit::AuditHmacKey>, ta_audit::AuditError>,
    plan: CheckpointPlan,
    out: &mut impl std::io::Write,
) -> anyhow::Result<()> {
    use ta_audit::checkpoint::CheckpointAccess;
    use ta_audit::verify_hmac_chain;

    let (hmac_key, hmac_key_error) = match hmac_key {
        Ok(Some(k)) => {
            writeln!(
                out,
                "HMAC key found ({}) - verifying signed hash chain.",
                k.path().display()
            )?;
            (Some(k), None)
        }
        Ok(None) => (None, None),
        Err(e) => (None, Some(e.to_string())),
    };

    // Use the extended chain verifier which also checks HMAC sigs.
    let results = verify_hmac_chain(path, hmac_key.as_ref())?;

    let mut hmac_failures = 0usize;
    let mut hash_failures = 0usize;

    for r in &results {
        if !r.hash_ok {
            hash_failures += 1;
            writeln!(
                out,
                "  HASH CHAIN BROKEN at line {} (goal {}): previous_hash mismatch",
                r.line, r.goal_id
            )?;
        }
        if let Some(false) = r.hmac_ok {
            hmac_failures += 1;
            writeln!(
                out,
                "  HMAC INVALID at line {} (goal {}): signature verification failed",
                r.line, r.goal_id
            )?;
        }
        if let Some(err) = &r.error {
            writeln!(out, "  PARSE ERROR at line {}: {}", r.line, err)?;
        }
    }

    if hash_failures > 0 || hmac_failures > 0 {
        writeln!(out)?;
        writeln!(
            out,
            "INTEGRITY VIOLATION: {} hash failure(s), {} HMAC failure(s).",
            hash_failures, hmac_failures
        )?;
        writeln!(out, "The goal audit ledger may have been tampered with.")?;
        anyhow::bail!("Goal audit ledger integrity check failed");
    }

    let mut not_verified = false;

    // The audit key exists in some form but could not be loaded, so HMAC
    // signatures cannot be checked. Fail closed unless the user opted out.
    if let Some(reason) = &hmac_key_error {
        if !matches!(plan, CheckpointPlan::Skipped) {
            anyhow::bail!(
                "cannot verify the ledger's HMAC signatures: the audit signing key could not \
                 be loaded ({reason}). Restore the key from a backup, or, if it is lost for \
                 good, remove any corrupt key file and create a new one with \
                 `ta audit ledger checkpoint --create-key`. To verify only the hash chain and \
                 knowingly leave signatures unchecked, re-run with `--skip-checkpoints`."
            );
        }
        writeln!(
            out,
            "NOT VERIFIED: HMAC signatures were not checked because the audit key could not be \
             loaded ({reason})."
        )?;
        not_verified = true;
    }

    // Signed checkpoints (CR-42): detect truncation and rewrites even when an
    // attacker recomputed the whole unsigned chain.
    match plan {
        CheckpointPlan::Skipped => {
            writeln!(
                out,
                "NOT VERIFIED: signed checkpoints were skipped (--skip-checkpoints). Truncation \
                 or rewriting of the ledger would not be detected by this run."
            )?;
            not_verified = true;
        }
        CheckpointPlan::NotApplicable | CheckpointPlan::Check(CheckpointAccess::NotConfigured) => {}
        CheckpointPlan::Check(CheckpointAccess::KeyUnavailable(u)) => {
            anyhow::bail!("{}", u.explain());
        }
        CheckpointPlan::Check(CheckpointAccess::Ready(sink)) => {
            let report = sink.verify(path)?;
            if !report.ok() {
                writeln!(out)?;
                for p in &report.problems {
                    writeln!(out, "  CHECKPOINT VIOLATION: {p}")?;
                }
                anyhow::bail!(
                    "Goal audit ledger failed signed-checkpoint verification ({} problem(s)); \
                     checkpoints are in {}",
                    report.problems.len(),
                    sink.checkpoints_path().display()
                );
            }
            writeln!(
                out,
                "{} signed checkpoint(s) verified against the ledger.",
                report.verified
            )?;
        }
    }

    let hmac_str = if hmac_key.is_some() {
        format!(
            " + {} HMAC signature(s) verified",
            results.iter().filter(|r| r.hmac_ok == Some(true)).count()
        )
    } else {
        String::new()
    };

    writeln!(
        out,
        "Goal audit ledger verified: {} entries, hash chain intact{}.{}",
        results.len(),
        hmac_str,
        if not_verified {
            " Signed checks above are NOT VERIFIED."
        } else {
            ""
        },
    )?;

    Ok(())
}

fn parse_retention_duration(s: &str) -> anyhow::Result<chrono::Duration> {
    let s = s.trim();
    if let Some(years) = s.strip_suffix('y') {
        let n: i64 = years
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid duration: {}", s))?;
        Ok(chrono::Duration::days(n * 365))
    } else if let Some(months) = s.strip_suffix('m') {
        let n: i64 = months
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid duration: {}", s))?;
        Ok(chrono::Duration::days(n * 30))
    } else if let Some(days) = s.strip_suffix('d') {
        let n: i64 = days
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid duration: {}", s))?;
        Ok(chrono::Duration::days(n))
    } else {
        anyhow::bail!("Duration must end with 'y' (years), 'm' (months), or 'd' (days). Examples: 1y, 6m, 90d")
    }
}

fn ledger_checkpoint(
    config: &GatewayConfig,
    epoch: bool,
    create_key: bool,
    override_path: Option<&str>,
) -> anyhow::Result<()> {
    let path = ledger_path(config, override_path);
    if create_key {
        let key = ta_audit::AuditHmacKey::load_or_generate_for_project(&config.workspace_root)?;
        println!("Audit key ready at {}.", key.path().display());
    }
    if !path.exists() {
        anyhow::bail!(
            "no goal audit ledger at {}; nothing to checkpoint. Run a goal first, or pass --ledger.",
            path.display()
        );
    }
    let Some(sink) = ta_audit::checkpoint::CheckpointSink::for_project(&config.workspace_root)
    else {
        anyhow::bail!(
            "this project has no audit key, so there is nothing to sign checkpoints with. Create \
             one with `ta audit ledger checkpoint --create-key` (the key is kept in the state \
             directory, not in the project), then retry."
        );
    };
    let cp = sink.record(&path, epoch)?;
    println!(
        "Recorded signed checkpoint #{} covering {} ledger entries{}.",
        cp.seq,
        cp.entries,
        if epoch { " (new epoch)" } else { "" }
    );
    println!("  Stored in: {}", sink.checkpoints_path().display());
    Ok(())
}

/// Where `ledger gc` keeps the entries it removes: `goal-audit-archive/` next
/// to the ledger, one file per run.
fn gc_archive_path(
    ledger: &std::path::Path,
    now: chrono::DateTime<chrono::Utc>,
) -> std::path::PathBuf {
    let stem = ledger
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "goal-audit".to_string());
    ledger
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("goal-audit-archive")
        .join(format!("{stem}-{}.jsonl", now.format("%Y%m%dT%H%M%SZ")))
}

/// Write the entries about to be removed, exactly as they were recorded (their
/// original `previous_hash` included), and flush them to disk.
fn write_gc_archive(
    archive: &std::path::Path,
    removed: &[ta_audit::AuditEntry],
) -> anyhow::Result<()> {
    use std::io::Write;
    let dir = archive.parent().expect("archive path has a directory");
    std::fs::create_dir_all(dir).map_err(|e| {
        anyhow::anyhow!(
            "could not create the archive directory {} ({e}); nothing was removed. Check \
             permissions and free disk space, then re-run `ta audit ledger gc`.",
            dir.display()
        )
    })?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(archive)
        .map_err(|e| {
            anyhow::anyhow!(
                "could not create the archive file {} ({e}); nothing was removed. Check \
                 permissions and free disk space, then re-run `ta audit ledger gc`.",
                archive.display()
            )
        })?;
    for entry in removed {
        serde_json::to_writer(&mut file, entry)?;
        file.write_all(b"\n")?;
    }
    file.sync_all().map_err(|e| {
        anyhow::anyhow!(
            "could not flush the archive file {} to disk ({e}); nothing was removed.",
            archive.display()
        )
    })?;
    Ok(())
}

fn ledger_gc(
    config: &GatewayConfig,
    older_than: &str,
    dry_run: bool,
    remove_all: bool,
    override_path: Option<&str>,
) -> anyhow::Result<()> {
    let path = ledger_path(config, override_path);

    if !path.exists() {
        println!("No goal audit ledger found at {}", path.display());
        return Ok(());
    }

    let retention = parse_retention_duration(older_than)?;
    let now = chrono::Utc::now();
    let cutoff = now - retention;

    // Re-chaining rewrites every hash, so a ledger that is already broken
    // would come out looking intact. Verify first (hash chain, signatures and
    // signed checkpoints) and refuse to touch one that fails.
    let mut verify_report = Vec::new();
    if let Err(e) = ledger_verify(config, override_path, false, &mut verify_report) {
        let report = String::from_utf8_lossy(&verify_report);
        anyhow::bail!(
            "refusing to gc the goal audit ledger {}: it failed verification, so re-chaining \
             it would make the damage look like it never happened. Nothing was changed.\n{}{e:#}\n\
             Run `ta audit ledger verify` to see the details, keep a copy of the ledger as \
             evidence, and find out why it no longer verifies. gc works again once \
             `ta audit ledger verify` passes.",
            path.display(),
            if report.trim().is_empty() {
                String::new()
            } else {
                format!("{}\n", report.trim_end())
            },
        );
    }

    let all = GoalAuditLedger::read_all(&path)?;
    let (retain, remove): (Vec<_>, Vec<_>) = all.into_iter().partition(|e| e.recorded_at >= cutoff);

    if remove.is_empty() {
        println!("No entries older than {}. Nothing to remove.", older_than);
        return Ok(());
    }

    if retain.is_empty() && !remove_all {
        anyhow::bail!(
            "refusing to gc {}: `--older-than {older_than}` covers all {} entries and would \
             leave an empty ledger. Nothing was changed. Choose a longer retention such as \
             `--older-than 90d`, or pass `--remove-all` to empty the ledger on purpose (the \
             removed entries are archived first).",
            path.display(),
            remove.len()
        );
    }

    let archive = gc_archive_path(&path, now);
    if dry_run {
        println!(
            "[dry-run] Would remove {} entries (recorded before {}).",
            remove.len(),
            cutoff.format("%Y-%m-%d")
        );
        println!("[dry-run] Would retain {} entries.", retain.len());
        println!(
            "[dry-run] Would archive the removed entries to {}.",
            archive.display()
        );
        return Ok(());
    }

    // The removed entries are kept before anything is deleted.
    write_gc_archive(&archive, &remove)?;
    println!(
        "Archived {} removed entries to {}.",
        remove.len(),
        archive.display()
    );

    // Rewrite ledger with only retained entries (re-chains hashes).
    // Write to a temp file first, then rename atomically.
    let tmp_path = path.with_extension("jsonl.tmp");
    // A temp file left by an interrupted run would be appended to.
    match std::fs::remove_file(&tmp_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => anyhow::bail!(
            "could not clear the leftover temp file {} ({e}); the ledger was not changed \
             (the removed entries are archived at {}). Delete that file and re-run.",
            tmp_path.display(),
            archive.display()
        ),
    }
    {
        let mut ledger = GoalAuditLedger::open(&tmp_path)?;
        for mut entry in retain.clone() {
            entry.previous_hash = None; // will be set by append
            ledger.append(&mut entry)?;
        }
    }
    std::fs::rename(&tmp_path, &path)?;

    println!(
        "Removed {} entries older than {} (before {}).",
        remove.len(),
        older_than,
        cutoff.format("%Y-%m-%d")
    );
    println!("Retained {} entries. Chain re-anchored.", retain.len());

    // The rewrite is deliberate: record a signed epoch so the shorter ledger
    // is the new baseline rather than looking like tampering.
    if override_path.is_none() {
        if let Some(sink) =
            ta_audit::checkpoint::CheckpointSink::for_project(&config.workspace_root)
        {
            match sink.record(&path, true) {
                Ok(cp) => println!(
                    "Recorded signed epoch checkpoint #{} for the re-anchored ledger.",
                    cp.seq
                ),
                Err(e) => anyhow::bail!(
                    "the ledger was rewritten and {} entries archived at {}, but the signed \
                     epoch checkpoint could not be recorded ({e}); `ta audit ledger verify` \
                     will report the shorter ledger until it is. Run `ta audit ledger \
                     checkpoint --epoch` to finish.",
                    remove.len(),
                    archive.display()
                ),
            }
        }
    }
    Ok(())
}

fn ledger_migrate(
    config: &GatewayConfig,
    history_override: Option<&str>,
    ledger_override: Option<&str>,
) -> anyhow::Result<()> {
    let history_path = history_override
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.workspace_root.join(".ta").join("goal-history.jsonl"));

    let ledger_path = ledger_path(config, ledger_override);

    if !history_path.exists() {
        println!(
            "No goal history file found at {}. Nothing to migrate.",
            history_path.display()
        );
        return Ok(());
    }

    // Load existing ledger IDs to skip already-migrated entries.
    let existing_ids: std::collections::HashSet<uuid::Uuid> = if ledger_path.exists() {
        GoalAuditLedger::read_all(&ledger_path)?
            .into_iter()
            .map(|e| e.goal_id)
            .collect()
    } else {
        std::collections::HashSet::new()
    };

    let mut ledger = GoalAuditLedger::open(&ledger_path)?;
    let count = ta_audit::migrate_from_history(&history_path, &mut ledger, &existing_ids)?;

    if count == 0 {
        println!("All entries already migrated (or history file is empty).");
    } else {
        println!(
            "Migrated {} entries from {} to {}.",
            count,
            history_path.display(),
            ledger_path.display()
        );
    }

    Ok(())
}

// ── Drift subcommand (v0.4.2) ──

fn baselines_dir(config: &GatewayConfig) -> std::path::PathBuf {
    config.workspace_root.join(".ta").join("baselines")
}

/// Load draft package summaries from the pr_packages directory.
fn load_draft_summaries(config: &GatewayConfig) -> anyhow::Result<Vec<DraftSummary>> {
    let dir = &config.pr_packages_dir;
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut summaries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            if let Ok(data) = std::fs::read_to_string(&path) {
                if let Ok(pkg) = serde_json::from_str::<ta_changeset::DraftPackage>(&data) {
                    let rejected = matches!(pkg.status, ta_changeset::DraftStatus::Denied { .. });
                    let dep_count = pkg
                        .changes
                        .artifacts
                        .iter()
                        .filter(|a| ta_audit::drift::is_dependency_file(&a.resource_uri))
                        .count();
                    summaries.push(DraftSummary {
                        agent_id: pkg.agent_identity.agent_id,
                        artifact_count: pkg.changes.artifacts.len(),
                        risk_score: pkg.risk.risk_score,
                        rejected,
                        dependency_artifact_count: dep_count,
                    });
                }
            }
        }
    }
    Ok(summaries)
}

fn execute_drift(
    config: &GatewayConfig,
    agent_id: Option<&str>,
    all: bool,
    log_path: Option<&str>,
    window: usize,
) -> anyhow::Result<()> {
    let store = BaselineStore::new(baselines_dir(config));

    // Determine which agents to report on.
    let agents: Vec<String> = if all {
        store.list_agents()?
    } else if let Some(id) = agent_id {
        vec![id.to_string()]
    } else {
        anyhow::bail!("Provide an agent ID or use --all");
    };

    if agents.is_empty() {
        println!("No baselines found. Run `ta audit baseline <agent-id>` first.");
        return Ok(());
    }

    // Load audit events.
    let audit_path = log_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.audit_log.clone());
    let events = if audit_path.exists() {
        AuditLog::read_all(&audit_path)?
    } else {
        Vec::new()
    };

    // Load draft summaries.
    let drafts = load_draft_summaries(config)?;

    for agent in &agents {
        let baseline = match store.load(agent)? {
            Some(b) => b,
            None => {
                println!(
                    "{}: no baseline found (run `ta audit baseline {}`)",
                    agent, agent
                );
                continue;
            }
        };

        let report = ta_audit::drift::compute_drift(&baseline, &events, &drafts, window);

        println!("Drift report for {}", agent);
        println!("{}", "=".repeat(50));
        println!(
            "Baseline: {} goals, computed {}",
            baseline.goal_count,
            baseline.computed_at.format("%Y-%m-%d %H:%M"),
        );
        println!("Window: {} recent goals", window);
        println!(
            "Overall: {}",
            match report.overall_severity {
                DriftSeverity::Normal => "NORMAL — no significant drift",
                DriftSeverity::Warning => "WARNING — notable behavioral changes",
                DriftSeverity::Alert => "ALERT — significant behavioral divergence",
            }
        );

        if report.findings.is_empty() {
            println!("  No drift signals detected.");
        } else {
            println!();
            for finding in &report.findings {
                let icon = match finding.severity {
                    DriftSeverity::Normal => " ",
                    DriftSeverity::Warning => "!",
                    DriftSeverity::Alert => "X",
                };
                println!("[{}] {:?}: {}", icon, finding.signal, finding.description);
                if let (Some(bv), Some(cv)) = (finding.baseline_value, finding.current_value) {
                    println!("    baseline={:.2}  current={:.2}", bv, cv);
                }
            }
        }
        println!();
    }

    Ok(())
}

fn execute_baseline(
    config: &GatewayConfig,
    agent_id: &str,
    log_path: Option<&str>,
) -> anyhow::Result<()> {
    let audit_path = log_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.audit_log.clone());

    let events = if audit_path.exists() {
        AuditLog::read_all(&audit_path)?
    } else {
        Vec::new()
    };
    let drafts = load_draft_summaries(config)?;

    let baseline = ta_audit::drift::compute_baseline(agent_id, &events, &drafts);

    let store = BaselineStore::new(baselines_dir(config));
    store.save(&baseline)?;

    println!("Baseline stored for {}", agent_id);
    println!("  Goals in sample: {}", baseline.goal_count);
    println!("  Resource patterns: {}", baseline.resource_patterns.len());
    println!("  Avg artifact count: {:.1}", baseline.avg_artifact_count);
    println!("  Avg risk score: {:.1}", baseline.avg_risk_score);
    println!(
        "  Escalation rate: {:.1}%",
        baseline.escalation_rate * 100.0
    );
    println!("  Rejection rate: {:.1}%", baseline.rejection_rate * 100.0);
    println!(
        "  Stored at: {}",
        baselines_dir(config)
            .join(format!("{}.json", agent_id))
            .display()
    );

    Ok(())
}

// ── Existing subcommands ──

/// Filter events related to a specific goal.
fn events_for_goal(events: &[AuditEvent], goal_id: &str) -> Vec<AuditEvent> {
    events
        .iter()
        .filter(|e| {
            // Check agent_id or metadata for goal reference.
            e.agent_id.contains(goal_id)
                || e.target_uri
                    .as_deref()
                    .map(|u| u.contains(goal_id))
                    .unwrap_or(false)
                || {
                    // Check metadata for goal_id reference.
                    let meta = e.metadata.to_string();
                    meta.contains(goal_id)
                }
        })
        .cloned()
        .collect()
}

/// Display the decision trail for a goal with reasoning (v0.3.3).
fn show_decision_trail(
    config: &GatewayConfig,
    goal_id: &str,
    log_path: Option<&str>,
) -> anyhow::Result<()> {
    let path = log_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.audit_log.clone());

    if !path.exists() {
        println!("No audit log found at {}", path.display());
        return Ok(());
    }

    let all_events = AuditLog::read_all(&path)?;
    let events = events_for_goal(&all_events, goal_id);

    if events.is_empty() {
        // Show all events if no goal-specific filter matches — the goal_id
        // might be a prefix or might match the draft package instead.
        println!("No events found for goal {}.", goal_id);
        println!();
        println!(
            "Showing all {} events with decision reasoning:",
            all_events.len()
        );

        let reasoned: Vec<_> = all_events
            .iter()
            .filter(|e| e.reasoning.is_some())
            .collect();
        if reasoned.is_empty() {
            println!("  No events have decision reasoning attached.");
            println!("  Reasoning is captured during policy evaluation (v0.3.3).");
        } else {
            print_events_with_reasoning(&reasoned);
        }
        return Ok(());
    }

    println!("Decision trail for goal {}", goal_id);
    println!("{}", "=".repeat(60));
    println!("{} event(s) found", events.len());
    println!();

    let event_refs: Vec<&AuditEvent> = events.iter().collect();
    print_events_with_reasoning(&event_refs);

    // Count events with reasoning.
    let reasoning_count = events.iter().filter(|e| e.reasoning.is_some()).count();
    println!();
    println!(
        "Summary: {} total events, {} with decision reasoning",
        events.len(),
        reasoning_count
    );

    Ok(())
}

/// Print events with their reasoning details.
fn print_events_with_reasoning(events: &[&AuditEvent]) {
    for event in events {
        println!(
            "[{}] {:?} by {}",
            event.timestamp.format("%Y-%m-%d %H:%M:%S"),
            event.action,
            event.agent_id,
        );
        if let Some(target) = &event.target_uri {
            println!("  Target: {}", target);
        }
        if let Some(reasoning) = &event.reasoning {
            println!("  Rationale: {}", reasoning.rationale);
            if !reasoning.applied_principles.is_empty() {
                println!("  Principles: {}", reasoning.applied_principles.join(", "));
            }
            for (i, alt) in reasoning.alternatives.iter().enumerate() {
                println!(
                    "  Alternative {}: {} (rejected: {}{})",
                    i + 1,
                    alt.description,
                    alt.rejected_reason,
                    alt.score
                        .map(|s| format!(", score: {:.2}", s))
                        .unwrap_or_default(),
                );
            }
        }
        println!();
    }
}

// ── VerifyAttestation subcommand (v0.14.1) ──

fn execute_verify_attestation(
    config: &GatewayConfig,
    log_path: Option<&str>,
    event_id: Option<&str>,
    keys_path: Option<&str>,
) -> anyhow::Result<()> {
    let path = log_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.audit_log.clone());

    if !path.exists() {
        println!("No audit log found at {}", path.display());
        return Ok(());
    }

    let keys_dir = keys_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.workspace_root.join(".ta").join("keys"));

    // Verification only reads a key. It must never create one: a freshly
    // generated key could not have signed anything in the log, and writing
    // key material from a read-only command is surprising.
    let backend = SoftwareAttestationBackend::load(&keys_dir).map_err(|e| match e {
        ta_audit::AttestationError::KeyMissing { path } => anyhow::anyhow!(
            "No attestation signing key found at {} (looked in keys directory {}). \
             `ta audit verify-attestation` only reads an existing key and never creates one. \
             The key is created when audit signing is enabled: set `attestation = true` under \
             `[audit]` in .ta/workflow.toml and start TA (for example run a goal), then verify \
             again. If the key lives elsewhere, pass its directory with `--keys <dir>`.",
            path.display(),
            keys_dir.display()
        ),
        other => anyhow::anyhow!(
            "Failed to load attestation key from {}: {}",
            keys_dir.display(),
            other
        ),
    })?;

    let events = AuditLog::read_all(&path)?;
    let events_to_check: Vec<&AuditEvent> = if let Some(id) = event_id {
        events
            .iter()
            .filter(|e| e.event_id.to_string().starts_with(id))
            .collect()
    } else {
        events.iter().collect()
    };

    if events_to_check.is_empty() {
        println!("No events found.");
        return Ok(());
    }

    let mut signed = 0usize;
    let mut valid = 0usize;
    let mut invalid = 0usize;
    let mut unsigned = 0usize;

    println!("{:<36}  {:<16}  STATUS", "EVENT ID", "BACKEND");
    println!("{}", "-".repeat(70));

    for event in &events_to_check {
        if let Some(record) = &event.attestation {
            signed += 1;
            // Reconstruct canonical payload: event JSON with attestation = None.
            let mut canonical_event = (*event).clone();
            canonical_event.attestation = None;
            let canonical = serde_json::to_string(&canonical_event)?;

            match backend.verify(canonical.as_bytes(), record) {
                Ok(true) => {
                    valid += 1;
                    println!(
                        "{:<36}  {:<16}  OK (key: {})",
                        event.event_id, record.backend, record.key_fingerprint
                    );
                }
                Ok(false) => {
                    invalid += 1;
                    println!(
                        "{:<36}  {:<16}  INVALID SIGNATURE",
                        event.event_id, record.backend
                    );
                }
                Err(e) => {
                    invalid += 1;
                    println!(
                        "{:<36}  {:<16}  ERROR: {}",
                        event.event_id, record.backend, e
                    );
                }
            }
        } else {
            unsigned += 1;
            if event_id.is_some() {
                // Only show unsigned events if explicitly requested by ID.
                println!("{:<36}  {:<16}  unsigned", event.event_id, "-");
            }
        }
    }

    println!();
    println!(
        "Summary: {} signed ({} valid, {} invalid), {} unsigned",
        signed, valid, invalid, unsigned
    );

    if invalid > 0 {
        anyhow::bail!(
            "{} event(s) failed attestation verification — audit log may have been tampered with",
            invalid
        );
    }

    Ok(())
}

/// Export audit data for compliance reporting (v0.3.3).
fn export_audit(
    config: &GatewayConfig,
    goal_id: &str,
    _format: &ExportFormat,
    log_path: Option<&str>,
) -> anyhow::Result<()> {
    let path = log_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.audit_log.clone());

    if !path.exists() {
        anyhow::bail!("No audit log found at {}", path.display());
    }

    let all_events = AuditLog::read_all(&path)?;
    let events = events_for_goal(&all_events, goal_id);

    // Build structured export.
    let export = serde_json::json!({
        "export_version": "1.0.0",
        "goal_id": goal_id,
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "total_events": events.len(),
        "events_with_reasoning": events.iter().filter(|e| e.reasoning.is_some()).count(),
        "standards_alignment": {
            "iso_42001": "Decision processes documented with rationale (A.6.2.3)",
            "ieee_7001": "Autonomous system decisions explainable to stakeholders",
            "nist_ai_rmf": "MAP 1.1 (purpose documentation), GOVERN 1.3 (decision documentation)"
        },
        "events": events,
    });

    println!("{}", serde_json::to_string_pretty(&export)?);

    Ok(())
}

// ── Messaging audit (v0.15.9) ──────────────────────────────────────────────

/// Print the messaging draft audit log.
fn messaging_audit(
    config: &GatewayConfig,
    log_path: Option<&str>,
    provider_filter: Option<&str>,
    state_filter: Option<&str>,
    limit: usize,
) -> anyhow::Result<()> {
    let path = log_path.map(std::path::PathBuf::from).unwrap_or_else(|| {
        config
            .workspace_root
            .join(".ta")
            .join("messaging-audit.jsonl")
    });

    let log = MessagingAuditLog::at(&path);
    let mut records = log.read_all().map_err(|e| {
        anyhow::anyhow!(
            "Failed to read messaging audit log at {}: {}",
            path.display(),
            e
        )
    })?;

    if records.is_empty() {
        println!("No messaging audit records found.");
        if !path.exists() {
            println!("(Log file does not exist yet: {})", path.display());
            println!("Records are written when a MessagingAdapter creates a draft.");
        }
        return Ok(());
    }

    // Apply filters.
    if let Some(prov) = provider_filter {
        records.retain(|r| r.provider.eq_ignore_ascii_case(prov));
    }
    if let Some(st) = state_filter {
        records.retain(|r| r.state.to_string().eq_ignore_ascii_case(st));
    }

    // Apply limit (most recent first).
    if limit > 0 && records.len() > limit {
        records = records.into_iter().rev().take(limit).rev().collect();
    }

    if records.is_empty() {
        println!("No records match the specified filters.");
        return Ok(());
    }

    println!(
        "{:<30}  {:<10}  {:<30}  {:<40}  {:<10}  created_at",
        "draft_id", "provider", "to", "subject", "state"
    );
    println!("{}", "─".repeat(140usize));

    for r in &records {
        let draft_id = if r.draft_id.len() > 28 {
            format!("{}…", &r.draft_id[..27])
        } else {
            r.draft_id.clone()
        };
        let to = if r.to.len() > 28 {
            format!("{}…", &r.to[..27])
        } else {
            r.to.clone()
        };
        let subject = if r.subject.len() > 38 {
            format!("{}…", &r.subject[..37])
        } else {
            r.subject.clone()
        };
        println!(
            "{:<30}  {:<10}  {:<30}  {:<40}  {:<10}  {}",
            draft_id, r.provider, to, subject, r.state, r.created_at
        );
    }

    println!();
    println!("{} draft record(s)", records.len());

    Ok(())
}

// ── Social audit (v0.15.12) ────────────────────────────────────────────────

/// Print the social media draft audit log.
fn social_audit(
    config: &GatewayConfig,
    log_path: Option<&str>,
    platform_filter: Option<&str>,
    state_filter: Option<&str>,
    limit: usize,
) -> anyhow::Result<()> {
    let path = log_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| config.workspace_root.join(".ta").join("social-audit.jsonl"));

    let log = SocialAuditLog::at(&path);
    let mut records = log.read_all().map_err(|e| {
        anyhow::anyhow!(
            "Failed to read social audit log at {}: {}",
            path.display(),
            e
        )
    })?;

    if records.is_empty() {
        println!("No social audit records found.");
        if !path.exists() {
            println!("(Log file does not exist yet: {})", path.display());
            println!("Records are written when a SocialAdapter creates a draft or scheduled post.");
        }
        return Ok(());
    }

    // Apply filters.
    if let Some(plat) = platform_filter {
        records.retain(|r| r.platform.eq_ignore_ascii_case(plat));
    }
    if let Some(st) = state_filter {
        records.retain(|r| r.state.to_string().eq_ignore_ascii_case(st));
    }

    // Apply limit (most recent first).
    if limit > 0 && records.len() > limit {
        records = records.into_iter().rev().take(limit).rev().collect();
    }

    if records.is_empty() {
        println!("No records match the specified filters.");
        return Ok(());
    }

    println!(
        "{:<32}  {:<10}  {:<16}  {:<35}  {:<11}  created_at",
        "post_id", "platform", "handle", "body_preview", "state"
    );
    println!("{}", "─".repeat(130usize));

    for r in &records {
        let post_id = if r.post_id.len() > 30 {
            format!("{}…", &r.post_id[..29])
        } else {
            r.post_id.clone()
        };
        let handle = if r.handle.len() > 14 {
            format!("{}…", &r.handle[..13])
        } else {
            r.handle.clone()
        };
        let preview = if r.body_preview.len() > 33 {
            format!("{}…", &r.body_preview[..32])
        } else {
            r.body_preview.clone()
        };
        let approved_marker = if r.manually_approved { " ✓" } else { "" };
        println!(
            "{:<32}  {:<10}  {:<16}  {:<35}  {:<11}  {}{}",
            post_id, r.platform, handle, preview, r.state, r.created_at, approved_marker
        );
    }

    println!();
    println!("{} social post record(s)", records.len());

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ta_decision::{ActionKind, ActionRecord, Decision, Meter};
    use uuid::Uuid;

    #[test]
    fn show_telemetry_reports_recorded_actions() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let goal_id = Uuid::new_v4();

        let meter = Meter::new(config.workspace_root.join(".ta/telemetry.jsonl"));
        meter
            .record(
                &ActionRecord::new(goal_id, ActionKind::Decision, "draft apply gate")
                    .with_confidence(0.9)
                    .with_risk_score(10)
                    .with_decision(Decision::Commit),
            )
            .unwrap();

        show_telemetry(&config, &goal_id.to_string(), None).unwrap();
    }

    #[test]
    fn show_telemetry_handles_no_records() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        show_telemetry(&config, &Uuid::new_v4().to_string(), None).unwrap();
    }

    #[test]
    fn show_telemetry_rejects_invalid_goal_id() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let err = show_telemetry(&config, "not-a-uuid", None).unwrap_err();
        assert!(err.to_string().contains("not a valid goal ID"));
    }

    // ── HumanVerify red-team review subcommand (v0.17.0.12.27) ──
    // Observability Mandate: an empty project must not crash, and must say
    // clearly that nothing has been recorded yet.

    #[test]
    fn human_verify_metrics_on_empty_project_does_not_crash() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        execute_human_verify_audit(
            &HumanVerifyAuditCommands::Metrics { workload: None },
            &config,
        )
        .unwrap();
    }

    // ── ledger verify with signed checkpoints ──

    /// A project with a keyed ledger long enough to have a signed checkpoint.
    /// Returns the project, its config, and the audit key's file path.
    fn project_with_checkpoint() -> (tempfile::TempDir, GatewayConfig, std::path::PathBuf) {
        use ta_audit::{AuditEntry, AuditHmacKey, GoalAuditLedger};
        let project = tempfile::tempdir().unwrap();
        AuditHmacKey::load_or_generate_for_project(project.path()).unwrap();
        let path = GoalAuditLedger::path_for(project.path());
        let mut ledger = GoalAuditLedger::open(&path).unwrap();
        for i in 0..(ta_audit::checkpoint::CHECKPOINT_EVERY + 2) {
            let mut e = AuditEntry::abandoned(Uuid::new_v4(), &format!("g{i}"), "a", None);
            ledger.append(&mut e).unwrap();
        }
        let key = AuditHmacKey::load_for_project(project.path())
            .unwrap()
            .unwrap()
            .path()
            .to_path_buf();
        let config = GatewayConfig::for_project(project.path());
        (project, config, key)
    }

    fn verify_output(
        config: &GatewayConfig,
        skip_checkpoints: bool,
    ) -> (anyhow::Result<()>, String) {
        let mut out = Vec::new();
        let result = ledger_verify(config, None, skip_checkpoints, &mut out);
        (result, String::from_utf8(out).unwrap())
    }

    #[test]
    fn ledger_verify_checks_signed_checkpoints_when_the_key_loads() {
        let (_project, config, _key) = project_with_checkpoint();
        let (result, out) = verify_output(&config, false);
        result.unwrap();
        assert!(out.contains("1 signed checkpoint(s) verified"), "{out}");
        assert!(!out.contains("NOT VERIFIED"), "{out}");
    }

    #[test]
    fn ledger_verify_fails_when_checkpoints_exist_but_the_key_is_missing() {
        let (_project, config, key) = project_with_checkpoint();
        std::fs::remove_file(&key).unwrap();
        let (result, _out) = verify_output(&config, false);
        let err = result.unwrap_err().to_string();
        assert!(err.contains("audit-key"), "names the key: {err}");
        assert!(
            err.contains("audit-checkpoints.jsonl"),
            "names the checkpoints: {err}"
        );
        assert!(err.contains("--create-key"), "says how to fix: {err}");
        assert!(
            err.contains("--skip-checkpoints"),
            "names the opt-out: {err}"
        );
    }

    #[test]
    fn ledger_verify_fails_when_checkpoints_exist_but_the_key_is_unreadable() {
        let (_project, config, key) = project_with_checkpoint();
        std::fs::write(&key, "not-a-key").unwrap();
        let (result, _out) = verify_output(&config, false);
        let err = result.unwrap_err().to_string();
        assert!(err.contains("wrong length"), "says what failed: {err}");
        assert!(
            err.contains("--skip-checkpoints"),
            "names the opt-out: {err}"
        );
    }

    #[test]
    fn ledger_verify_skip_checkpoints_succeeds_and_says_not_verified() {
        let (_project, config, key) = project_with_checkpoint();
        std::fs::remove_file(&key).unwrap();
        let (result, out) = verify_output(&config, true);
        result.unwrap();
        assert!(out.contains("NOT VERIFIED: signed checkpoints"), "{out}");
        assert!(out.contains("hash chain intact"), "{out}");
    }

    #[test]
    fn ledger_verify_skip_checkpoints_with_an_unreadable_key_reports_both_gaps() {
        let (_project, config, key) = project_with_checkpoint();
        std::fs::write(&key, "not-a-key").unwrap();
        let (result, out) = verify_output(&config, true);
        result.unwrap();
        assert!(out.contains("NOT VERIFIED: HMAC signatures"), "{out}");
        assert!(out.contains("NOT VERIFIED: signed checkpoints"), "{out}");
    }

    #[test]
    fn ledger_verify_succeeds_for_a_project_that_never_had_a_key_or_checkpoints() {
        use ta_audit::{AuditEntry, GoalAuditLedger};
        let project = tempfile::tempdir().unwrap();
        let path = GoalAuditLedger::path_for(project.path());
        let mut ledger = GoalAuditLedger::open(&path).unwrap();
        for i in 0..(ta_audit::checkpoint::CHECKPOINT_EVERY + 2) {
            let mut e = AuditEntry::abandoned(Uuid::new_v4(), &format!("g{i}"), "a", None);
            ledger.append(&mut e).unwrap();
        }
        let config = GatewayConfig::for_project(project.path());
        let (result, out) = verify_output(&config, false);
        result.unwrap();
        assert!(out.contains("hash chain intact"), "{out}");
        assert!(!out.contains("NOT VERIFIED"), "{out}");
    }

    #[test]
    fn human_verify_proposals_on_empty_project_does_not_crash() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        execute_human_verify_audit(&HumanVerifyAuditCommands::Proposals, &config).unwrap();
    }

    #[test]
    fn human_verify_sample_on_empty_project_does_not_crash() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        execute_human_verify_audit(
            &HumanVerifyAuditCommands::Sample {
                sample: None,
                workload: None,
            },
            &config,
        )
        .unwrap();
    }

    #[test]
    fn human_verify_metrics_filters_by_workload() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        ta_mcp_gateway::verify_audit::record_invocation(
            &config.workspace_root,
            "docs",
            ta_decision::Decision::Commit,
        );
        ta_mcp_gateway::verify_audit::record_invocation(
            &config.workspace_root,
            "security",
            ta_decision::Decision::Escalate,
        );

        // Both workloads present with no filter.
        execute_human_verify_audit(
            &HumanVerifyAuditCommands::Metrics { workload: None },
            &config,
        )
        .unwrap();
        // Filtered to just one workload -- also must not crash.
        execute_human_verify_audit(
            &HumanVerifyAuditCommands::Metrics {
                workload: Some("docs".to_string()),
            },
            &config,
        )
        .unwrap();
    }

    #[test]
    fn verify_attestation_without_a_key_errors_and_creates_no_key_material() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        if let Some(parent) = config.audit_log.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&config.audit_log, "").unwrap();
        let keys_dir = project.path().join(".ta").join("keys");

        let err = execute_verify_attestation(&config, None, None, None)
            .expect_err("verify must not succeed without a key");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("attestation.pkcs8"),
            "names the key path: {msg}"
        );
        assert!(
            msg.contains("attestation = true"),
            "says how to create one: {msg}"
        );
        assert!(
            !keys_dir.exists(),
            "verify must not create the keys directory or any key file"
        );

        // An explicit --keys directory is not populated either.
        let custom = project.path().join("other-keys");
        let err = execute_verify_attestation(&config, None, None, custom.to_str()).unwrap_err();
        assert!(format!("{err:#}").contains("attestation.pkcs8"));
        assert!(!custom.exists());
    }

    // ── ledger gc: human gate, verify first, archive, no silent wipe ──

    /// A ledger at the project's own path with one entry per `(title, days_ago)`,
    /// oldest first. Returns the project and its config.
    fn project_with_ledger(entries: &[(&str, i64)]) -> (tempfile::TempDir, GatewayConfig) {
        let project = tempfile::tempdir().unwrap();
        let path = GoalAuditLedger::path_for(project.path());
        let mut ledger = GoalAuditLedger::open(&path).unwrap();
        for (title, days_ago) in entries {
            let mut e = ta_audit::AuditEntry::abandoned(Uuid::new_v4(), title, "a", None);
            e.recorded_at = chrono::Utc::now() - chrono::Duration::days(*days_ago);
            ledger.append(&mut e).unwrap();
        }
        let config = GatewayConfig::for_project(project.path());
        (project, config)
    }

    fn gc_cmd(older_than: &str, dry_run: bool, remove_all: bool) -> LedgerCommands {
        LedgerCommands::Gc {
            older_than: older_than.to_string(),
            dry_run,
            remove_all,
            ledger: None,
        }
    }

    fn archive_files(project: &tempfile::TempDir) -> Vec<std::path::PathBuf> {
        let dir = project.path().join(".ta").join("goal-audit-archive");
        match std::fs::read_dir(&dir) {
            Ok(rd) => rd.map(|e| e.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }

    #[test]
    fn a_headless_caller_cannot_gc_the_ledger() {
        let (project, config) = project_with_ledger(&[("old", 400), ("new", 1)]);
        let path = GoalAuditLedger::path_for(project.path());
        let before = std::fs::read(&path).unwrap();
        super::super::human_auth::test_support_headless_agent();

        let err = execute_ledger(&gc_cmd("1y", false, false), &config).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("refusing to audit ledger gc"), "{msg}");
        assert!(msg.contains("ta login"), "{msg}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "ledger untouched");
        assert!(archive_files(&project).is_empty(), "nothing archived");

        // A dry run only reads, so it stays open.
        execute_ledger(&gc_cmd("1y", true, false), &config).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn gc_refuses_a_ledger_whose_hash_chain_is_broken_and_changes_nothing() {
        let (project, config) = project_with_ledger(&[("old", 400), ("mid", 300), ("new", 1)]);
        let path = GoalAuditLedger::path_for(project.path());
        // Rewrite the first entry: the next entry's previous_hash no longer matches.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            text.replacen("\"title\":\"old\"", "\"title\":\"edited\"", 1),
        )
        .unwrap();
        let before = std::fs::read(&path).unwrap();

        let err = execute_ledger(&gc_cmd("1y", false, false), &config).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("failed verification"), "{msg}");
        assert!(msg.contains("HASH CHAIN BROKEN at line 2"), "{msg}");
        assert!(
            msg.contains("ta audit ledger verify"),
            "says what to do: {msg}"
        );
        assert!(msg.contains("Nothing was changed"), "{msg}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "ledger untouched");
        assert!(archive_files(&project).is_empty());
    }

    #[test]
    fn gc_archives_what_it_removes_and_the_kept_ledger_still_verifies() {
        let (project, config) =
            project_with_ledger(&[("old-a", 500), ("old-b", 400), ("recent", 1)]);
        let path = GoalAuditLedger::path_for(project.path());
        let originals = GoalAuditLedger::read_all(&path).unwrap();

        execute_ledger(&gc_cmd("1y", false, false), &config).unwrap();

        let kept = GoalAuditLedger::read_all(&path).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].title, "recent");
        assert!(GoalAuditLedger::verify_chain(&path).unwrap());

        let archives = archive_files(&project);
        assert_eq!(archives.len(), 1, "one archive file per run");
        let archived: Vec<ta_audit::AuditEntry> = std::fs::read_to_string(&archives[0])
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(archived.len(), 2);
        assert_eq!(archived[0].goal_id, originals[0].goal_id);
        assert_eq!(archived[1].goal_id, originals[1].goal_id);
        assert_eq!(archived[1].previous_hash, originals[1].previous_hash);
    }

    #[test]
    fn gc_with_a_zero_retention_does_not_erase_everything_silently() {
        let (project, config) = project_with_ledger(&[("a", 2), ("b", 1)]);
        let path = GoalAuditLedger::path_for(project.path());
        let before = std::fs::read(&path).unwrap();

        let err = execute_ledger(&gc_cmd("0d", false, false), &config).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--remove-all"), "names the way forward: {msg}");
        assert!(msg.contains("empty ledger"), "{msg}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "ledger untouched");
        assert!(archive_files(&project).is_empty());

        // Deliberately emptying it still works, and keeps the entries.
        execute_ledger(&gc_cmd("0d", false, true), &config).unwrap();
        assert!(GoalAuditLedger::read_all(&path).unwrap().is_empty());
        let archives = archive_files(&project);
        assert_eq!(archives.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&archives[0])
                .unwrap()
                .lines()
                .count(),
            2
        );
    }

    #[test]
    fn gc_records_the_epoch_so_the_shorter_ledger_verifies() {
        use ta_audit::{AuditEntry, AuditHmacKey};
        let project = tempfile::tempdir().unwrap();
        AuditHmacKey::load_or_generate_for_project(project.path()).unwrap();
        let path = GoalAuditLedger::path_for(project.path());
        let mut ledger = GoalAuditLedger::open(&path).unwrap();
        let n = ta_audit::checkpoint::CHECKPOINT_EVERY;
        for i in 0..(n + 2) {
            let mut e = AuditEntry::abandoned(Uuid::new_v4(), &format!("g{i}"), "a", None);
            // The first CHECKPOINT_EVERY entries are old; the last two are new.
            let days = if i < n { 400 } else { 1 };
            e.recorded_at = chrono::Utc::now() - chrono::Duration::days(days as i64);
            ledger.append(&mut e).unwrap();
        }
        let config = GatewayConfig::for_project(project.path());
        let (before, _) = verify_output(&config, false);
        before.unwrap();

        execute_ledger(&gc_cmd("1y", false, false), &config).unwrap();

        assert_eq!(GoalAuditLedger::read_all(&path).unwrap().len(), 2);
        let (after, out) = verify_output(&config, false);
        after.unwrap_or_else(|e| panic!("shorter ledger must verify: {e:#}\n{out}"));
        assert!(out.contains("signed checkpoint(s) verified"), "{out}");
    }
}
