//! Parse one file with oxc and pull out every import it makes.
//!
//! Covers `import ... from`, `import type`, `export ... from`, `export * from`,
//! `import('...')` and `require('...')`. An `import()` or `require()` whose
//! path is built at runtime can't be followed, so it is reported instead of
//! dropped.

use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Argument, CallExpression, ExportAllDeclaration, ExportFromDeclaration, Expression,
    ImportDeclaration, ImportExpression, StringLiteral, TemplateLiteral,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde::Serialize;

use crate::walk::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportKind {
    /// `import { a } from './a'`
    Import,
    /// `export { a } from './a'`, `export * from './a'`
    Reexport,
    /// `import('./a')`
    Dynamic,
    /// `require('./a')`
    Require,
}

impl ImportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Reexport => "reexport",
            Self::Dynamic => "dynamic",
            Self::Require => "require",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub specifier: String,
    pub kind: ImportKind,
    /// `import type` / `export type`: erased at runtime, but still a dependency.
    pub type_only: bool,
    /// 1-based line of the import.
    pub line: u32,
}

/// An import Kernel saw but cannot follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opaque {
    pub line: u32,
    pub reason: &'static str,
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub imports: Vec<Import>,
    pub opaque: Vec<Opaque>,
    /// Syntax errors. oxc recovers from most, so imports are still collected.
    pub errors: usize,
}

pub const NON_LITERAL_IMPORT: &str = "dynamic import with a non-literal path";
pub const NON_LITERAL_REQUIRE: &str = "require with a non-literal path";
pub const SYNTAX_ERROR: &str = "syntax error: imports in this file may be missing";

pub fn parse(path: &Path, language: Language, source: &str) -> Parsed {
    let source_type = SourceType::from_path(path)
        .unwrap_or_default()
        // Plenty of React projects put JSX in plain .js files.
        .with_jsx(!matches!(language, Language::TypeScript));

    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type).parse();

    let mut collector = Collector::default();
    collector.visit_program(&ret.program);

    let lines = LineIndex::new(source);
    let errors = ret.diagnostics.errors().count();
    if errors > 0 {
        // oxc recovers from some errors, but on others it returns an empty
        // program. Either way the imports may be incomplete, so say so.
        let first = ret.diagnostics.errors().next();
        let offset = first
            .and_then(|d| d.labels.first())
            .map_or(0, |l| l.offset());
        collector.opaque.push((offset, SYNTAX_ERROR));
    }
    Parsed {
        imports: collector
            .found
            .into_iter()
            .map(|(specifier, kind, type_only, offset)| Import {
                specifier,
                kind,
                type_only,
                line: lines.line(offset),
            })
            .collect(),
        opaque: collector
            .opaque
            .into_iter()
            .map(|(offset, reason)| Opaque {
                line: lines.line(offset),
                reason,
            })
            .collect(),
        errors,
    }
}

#[derive(Default)]
struct Collector {
    /// (specifier, kind, type_only, byte offset)
    found: Vec<(String, ImportKind, bool, u32)>,
    /// (byte offset, reason)
    opaque: Vec<(u32, &'static str)>,
}

impl Collector {
    fn push(&mut self, lit: &StringLiteral, kind: ImportKind, type_only: bool, offset: u32) {
        if let Some(s) = lit.value.as_str() {
            self.found.push((s.to_owned(), kind, type_only, offset));
        }
    }
}

/// The text of a template literal with no `${...}` parts.
fn plain_template(t: &TemplateLiteral) -> Option<String> {
    if !t.expressions.is_empty() {
        return None;
    }
    let quasi = t.quasis.first()?;
    Some(quasi.value.cooked?.as_str()?.to_owned())
}

impl<'a> Visit<'a> for Collector {
    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        self.push(
            &it.source,
            ImportKind::Import,
            it.import_kind.is_type(),
            it.span.start,
        );
    }

    fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
        self.push(
            &it.source,
            ImportKind::Reexport,
            it.export_kind.is_type(),
            it.span.start,
        );
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        self.push(
            &it.source,
            ImportKind::Reexport,
            it.export_kind.is_type(),
            it.span.start,
        );
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        let start = it.span.start;
        let path = match &it.source {
            Expression::StringLiteral(s) => s.value.as_str().map(str::to_owned),
            Expression::TemplateLiteral(t) => plain_template(t),
            _ => None,
        };
        match path {
            Some(p) => self.found.push((p, ImportKind::Dynamic, false, start)),
            None => self.opaque.push((start, NON_LITERAL_IMPORT)),
        }
        walk::walk_import_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let is_require = matches!(&it.callee, Expression::Identifier(id) if id.name == "require")
            && it.arguments.len() == 1;
        if is_require {
            let start = it.span.start;
            let path = match &it.arguments[0] {
                Argument::StringLiteral(s) => s.value.as_str().map(str::to_owned),
                Argument::TemplateLiteral(t) => plain_template(t),
                _ => None,
            };
            match path {
                Some(p) => self.found.push((p, ImportKind::Require, false, start)),
                None => self.opaque.push((start, NON_LITERAL_REQUIRE)),
            }
        }
        walk::walk_call_expression(self, it);
    }
}

/// Turns byte offsets into 1-based line numbers.
struct LineIndex(Vec<u32>);

impl LineIndex {
    fn new(source: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i as u32 + 1))
            .collect();
        Self(starts)
    }

    fn line(&self, offset: u32) -> u32 {
        self.0.partition_point(|&start| start <= offset) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imports(src: &str) -> Vec<(String, ImportKind, bool, u32)> {
        parse(Path::new("a.ts"), Language::TypeScript, src)
            .imports
            .into_iter()
            .map(|i| (i.specifier, i.kind, i.type_only, i.line))
            .collect()
    }

    #[test]
    fn finds_every_kind_of_import() {
        let src = "\
import { a } from './a';
import type { B } from './b';
export { c } from './c';
export * from './d';
export type { E } from './e';
const f = () => import('./f');
const g = require('./g');
const h = import(`./h`);
";
        assert_eq!(
            imports(src),
            [
                ("./a".into(), ImportKind::Import, false, 1),
                ("./b".into(), ImportKind::Import, true, 2),
                ("./c".into(), ImportKind::Reexport, false, 3),
                ("./d".into(), ImportKind::Reexport, false, 4),
                ("./e".into(), ImportKind::Reexport, true, 5),
                ("./f".into(), ImportKind::Dynamic, false, 6),
                ("./g".into(), ImportKind::Require, false, 7),
                ("./h".into(), ImportKind::Dynamic, false, 8),
            ]
        );
    }

    #[test]
    fn reports_runtime_paths_instead_of_dropping_them() {
        let src = "const x = import(name);\nconst y = require(`./${dir}/z`);\n";
        let parsed = parse(Path::new("a.ts"), Language::TypeScript, src);
        assert!(parsed.imports.is_empty());
        assert_eq!(
            parsed.opaque,
            [
                Opaque {
                    line: 1,
                    reason: NON_LITERAL_IMPORT
                },
                Opaque {
                    line: 2,
                    reason: NON_LITERAL_REQUIRE
                },
            ]
        );
    }

    #[test]
    fn ignores_strings_that_are_not_imports() {
        let src = "const s = './not-an-import';\nobj.require('./x');\nfoo('./y');\n";
        assert!(imports(src).is_empty());
    }

    #[test]
    fn parses_jsx_in_plain_js_files() {
        let src = "import React from 'react';\nexport const A = () => <div />;\n";
        let parsed = parse(Path::new("a.js"), Language::JavaScript, src);
        assert_eq!(parsed.errors, 0);
        assert_eq!(parsed.imports.len(), 1);
    }

    #[test]
    fn reports_syntax_errors_with_their_line() {
        let src = "import { a } from './a';\nconst = ;\n";
        let parsed = parse(Path::new("a.ts"), Language::TypeScript, src);
        assert!(parsed.errors > 0);
        assert_eq!(
            parsed.opaque,
            [Opaque {
                line: 2,
                reason: SYNTAX_ERROR
            }]
        );
    }
}
