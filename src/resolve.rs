//! Turn an import specifier into the file it points to.
//!
//! Uses `oxc_resolver`, which follows Node and TypeScript rules: relative
//! paths, `index` files, tsconfig `paths` aliases (found per file, the way
//! TypeScript does), aliases set in a Vite or Vitest config, package
//! `exports`, and `./a.js` meaning `./a.ts`.

use std::path::{Component, Path, PathBuf};

use oxc_resolver::{AliasValue, ResolveError, ResolveOptions, Resolver, TsconfigDiscovery};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A file inside the project, relative to the root with `/` separators.
    File(String),
    /// An npm package (`react`, `@scope/pkg`) or a Node built-in (`node:fs`).
    Package(String),
    /// Looks like a project path but leads nowhere.
    Unresolved(String),
}

pub struct ImportResolver {
    root: PathBuf,
    inner: Resolver,
}

const EXTENSIONS: &[&str] = &[
    ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".json",
];

impl ImportResolver {
    /// `root` must be an absolute, canonical path.
    pub fn new(root: &Path) -> Self {
        let strings = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let alias = crate::vite::aliases(root)
            .into_iter()
            .map(|(key, path)| {
                let path = path.to_string_lossy().into_owned();
                (key, vec![AliasValue::Path(path)])
            })
            .collect();
        let options = ResolveOptions {
            tsconfig: Some(TsconfigDiscovery::Auto),
            alias,
            extensions: strings(EXTENSIONS),
            // TypeScript ESM style: `import './a.js'` when the file is a.ts.
            extension_alias: vec![
                (".js".into(), strings(&[".ts", ".tsx", ".js", ".jsx"])),
                (".mjs".into(), strings(&[".mts", ".mjs"])),
                (".cjs".into(), strings(&[".cts", ".cjs"])),
            ],
            condition_names: strings(&["types", "import", "require", "node", "default"]),
            builtin_modules: true,
            ..ResolveOptions::default()
        };
        Self {
            root: root.to_path_buf(),
            inner: Resolver::new(options),
        }
    }

    /// Resolve `specifier` as written in the file at absolute path `from`.
    pub fn resolve(&self, from: &Path, specifier: &str) -> Target {
        match self.inner.resolve_file(from, specifier) {
            Ok(resolution) => {
                let path = resolution.path();
                match path.strip_prefix(&self.root) {
                    Ok(rel) if !in_node_modules(rel) => Target::File(slash_path(rel)),
                    _ => Target::Package(package_name(specifier)),
                }
            }
            Err(ResolveError::Builtin { .. }) => Target::Package(specifier.to_string()),
            Err(_) if is_package_specifier(specifier) => Target::Package(package_name(specifier)),
            Err(e) => Target::Unresolved(format!("cannot resolve '{specifier}': {e}")),
        }
    }
}

fn in_node_modules(rel: &Path) -> bool {
    rel.components().any(|c| c.as_os_str() == "node_modules")
}

fn slash_path(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// True for `react` or `@scope/pkg`. False for `./x`, `/x`, and alias-style
/// paths like `@/x`, `~/x` and `#x`, which point into the project.
///
/// When a package isn't installed, resolution fails; that is not Kernel's
/// problem to report, so such imports still count as packages.
fn is_package_specifier(s: &str) -> bool {
    let alias = s.starts_with("@/") || s.starts_with("~/") || s.starts_with('#');
    !(s.starts_with('.') || s.starts_with('/') || alias)
}

/// `@scope/pkg/sub` → `@scope/pkg`, `lodash/fp` → `lodash`.
fn package_name(s: &str) -> String {
    let parts: Vec<&str> = s.splitn(3, '/').collect();
    match parts.as_slice() {
        [scope, name, ..] if scope.starts_with('@') => format!("{scope}/{name}"),
        [name, ..] => (*name).to_string(),
        [] => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names() {
        assert_eq!(package_name("react"), "react");
        assert_eq!(package_name("lodash/fp"), "lodash");
        assert_eq!(package_name("@scope/pkg"), "@scope/pkg");
        assert_eq!(package_name("@scope/pkg/deep/file"), "@scope/pkg");
    }

    #[test]
    fn package_specifiers() {
        assert!(is_package_specifier("react"));
        assert!(is_package_specifier("@scope/pkg"));
        assert!(!is_package_specifier("./a"));
        assert!(!is_package_specifier("../a"));
        assert!(!is_package_specifier("/abs"));
        assert!(!is_package_specifier("@/auth/login"));
        assert!(!is_package_specifier("~/utils"));
        assert!(!is_package_specifier("#internal"));
    }
}
