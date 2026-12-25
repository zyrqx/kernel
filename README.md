# Kernel

Understand your codebase before you change it.

Kernel scans a JavaScript/TypeScript project, builds a map of how its files and
functions connect, and answers questions like **"what breaks if I change
this?"**: for you in the terminal, and for AI coding agents over MCP. The core
is static analysis in Rust, so it is fast and needs no API key.

> **Status: early.** `kernel scan` builds the import graph and `kernel impact`
> answers "what does this change affect?". See the [roadmap](#roadmap).

## Try it

```bash
cargo run -- scan                          # scan the current folder
cargo run -- scan --root path/to/project   # scan another project
cargo run -- scan --json                   # machine-readable output
cargo run -- scan --index /tmp/k.db        # keep the index somewhere else

cargo run -- impact src/auth/login.ts      # what depends on this file?
cargo run -- impact                        # what do my uncommitted changes affect?
cargo run -- impact --base main            # ...including commits on this branch
cargo run -- --help                        # all commands
```

```
Scanned tests/fixtures/dynamic in 6 ms
  3 source files: 3 TypeScript, 0 JavaScript (0 tests)
  1 import: 1 to project files, 0 to packages
  1 place Kernel could not follow:
    src/plugins/loader.ts:2  dynamic import with a non-literal path
  Index saved to tests/fixtures/dynamic/.kernel/index.db
```

## Commands

| Command | What it does | Status |
|---|---|---|
| `kernel scan` | Parse every file, resolve imports, save the graph | Works |
| `kernel impact [files]` | Files affected by a change, nearest first, with tests to run; your git changes if no files | Works |
| `kernel find <name>` | Where a symbol is defined and used | Phase 3 |
| `kernel tests [target]` | Which tests cover a change | Phase 3 |
| `kernel mcp` | Serve the same answers to AI agents | Phase 4 |

`--root <dir>`, `--json` and `--index <file>` work with every command.

## How it works

1. **Walk** every source file in parallel, respecting `.gitignore` (`ignore`)
2. **Parse** each file into a syntax tree (`oxc_parser`)
3. **Resolve** imports to real files, including tsconfig aliases (`oxc_resolver`)
4. **Link** each name to its declaration, following renames and re-exports (`oxc_semantic`)
5. **Mine git history** for files that change together (`gix`)
6. **Save** the graph to `.kernel/index.db` (SQLite) and answer every question from it

Every question first checks that the index matches the code and rescans if
files were added, removed or edited, so answers include uncommitted work.

Questions that depend on types, such as `auth.login()`, go to a TypeScript
type checker (`tsgo`), but only for the few files the graph points to.

## Roadmap

- [x] **Phase 0**: CLI skeleton, file walking, fixture repos, CI
- [x] **Phase 1**: parse, resolve imports, save the graph to SQLite
- [x] **Phase 2**: `kernel impact <file>`, git diff, `--json`
- [ ] **Phase 3**: symbol linking, `find`, `tests`, co-changes
- [ ] **Phase 4**: `kernel mcp` for Claude Code, Cursor and other agents
- [ ] **Later**: file watcher, `tsgo` tier, GitHub Action, optional AI explanations

## Development

```bash
cargo test                              # unit, CLI and fixture tests
cargo clippy --all-targets -- -D warnings
cargo fmt
```

`tests/fixtures/` holds tiny projects with known right answers: barrel files,
renamed imports, import cycles and dynamic imports. Each has an
`expected.json` that later phases are tested against. See
[`tests/fixtures/README.md`](tests/fixtures/README.md).
