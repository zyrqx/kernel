//! The index: one SQLite file at `.kernel/index.db`.
//!
//! A scan rebuilds it from scratch into a temporary file, then swaps it in,
//! so a reader never sees a half-written index.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};

use crate::resolve::Target;
use crate::scan::{Scan, Unresolved};

/// Bump when the tables change, so old indexes are rebuilt, not misread.
pub const SCHEMA_VERSION: i32 = 2;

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
    id        INTEGER PRIMARY KEY,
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
-- The names an import brings in. For a re-export, local is the exported name.
CREATE TABLE bindings (
    import_id INTEGER NOT NULL,
    imported  TEXT NOT NULL,          -- a name, 'default', or '*' (whole module)
    local     TEXT NOT NULL
);
CREATE INDEX bindings_by_import ON bindings (import_id);
-- Lines where an imported name is used in the importing file.
CREATE TABLE refs (
    import_id INTEGER NOT NULL,
    local     TEXT NOT NULL,
    line      INTEGER NOT NULL,
    code      TEXT NOT NULL
);
CREATE INDEX refs_by_import ON refs (import_id, local);
-- Names a file defines and exports.
CREATE TABLE exports (
    file TEXT NOT NULL,
    name TEXT NOT NULL,
    line INTEGER NOT NULL,
    code TEXT NOT NULL
);
CREATE INDEX exports_by_name ON exports (name);
CREATE INDEX exports_by_file ON exports (file);
CREATE TABLE unresolved (
    file   TEXT NOT NULL,
    line   INTEGER NOT NULL,
    reason TEXT NOT NULL
);
-- a and b were changed in the same commit `together` times.
CREATE TABLE co_changes (
    a         TEXT NOT NULL,
    b         TEXT NOT NULL,
    together  INTEGER NOT NULL,
    a_commits INTEGER NOT NULL
);
CREATE INDEX co_changes_by_file ON co_changes (a);
";

pub fn default_path(root: &Path) -> PathBuf {
    root.join(".kernel").join("index.db")
}

/// Write `scan` to a fresh index at `db_path`, replacing any old one.
pub fn save(scan: &Scan, db_path: &Path) -> Result<()> {
    let dir = db_path.parent().context("index path has no folder")?;
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    // Keep the index out of `git status`, or it would show up as a change.
    if dir.file_name().is_some_and(|n| n == ".kernel") {
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            let _ = fs::write(ignore, "*\n");
        }
    }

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
        if let Some(head) = &scan.git_head {
            meta.execute(params!["git_head", head])?;
        }

        let mut file = tx.prepare(
            "INSERT INTO files (path, language, is_test, syntax_errors) VALUES (?1, ?2, ?3, ?4)",
        )?;
        let mut import = tx.prepare(
            "INSERT INTO imports (from_path, line, specifier, kind, type_only, to_path, package)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        let mut binding =
            tx.prepare("INSERT INTO bindings (import_id, imported, local) VALUES (?1, ?2, ?3)")?;
        let mut reference =
            tx.prepare("INSERT INTO refs (import_id, local, line, code) VALUES (?1, ?2, ?3, ?4)")?;
        let mut export =
            tx.prepare("INSERT INTO exports (file, name, line, code) VALUES (?1, ?2, ?3, ?4)")?;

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
                let id = import.insert(params![
                    f.file.path,
                    i.line,
                    i.specifier,
                    i.kind.as_str(),
                    i.type_only,
                    to_path,
                    package
                ])?;
                if to_path.is_none() {
                    continue; // names of packages aren't project symbols
                }
                for b in &i.names {
                    binding.execute(params![id, b.imported, b.local])?;
                    for r in &b.refs {
                        reference.execute(params![id, b.local, r.line, r.code])?;
                    }
                }
            }
            for e in &f.exports {
                export.execute(params![f.file.path, e.name, e.line, e.code])?;
            }
        }

        let mut unresolved =
            tx.prepare("INSERT INTO unresolved (file, line, reason) VALUES (?1, ?2, ?3)")?;
        for u in &scan.unresolved {
            unresolved.execute(params![u.file, u.line, u.reason])?;
        }

        let mut co = tx.prepare(
            "INSERT INTO co_changes (a, b, together, a_commits) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for c in &scan.co_changes {
            co.execute(params![c.a, c.b, c.together, c.a_commits])?;
        }
    }
    tx.commit()?;
    Ok(())
}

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

pub fn unresolved(conn: &Connection) -> Result<Vec<Unresolved>> {
    let mut stmt = conn.prepare("SELECT file, line, reason FROM unresolved ORDER BY file, line")?;
    let rows = stmt.query_map([], |r| {
        Ok(Unresolved {
            file: r.get(0)?,
            line: r.get(1)?,
            reason: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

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
    let paths = files
        .iter()
        .map(|f| f.path.as_str())
        .chain(configs)
        .chain(crate::vite::CONFIG_FILES.iter().copied());
    for rel in paths {
        if let Ok(m) = fs::metadata(root.join(rel))
            && m.modified()? > built
        {
            return Ok(Some("files changed since the last scan"));
        }
    }

    if meta(&conn, "git_head")? != crate::git::head(root) {
        return Ok(Some("new git commits since the last scan"));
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
