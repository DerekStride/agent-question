use super::*;
use rusqlite::{params, Connection, Params, TransactionBehavior};

#[derive(Debug, Clone)]
pub(super) struct Database(pub PathBuf);

const SCHEMA: &str = "
CREATE TABLE requests (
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
PRAGMA application_id = 1095848276;
PRAGMA user_version = 1;";

impl Database {
    fn open(&self) -> Result<Connection> {
        fs::create_dir_all(self.0.parent().unwrap())?;
        let mut conn = Connection::open(&self.0)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        if conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 0 {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Another process may have initialized the database while we waited.
            let empty: bool = tx.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)
                    AND application_id=0 AND user_version=0
                 FROM pragma_application_id, pragma_user_version",
                [],
                |r| r.get(0),
            )?;
            if empty {
                tx.execute_batch(SCHEMA)?;
            }
            tx.commit()?;
        }
        let valid: bool = conn.query_row(
            "SELECT application_id=1095848276 AND user_version=1
             FROM pragma_application_id, pragma_user_version",
            [],
            |r| r.get(0),
        )?;
        if !valid {
            bail!(
                "unrecognized database or unsupported schema at {}",
                self.0.display()
            );
        }
        Ok(conn)
    }

    pub(super) fn create(&self, r: QuestionRequest) -> Result<QuestionRequest> {
        self.open()?.execute(
            "INSERT INTO requests
            (id,version,subject,context,agent,questions,metadata,created_at,updated_at,status,revision)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?8,'pending',0)",
            params![
                r.id, r.version, r.subject, r.context,
                serde_json::to_string(&r.agent)?,
                serde_json::to_string(&r.questions)?,
                r.metadata.to_string(), r.created_at,
            ],
        )?;
        Ok(r)
    }

    pub(super) fn list(&self, active: bool) -> Result<Vec<QuestionRequest>> {
        list(&self.open()?, active)
    }

    pub(super) fn snapshot(&self) -> Result<(Vec<QuestionRequest>, Vec<QuestionRequest>)> {
        let mut conn = self.open()?;
        let tx = conn.transaction()?;
        Ok((list(&tx, true)?, list(&tx, false)?))
    }

    pub(super) fn find(&self, id: &str) -> Result<Option<(RecordLocation, QuestionRequest)>> {
        find(&self.open()?, id)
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
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (_, mut r) =
            find(&tx, id)?.with_context(|| format!("no question request found matching '{id}'"))?;
        revision.apply(&mut r)?;
        tx.execute(
            "UPDATE requests SET status=?1, revision=?2, response=?3, updated_at=?4, answered_at=?5,
            history_order=coalesce(history_order,(SELECT coalesce(max(history_order),0)+1 FROM requests))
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
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (kept, removed) = partition_prune(list(&tx, false)?, filter);
        if !dry_run {
            let mut delete =
                tx.prepare("DELETE FROM requests WHERE id=? AND history_order IS NOT NULL")?;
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
    let mut stmt = conn.prepare(&format!("SELECT * FROM requests {clause}"))?;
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
