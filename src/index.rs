//! The index: one SQLite file at `.kernel/index.db`.
//!
//! A scan rebuilds it from scratch into a temporary file, then swaps it in,
//! so a reader never sees a half-written index.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};

use crate::resolve::Target;
use crate::scan::Scan;

/// Bump when the tables change, so old indexes are rebuilt, not misread.
pub const SCHEMA_VERSION: i32 = 1;

const SCHEMA: &str = "
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE files (
    path          TEXT PRIMARY KEY,   -- relative to the root, '/' separators
    language      TEXT NOT NULL,      -- typescript | tsx | javascript | jsx
    is_test       INTEGER NOT NULL,
    syntax_errors INTEGER NOT NULL
);
CREATE TABLE imports (
    from_path TEXT NOT NULL,          -- the importing file
    line      INTEGER NOT NULL,
    specifier TEXT NOT NULL,          -- as written: '../auth', '@/auth/login', 'react'
    kind      TEXT NOT NULL,          -- import | reexport | dynamic | require
    type_only INTEGER NOT NULL,
    to_path   TEXT,                   -- set when it leads to a project file
    package   TEXT                    -- set for npm packages and Node built-ins
);
CREATE INDEX imports_by_target ON imports (to_path);
CREATE INDEX imports_by_source ON imports (from_path);
CREATE TABLE unresolved (
    file   TEXT NOT NULL,
    line   INTEGER NOT NULL,
    reason TEXT NOT NULL
);
";

/// Where a project's index lives.
pub fn default_path(root: &Path) -> PathBuf {
    root.join(".kernel").join("index.db")
}

/// Write `scan` to a fresh index at `db_path`, replacing any old one.
pub fn save(scan: &Scan, db_path: &Path) -> Result<()> {
    let dir = db_path.parent().context("index path has no folder")?;
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;

    let tmp = db_path.with_extension(format!("db.tmp-{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    write(scan, &tmp).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    fs::rename(&tmp, db_path).with_context(|| format!("cannot replace {}", db_path.display()))?;
    Ok(())
}

fn write(scan: &Scan, path: &Path) -> Result<()> {
    let mut conn = Connection::open(path)?;
    // Safe to skip journaling: the file is swapped in only once complete.
    conn.execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;")?;
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;

    let tx = conn.transaction()?;
    {
        let scanned_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut meta = tx.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")?;
        meta.execute(params!["kernel_version", env!("CARGO_PKG_VERSION")])?;
        meta.execute(params!["root", scan.root.display().to_string()])?;
        meta.execute(params!["scanned_at", scanned_at.to_string()])?;

        let mut file = tx.prepare(
            "INSERT INTO files (path, language, is_test, syntax_errors) VALUES (?1, ?2, ?3, ?4)",
        )?;
        let mut import = tx.prepare(
            "INSERT INTO imports (from_path, line, specifier, kind, type_only, to_path, package)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for f in &scan.files {
            let language = serde_json::to_value(f.file.language)?;
            file.execute(params![
                f.file.path,
                language.as_str(),
                f.file.is_test,
                f.syntax_errors as i64
            ])?;
            for i in &f.imports {
                let (to_path, package) = match &i.target {
                    Target::File(p) => (Some(p.as_str()), None),
                    Target::Package(p) => (None, Some(p.as_str())),
                    Target::Unresolved(_) => (None, None),
                };
                import.execute(params![
                    f.file.path,
                    i.line,
                    i.specifier,
                    i.kind.as_str(),
                    i.type_only,
                    to_path,
                    package
                ])?;
            }
        }

        let mut unresolved =
            tx.prepare("INSERT INTO unresolved (file, line, reason) VALUES (?1, ?2, ?3)")?;
        for u in &scan.unresolved {
            unresolved.execute(params![u.file, u.line, u.reason])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Open an existing index for reading.
pub fn open(db_path: &Path) -> Result<Connection> {
    if !db_path.is_file() {
        bail!("no index at {}; run `kernel scan` first", db_path.display());
    }
    let conn = Connection::open(db_path)?;
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        bail!("the index was made by another Kernel version; run `kernel scan` again");
    }
    Ok(conn)
}

/// Project files that import `path` directly.
pub fn importers(conn: &Connection, path: &str) -> Result<Vec<String>> {
    column(
        conn,
        "SELECT DISTINCT from_path FROM imports WHERE to_path = ?1 ORDER BY 1",
        path,
    )
}

/// Project files that `path` imports directly.
pub fn dependencies(conn: &Connection, path: &str) -> Result<Vec<String>> {
    column(
        conn,
        "SELECT DISTINCT to_path FROM imports WHERE from_path = ?1 AND to_path IS NOT NULL ORDER BY 1",
        path,
    )
}

fn column(conn: &Connection, sql: &str, arg: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([arg], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every place the last scan could not follow.
pub fn unresolved(conn: &Connection) -> Result<Vec<crate::scan::Unresolved>> {
    let mut stmt = conn.prepare("SELECT file, line, reason FROM unresolved ORDER BY file, line")?;
    let rows = stmt.query_map([], |r| {
        Ok(crate::scan::Unresolved {
            file: r.get(0)?,
            line: r.get(1)?,
            reason: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Why an index needs rebuilding, if it does.
fn stale_reason(root: &Path, db_path: &Path) -> Result<Option<&'static str>> {
    let Ok(conn) = open(db_path) else {
        return Ok(Some("no usable index"));
    };
    let built = fs::metadata(db_path)?.modified()?;

    let mut indexed: Vec<String> = conn
        .prepare("SELECT path FROM files ORDER BY path")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    indexed.sort();
    let files = crate::walk::walk(root)?;
    if files.len() != indexed.len() || files.iter().zip(&indexed).any(|(f, p)| &f.path != p) {
        return Ok(Some("files were added or removed"));
    }

    let configs = ["tsconfig.json", "jsconfig.json", "package.json"];
    let paths = files.iter().map(|f| f.path.as_str()).chain(configs);
    for rel in paths {
        if let Ok(meta) = fs::metadata(root.join(rel))
            && meta.modified()? > built
        {
            return Ok(Some("files changed since the last scan"));
        }
    }
    Ok(None)
}

/// Rescan if the index is missing or older than the code. Returns the
/// reason when it rescanned, so callers can say so.
pub fn refresh_if_stale(root: &Path, db_path: &Path) -> Result<Option<&'static str>> {
    let reason = stale_reason(root, db_path)?;
    if reason.is_some() {
        save(&crate::scan::scan(root)?, db_path)?;
    }
    Ok(reason)
}
