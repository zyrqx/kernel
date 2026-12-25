//! Import aliases set in a Vite or Vitest config (`resolve.alias`), such as
//! `'@': path.resolve(__dirname, 'src')`. Many Vite projects set `@/` only
//! there, with no tsconfig or jsconfig `paths`.
//!
//! The config is code, so it is read, not run: an alias counts when its
//! target is written out as text (`'src'`, `'/src'`, `path.resolve(__dirname,
//! './src')`, `fileURLToPath(new URL('./src', import.meta.url))`) and names a
//! folder or file inside the project.

use std::fs;
use std::path::{Component, Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    ArrayExpression, Expression, ObjectExpression, ObjectProperty, ObjectPropertyKind, PropertyKey,
    StringLiteral, TemplateLiteral,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::SourceType;

/// Config files read, in order. A key set in an earlier one wins.
pub const CONFIG_FILES: &[&str] = &[
    "vite.config.ts",
    "vite.config.mts",
    "vite.config.js",
    "vite.config.mjs",
    "vite.config.cts",
    "vite.config.cjs",
    "vitest.config.ts",
    "vitest.config.mts",
    "vitest.config.js",
    "vitest.config.mjs",
    "vitest.config.cts",
    "vitest.config.cjs",
];

/// Every alias in the configs at `root` (absolute, canonical): the key, and
/// the absolute path it stands for.
pub fn aliases(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for name in CONFIG_FILES {
        let path = root.join(name);
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        for (key, target) in read_config(&path, &source) {
            if out.iter().any(|(k, _)| *k == key) {
                continue;
            }
            if let Some(abs) = inside(root, &target) {
                out.push((key, abs));
            }
        }
    }
    out
}

/// The aliases written in one config, with targets as relative paths.
fn read_config(path: &Path, source: &str) -> Vec<(String, String)> {
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(path).unwrap_or_default();
    let ret = Parser::new(&allocator, source, source_type).parse();
    let mut finder = AliasFinder::default();
    finder.visit_program(&ret.program);
    finder.found
}

/// `target` joined onto `root`, if it exists and stays inside the project.
/// A leading `/` means the project root, as it does in Vite.
fn inside(root: &Path, target: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            p => path.push(p),
        }
    }
    let real = crate::walk::canonical(&path).ok()?;
    let rel = real.strip_prefix(root).ok()?;
    let escapes = rel.components().any(|c| matches!(c, Component::ParentDir));
    (!escapes).then_some(real)
}

#[derive(Default)]
struct AliasFinder {
    found: Vec<(String, String)>,
}

impl AliasFinder {
    fn object(&mut self, obj: &ObjectExpression) {
        for prop in &obj.properties {
            if let ObjectPropertyKind::ObjectProperty(p) = prop
                && let Some(key) = key_name(&p.key)
                && let Some(target) = written_path(&p.value)
            {
                self.found.push((key, target));
            }
        }
    }

    /// `[{ find: '@', replacement: ... }]`. A `find` that is a regex is skipped.
    fn array(&mut self, arr: &ArrayExpression) {
        for el in &arr.elements {
            let Some(Expression::ObjectExpression(obj)) = el.as_expression() else {
                continue;
            };
            let field = |name: &str| {
                obj.properties.iter().find_map(|prop| match prop {
                    ObjectPropertyKind::ObjectProperty(p)
                        if key_name(&p.key).as_deref() == Some(name) =>
                    {
                        Some(&p.value)
                    }
                    _ => None,
                })
            };
            if let (Some(Expression::StringLiteral(find)), Some(replacement)) =
                (field("find"), field("replacement"))
                && let Some(key) = find.value.as_str()
                && let Some(target) = written_path(replacement)
            {
                self.found.push((key.to_owned(), target));
            }
        }
    }
}

impl<'a> Visit<'a> for AliasFinder {
    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if key_name(&it.key).as_deref() == Some("alias") {
            match &it.value {
                Expression::ObjectExpression(obj) => self.object(obj),
                Expression::ArrayExpression(arr) => self.array(arr),
                _ => {}
            }
        }
        walk::walk_object_property(self, it);
    }
}

fn key_name(key: &PropertyKey) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(k) => Some(k.name.as_str().to_owned()),
        PropertyKey::StaticStringLiteral(s) | PropertyKey::StringLiteral(s) => {
            s.value.as_str().map(str::to_owned)
        }
        _ => None,
    }
}

/// The path an alias target spells out: its text pieces joined in order,
/// so `path.resolve(__dirname, 'src', 'lib')` gives `src/lib` and
/// `` `${__dirname}/src` `` gives `/src`.
fn written_path(value: &Expression) -> Option<String> {
    let mut pieces = Pieces::default();
    pieces.visit_expression(value);
    let parts: Vec<&str> = pieces
        .0
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

#[derive(Default)]
struct Pieces(Vec<String>);

impl<'a> Visit<'a> for Pieces {
    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        if let Some(s) = it.value.as_str() {
            self.0.push(s.to_owned());
        }
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        for q in &it.quasis {
            if let Some(s) = q.value.cooked.and_then(|c| c.as_str().map(str::to_owned)) {
                self.0.push(s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str) -> Vec<(String, String)> {
        read_config(Path::new("vite.config.js"), source)
    }

    #[test]
    fn object_and_array_forms() {
        let found = read(
            r#"
            import path from 'path';
            import { fileURLToPath, URL } from 'node:url';
            export default defineConfig({
              resolve: {
                alias: {
                  '@': path.resolve(process.cwd(), 'src'),
                  '~lib': fileURLToPath(new URL('./src/lib', import.meta.url)),
                  shared: `${__dirname}/shared`,
                  plain: '/assets',
                  [computed]: 'nope',
                },
              },
              test: { alias: [{ find: '#test', replacement: path.join(__dirname, 'test') },
                              { find: /^x/, replacement: 'skipped' }] },
            });
            "#,
        );
        let got: Vec<(&str, &str)> = found
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("@", "src"),
                ("~lib", "./src/lib"),
                ("shared", "/shared"),
                ("plain", "/assets"),
                ("#test", "test"),
            ]
        );
    }

    #[test]
    fn targets_must_exist_inside_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::walk::canonical(dir.path()).unwrap();
        fs::create_dir_all(root.join("src/lib")).unwrap();
        assert_eq!(inside(&root, "./src/lib"), Some(root.join("src/lib")));
        assert_eq!(inside(&root, "/src"), Some(root.join("src")));
        assert_eq!(inside(&root, "missing"), None);
        assert_eq!(inside(&root, "../elsewhere"), None);
    }
}
