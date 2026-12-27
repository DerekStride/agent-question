use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Duration, Utc};
use rustix::fs::{flock, FlockOperation};
use serde::Serialize;
use std::os::fd::AsFd;
use ulid::Ulid;

use crate::schema::{
    AgentInfo, Answer, NewRequestSpec, QuestionRequest, RequestStatus, Response, SCHEMA_VERSION,
};

mod sqlite;

pub const STATE_DIR_ENV: &str = "AGENT_QUESTION_DIR";
pub const ACTIVE_FILENAME: &str = "active.jsonl";
pub const HISTORY_FILENAME: &str = "history.jsonl";
const LOCK_FILENAME: &str = ".lock";
const MIN_PREFIX_LEN: usize = 4;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordLocation {
    Active,
    History,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum StorePaths {
    Filesystem {
        dir: PathBuf,
        active: PathBuf,
        history: PathBuf,
    },
    Sqlite {
        dir: PathBuf,
        database: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub struct PruneFilter {
    pub before: Option<DateTime<Utc>>,
    pub keep: Option<usize>,
    pub all: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PruneReport {
    pub dry_run: bool,
    pub removed_count: usize,
    pub remaining_count: usize,
    pub removed_ids: Vec<String>,
}

enum Revision {
    Answer(Response),
    Dismiss {
        reason: Option<String>,
        answered_by: Option<String>,
    },
}

impl Revision {
    fn apply(self, req: &mut QuestionRequest) -> Result<()> {
        match self {
            Self::Answer(response) => {
                req.response = Some(req.validate_response(&response)?);
                req.status = RequestStatus::Answered;
            }
            Self::Dismiss {
                reason,
                answered_by,
            } => {
                let clean = |s: String| (!s.trim().is_empty()).then(|| s.trim().to_owned());
                req.status = RequestStatus::Dismissed;
                req.response = Some(Response {
                    answers: req
                        .questions
                        .iter()
                        .map(|q| Answer {
                            question_id: q.id.clone(),
                            selected: vec![],
                            notes: None,
                            skipped: true,
                        })
                        .collect(),
                    notes: reason.and_then(clean),
                    answered_by: answered_by.and_then(clean),
                });
            }
        }
        req.revision = req.revision.checked_add(1).context("revision overflow")?;
        req.updated_at = Utc::now();
        req.answered_at.get_or_insert(req.updated_at);
        Ok(())
    }
}

/// Domain operations shared by CLI and embedded frontends.
#[derive(Debug, Clone)]
pub struct Store {
    sqlite: Option<sqlite::Database>,
    dir: PathBuf,
}

impl Store {
    pub fn resolve_dir(override_dir: Option<PathBuf>) -> Result<PathBuf> {
        let dir = if let Some(path) = override_dir {
            path
        } else if let Some(path) = non_empty_env_path(STATE_DIR_ENV) {
            path
        } else if let Some(xdg_state) =
            non_empty_env_path("XDG_STATE_HOME").filter(|p| p.is_absolute())
        {
            xdg_state.join("agent-question")
        } else {
            home_dir()?
                .join(".local")
                .join("state")
                .join("agent-question")
        };

        Ok(dir)
    }

    pub fn new(dir: PathBuf) -> Self {
        Self { dir, sqlite: None }
    }

    pub fn sqlite(dir: PathBuf) -> Self {
        Self {
            sqlite: Some(sqlite::Database(dir.join("questions.sqlite3"))),
            dir,
        }
    }

    /// Watch the directory containing the explicitly selected database.
    pub fn sqlite_file(path: PathBuf) -> Result<Self> {
        if path.file_name().is_none() {
            bail!("SQLite path must name a database file");
        }
        let path = sqlite::resolve_path(&path)?;
        Ok(Self {
            dir: path.parent().unwrap().to_owned(),
            sqlite: Some(sqlite::Database(path)),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn active_path(&self) -> PathBuf {
        self.dir.join(ACTIVE_FILENAME)
    }

    fn history_path(&self) -> PathBuf {
        self.dir.join(HISTORY_FILENAME)
    }

    pub fn paths(&self) -> StorePaths {
        if let Some(db) = &self.sqlite {
            return StorePaths::Sqlite {
                dir: self.dir.clone(),
                database: db.0.clone(),
            };
        }
        StorePaths::Filesystem {
            dir: self.dir.clone(),
            active: self.active_path(),
            history: self.history_path(),
        }
    }

    pub fn create(&self, spec: NewRequestSpec, agent: AgentInfo) -> Result<QuestionRequest> {
        let build = |id| -> Result<QuestionRequest> {
            let now = Utc::now();

            let request = QuestionRequest {
                version: SCHEMA_VERSION,
                id,
                status: RequestStatus::Pending,
                revision: 0,
                agent,
                subject: spec.subject,
                context: spec.context,
                questions: spec.questions,
                metadata: spec.metadata,
                response: None,
                created_at: now,
                updated_at: now,
                answered_at: None,
            };
            request.validate()?;

            Ok(request)
        };
        if let Some(db) = &self.sqlite {
            return db.create(build(Ulid::generate().to_string())?);
        }
        self.with_exclusive_lock(|| {
            let mut active = read_jsonl(&self.active_path())?;
            let history = read_jsonl(&self.history_path())?;
            let request = build(generate_unique_id(&active, &history))?;
            active.push(request.clone());
            write_jsonl_atomic(&self.active_path(), &active)?;
            Ok(request)
        })
    }

    /// Read all pending question requests.
    pub fn list_active(&self) -> Result<Vec<QuestionRequest>> {
        if let Some(db) = &self.sqlite {
            return db.list(true);
        }
        self.with_shared_lock(|| read_jsonl(&self.active_path()))
    }

    /// Read all answered/dismissed question requests.
    pub fn list_history(&self) -> Result<Vec<QuestionRequest>> {
        if let Some(db) = &self.sqlite {
            return db.list(false);
        }
        self.with_shared_lock(|| read_jsonl(&self.history_path()))
    }

    /// Read both active and history snapshots under a single shared lock.
    pub fn snapshot(&self) -> Result<(Vec<QuestionRequest>, Vec<QuestionRequest>)> {
        if let Some(db) = &self.sqlite {
            return db.snapshot();
        }
        self.with_shared_lock(|| {
            let active = read_jsonl(&self.active_path())?;
            let history = read_jsonl(&self.history_path())?;
            Ok((active, history))
        })
    }

    /// Find a request by exact ID or unambiguous prefix across active and history.
    pub fn find(&self, query: &str) -> Result<Option<(RecordLocation, QuestionRequest)>> {
        if let Some(db) = &self.sqlite {
            return db.find(query);
        }
        self.with_shared_lock(|| {
            let active = read_jsonl(&self.active_path())?;
            let history = read_jsonl(&self.history_path())?;
            match resolve_id(query, &active, &history)? {
                Some((RecordLocation::Active, idx)) => {
                    Ok(Some((RecordLocation::Active, active[idx].clone())))
                }
                Some((RecordLocation::History, idx)) => {
                    Ok(Some((RecordLocation::History, history[idx].clone())))
                }
                None => Ok(None),
            }
        })
    }

    pub fn answer(&self, id: &str, response: Response) -> Result<QuestionRequest> {
        if let Some(db) = &self.sqlite {
            return db.answer(id, response);
        }
        self.revise_files(id, Revision::Answer(response))
    }

    pub fn dismiss(
        &self,
        id: &str,
        reason: Option<String>,
        answered_by: Option<String>,
    ) -> Result<QuestionRequest> {
        if let Some(db) = &self.sqlite {
            return db.dismiss(id, reason, answered_by);
        }
        self.revise_files(
            id,
            Revision::Dismiss {
                reason,
                answered_by,
            },
        )
    }

    fn revise_files(&self, id: &str, revision: Revision) -> Result<QuestionRequest> {
        self.with_exclusive_lock(|| {
            let mut active = read_jsonl(&self.active_path())?;
            let mut history = read_jsonl(&self.history_path())?;
            let (location, idx) = resolve_id(id, &active, &history)?
                .with_context(|| format!("no question request found matching '{id}'"))?;
            let req = match location {
                RecordLocation::Active => {
                    history.push(active.remove(idx));
                    history.last_mut().unwrap()
                }
                RecordLocation::History => &mut history[idx],
            };
            revision.apply(req)?;
            let updated = req.clone();
            // Persist history first so interruption cannot lose an answer.
            write_jsonl_atomic(&self.history_path(), &history)?;
            if location == RecordLocation::Active {
                write_jsonl_atomic(&self.active_path(), &active)?;
            }
            Ok(updated)
        })
    }

    /// Prune entries matching the provided filter.
    pub fn prune(&self, filter: &PruneFilter, dry_run: bool) -> Result<PruneReport> {
        if !filter.all && filter.before.is_none() && filter.keep.is_none() {
            bail!("prune requires at least one of --before, --older-than, --keep, or --all");
        }

        if let Some(db) = &self.sqlite {
            return db.prune(filter, dry_run);
        }
        if dry_run {
            return self.with_shared_lock(|| {
                let history = read_jsonl(&self.history_path())?;
                let (kept, removed) = partition_prune(history, filter);
                Ok(PruneReport {
                    dry_run: true,
                    removed_count: removed.len(),
                    remaining_count: kept.len(),
                    removed_ids: removed.into_iter().map(|r| r.id).collect(),
                })
            });
        }

        self.with_exclusive_lock(|| {
            let history = read_jsonl(&self.history_path())?;
            let (kept, removed) = partition_prune(history, filter);
            if !removed.is_empty() {
                write_jsonl_atomic(&self.history_path(), &kept)?;
            }
            Ok(PruneReport {
                dry_run: false,
                removed_count: removed.len(),
                remaining_count: kept.len(),
                removed_ids: removed.into_iter().map(|r| r.id).collect(),
            })
        })
    }

    // ── Locking helpers ─────────────────────────────────────────────────

    fn lock_path(&self) -> PathBuf {
        self.dir.join(LOCK_FILENAME)
    }

    fn with_exclusive_lock<T, F>(&self, op: F) -> Result<T>
    where
        F: FnOnce() -> Result<T>,
    {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating state directory {}", self.dir.display()))?;
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.lock_path())
            .with_context(|| format!("opening lock file {}", self.lock_path().display()))?;

        flock(lock_file.as_fd(), FlockOperation::LockExclusive)
            .context("acquiring exclusive state lock")?;

        op()
    }

    fn with_shared_lock<T, F>(&self, op: F) -> Result<T>
    where
        F: FnOnce() -> Result<T>,
    {
        let lock_path = self.lock_path();
        let _guard = if lock_path.exists() {
            let lock_file = File::open(&lock_path)
                .with_context(|| format!("opening lock file {}", lock_path.display()))?;
            flock(lock_file.as_fd(), FlockOperation::LockShared)
                .context("acquiring shared state lock")?;
            Some(lock_file)
        } else {
            None
        };

        op()
    }
}

fn partition_prune(
    history: Vec<QuestionRequest>,
    filter: &PruneFilter,
) -> (Vec<QuestionRequest>, Vec<QuestionRequest>) {
    if filter.all {
        return (Vec::new(), history);
    }

    let mut kept = Vec::new();
    let mut removed = Vec::new();

    // First apply timestamp cutoff (`--before` / `--older-than`).
    for item in history {
        if let Some(cutoff) = filter.before {
            if item.updated_at < cutoff {
                removed.push(item);
                continue;
            }
        }
        kept.push(item);
    }

    // Then apply `--keep N` (retain the N newest entries by `updated_at`, preserving order).
    if let Some(keep_n) = filter.keep {
        if kept.len() > keep_n {
            let mut indexed: Vec<(usize, DateTime<Utc>)> = kept
                .iter()
                .enumerate()
                .map(|(i, item)| (i, item.updated_at))
                .collect();
            indexed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));

            let retain_indices: std::collections::HashSet<usize> = indexed
                .into_iter()
                .take(keep_n)
                .map(|(idx, _)| idx)
                .collect();

            let mut final_kept = Vec::with_capacity(keep_n);
            for (idx, item) in kept.into_iter().enumerate() {
                if retain_indices.contains(&idx) {
                    final_kept.push(item);
                } else {
                    removed.push(item);
                }
            }
            kept = final_kept;
        }
    }

    (kept, removed)
}

/// Parse a human-friendly duration such as `30m`, `24h`, `7d`, `2w`.
pub fn parse_duration(input: &str) -> Result<Duration> {
    let trimmed = input.trim().to_ascii_lowercase();
    if trimmed.len() < 2 {
        bail!("invalid duration '{input}'; expected a number followed by s, m, h, d, or w (e.g. 7d, 24h)");
    }
    let (digits, unit) = trimmed.split_at(trimmed.len() - 1);
    let amount: i64 = digits
        .parse()
        .with_context(|| format!("invalid duration '{input}'; expected positive integer"))?;
    if amount <= 0 {
        bail!("duration must be positive, got '{input}'");
    }

    let duration = match unit {
        "s" => Duration::seconds(amount),
        "m" => Duration::minutes(amount),
        "h" => Duration::hours(amount),
        "d" => Duration::days(amount),
        "w" => Duration::weeks(amount),
        _ => bail!("unknown duration unit '{unit}' in '{input}'; valid units: s, m, h, d, w"),
    };
    Ok(duration)
}

fn generate_unique_id(active: &[QuestionRequest], history: &[QuestionRequest]) -> String {
    loop {
        let candidate = Ulid::generate().to_string();
        let exists =
            active.iter().any(|r| r.id == candidate) || history.iter().any(|r| r.id == candidate);
        if !exists {
            return candidate;
        }
    }
}

fn resolve_id(
    query: &str,
    active: &[QuestionRequest],
    history: &[QuestionRequest],
) -> Result<Option<(RecordLocation, usize)>> {
    let needle = query.trim();
    if needle.is_empty() {
        bail!("question ID must not be empty");
    }
    let upper = needle.to_ascii_uppercase();

    // 1. Exact match (case-insensitive) — check active first, then history.
    if let Some(idx) = active
        .iter()
        .position(|r| r.id.eq_ignore_ascii_case(&upper))
    {
        return Ok(Some((RecordLocation::Active, idx)));
    }
    if let Some(idx) = history
        .iter()
        .position(|r| r.id.eq_ignore_ascii_case(&upper))
    {
        return Ok(Some((RecordLocation::History, idx)));
    }

    // 2. Unambiguous prefix match (minimum 4 chars).
    if upper.len() < MIN_PREFIX_LEN {
        return Ok(None);
    }

    let mut matches: Vec<(RecordLocation, usize, &str)> = Vec::new();
    for (idx, req) in active.iter().enumerate() {
        if req.id.to_ascii_uppercase().starts_with(&upper) {
            matches.push((RecordLocation::Active, idx, req.id.as_str()));
        }
    }
    for (idx, req) in history.iter().enumerate() {
        if req.id.to_ascii_uppercase().starts_with(&upper) {
            matches.push((RecordLocation::History, idx, req.id.as_str()));
        }
    }

    match matches.len() {
        0 => Ok(None),
        1 => Ok(Some((matches[0].0, matches[0].1))),
        _ => {
            let ids: Vec<&str> = matches.iter().map(|(_, _, id)| *id).collect();
            bail!(
                "ambiguous question ID prefix '{needle}'; matches: {}",
                ids.join(", ")
            );
        }
    }
}

fn read_jsonl(path: &Path) -> Result<Vec<QuestionRequest>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file =
        File::open(path).with_context(|| format!("reading JSONL file {}", path.display()))?;
    let reader = BufReader::new(file);
    let mut records = Vec::new();

    for (index, line) in reader.lines().enumerate() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                eprintln!(
                    "agent-question: warning: skipping unreadable line {} in {}: {}",
                    index + 1,
                    path.display(),
                    error
                );
                continue;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<QuestionRequest>(trimmed) {
            Ok(record) => records.push(record),
            Err(error) => {
                eprintln!(
                    "agent-question: warning: skipping corrupt line {} in {}: {}",
                    index + 1,
                    path.display(),
                    error
                );
            }
        }
    }

    Ok(records)
}

fn write_jsonl_atomic(path: &Path, records: &[QuestionRequest]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("target path {} has no parent directory", path.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("creating directory {}", parent.display()))?;

    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state.jsonl");
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{filename}.tmp.{}.{seq}", std::process::id()));

    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .with_context(|| format!("creating temp file {}", tmp_path.display()))?;

        for record in records {
            let line = serde_json::to_string(record).context("serializing question record")?;
            writeln!(file, "{line}")?;
        }
        file.flush()?;
        file.sync_all()?;
        drop(file);

        fs::rename(&tmp_path, path)
            .with_context(|| format!("replacing {} with {}", path.display(), tmp_path.display()))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

fn non_empty_env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).and_then(|val| {
        if val.is_empty() {
            None
        } else {
            Some(PathBuf::from(val))
        }
    })
}

fn home_dir() -> Result<PathBuf> {
    env::var_os("HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| anyhow!("HOME must be absolute; set AGENT_QUESTION_DIR or XDG_STATE_HOME"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Question, QuestionKind, QuestionOption, SelectedOption};
    use serde_json::json;

    fn test_agent() -> AgentInfo {
        AgentInfo {
            id: "test-agent".to_string(),
            session_id: Some("sess-1".to_string()),
            name: None,
            slug: None,
            session_file: None,
            cwd: None,
        }
    }

    fn test_spec(subject: &str) -> NewRequestSpec {
        NewRequestSpec {
            subject: subject.to_string(),
            context: None,
            questions: vec![Question {
                id: "choice".to_string(),
                label: Some("Choice".to_string()),
                prompt: "Pick one".to_string(),
                context: None,
                kind: QuestionKind::SingleSelect,
                options: vec![
                    QuestionOption {
                        value: "a".to_string(),
                        label: "Option A".to_string(),
                        description: None,
                        recommended: true,
                    },
                    QuestionOption {
                        value: "b".to_string(),
                        label: "Option B".to_string(),
                        description: None,
                        recommended: false,
                    },
                ],
            }],
            metadata: json!({}),
        }
    }

    backend_specs!(super::Store::new, super::Store::sqlite; lifecycle_create_answer_edit_and_prune);

    fn lifecycle_create_answer_edit_and_prune(open: fn(std::path::PathBuf) -> Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path().to_path_buf());

        let created = store.create(test_spec("First"), test_agent()).unwrap();
        assert_eq!(created.status, RequestStatus::Pending);
        assert_eq!(created.revision, 0);
        assert_eq!(store.list_active().unwrap().len(), 1);
        assert_eq!(store.list_history().unwrap().len(), 0);

        // Answer moves from active -> history with revision 1.
        let answered = store
            .answer(
                &created.id[..8],
                Response {
                    answers: vec![Answer {
                        question_id: "choice".to_string(),
                        selected: vec![SelectedOption {
                            value: "a".to_string(),
                            label: String::new(),
                        }],
                        notes: Some("go fast".to_string()),
                        skipped: false,
                    }],
                    notes: None,
                    answered_by: Some("human".to_string()),
                },
            )
            .unwrap();
        assert_eq!(answered.status, RequestStatus::Answered);
        assert_eq!(answered.revision, 1);
        assert_eq!(store.list_active().unwrap().len(), 0);
        assert_eq!(store.list_history().unwrap().len(), 1);

        // Modifying an answered entry in history bumps revision to 2.
        let edited = store
            .answer(
                &created.id,
                Response {
                    answers: vec![Answer {
                        question_id: "choice".to_string(),
                        selected: vec![],
                        notes: Some("Actually neither; use C".to_string()),
                        skipped: false,
                    }],
                    notes: None,
                    answered_by: Some("human".to_string()),
                },
            )
            .unwrap();
        assert_eq!(edited.revision, 2);
        assert_eq!(
            edited.response.as_ref().unwrap().answers[0]
                .notes
                .as_deref(),
            Some("Actually neither; use C")
        );

        // Dry-run prune leaves history untouched.
        let dry = store
            .prune(
                &PruneFilter {
                    before: None,
                    keep: Some(0),
                    all: false,
                },
                true,
            )
            .unwrap();
        assert_eq!(dry.removed_count, 1);
        assert_eq!(store.list_history().unwrap().len(), 1);

        // Real prune removes it.
        let real = store
            .prune(
                &PruneFilter {
                    before: None,
                    keep: None,
                    all: true,
                },
                false,
            )
            .unwrap();
        assert_eq!(real.removed_count, 1);
        assert_eq!(store.list_history().unwrap().len(), 0);
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("30m").unwrap(), Duration::minutes(30));
        assert_eq!(parse_duration("24h").unwrap(), Duration::hours(24));
        assert_eq!(parse_duration("7d").unwrap(), Duration::days(7));
        assert_eq!(parse_duration("2w").unwrap(), Duration::weeks(2));
        assert!(parse_duration("0d").is_err());
        assert!(parse_duration("7x").is_err());
    }
}
