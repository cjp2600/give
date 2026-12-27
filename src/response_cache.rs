//! rcli is authoritative. Serialize cache writers across give windows/processes,
//! without holding a SQLite transaction during network calls.
use crate::rcli::{self, Rcli};
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, params};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

#[derive(Clone)]
pub struct Store {
    base: PathBuf,
    binary: Option<PathBuf>,
    scope: Arc<OnceLock<String>>,
}
#[derive(Deserialize)]
struct Workspace {
    project: String,
    scope: String,
}
#[derive(Deserialize)]
struct Record {
    id: i64,
    project: String,
    title: String,
    markdown: String,
    saved_at: String,
    updated_at: String,
}
#[derive(Deserialize)]
struct Page {
    library_id: String,
    revision: i64,
    reset: bool,
    has_more: bool,
    upserted: Vec<Record>,
    deleted: Vec<i64>,
}
impl Store {
    pub fn new(base: PathBuf, binary: Option<PathBuf>) -> Self {
        Self {
            base,
            binary,
            scope: Default::default(),
        }
    }
    fn client(&self, project: Option<&Path>) -> Result<Rcli> {
        let binary = self
            .binary
            .clone()
            .or_else(|| rcli::locate(&crate::settings::current().rcli_path))
            .context("rcli is not installed")?;
        let dir = project.unwrap_or(&self.base);
        Ok(Rcli::new(binary, dir.to_owned()).quiet())
    }
    pub fn resolve(&self, project: Option<&Path>) -> Result<String> {
        std::fs::create_dir_all(&self.base)?;
        let context: Workspace = self
            .client(project)?
            .json(&["response", "context"], Duration::from_secs(10))
            .context("Update rcli to use Responses")?;
        ensure!(
            !context.project.is_empty()
                && !context.scope.is_empty()
                && context.scope.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid response context"
        );
        ensure!(
            self.scope.get_or_init(|| context.scope.clone()) == &context.scope,
            "rcli profile changed. Reopen give to switch libraries."
        );
        Ok(context.project)
    }
    pub(crate) fn open(&self) -> Result<Connection> {
        let scope = self.scope.get().context("Response cache not ready")?;
        let db = Connection::open(self.base.join(format!("responses-{scope}.sqlite")))?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS responses(
        id INTEGER PRIMARY KEY, title TEXT NOT NULL,project TEXT NOT NULL,markdown TEXT NOT NULL,
        created_at INTEGER NOT NULL,nanos INTEGER NOT NULL,updated_at TEXT NOT NULL,search TEXT NOT NULL,
        agent TEXT DEFAULT '',session TEXT DEFAULT '');
        CREATE INDEX IF NOT EXISTS by_time ON responses(created_at DESC,nanos DESC,id DESC);
        CREATE TABLE IF NOT EXISTS cursor(singleton INTEGER PRIMARY KEY,library TEXT,revision INTEGER);
        INSERT OR IGNORE INTO cursor VALUES(1,'',0);
")?;
        Ok(db)
    }
    fn lock(&self) -> Result<std::fs::File> {
        let file = std::fs::File::create(self.base.join("responses.lock"))?;
        file.lock()?;
        Ok(file)
    }
    fn sync_locked(&self) -> Result<()> {
        let mut db = self.open()?;
        let client = self.client(None)?;
        loop {
            let (library, revision): (String, i64) =
                db.query_row("SELECT library,revision FROM cursor", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            let page: Page = client.json(
                &[
                    "response",
                    "sync",
                    "--limit",
                    "250",
                    "--library-id",
                    &library,
                    "--since-revision",
                    &revision.to_string(),
                ],
                Duration::from_secs(45),
            )?;
            ensure!(
                !page.library_id.is_empty()
                    && (page.reset || (page.library_id == library && page.revision >= revision))
                    && (!page.has_more || page.revision > if page.reset { 0 } else { revision }),
                "Invalid response cursor"
            );
            let tx = db.transaction()?;
            if page.reset {
                tx.execute("DELETE FROM responses", [])?;
            }
            for item in page.upserted {
                item.cache(&tx)?;
            }
            for id in page.deleted {
                tx.execute("DELETE FROM responses WHERE id=?", [id])?;
            }
            tx.execute(
                "UPDATE cursor SET library=?, revision=?",
                params![page.library_id, page.revision],
            )?;
            tx.commit()?;
            if !page.has_more {
                return Ok(());
            }
        }
    }
    pub fn sync(&self) -> Result<()> {
        self.resolve(None)?;
        let _guard = self.lock()?;
        self.sync_locked()
    }
    fn write(&self, project: Option<&Path>, args: &[&str], body: Option<&str>) -> Result<Record> {
        let values = self.client(project)?.json_values_with(
            args,
            Duration::from_secs(45),
            body.map(|s| s.as_bytes().to_vec()),
        )?;
        Ok(serde_json::from_value(
            values.into_iter().next().context("Empty response")?,
        )?)
    }
    fn create_locked(
        &self,
        origin: &crate::saved_replies::Origin,
        title: &str,
        markdown: &str,
    ) -> Result<i64> {
        let item = self.write(
            Some(Path::new(&origin.project)),
            &["response", "create", "--title", title],
            Some(markdown),
        )?;
        let db = self.open()?;
        item.cache(&db)
            .context("Saved on VPS. Refresh Responses before retrying")?;
        db.execute(
            "UPDATE responses SET agent=?,session=? WHERE id=?",
            params![origin.agent, origin.session, item.id],
        )?;
        Ok(item.id)
    }
    pub(crate) fn create(
        &self,
        origin: &crate::saved_replies::Origin,
        title: &str,
        markdown: &str,
    ) -> Result<i64> {
        ensure!(
            !origin.project.is_empty(),
            "Open a project before saving a response"
        );
        self.resolve(Some(Path::new(&origin.project)))?;
        let _guard = self.lock()?;
        self.create_locked(origin, title, markdown)
    }
    pub(crate) fn change(
        &self,
        id: i64,
        action: &str,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<String> {
        self.resolve(None)?;
        let _guard = self.lock()?;
        let id_text = id.to_string();
        let mut args = vec!["response", action, &id_text];
        if let Some(name) = title {
            args.extend(["--", name]);
        }
        let item = self.write(None, &args, body)?;
        ensure!(item.id == id, "Unexpected response ID");
        let db = self.open()?;
        if action == "delete" {
            db.execute("DELETE FROM responses WHERE id=?", [id])?;
        } else {
            item.cache(&db)?;
        }
        Ok(item.title)
    }
}
impl Record {
    fn cache(&self, db: &Connection) -> Result<()> {
        let date = chrono::DateTime::parse_from_rfc3339(&self.saved_at)?;
        ensure!(self.id > 0 && !self.project.is_empty(), "Invalid response");
        db.execute("INSERT INTO responses(id,title,project,markdown,created_at,nanos,updated_at,search)
        VALUES (?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET title=excluded.title,project=excluded.project,
        markdown=excluded.markdown,created_at=excluded.created_at,nanos=excluded.nanos,updated_at=excluded.updated_at,search=excluded.search",
        params![self.id,self.title,self.project,self.markdown,date.timestamp(),date.timestamp_subsec_nanos(),self.updated_at,format!("{}\n{}",self.title.to_lowercase(),self.markdown.to_lowercase())])?;
        Ok(())
    }
}
