//! The import graph, loaded from the index into memory for fast walks.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::Connection;

#[derive(Debug, Clone)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub line: u32,
    pub specifier: String,
    pub kind: String,
    pub type_only: bool,
}

#[derive(Debug, Default)]
pub struct Graph {
    pub files: HashSet<String>,
    /// Test files a runner picks up on its own.
    pub tests: HashSet<String>,
    /// Files in test folders that aren't tests themselves (setup, fixtures).
    pub helpers: HashSet<String>,
    /// For each file, the edges of files that import it.
    pub importers: HashMap<String, Vec<Edge>>,
}

impl Graph {
    pub fn load(conn: &Connection) -> Result<Self> {
        let mut g = Graph::default();

        let mut stmt = conn.prepare("SELECT path, is_test FROM files")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))?;
        for row in rows {
            let (path, is_test) = row?;
            if is_test {
                g.tests.insert(path.clone());
            }
            g.files.insert(path);
        }
        // If the project names its tests `*.test.*`, other files in test folders
        // are helpers. If it doesn't (e.g. mocha's test/*.js), they're all tests.
        if g.tests.iter().any(|t| crate::walk::is_runnable_test(t)) {
            let (tests, helpers) = std::mem::take(&mut g.tests)
                .into_iter()
                .partition(|t| crate::walk::is_runnable_test(t));
            g.tests = tests;
            g.helpers = helpers;
        }

        let mut stmt = conn.prepare(
            "SELECT from_path, to_path, line, specifier, kind, type_only
             FROM imports WHERE to_path IS NOT NULL ORDER BY from_path, line",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Edge {
                from: r.get(0)?,
                to: r.get(1)?,
                line: r.get(2)?,
                specifier: r.get(3)?,
                kind: r.get(4)?,
                type_only: r.get(5)?,
            })
        })?;
        for row in rows {
            let edge = row?;
            g.importers.entry(edge.to.clone()).or_default().push(edge);
        }
        Ok(g)
    }

    /// True if Kernel knows this path: a source file, or something imported.
    pub fn knows(&self, path: &str) -> bool {
        self.files.contains(path) || self.importers.contains_key(path)
    }
}
