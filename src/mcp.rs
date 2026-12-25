//! `kernel mcp`: the same answers as the CLI, for AI agents, over the Model
//! Context Protocol (JSON-RPC 2.0, one message per line on stdin/stdout).
//!
//! Every tool call checks the index first and rescans if the code changed,
//! so an agent never needs to run `scan` itself.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};

use crate::query::{self, CoChangeHit, Project, Scope};

/// Protocol versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
Kernel knows how this JavaScript/TypeScript project's files and exported symbols connect, \
from a static index that is refreshed automatically before every answer.
- Before editing a file or an exported function, call kernel_impact on it (use file#name for one \
symbol) to see what depends on it and which tests to run. With no targets it uses the uncommitted \
git changes.
- To see where a symbol is defined and every place it is used (including renamed imports and \
re-exports through barrel files), call kernel_find instead of grep.
- After a change, call kernel_tests for the command that runs just the tests it reaches.
- Answers list places Kernel could not follow (runtime-built import paths); check those by hand.
Paths are relative to the project root.";

/// Run the server until stdin closes.
pub fn serve(root: &Path, db: Option<PathBuf>) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| format!("cannot open {}", root.display()))?;
    let server = Server { root, db };
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle_line(&line) {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}

pub struct Server {
    pub root: PathBuf,
    pub db: Option<PathBuf>,
}

fn error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

impl Server {
    /// Handle one incoming line; `None` for notifications, which get no reply.
    pub fn handle_line(&self, line: &str) -> Option<Value> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(error(Value::Null, -32700, format!("parse error: {e}"))),
        };
        if msg.is_array() {
            return Some(error(Value::Null, -32600, "batches are not supported"));
        }
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = id?; // notifications (initialized, cancelled...) need no reply

        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => Ok(self.call(&params)),
            "resources/list" => Ok(json!({ "resources": [] })),
            "prompts/list" => Ok(json!({ "prompts": [] })),
            _ => Err(error(
                id.clone(),
                -32601,
                format!("method not found: {method}"),
            )),
        };
        Some(match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err(e) => e,
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params["protocolVersion"].as_str().unwrap_or_default();
        let version = VERSIONS
            .iter()
            .find(|v| **v == asked)
            .unwrap_or(&VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "kernel", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    /// Run a tool. Failures are tool results with `isError`, so the agent
    /// sees the message and can correct itself.
    fn call(&self, params: &Value) -> Value {
        let name = params["name"].as_str().unwrap_or_default();
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        match self.run_tool(name, &args) {
            Ok(text) => json!({ "content": [{ "type": "text", "text": text }] }),
            Err(e) => {
                json!({ "content": [{ "type": "text", "text": format!("error: {e:#}") }], "isError": true })
            }
        }
    }

    fn open(&self) -> Result<Project> {
        Project::open(&self.root, self.db.clone())
    }

    fn run_tool(&self, name: &str, args: &Value) -> Result<String> {
        match name {
            "kernel_impact" => {
                let p = self.open()?;
                let limit = uint(args, "limit")?.unwrap_or(30) as usize;
                let depth = uint(args, "depth")?.map(|d| d as u32);
                let mut r = query::impact(&p, scope(args)?, limit, depth)?;
                r.unresolved.truncate(MAX_UNRESOLVED);
                to_json(&r)
            }
            "kernel_find" => {
                let p = self.open()?;
                let name = string(args, "name")?.context("`name` is required")?;
                let limit = uint(args, "limit")?.unwrap_or(30) as usize;
                let mut r = query::find(&p, &name)?;
                for s in &mut r.results {
                    s.shorten(limit, MAX_REFS);
                }
                to_json(&r)
            }
            "kernel_tests" => {
                let p = self.open()?;
                to_json(&query::tests(&p, scope(args)?)?)
            }
            "kernel_co_changes" => {
                let p = self.open()?;
                let file = string(args, "file")?.context("`file` is required")?;
                let path = p.normalize(&file)?;
                #[derive(Serialize)]
                struct Report {
                    file: String,
                    co_changed: Vec<CoChangeHit>,
                    commits_read: usize,
                }
                to_json(&Report {
                    co_changed: query::co_changes(&p, &path)?,
                    file: path,
                    commits_read: crate::scan::HISTORY_COMMITS,
                })
            }
            "kernel_info" => to_json(&query::project_info(&self.open()?)?),
            "kernel_scan" => {
                let scan = crate::scan::scan(&self.root)?;
                let db = self
                    .db
                    .clone()
                    .unwrap_or_else(|| crate::index::default_path(&scan.root));
                crate::index::save(&scan, &db)?;
                to_json(&json!({
                    "files": scan.files.len(),
                    "imports": scan.imports().count(),
                    "unresolved": scan.unresolved.len(),
                    "index": db.display().to_string(),
                }))
            }
            _ => bail!("unknown tool `{name}`; see tools/list"),
        }
    }
}

/// Lines of use kept per importing file in kernel_find.
const MAX_REFS: usize = 5;

/// Answers list at most this many unresolved places; the count is in the CLI.
const MAX_UNRESOLVED: usize = 20;

fn to_json<T: Serialize>(v: &T) -> Result<String> {
    Ok(serde_json::to_string(v)?)
}

fn string(args: &Value, key: &str) -> Result<Option<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => bail!("`{key}` must be a string"),
    }
}

fn uint(args: &Value, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .with_context(|| format!("`{key}` must be a whole number")),
    }
}

/// `targets` (files or file#name) or, if absent, the git changes.
fn scope(args: &Value) -> Result<Scope> {
    let targets: Vec<String> = match args.get("targets") {
        None | Some(Value::Null) => vec![],
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .context("`targets` must be strings")
            })
            .collect::<Result<_>>()?,
        Some(_) => bail!("`targets` must be a list of paths"),
    };
    let base = string(args, "base")?;
    if targets.is_empty() {
        return Ok(Scope::Diff { base });
    }
    if base.is_some() {
        bail!("`base` only works without `targets`");
    }
    Ok(Scope::Files(targets))
}

fn tools() -> Value {
    let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });
    let targets = json!({
        "type": "array",
        "items": { "type": "string" },
        "description": "Files relative to the project root, or one exported symbol as file#name (e.g. src/auth/login.ts#login). Leave out to use the uncommitted git changes."
    });
    let base = json!({
        "type": "string",
        "description": "With no targets: also include commits since the branch left this one (e.g. main)."
    });
    json!([
        {
            "name": "kernel_impact",
            "title": "What does this change affect?",
            "description": "Files that depend on the given files or symbol, nearest first, each with the import line that links it and the chain of files in between; the tests that reach the change; files that usually change in the same commits; and places Kernel could not follow. Call before editing shared code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targets": targets,
                    "base": base,
                    "limit": { "type": "integer", "minimum": 0, "description": "Most affected files to list (default 30, 0 = all). `total` always has the full count." },
                    "depth": { "type": "integer", "minimum": 1, "description": "Stop after this many import steps." }
                }
            },
            "annotations": read_only
        },
        {
            "name": "kernel_find",
            "title": "Where is this symbol defined and used?",
            "description": "Where an exported symbol is defined, which files re-export it, and every line that uses it, following renamed imports (import { a as b }), barrel files and namespace imports. Unlike grep it skips unrelated things with the same name. Suggests similar names when nothing matches.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "A symbol name (login), or file#name to pick one definition." },
                    "limit": { "type": "integer", "minimum": 0, "description": "Most importing files to list per definition (default 30, 0 = all), with up to 5 lines each. `files` and `places` always have the full counts." }
                },
                "required": ["name"]
            },
            "annotations": read_only
        },
        {
            "name": "kernel_tests",
            "title": "Which tests should I run?",
            "description": "The test files that reach a change and a shell command (run from the project root) that runs just those, using the project's test runner and package manager.",
            "inputSchema": {
                "type": "object",
                "properties": { "targets": targets, "base": base }
            },
            "annotations": read_only
        },
        {
            "name": "kernel_co_changes",
            "title": "What usually changes with this file?",
            "description": "Files that git history shows changing in the same commits as this one, with how often and whether an import connects them. Unlinked ones often need the same edit (a schema and its migration, a route and its client).",
            "inputSchema": {
                "type": "object",
                "properties": { "file": { "type": "string", "description": "A file relative to the project root." } },
                "required": ["file"]
            },
            "annotations": read_only
        },
        {
            "name": "kernel_info",
            "title": "Project overview",
            "description": "Package name, package manager, package.json scripts, test runner, file counts and the most used packages.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only
        },
        {
            "name": "kernel_scan",
            "title": "Rebuild the index",
            "description": "Rebuild the index from scratch. Rarely needed: every other tool refreshes it automatically when the code changes.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }
    ])
}
