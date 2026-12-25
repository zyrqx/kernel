//! Symbol-level answers: where a name is defined, every file that re-exports
//! it, and every place that uses it, renamed or not.

use std::collections::{HashSet, VecDeque};

use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::parse::Ref;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Definition {
    pub file: String,
    pub name: String,
    pub line: u32,
    pub code: String,
}

/// A file that makes the symbol importable, under `name`: the defining file
/// (depth 0) or a re-exporter like a barrel `index.ts` (depth 1+).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Face {
    pub file: String,
    pub name: String,
    pub depth: u32,
    /// The re-export statement (unset for the defining file).
    pub line: u32,
    pub specifier: String,
    /// Files from here back to the definition, nearest first.
    pub via: Vec<String>,
}

/// A file that imports the symbol, with every line that uses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Use {
    pub file: String,
    /// The name it has in this file (differs when renamed).
    pub local: String,
    pub import_line: u32,
    pub specifier: String,
    pub kind: String,
    pub type_only: bool,
    pub refs: Vec<Ref>,
    /// Imported the whole module (`import()`, `require()`), so Kernel can't
    /// see which names it uses.
    pub whole_module: bool,
    /// The face it was imported through.
    pub face_depth: u32,
    /// Files from here back to the definition, nearest first.
    pub via: Vec<String>,
}

/// Exported definitions named `name`, optionally only in `file`.
pub fn definitions(conn: &Connection, name: &str, file: Option<&str>) -> Result<Vec<Definition>> {
    let mut stmt = conn.prepare(
        "SELECT file, name, line, code FROM exports
         WHERE name = ?1 AND (?2 IS NULL OR file = ?2) ORDER BY file, line",
    )?;
    let rows = stmt.query_map(params![name, file], |r| {
        Ok(Definition {
            file: r.get(0)?,
            name: r.get(1)?,
            line: r.get(2)?,
            code: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Exported names that look like `name`, for "did you mean".
pub fn similar_names(conn: &Connection, name: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT name FROM exports WHERE name LIKE ?1 ESCAPE '\\' ORDER BY length(name), name LIMIT 5",
    )?;
    let pattern = format!(
        "%{}%",
        name.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let rows = stmt.query_map([pattern], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The defining file and every file that re-exports `name` from it,
/// following chains of re-exports (`export *` and `export { a as b }`).
pub fn faces(conn: &Connection, file: &str, name: &str) -> Result<Vec<Face>> {
    let mut stmt = conn.prepare(
        "SELECT i.from_path, i.line, i.specifier, b.imported, b.local
         FROM imports i JOIN bindings b ON b.import_id = i.id
         WHERE i.to_path = ?1 AND i.kind = 'reexport'
         ORDER BY i.from_path, i.line",
    )?;
    let root = Face {
        file: file.into(),
        name: name.into(),
        depth: 0,
        line: 0,
        specifier: String::new(),
        via: vec![],
    };
    let mut seen: HashSet<(String, String)> =
        HashSet::from([(root.file.clone(), root.name.clone())]);
    let mut out = vec![root];
    let mut queue = VecDeque::from([0usize]);

    while let Some(i) = queue.pop_front() {
        let face = out[i].clone();
        let rows = stmt.query_map([&face.file], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (from, line, specifier, imported, local) = row?;
            let exported = if imported == face.name {
                local // export { name } / export { name as other }
            } else if imported == "*" && local == "*" && face.name != "default" {
                // export * passes every name but default through, unless the
                // file exports that name itself, which hides the star.
                if names_explicitly(conn, &from, &face.name)? {
                    continue;
                }
                face.name.clone()
            } else {
                continue;
            };
            if seen.insert((from.clone(), exported.clone())) {
                let mut via = vec![face.file.clone()];
                via.extend(face.via.iter().cloned());
                out.push(Face {
                    file: from,
                    name: exported,
                    depth: face.depth + 1,
                    line,
                    specifier,
                    via,
                });
                queue.push_back(out.len() - 1);
            }
        }
    }
    Ok(out)
}

/// Does `file` export `name` itself, or re-export it by name?
fn names_explicitly(conn: &Connection, file: &str, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM exports WHERE file = ?1 AND name = ?2)
             OR EXISTS (SELECT 1 FROM imports i JOIN bindings b ON b.import_id = i.id
                        WHERE i.from_path = ?1 AND i.kind = 'reexport' AND b.local = ?2 AND b.imported != '*')",
        params![file, name],
        |r| r.get(0),
    )?)
}

/// Every import of any of `faces`, with the lines that use the symbol.
pub fn uses(conn: &Connection, faces: &[Face]) -> Result<Vec<Use>> {
    let mut imports = conn.prepare(
        "SELECT i.id, i.from_path, i.line, i.specifier, i.kind, i.type_only, b.imported, b.local
         FROM imports i JOIN bindings b ON b.import_id = i.id
         WHERE i.to_path = ?1 AND i.kind != 'reexport' AND (b.imported = ?2 OR b.imported = '*')
         ORDER BY i.from_path, i.line",
    )?;
    let mut refs = conn
        .prepare("SELECT line, code FROM refs WHERE import_id = ?1 AND local = ?2 ORDER BY line")?;

    let mut out = Vec::new();
    for face in faces {
        let rows = imports.query_map(params![face.file, face.name], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?;
        for row in rows {
            let (id, file, import_line, specifier, kind, type_only, imported, local) = row?;
            let all: Vec<Ref> = refs
                .query_map(params![id, local], |r| {
                    Ok(Ref {
                        line: r.get(0)?,
                        code: r.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;

            let whole_module = imported == "*" && local.is_empty();
            let lines = if imported == "*" && !local.is_empty() {
                // `import * as ns` / `const lib = require()`: keep the lines
                // that reach this name, like `ns.login(...)`.
                let dot = format!("{local}.{}", face.name);
                let opt = format!("{local}?.{}", face.name);
                let hits: Vec<Ref> = all
                    .into_iter()
                    .filter(|r| r.code.contains(&dot) || r.code.contains(&opt))
                    .collect();
                if hits.is_empty() {
                    continue; // imports the module but never this name
                }
                hits
            } else {
                all
            };

            let mut via = vec![face.file.clone()];
            via.extend(face.via.iter().cloned());
            out.push(Use {
                file,
                local,
                import_line,
                specifier,
                kind,
                type_only,
                refs: lines,
                whole_module,
                face_depth: face.depth,
                via,
            });
        }
    }
    out.sort_by(|a, b| {
        (a.face_depth, &a.file, a.import_line).cmp(&(b.face_depth, &b.file, b.import_line))
    });
    Ok(out)
}
