//! Historical token usage import across native provider histories.
//!
//! Imports native usage into the durable SQLite ledger. For Kiro, saved credits
//! are reported by the CLI and token counts are estimated from saved turn events.

mod checkpoint;
mod claude;
mod codex;
mod kiro;
mod omp_pi;
mod opencode;

#[cfg(test)]
mod tests;
pub use checkpoint::{CheckpointStore, FileCheckpoint};

use crate::{
    session_discovery::{readers, Source},
    usage_history::{Ledger, ReceiptProvenance, UsageReceipt},
};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, TryLockError,
    },
    time::UNIX_EPOCH,
};
/// Import progress phase representing the granular lifecycle of a scan operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportPhase {
    WaitingLock,
    Discovering,
    Parsing,
    Reconciling,
    Writing,
    Completed,
    Cancelled,
}

/// Progress snapshot emitted during usage scan and import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProgress {
    pub phase: ImportPhase,
    pub harness: Option<String>,
    pub account: Option<String>,
    pub files_scanned: usize,
    pub files_total: usize,
    pub receipts_imported: usize,
    pub receipts_duplicate: usize,
}

impl ImportProgress {
    pub fn new(phase: ImportPhase) -> Self {
        Self {
            phase,
            harness: None,
            account: None,
            files_scanned: 0,
            files_total: 0,
            receipts_imported: 0,
            receipts_duplicate: 0,
        }
    }
}

const WRITE_BATCH_SIZE: usize = 256;

/// Per-source coverage status reflecting parsing fidelity and reconciliation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceCoverage {
    /// All candidate files and recorded tokens were fully and unambiguously imported.
    Full,
    /// Some records had missing fields, unsupported format variations, or partial trailing data.
    Partial { reason: String },
    /// Native identity could not be safely reconciled with an overlapping live receipt.
    Ambiguous {
        reason: String,
        skipped_count: usize,
    },
    /// Source root was inaccessible or an unrecoverable error occurred.
    Failed { error: String },
}

/// Detailed import statistics and status for a single discovery source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceReport {
    pub source: Source,
    pub coverage: SourceCoverage,
    pub files_scanned: usize,
    pub receipts_imported: usize,
    pub receipts_duplicate: usize,
    pub receipts_ambiguous: usize,
    pub errors: Vec<String>,
    pub last_scan_ms: u64,
    /// Expected behaviours of the source format. They explain how records were
    /// counted but do not lower coverage.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Parser remarks that describe how a format is counted. They are not data loss.
const INFORMATIONAL_REASONS: [&str; 3] = [
    "Native cumulative counters reset; counted the new counter epoch",
    "Legacy Codex records use immutable event fingerprints, not native request IDs",
    CURSOR_NOTE,
];

/// Cursor's local chat files hold no token counts or timestamps, so nothing
/// is imported from them. New turns are estimated as they finish.
const CURSOR_NOTE: &str =
    "Cursor stores no token counts; its usage is estimated from turns as they finish";

/// Splits a joined coverage reason into unique, ordered entries.
pub fn split_reasons(joined: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    joined
        .split("; ")
        .map(str::trim)
        .filter(|reason| !reason.is_empty() && seen.insert(*reason))
        .map(str::to_owned)
        .collect()
}

fn is_informational(reason: &str) -> bool {
    INFORMATIONAL_REASONS.contains(&reason)
}

impl SourceReport {
    pub fn is_full(&self) -> bool {
        matches!(self.coverage, SourceCoverage::Full)
    }

    pub fn is_partial(&self) -> bool {
        matches!(self.coverage, SourceCoverage::Partial { .. })
    }

    pub fn is_ambiguous(&self) -> bool {
        matches!(self.coverage, SourceCoverage::Ambiguous { .. })
    }

    pub fn is_failed(&self) -> bool {
        matches!(self.coverage, SourceCoverage::Failed { .. })
    }
}

/// Aggregate import report across all scanned history sources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub sources: Vec<SourceReport>,
    pub total_scanned: usize,
    pub total_imported: usize,
    pub total_duplicate: usize,
    pub total_ambiguous: usize,
    pub total_errors: usize,
    pub started_at_ms: u64,
    pub completed_at_ms: u64,
    pub cancelled: bool,
}

impl ImportReport {
    pub fn is_empty(&self) -> bool {
        self.total_imported == 0 && self.total_duplicate == 0
    }

    pub fn has_errors(&self) -> bool {
        self.total_errors > 0
    }
}

pub(crate) struct ImportItem {
    pub receipt: UsageReceipt,
    pub provenance: ReceiptProvenance,
    pub identity_timestamp: Option<u64>,
    pub identity_alias: Option<String>,
}

pub(crate) struct ParseOutcome {
    pub items: Vec<ImportItem>,
    pub partial_reasons: Vec<String>,
}

/// Stable isolation for native receipts. Aliases of the same on-disk account
/// deduplicate; different account roots cannot share billing identities.
pub fn source_namespace(source: &Source) -> String {
    let root = stable_root(&source.root);
    let key = serde_json::to_vec(&(source.harness.as_str(), root)).unwrap_or_default();
    format!("{}:{:x}", source.harness, Sha256::digest(key))
}
fn stable_root(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    // First-use account roots may not exist yet. Resolve their existing parent
    // so aliases such as /var and /private/var do not change receipt identity
    // when the harness creates the root later.
    for ancestor in absolute.ancestors() {
        if let Ok(root) = fs::canonicalize(ancestor) {
            if let Ok(suffix) = absolute.strip_prefix(ancestor) {
                // Joining an empty suffix appends a separator. Path equality
                // ignores it, but the serialized namespace hash does not.
                return if suffix.as_os_str().is_empty() {
                    root
                } else {
                    root.join(suffix)
                };
            }
        }
    }
    absolute
}
pub fn source_session_key(source: &Source, session: &str) -> String {
    format!("{}:{session}", source_namespace(source))
}
#[derive(Clone)]
struct HistoryOrigin {
    id: String,
    parent: Option<String>,
    created: u64,
    project: Option<String>,
}
fn history_origins(
    source: &Source,
    files: &[(PathBuf, String)],
    cache: &CheckpointStore,
) -> HashMap<String, HistoryOrigin> {
    if !matches!(source.harness.as_str(), "omp" | "pi") {
        return HashMap::new();
    }
    let mut origins = HashMap::new();
    for (path, fingerprint) in files {
        if cache.is_unchanged(path, fingerprint) {
            if let Some(value) = cache.parser_state(path).map(|state| &state["origin"]) {
                if let Some(id) = value["id"].as_str() {
                    let origin = HistoryOrigin {
                        id: id.into(),
                        parent: value["parent"].as_str().map(str::to_owned),
                        created: readers::at(&value["created"]),
                        project: value["project"].as_str().map(str::to_owned),
                    };
                    origins.insert(id.into(), origin.clone());
                    origins.insert(path.to_string_lossy().into_owned(), origin);
                    continue;
                }
            }
        }
        let Ok(reader) = readers::open_reader(path) else {
            continue;
        };
        let mut line = String::new();
        if reader.take(64 * 1024).read_line(&mut line).is_err() {
            continue;
        }
        let Ok(header) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if header["type"] != "session" {
            continue;
        }
        let Some(id) = header["id"].as_str() else {
            continue;
        };
        let origin = HistoryOrigin {
            id: id.into(),
            parent: header["parentSession"].as_str().map(str::to_owned),
            created: readers::at(&header["timestamp"]),
            project: header["cwd"].as_str().map(str::to_owned),
        };
        origins.insert(id.to_owned(), origin.clone());
        origins.insert(path.to_string_lossy().into_owned(), origin);
    }
    origins
}
fn scope_items(
    source: &Source,
    items: Vec<ImportItem>,
    reasons: &mut Vec<String>,
    origins: &HashMap<String, HistoryOrigin>,
) -> Vec<ImportItem> {
    let namespace = source_namespace(source);
    items.into_iter().filter_map(|mut item| {
        if source.harness == "opencode" && item.receipt.provider != "opencode" && item.receipt.model != "Unknown"
            && !item.receipt.model.starts_with(&format!("{}/", item.receipt.provider)) {
            // Native OpenCode stores the upstream provider separately;
            // its selector includes both, like the live catalog/events.
            item.receipt.model = format!("{}/{}", item.receipt.provider, item.receipt.model);
        }
        item.receipt.provider = source.harness.clone();
        let mut session=item.provenance.source_session_id.clone().or(item.receipt.session_id.clone());
        if let (Some(current),Some(at))=(session.clone(),item.receipt.started_at) {
            let mut cursor=current;let mut visited=HashSet::new();
            while visited.insert(cursor.clone()) {
                let Some(origin)=origins.get(&cursor) else {break};
                let Some(parent)=&origin.parent else {break};
                if origin.created==0 || at>origin.created {break;}
                cursor=parent.clone();
                if let Some(original)=origins.get(parent) {
                    session=Some(original.id.clone());
                    item.receipt.project=original.project.clone();
                } else {
                    session=Some(parent.clone());item.receipt.project=None;
                    reasons.push("Forked usage has no available original project metadata".into());
                }
                item.receipt.session_id=session.clone();
            }
        }
        let native=item.provenance.client_request_id.clone().or(item.provenance.source_turn_id.clone());
        let Some(native)=native.filter(|id|!id.is_empty()) else { reasons.push("Usage record has no stable source identity".into()); return None; };
        // OMP/Pi entry IDs are short and session-local. Their immutable recorded
        // timestamp disambiguates independently minted IDs while surviving forks.
        let identity=if matches!(source.harness.as_str(),"omp"|"pi") {
            if let Some(at)=item.identity_timestamp.or(item.receipt.started_at) {format!("{native}:{at}")} else {
                reasons.push("Legacy assistant entry has no timestamp; fork identity coverage is partial".into());
                format!("legacy:{native}")
            }
        } else {native};
        if item.receipt.started_at.is_none() && item.receipt.completed_at.is_none() {
            // Zero is an undated-history sentinel, never the import time. It is
            // included in All time, excluded from current-day/month charts.
            item.receipt.completed_at=Some(0);
            reasons.push("Undated history is included only in All time totals".into());
        }
        item.identity_alias = item.identity_alias.take().map(|old| {
            let old_identity = if let Some(at) = item.identity_timestamp.or(item.receipt.started_at) {
                format!("{old}:{at}")
            } else { format!("legacy:{old}") };
            format!("native:{namespace}:{old_identity}")
        });
        let id=format!("native:{namespace}:{identity}");
        item.receipt.id=id.clone();
        item.provenance.receipt_id=id.clone();
        item.provenance.client_request_id=Some(id);
        item.provenance.source_session_id=session.as_deref().map(|id|source_session_key(source,id));
        item.provenance.source_turn_id=Some(identity);
        if matches!(source.harness.as_str(),"omp"|"pi") && item.receipt.cost_usd.is_some() {
            item.provenance.cost_kind=Some(crate::usage_history::CostKind::Estimated);
        }
        Some(item)
    }).collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Refreshes historical usage from discovered provider histories into the SQLite usage ledger.
///
/// Incremental checkpoints are maintained beside the ledger to skip unchanged files.
/// Incomplete trailing JSON, compressed files, and independent source failures are handled gracefully.
/// Sources scanned by the usage dashboard and used to link live receipts.
pub fn default_sources(store: &crate::store::Store) -> Result<Vec<Source>, String> {
    let mut sources = crate::session_discovery::default_sources(store)?;
    if let Some(root) = crate::accounts::home()
        .as_deref()
        .map(crate::skills::kiro_home)
        .filter(|root| root.join("sessions").is_dir())
    {
        sources.push(Source {
            harness: "kiro".into(),
            account: crate::accounts::DEFAULT.into(),
            label: "Kiro CLI".into(),
            root,
        });
    }
    Ok(sources)
}

pub fn refresh(ledger_path: &Path, sources: &[Source], cancel: &AtomicBool) -> ImportReport {
    refresh_with_progress(ledger_path, sources, cancel, |_| {})
}

/// Refreshes historical usage from discovered provider histories, reporting progress at each phase.
pub fn refresh_with_progress<F>(
    ledger_path: &Path,
    sources: &[Source],
    cancel: &AtomicBool,
    mut on_progress: F,
) -> ImportReport
where
    F: FnMut(ImportProgress),
{
    on_progress(ImportProgress::new(ImportPhase::WaitingLock));
    with_accounting_lock(cancel, || {
        refresh_locked(ledger_path, sources, cancel, &mut on_progress)
    })
    .unwrap_or_else(|| {
        on_progress(ImportProgress::new(ImportPhase::Cancelled));
        let now = now_ms();
        ImportReport {
            sources: Vec::new(),
            total_scanned: 0,
            total_imported: 0,
            total_duplicate: 0,
            total_ambiguous: 0,
            total_errors: 0,
            started_at_ms: now,
            completed_at_ms: now,
            cancelled: true,
        }
    })
}

/// Last persisted coverage/freshness report. Contains no transcript content.
pub fn cached_report(ledger_path: &Path) -> Option<ImportReport> {
    CheckpointStore::load(ledger_path).last_report
}

/// Orders native scans and live receipt reconciliation in this app process.
/// Callers must run on a worker thread and must not nest this operation.
pub fn with_accounting_lock<T>(cancel: &AtomicBool, work: impl FnOnce() -> T) -> Option<T> {
    // Dashboard and live-turn reconciliation share the same checkpoints. Keep
    // their read/modify/write rounds ordered; all callers run off the UI thread.
    static IMPORT_LOCK: Mutex<()> = Mutex::new(());
    let _guard = loop {
        match IMPORT_LOCK.try_lock() {
            Ok(guard) => break guard,
            Err(TryLockError::Poisoned(error)) => break error.into_inner(),
            Err(TryLockError::WouldBlock) if !cancel.load(Ordering::Acquire) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => {
                return None;
            }
        }
    };
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    Some(work())
}

fn refresh_locked<F>(
    ledger_path: &Path,
    sources: &[Source],
    cancel: &AtomicBool,
    on_progress: &mut F,
) -> ImportReport
where
    F: FnMut(ImportProgress),
{
    let started_at_ms = now_ms();
    let ledger = match Ledger::open(ledger_path) {
        Ok(l) => l,
        Err(error) => {
            let now = now_ms();
            return ImportReport {
                sources: sources
                    .iter()
                    .map(|source| SourceReport {
                        source: source.clone(),
                        coverage: SourceCoverage::Failed {
                            error: error.to_string(),
                        },
                        files_scanned: 0,
                        receipts_imported: 0,
                        receipts_duplicate: 0,
                        receipts_ambiguous: 0,
                        errors: vec![error.to_string()],
                        last_scan_ms: now,
                        notes: Vec::new(),
                    })
                    .collect(),
                total_scanned: 0,
                total_imported: 0,
                total_duplicate: 0,
                total_ambiguous: 0,
                total_errors: 1,
                started_at_ms,
                completed_at_ms: now,
                cancelled: false,
            };
        }
    };

    let mut checkpoint_store = CheckpointStore::load(ledger_path);
    let mut source_reports = Vec::new();
    let mut total_scanned = 0usize;
    let mut total_imported = 0usize;
    let mut total_duplicate = 0usize;
    let mut total_ambiguous = 0usize;
    let mut total_errors = 0usize;
    let mut cancelled = false;

    // Track visited canonical roots to deduplicate redundant source bindings
    let mut visited_canonical_roots = HashSet::new();

    for source in sources {
        if cancel.load(Ordering::Acquire) {
            cancelled = true;
            break;
        }

        let canonical_root = stable_root(&source.root);
        if !visited_canonical_roots.insert((source.harness.clone(), canonical_root)) {
            // Deduplicate identical canonical roots
            continue;
        }

        let mut report = SourceReport {
            source: source.clone(),
            coverage: SourceCoverage::Full,
            files_scanned: 0,
            receipts_imported: 0,
            receipts_duplicate: 0,
            receipts_ambiguous: 0,
            errors: Vec::new(),
            last_scan_ms: now_ms(),
            notes: Vec::new(),
        };
        on_progress(ImportProgress {
            phase: ImportPhase::Discovering,
            harness: Some(source.harness.clone()),
            account: Some(source.account.clone()),
            files_scanned: total_scanned,
            files_total: total_scanned,
            receipts_imported: total_imported,
            receipts_duplicate: total_duplicate,
        });

        // Bounded candidate walk reuse from session_discovery
        let candidate_files = match readers::usage_candidates(source, cancel) {
            Ok(files) => files,
            Err(e) => {
                report.coverage = SourceCoverage::Failed {
                    error: format!("Failed to discover candidate history files: {e}"),
                };
                report.errors.push(e);
                total_errors += 1;
                source_reports.push(report);
                continue;
            }
        };

        let origins = history_origins(source, &candidate_files, &checkpoint_store);
        let mut source_partial_reasons = Vec::new();
        let mut source_items: Vec<ImportItem> = Vec::new();
        let mut updated_checkpoints: Vec<(PathBuf, String, u64, usize, Option<serde_json::Value>)> =
            Vec::new();
        let mut unchanged_files = 0usize;
        let candidate_total = candidate_files.len();

        for (path, fingerprint) in candidate_files {
            if cancel.load(Ordering::Acquire) {
                cancelled = true;
                break;
            }

            report.files_scanned += 1;
            total_scanned += 1;

            on_progress(ImportProgress {
                phase: ImportPhase::Parsing,
                harness: Some(source.harness.clone()),
                account: Some(source.account.clone()),
                files_scanned: total_scanned,
                files_total: total_scanned + (candidate_total.saturating_sub(report.files_scanned)),
                receipts_imported: total_imported,
                receipts_duplicate: total_duplicate,
            });

            if checkpoint_store.is_unchanged(&path, &fingerprint) {
                // Skip unchanged input file
                unchanged_files += 1;
                continue;
            }

            let file_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

            let mut parser_state = None;
            let outcome = match source.harness.as_str() {
                "omp" | "pi" => {
                    // An mtime-only change may be an in-place edit, not append.
                    let old = checkpoint_store
                        .files
                        .get(&checkpoint::canonical_key(&path));
                    let previous = old
                        .filter(|old| file_size > old.file_size)
                        .and_then(|old| old.parser_state.as_ref());
                    omp_pi::parse_omp_pi_incremental(source, &path, cancel, previous).map(
                        |(outcome, state)| {
                            parser_state = state;
                            outcome
                        },
                    )
                }
                "claude" => claude::parse_claude_file(source, &path, cancel),
                "codex" => codex::parse_codex_file(source, &path, cancel),
                "opencode" => opencode::parse_opencode_source(source, &path, cancel),
                "kiro" => kiro::parse(source, &path, cancel),
                "cursor" => Ok(ParseOutcome {
                    items: Vec::new(),
                    partial_reasons: vec![CURSOR_NOTE.into()],
                }),
                _ => {
                    source_partial_reasons
                        .push(format!("Unsupported history harness '{}'", source.harness));
                    Ok(ParseOutcome {
                        items: Vec::new(),
                        partial_reasons: vec![format!("Unsupported harness '{}'", source.harness)],
                    })
                }
            };

            let outcome = match outcome {
                Ok(o) => o,
                Err(e) => {
                    source_partial_reasons.push(format!("File '{}' error: {e}", path.display()));
                    report.errors.push(e);
                    total_errors += 1;
                    continue;
                }
            };

            source_partial_reasons.extend(outcome.partial_reasons);
            let count = outcome.items.len();
            source_items.extend(outcome.items);
            updated_checkpoints.push((path, fingerprint, file_size, count, parser_state));
        }

        if cancelled {
            report.coverage = SourceCoverage::Partial {
                reason: "Scan cancelled before this source completed".into(),
            };
            source_reports.push(report);
            break;
        }

        on_progress(ImportProgress {
            phase: ImportPhase::Reconciling,
            harness: Some(source.harness.clone()),
            account: Some(source.account.clone()),
            files_scanned: total_scanned,
            files_total: total_scanned,
            receipts_imported: total_imported,
            receipts_duplicate: total_duplicate,
        });

        source_items = scope_items(source, source_items, &mut source_partial_reasons, &origins);

        // Reconcile ambiguous live receipts
        let (reconciled_items, ambiguous_count, amb_reasons) =
            reconcile_with_live_receipts(&ledger, source_items);

        report.receipts_ambiguous += ambiguous_count;
        total_ambiguous += ambiguous_count;

        // Batch insert reconciled items into usage ledger in chunks of WRITE_BATCH_SIZE (256)
        let mut source_batch_committed = true;
        if !reconciled_items.is_empty() {
            for chunk in reconciled_items.chunks(WRITE_BATCH_SIZE) {
                if cancel.load(Ordering::Acquire) {
                    cancelled = true;
                    source_batch_committed = false;
                    break;
                }

                on_progress(ImportProgress {
                    phase: ImportPhase::Writing,
                    harness: Some(source.harness.clone()),
                    account: Some(source.account.clone()),
                    files_scanned: total_scanned,
                    files_total: total_scanned,
                    receipts_imported: total_imported,
                    receipts_duplicate: total_duplicate,
                });

                let batch_refs: Vec<(&UsageReceipt, Option<&ReceiptProvenance>)> = chunk
                    .iter()
                    .map(|item| (&item.receipt, Some(&item.provenance)))
                    .collect();

                let aliases: Vec<_> = chunk
                    .iter()
                    .filter_map(|item| {
                        item.identity_alias
                            .as_deref()
                            .map(|old| (old, item.receipt.id.as_str()))
                    })
                    .collect();
                match ledger.refresh_native_batch_with_aliases(&batch_refs, &aliases) {
                    Ok(inserted) => {
                        report.receipts_imported += inserted;
                        report.receipts_duplicate += batch_refs.len() - inserted;
                        total_imported += inserted;
                        total_duplicate += batch_refs.len() - inserted;

                        on_progress(ImportProgress {
                            phase: ImportPhase::Writing,
                            harness: Some(source.harness.clone()),
                            account: Some(source.account.clone()),
                            files_scanned: total_scanned,
                            files_total: total_scanned,
                            receipts_imported: total_imported,
                            receipts_duplicate: total_duplicate,
                        });
                    }
                    Err(e) => {
                        let msg = format!("Failed to record receipt batch: {e}");
                        report.errors.push(msg.clone());
                        total_errors += 1;
                        source_partial_reasons.push(msg);
                        source_batch_committed = false;
                        break;
                    }
                }
            }
        }

        cancelled |= cancel.load(Ordering::Acquire);
        if source_batch_committed && !cancelled {
            let now = now_ms();
            for (path, fp, sz, count, state) in updated_checkpoints {
                checkpoint_store.update(&path, fp, sz, count, now);
                checkpoint_store.set_parser_state(&path, state);
            }
        }

        if cancelled {
            report.coverage = SourceCoverage::Partial {
                reason: "Scan cancelled before this source completed".into(),
            };
            source_reports.push(report);
            break;
        }

        // Formulate final coverage status
        let mut seen_reasons = HashSet::new();
        source_partial_reasons.retain(|reason| seen_reasons.insert(reason.clone()));
        let (notes, real): (Vec<_>, Vec<_>) = std::mem::take(&mut source_partial_reasons)
            .into_iter()
            .partition(|reason| is_informational(reason));
        source_partial_reasons = real;
        report.notes = notes;
        if report.receipts_ambiguous > 0 {
            report.coverage = SourceCoverage::Ambiguous {
                reason: if amb_reasons.is_empty() {
                    format!(
                        "{} receipts ambiguous with live receipts",
                        report.receipts_ambiguous
                    )
                } else {
                    amb_reasons.join("; ")
                },
                skipped_count: report.receipts_ambiguous,
            };
        } else if !source_partial_reasons.is_empty() {
            report.coverage = SourceCoverage::Partial {
                reason: source_partial_reasons.join("; "),
            };
        } else {
            report.coverage = SourceCoverage::Full;
        }

        // Unchanged files were not reparsed. Their previous fidelity limits
        // still apply; a cheap repeat scan cannot certify missing information.
        let namespace = source_namespace(source);
        if unchanged_files > 0 {
            if let Some(previous) = checkpoint_store.source_coverage.get(&namespace) {
                // Earlier versions stored informational notes and repeated reasons
                // inside the partial reason. Normalise before merging.
                let previous = match previous {
                    SourceCoverage::Partial { reason } => {
                        let kept: Vec<_> = split_reasons(reason)
                            .into_iter()
                            .filter(|entry| !is_informational(entry))
                            .collect();
                        if kept.is_empty() {
                            SourceCoverage::Full
                        } else {
                            SourceCoverage::Partial {
                                reason: kept.join("; "),
                            }
                        }
                    }
                    other => other.clone(),
                };
                if !matches!(previous, SourceCoverage::Full) {
                    report.coverage = match (&report.coverage, &previous) {
                        (SourceCoverage::Full, _) => previous.clone(),
                        (
                            SourceCoverage::Partial { reason },
                            SourceCoverage::Partial { reason: old },
                        ) => {
                            let mut merged = split_reasons(old);
                            for entry in split_reasons(reason) {
                                if !merged.contains(&entry) {
                                    merged.push(entry);
                                }
                            }
                            SourceCoverage::Partial {
                                reason: merged.join("; "),
                            }
                        }
                        (_, SourceCoverage::Ambiguous { .. }) => previous.clone(),
                        _ => report.coverage,
                    };
                }
            }
        }
        checkpoint_store
            .source_coverage
            .insert(namespace, report.coverage.clone());

        report.last_scan_ms = now_ms();
        source_reports.push(report);
    }

    let completed_at_ms = now_ms();

    let final_phase = if cancelled {
        ImportPhase::Cancelled
    } else {
        ImportPhase::Completed
    };
    on_progress(ImportProgress {
        phase: final_phase,
        harness: None,
        account: None,
        files_scanned: total_scanned,
        files_total: total_scanned,
        receipts_imported: total_imported,
        receipts_duplicate: total_duplicate,
    });
    let report = ImportReport {
        sources: source_reports,
        total_scanned,
        total_imported,
        total_duplicate,
        total_ambiguous,
        total_errors,
        started_at_ms,
        completed_at_ms,
        cancelled,
    };
    checkpoint_store.last_report = Some(report.clone());
    let _ = checkpoint_store.save(ledger_path);
    report
}

/// Identifies receipts that cannot be safely reconciled with existing live receipts,
/// skipping ambiguous ones rather than guessing from text or double counting.
fn reconcile_with_live_receipts(
    ledger: &Ledger,
    items: Vec<ImportItem>,
) -> (Vec<ImportItem>, usize, Vec<String>) {
    let conn = match Connection::open_with_flags(ledger.path(), OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(c) => c,
        Err(_) => return (items, 0, Vec::new()),
    };

    let mut session_groups: HashMap<String, Vec<ImportItem>> = HashMap::new();
    for item in items {
        let sess = item
            .receipt
            .session_id
            .clone()
            .unwrap_or_else(|| "default".into());
        session_groups.entry(sess).or_default().push(item);
    }

    let mut kept_items = Vec::new();
    let mut ambiguous_count = 0usize;
    let mut reasons = Vec::new();

    for (session_id, group) in session_groups {
        // Query existing receipts and provenance for this session
        let qualified = group
            .first()
            .and_then(|item| item.provenance.source_session_id.as_deref())
            .unwrap_or(&session_id);
        let provider = group
            .first()
            .map(|item| item.receipt.provider.as_str())
            .unwrap_or("");
        let account = group
            .first()
            .and_then(|item| item.receipt.account_id.as_deref())
            .unwrap_or("");
        let existing_receipts =
            match query_existing_session_receipts(&conn, &session_id, qualified, provider, account)
            {
                Ok(r) => r,
                Err(_) => {
                    kept_items.extend(group);
                    continue;
                }
            };

        if existing_receipts.is_empty() {
            kept_items.extend(group);
            continue;
        }

        let existing_prov_turns: HashSet<String> = existing_receipts
            .iter()
            .filter_map(|r| r.source_turn_id.clone())
            .collect();
        let existing_ids: HashSet<String> = existing_receipts
            .iter()
            .map(|r| r.receipt_id.clone())
            .collect();

        // Check if there are live receipts without provenance metadata
        let has_unlinked_live = existing_receipts.iter().any(|r| r.source_turn_id.is_none());

        for item in group {
            let item_turn = item.provenance.source_turn_id.as_deref().unwrap_or("");
            let item_id = &item.receipt.id;

            if existing_ids.contains(item_id)
                || (!item_turn.is_empty() && existing_prov_turns.contains(item_turn))
            {
                // Exact reconciliation match: clean duplicate handled idempotently
                kept_items.push(item);
                continue;
            }

            if existing_receipts.iter().any(|live| {
                live.receipt_id.starts_with("live:")
                    && live.provider_turn_id.is_some()
                    && live.provider_turn_id == item.provenance.provider_turn_id
            }) {
                // The app's root-turn receipt already accounts for these native
                // request events. Keep it as the accounting authority.
                let mut duplicate = item;
                duplicate.provenance.is_copy = true;
                kept_items.push(duplicate);
                continue;
            }
            if item.receipt.provider == "kiro" {
                let mut matches = existing_receipts.iter().filter(|live| {
                    live.receipt_id.starts_with("live:")
                        && match (
                            live.started_at,
                            live.completed_at,
                            item.receipt.completed_at,
                        ) {
                            (Some(start), Some(end), Some(at)) => at >= start && at <= end,
                            _ => false,
                        }
                });
                if let Some(live) = matches.next() {
                    if matches.next().is_some() {
                        ambiguous_count += 1;
                        reasons.push("Saved Kiro turn overlaps multiple live receipts".into());
                    } else {
                        // Preserve live token estimates and fill credits from the saved turn.
                        let mut matched = item;
                        matched.receipt.id = live.receipt_id.clone();
                        kept_items.push(matched);
                    }
                    continue;
                }
            }
            if has_unlinked_live {
                // If there are live receipts in this session whose identity cannot be linked
                // and timestamps or token totals overlap, mark as ambiguous to avoid double counting
                let overlaps_live = existing_receipts.iter().any(|live| {
                    if live.receipt_id.starts_with("native:") || live.source_turn_id.is_some() {
                        return false;
                    }
                    match (live.started_at, live.completed_at, item.receipt.started_at) {
                        (Some(start), Some(end), Some(at)) => at >= start && at <= end,
                        _ => true, // Unknown times cannot establish disjoint requests.
                    }
                });

                if overlaps_live {
                    ambiguous_count += 1;
                    reasons.push(format!(
                        "Session '{}' contains overlapping live receipts without native provenance",
                        session_id
                    ));
                    continue;
                }
            }

            kept_items.push(item);
        }
    }

    (kept_items, ambiguous_count, reasons)
}

struct ExistingReceiptRow {
    receipt_id: String,
    started_at: Option<u64>,
    completed_at: Option<u64>,
    source_turn_id: Option<String>,
    provider_turn_id: Option<String>,
}

fn query_existing_session_receipts(
    conn: &Connection,
    session_id: &str,
    qualified_session: &str,
    provider: &str,
    account: &str,
) -> Result<Vec<ExistingReceiptRow>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        // Two indexed lookups joined by UNION. One `OR` across both tables forced
        // a scan of every receipt for each session, which took minutes on a
        // large ledger.
        "SELECT r.id, r.started_at, r.completed_at, p.source_turn_id, p.provider_turn_id
         FROM receipt_provenance p
         JOIN usage_receipts r ON r.id = p.receipt_id
         WHERE p.source_session_id = ?2
         UNION
         SELECT r.id, r.started_at, r.completed_at, p.source_turn_id, p.provider_turn_id
         FROM usage_receipts r
         LEFT JOIN receipt_provenance p ON r.id = p.receipt_id
         WHERE r.session_id = ?1 AND r.provider = ?3
             AND COALESCE(r.account_id,'') = ?4 AND p.source_session_id IS NULL",
    )?;

    let rows = stmt.query_map(
        params![session_id, qualified_session, provider, account],
        |row| {
            Ok(ExistingReceiptRow {
                receipt_id: row.get(0)?,
                started_at: row.get::<_, Option<i64>>(1)?.map(|t| t.max(0) as u64),
                completed_at: row.get::<_, Option<i64>>(2)?.map(|t| t.max(0) as u64),
                source_turn_id: row.get(3)?,
                provider_turn_id: row.get(4)?,
            })
        },
    )?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// If the native log already accounts for part of this live interval, keep the
/// log authoritative and refresh it rather than adding an overlapping aggregate.
pub fn native_usage_overlaps_live(
    path: &Path,
    source: &Source,
    session: &str,
    start: u64,
    end: u64,
) -> Result<bool, String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    conn.query_row("SELECT EXISTS(SELECT 1 FROM usage_receipts r JOIN receipt_provenance p ON p.receipt_id=r.id WHERE p.source_session_id=?1 AND r.id LIKE 'native:%' AND COALESCE(r.completed_at,r.started_at)>=?2 AND COALESCE(r.completed_at,r.started_at)<=?3)",params![source_session_key(source,session),start.min(i64::MAX as u64) as i64,end.min(i64::MAX as u64) as i64],|row|row.get(0)).map_err(|e|e.to_string())
}
