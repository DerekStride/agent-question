use super::*;
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Params, Transaction, TransactionBehavior,
};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub(super) struct Database(pub PathBuf);

const SCHEMA: &str = "
CREATE TABLE agent_question_requests (
    id TEXT PRIMARY KEY NOT NULL,
    version INTEGER NOT NULL,
    subject TEXT NOT NULL,
    context TEXT,
    agent TEXT NOT NULL,
    questions TEXT NOT NULL,
    metadata TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','answered','dismissed')),
    revision INTEGER NOT NULL,
    answered_at TEXT,
    response TEXT,
    history_order INTEGER UNIQUE,
    CHECK ((status='pending' AND revision=0 AND history_order IS NULL AND response IS NULL)
        OR (status!='pending' AND revision>0 AND history_order IS NOT NULL AND response IS NOT NULL))
);
";

const AGTL: i64 = 0x4147544C;
const TIMEOUT: Duration = Duration::from_secs(15);

// Resolve existing ancestors (including macOS /var) without creating directories
// for path --json. Never canonicalize through the final database filename.
pub(super) fn resolve_path(path: &Path) -> Result<PathBuf> {
    let path = env::current_dir()?.join(path);
    let parent = path.parent().context("invalid database path")?;
    let mut existing = parent;
    let dir = loop {
        match existing.canonicalize() {
            Ok(canonical) => break canonical.join(parent.strip_prefix(existing)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                existing = existing.parent().context("missing database directory")?;
            }
            Err(e) => return Err(e.into()),
        }
    };
    let file = dir.join(path.file_name().context("invalid database filename")?);
    if file.is_symlink() {
        bail!(
            "SQLite database filename must not be a symlink: {}",
            file.display()
        );
    }
    Ok(file)
}

impl Database {
    fn open(&self) -> Result<Connection> {
        fs::create_dir_all(self.0.parent().context("invalid database path")?)?;
        let mut conn = Connection::open_with_flags(
            resolve_path(&self.0)?,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        conn.busy_timeout(TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // SQLite can return BUSY immediately when concurrent openers upgrade
        // the journal. Retry only setup, never replay a domain operation.
        let start = Instant::now();
        loop {
            match self.prepare(&mut conn) {
                Ok(()) => return Ok(conn),
                Err(err)
                    if start.elapsed() < TIMEOUT
                        && err
                            .downcast_ref::<rusqlite::Error>()
                            .and_then(|e| e.sqlite_error_code())
                            == Some(rusqlite::ErrorCode::DatabaseBusy) =>
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(err) => {
                    return Err(err).with_context(|| format!("opening {}", self.0.display()))
                }
            }
        }
    }

    fn prepare(&self, conn: &mut Connection) -> Result<()> {
        // Do not take the writer lock for ordinary reads.
        let ready = {
            let tx = conn.transaction()?;
            Self::initialized(&tx)?
        };
        if !ready {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !Self::initialized(&tx)? {
                // Only the locked recheck decides whether an untagged file is
                // adoptable. A concurrent first opener may already have tagged it.
                if tx.pragma_query_value(None, "application_id", |r| r.get::<_, i64>(0))? == 0 {
                    if fs::symlink_metadata(&self.0)?.len() != 0 {
                        bail!("allocated untagged database; choose a new --sqlite-path");
                    }
                    tx.pragma_update(None, "application_id", AGTL)?;
                }
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS agent_tools_schema_versions (
                    tool TEXT PRIMARY KEY NOT NULL,
                    version INTEGER NOT NULL CHECK (version >= 1)
                );",
                )?;
                tx.execute_batch(SCHEMA)?;
                tx.execute(
                    "INSERT INTO agent_tools_schema_versions(tool, version) VALUES ('agent-question', 1)",
                    [],
                )?;
            }
            tx.commit()?;
        }
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            bail!("SQLite WAL required, got {mode}");
        }
        Ok(())
    }

    fn initialized(conn: &Connection) -> Result<bool> {
        let (id, global, empty, versions): (i64, i64, bool, bool) = conn.query_row(
            "SELECT application_id,user_version,NOT EXISTS(SELECT 1 FROM sqlite_schema),
             EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='agent_tools_schema_versions')
             FROM pragma_application_id,pragma_user_version",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if global != 0 || (id != AGTL && !(id == 0 && empty)) {
            bail!("foreign or experimental SQLite database; choose a new --sqlite-path or explicitly export and import your data");
        }
        if !versions {
            return Ok(false);
        }
        let version: Option<i64> = conn
            .query_row(
                "SELECT version FROM agent_tools_schema_versions WHERE tool='agent-question'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match version {
            None => Ok(false),
            Some(1) => Ok(true),
            Some(v) => bail!("unsupported schema version {v} for agent-question"),
        }
    }

    // The schema may change while a writer waits. Check it only after
    // acquiring the operation lock, or in the same snapshot as a read.
    fn operation(conn: &mut Connection, behavior: TransactionBehavior) -> Result<Transaction<'_>> {
        let tx = conn.transaction_with_behavior(behavior)?;
        if !Self::initialized(&tx)? {
            bail!("missing agent-question schema");
        }
        Ok(tx)
    }

    pub(super) fn create(&self, r: QuestionRequest) -> Result<QuestionRequest> {
        let mut conn = self.open()?;
        let tx = Self::operation(&mut conn, TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO agent_question_requests
            (id,version,subject,context,agent,questions,metadata,created_at,updated_at,status,revision)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?8,'pending',0)",
            params![
                r.id, r.version, r.subject, r.context,
                serde_json::to_string(&r.agent)?,
                serde_json::to_string(&r.questions)?,
                r.metadata.to_string(), r.created_at,
            ],
        )?;
        tx.commit()?;
        Ok(r)
    }

    pub(super) fn list(&self, active: bool) -> Result<Vec<QuestionRequest>> {
        let mut conn = self.open()?;
        let tx = Self::operation(&mut conn, TransactionBehavior::Deferred)?;
        list(&tx, active)
    }

    pub(super) fn snapshot(&self) -> Result<(Vec<QuestionRequest>, Vec<QuestionRequest>)> {
        let mut conn = self.open()?;
        let tx = Self::operation(&mut conn, TransactionBehavior::Deferred)?;
        Ok((list(&tx, true)?, list(&tx, false)?))
    }

    pub(super) fn find(&self, id: &str) -> Result<Option<(RecordLocation, QuestionRequest)>> {
        let mut conn = self.open()?;
        let tx = Self::operation(&mut conn, TransactionBehavior::Deferred)?;
        find(&tx, id)
    }

    pub(super) fn answer(&self, id: &str, response: Response) -> Result<QuestionRequest> {
        self.revise(id, Revision::Answer(response))
    }

    pub(super) fn dismiss(
        &self,
        id: &str,
        reason: Option<String>,
        answered_by: Option<String>,
    ) -> Result<QuestionRequest> {
        self.revise(
            id,
            Revision::Dismiss {
                reason,
                answered_by,
            },
        )
    }

    fn revise(&self, id: &str, revision: Revision) -> Result<QuestionRequest> {
        let mut conn = self.open()?;
        let tx = Self::operation(&mut conn, TransactionBehavior::Immediate)?;
        let (_, mut r) =
            find(&tx, id)?.with_context(|| format!("no question request found matching '{id}'"))?;
        revision.apply(&mut r)?;
        tx.execute(
            "UPDATE agent_question_requests SET status=?1, revision=?2, response=?3, updated_at=?4, answered_at=?5,
            history_order=coalesce(history_order,(SELECT coalesce(max(history_order),0)+1 FROM agent_question_requests))
            WHERE id=?6",
            params![
                r.status.as_str(), r.revision, serde_json::to_string(&r.response)?,
                r.updated_at, r.answered_at, r.id,
            ],
        )?;
        tx.commit()?;
        Ok(r)
    }

    pub(super) fn prune(&self, filter: &PruneFilter, dry_run: bool) -> Result<PruneReport> {
        let mut conn = self.open()?;
        let tx = Self::operation(&mut conn, TransactionBehavior::Immediate)?;
        let (kept, removed) = partition_prune(list(&tx, false)?, filter);
        if !dry_run {
            let mut delete = tx.prepare(
                "DELETE FROM agent_question_requests WHERE id=? AND history_order IS NOT NULL",
            )?;
            for r in &removed {
                delete.execute([&r.id])?;
            }
        }
        tx.commit()?;
        Ok(PruneReport {
            dry_run,
            removed_count: removed.len(),
            remaining_count: kept.len(),
            removed_ids: removed.into_iter().map(|r| r.id).collect(),
        })
    }
}

fn list(conn: &Connection, active: bool) -> Result<Vec<QuestionRequest>> {
    if active {
        read(conn, "WHERE history_order IS NULL ORDER BY rowid", [])
    } else {
        read(
            conn,
            "WHERE history_order IS NOT NULL ORDER BY history_order",
            [],
        )
    }
}

fn find(conn: &Connection, id: &str) -> Result<Option<(RecordLocation, QuestionRequest)>> {
    let rows = read(
        conn,
        "WHERE instr(id,?1)=1 ORDER BY history_order,rowid",
        [id.trim().to_ascii_uppercase()],
    )?;
    let (active, history): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|r| r.status == RequestStatus::Pending);
    Ok(resolve_id(id, &active, &history)?.map(|(loc, index)| {
        let rows = if loc == RecordLocation::Active {
            active
        } else {
            history
        };
        (loc, rows[index].clone())
    }))
}

fn read(conn: &Connection, clause: &str, args: impl Params) -> Result<Vec<QuestionRequest>> {
    let mut stmt = conn.prepare(&format!("SELECT * FROM agent_question_requests {clause}"))?;
    let mut rows = stmt.query(args)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(QuestionRequest {
            id: row.get("id")?,
            version: row.get("version")?,
            subject: row.get("subject")?,
            context: row.get("context")?,
            agent: serde_json::from_str(&row.get::<_, String>("agent")?)?,
            questions: serde_json::from_str(&row.get::<_, String>("questions")?)?,
            metadata: serde_json::from_str(&row.get::<_, String>("metadata")?)?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            answered_at: row.get("answered_at")?,
            revision: row.get("revision")?,
            status: serde_json::from_value(serde_json::Value::String(row.get("status")?))?,
            response: row
                .get::<_, Option<String>>("response")?
                .map(|s| serde_json::from_str(&s))
                .transpose()?,
        });
    }
    Ok(result)
}
