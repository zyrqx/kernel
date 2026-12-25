//! Parse one file with oxc: its imports, the names each import brings in and
//! where those names are used, and what the file exports.
//!
//! Covers `import ... from`, `import type`, `export ... from`, `export * from`,
//! `import('...')` and `require('...')`. An `import()` or `require()` whose
//! path is built at runtime can't be followed, so it is reported instead of
//! dropped.
//!
//! Uses of imported names come from oxc's semantic analysis, so a renamed
//! import (`import { login as signIn }`) is tracked under its new name, and a
//! different variable that happens to share the name is not counted.

use std::collections::HashSet;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Argument, BindingIdentifier, BindingPattern, CallExpression, Declaration, ExportAllDeclaration,
    ExportDeclaration, ExportDefaultDeclaration, ExportFromDeclaration, ExportNamedDeclaration,
    Expression, ImportDeclaration, ImportDeclarationSpecifier, ImportExpression, ModuleExportName,
    PropertyKey, StringLiteral, TemplateLiteral, VariableDeclarator,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{Semantic, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};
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

/// A line of code where something is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ref {
    pub line: u32,
    pub code: String,
}

/// One name an import brings in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The name in the imported file: a name, `default`, or `*` (the whole module).
    pub imported: String,
    /// The name in this file. For a re-export, the name it is exported as
    /// (`*` for `export * from`). Empty when there is no binding.
    pub local: String,
    /// Where the local name is used in this file.
    pub refs: Vec<Ref>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub specifier: String,
    pub kind: ImportKind,
    /// `import type` / `export type`: erased at runtime, but still a dependency.
    pub type_only: bool,
    /// 1-based line of the import.
    pub line: u32,
    /// Empty for a bare `import './a'`, which runs the file but uses no names.
    pub names: Vec<Binding>,
}

/// A name this file defines and exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub line: u32,
    pub code: String,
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
    pub exports: Vec<Export>,
    pub opaque: Vec<Opaque>,
    /// Syntax errors. On some, oxc gives up on the file; see [`SYNTAX_ERROR`].
    pub errors: usize,
}

pub const NON_LITERAL_IMPORT: &str = "dynamic import with a non-literal path";
pub const NON_LITERAL_REQUIRE: &str = "require with a non-literal path";
pub const SYNTAX_ERROR: &str = "syntax error: imports in this file may be missing";

/// Longest code snippet kept per line.
const MAX_CODE: usize = 160;

pub fn parse(path: &Path, language: Language, source: &str) -> Parsed {
    let source_type = SourceType::from_path(path)
        .unwrap_or_default()
        // Plenty of React projects put JSX in plain .js files.
        .with_jsx(!matches!(language, Language::TypeScript));

    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type).parse();
    let semantic = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(&ret.program)
        .semantic;

    let lines = LineIndex::new(source);
    let mut c = Collector {
        sem: &semantic,
        lines: &lines,
        source,
        out: Parsed::default(),
        claimed: HashSet::new(),
    };
    c.visit_program(&ret.program);

    let errors = ret.diagnostics.errors().count();
    if errors > 0 {
        // oxc recovers from some errors, but on others it returns an empty
        // program. Either way the imports may be incomplete, so say so.
        let first = ret.diagnostics.errors().next();
        let offset = first
            .and_then(|d| d.labels.first())
            .map_or(0, |l| l.offset());
        c.out.opaque.push(Opaque {
            line: lines.line(offset),
            reason: SYNTAX_ERROR,
        });
    }
    c.out.errors = errors;
    c.out
}

struct Collector<'s, 'a> {
    sem: &'s Semantic<'a>,
    lines: &'s LineIndex,
    source: &'s str,
    out: Parsed,
    /// `require()` / `import()` calls already recorded by a declaration.
    claimed: HashSet<u32>,
}

/// The text of a template literal with no `${...}` parts.
fn plain_template(t: &TemplateLiteral) -> Option<String> {
    if !t.expressions.is_empty() {
        return None;
    }
    let quasi = t.quasis.first()?;
    Some(quasi.value.cooked?.as_str()?.to_owned())
}

fn literal(s: &StringLiteral) -> Option<String> {
    s.value.as_str().map(str::to_owned)
}

fn export_name(n: &ModuleExportName) -> String {
    match n {
        ModuleExportName::IdentifierName(id) => id.name.as_str().to_owned(),
        ModuleExportName::IdentifierReference(id) => id.name.as_str().to_owned(),
        ModuleExportName::StringLiteral(s) => literal(s).unwrap_or_default(),
    }
}

/// The path of `require('x')` / `` require(`x`) ``, if `call` is one.
fn require_path(call: &CallExpression) -> Option<Option<String>> {
    let is_require = matches!(&call.callee, Expression::Identifier(id) if id.name == "require")
        && call.arguments.len() == 1;
    if !is_require {
        return None;
    }
    Some(match &call.arguments[0] {
        Argument::StringLiteral(s) => literal(s),
        Argument::TemplateLiteral(t) => plain_template(t),
        _ => None,
    })
}

fn import_path(it: &ImportExpression) -> Option<String> {
    match &it.source {
        Expression::StringLiteral(s) => literal(s),
        Expression::TemplateLiteral(t) => plain_template(t),
        _ => None,
    }
}

impl<'a> Collector<'_, 'a> {
    fn code(&self, line: u32) -> String {
        let text = self.lines.text(self.source, line).trim();
        match text.char_indices().nth(MAX_CODE) {
            Some((cut, _)) => format!("{}…", &text[..cut]),
            None => text.to_owned(),
        }
    }

    /// Every line where the variable declared by `id` is used.
    fn refs(&self, id: &BindingIdentifier) -> Vec<Ref> {
        let Some(symbol) = id.symbol_id.get() else {
            return vec![];
        };
        let nodes = self.sem.nodes();
        let mut lines: Vec<u32> = self
            .sem
            .scoping()
            .get_resolved_references(symbol)
            .map(|r| self.lines.line(nodes.kind(r.node_id()).span().start))
            .collect();
        lines.sort_unstable();
        lines.dedup();
        lines
            .into_iter()
            .map(|line| Ref {
                line,
                code: self.code(line),
            })
            .collect()
    }

    fn binding(&self, imported: &str, id: &BindingIdentifier) -> Binding {
        Binding {
            imported: imported.to_owned(),
            local: id.name.as_str().to_owned(),
            refs: self.refs(id),
        }
    }

    fn push(
        &mut self,
        specifier: String,
        kind: ImportKind,
        type_only: bool,
        at: u32,
        names: Vec<Binding>,
    ) {
        let line = self.lines.line(at);
        self.out.imports.push(Import {
            specifier,
            kind,
            type_only,
            line,
            names,
        });
    }

    fn export(&mut self, name: String, at: u32) {
        let line = self.lines.line(at);
        let code = self.code(line);
        self.out.exports.push(Export { name, line, code });
    }

    /// Names bound by `const x = require(...)` or `const { a, b: c } = ...`.
    fn pattern_bindings(&self, pattern: &BindingPattern) -> Vec<Binding> {
        match pattern {
            BindingPattern::BindingIdentifier(id) => vec![self.binding("*", id)],
            BindingPattern::ObjectPattern(obj) => {
                let mut out = Vec::new();
                for prop in &obj.properties {
                    let key = match &prop.key {
                        PropertyKey::StaticIdentifier(k) => k.name.as_str().to_owned(),
                        PropertyKey::StaticStringLiteral(s) | PropertyKey::StringLiteral(s) => {
                            literal(s).unwrap_or_default()
                        }
                        _ => continue,
                    };
                    if let BindingPattern::BindingIdentifier(id) = &prop.value {
                        out.push(self.binding(&key, id));
                    }
                }
                if obj.rest.is_some() || out.is_empty() {
                    out.push(Binding {
                        imported: "*".into(),
                        local: String::new(),
                        refs: vec![],
                    });
                }
                out
            }
            _ => vec![Binding {
                imported: "*".into(),
                local: String::new(),
                refs: vec![],
            }],
        }
    }
}

fn whole_module() -> Vec<Binding> {
    vec![Binding {
        imported: "*".into(),
        local: String::new(),
        refs: vec![],
    }]
}

impl<'a> Visit<'a> for Collector<'_, 'a> {
    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        let Some(spec) = literal(&it.source) else {
            return;
        };
        let names = it
            .specifiers
            .iter()
            .flatten()
            .map(|s| match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) => {
                    self.binding(&export_name(&s.imported), &s.local)
                }
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                    self.binding("default", &s.local)
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                    self.binding("*", &s.local)
                }
            })
            .collect();
        self.push(
            spec,
            ImportKind::Import,
            it.import_kind.is_type(),
            it.span.start,
            names,
        );
    }

    fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
        let Some(spec) = literal(&it.source) else {
            return;
        };
        let names = it
            .specifiers
            .iter()
            .map(|s| Binding {
                imported: export_name(&s.local),
                local: export_name(&s.exported),
                refs: vec![],
            })
            .collect();
        self.push(
            spec,
            ImportKind::Reexport,
            it.export_kind.is_type(),
            it.span.start,
            names,
        );
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        let Some(spec) = literal(&it.source) else {
            return;
        };
        let local = it.exported.as_ref().map_or("*".to_owned(), export_name);
        let names = vec![Binding {
            imported: "*".into(),
            local,
            refs: vec![],
        }];
        self.push(
            spec,
            ImportKind::Reexport,
            it.export_kind.is_type(),
            it.span.start,
            names,
        );
    }

    fn visit_export_declaration(&mut self, it: &ExportDeclaration<'a>) {
        match &it.declaration {
            Declaration::VariableDeclaration(v) => {
                for d in &v.declarations {
                    for id in d.id.get_binding_identifiers() {
                        self.export(id.name.as_str().to_owned(), id.span.start);
                    }
                }
            }
            decl => {
                if let Some(id) = decl.id() {
                    self.export(id.name.as_str().to_owned(), id.span.start);
                }
            }
        }
        walk::walk_export_declaration(self, it);
    }

    fn visit_export_named_declaration(&mut self, it: &ExportNamedDeclaration<'a>) {
        for s in &it.specifiers {
            self.export(export_name(&s.exported), s.span.start);
        }
    }

    fn visit_export_default_declaration(&mut self, it: &ExportDefaultDeclaration<'a>) {
        self.export("default".into(), it.span.start);
        walk::walk_export_default_declaration(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        // `const x = require('./a')`, `const { a } = await import('./a')`
        let (call_start, path, kind) = match &it.init {
            Some(Expression::CallExpression(call)) => match require_path(call) {
                Some(path) => (call.span.start, path, ImportKind::Require),
                None => return walk::walk_variable_declarator(self, it),
            },
            Some(Expression::AwaitExpression(aw)) => match &aw.argument {
                Expression::ImportExpression(imp) => {
                    (imp.span.start, import_path(imp), ImportKind::Dynamic)
                }
                _ => return walk::walk_variable_declarator(self, it),
            },
            _ => return walk::walk_variable_declarator(self, it),
        };
        if let Some(path) = path {
            let names = self.pattern_bindings(&it.id);
            self.push(path, kind, false, call_start, names);
            self.claimed.insert(call_start);
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        let start = it.span.start;
        if !self.claimed.contains(&start) {
            match import_path(it) {
                Some(p) => self.push(p, ImportKind::Dynamic, false, start, whole_module()),
                None => {
                    let line = self.lines.line(start);
                    self.out.opaque.push(Opaque {
                        line,
                        reason: NON_LITERAL_IMPORT,
                    });
                }
            }
        }
        walk::walk_import_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        let start = it.span.start;
        if let Some(path) = require_path(it)
            && !self.claimed.contains(&start)
        {
            match path {
                Some(p) => self.push(p, ImportKind::Require, false, start, whole_module()),
                None => {
                    let line = self.lines.line(start);
                    self.out.opaque.push(Opaque {
                        line,
                        reason: NON_LITERAL_REQUIRE,
                    });
                }
            }
        }
        walk::walk_call_expression(self, it);
    }
}

/// Turns byte offsets into 1-based line numbers, and back into line text.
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

    fn text<'s>(&self, source: &'s str, line: u32) -> &'s str {
        let i = (line as usize).saturating_sub(1);
        let start = self.0.get(i).map_or(source.len(), |&s| s as usize);
        let end = self.0.get(i + 1).map_or(source.len(), |&e| e as usize);
        source
            .get(start..end)
            .unwrap_or("")
            .trim_end_matches(['\n', '\r'])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(src: &str) -> Parsed {
        parse(Path::new("a.ts"), Language::TypeScript, src)
    }

    fn imports(src: &str) -> Vec<(String, ImportKind, bool, u32)> {
        ts(src)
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

    fn names(i: &Import) -> Vec<(&str, &str, Vec<u32>)> {
        i.names
            .iter()
            .map(|b| {
                (
                    b.imported.as_str(),
                    b.local.as_str(),
                    b.refs.iter().map(|r| r.line).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn tracks_renamed_imports_to_the_lines_that_use_them() {
        let src = "\
import def, { login as signIn, other } from './auth';
import * as ns from './ns';

function login() { return 0; } // a different login
export function run(email: string) {
  signIn(email);
  return ns.thing(def);
}
signIn('again');
";
        let p = ts(src);
        assert_eq!(
            names(&p.imports[0]),
            [
                ("default", "def", vec![7]),
                ("login", "signIn", vec![6, 9]),
                ("other", "other", vec![])
            ]
        );
        assert_eq!(names(&p.imports[1]), [("*", "ns", vec![7])]);
        assert_eq!(p.imports[0].names[1].refs[0].code, "signIn(email);");
    }

    #[test]
    fn records_reexported_names() {
        let p = ts(
            "export { a, b as c } from './x';\nexport * from './y';\nexport * as z from './w';\n",
        );
        assert_eq!(
            names(&p.imports[0]),
            [("a", "a", vec![]), ("b", "c", vec![])]
        );
        assert_eq!(names(&p.imports[1]), [("*", "*", vec![])]);
        assert_eq!(names(&p.imports[2]), [("*", "z", vec![])]);
    }

    #[test]
    fn records_require_and_dynamic_bindings() {
        let src = "\
const lib = require('./lib');
const { a, b: renamed } = require('./obj');
async function f() { const { c } = await import('./dyn'); return c; }
lib.go(); renamed();
";
        let p = ts(src);
        assert_eq!(
            p.imports.len(),
            3,
            "each call recorded once: {:?}",
            p.imports
        );
        assert_eq!(names(&p.imports[0]), [("*", "lib", vec![4])]);
        assert_eq!(
            names(&p.imports[1]),
            [("a", "a", vec![]), ("b", "renamed", vec![4])]
        );
        assert_eq!(p.imports[2].kind, ImportKind::Dynamic);
        assert_eq!(names(&p.imports[2]), [("c", "c", vec![3])]);
    }

    #[test]
    fn finds_exports() {
        let src = "\
export function login() {}
export const a = 1, b = 2;
export class C {}
export type T = string;
export interface I {}
export enum E { X }
const hidden = 1;
export { hidden as shown };
export default C;
";
        let p = ts(src);
        let got: Vec<(&str, u32)> = p
            .exports
            .iter()
            .map(|e| (e.name.as_str(), e.line))
            .collect();
        assert_eq!(
            got,
            [
                ("login", 1),
                ("a", 2),
                ("b", 2),
                ("C", 3),
                ("T", 4),
                ("I", 5),
                ("E", 6),
                ("shown", 8),
                ("default", 9)
            ]
        );
        assert_eq!(p.exports[0].code, "export function login() {}");
    }

    #[test]
    fn reports_runtime_paths_instead_of_dropping_them() {
        let src = "const x = import(name);\nconst y = require(`./${dir}/z`);\n";
        let parsed = ts(src);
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
        let parsed = ts(src);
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
