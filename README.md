# Kernel

Understand your codebase before you change it.

Kernel scans a JavaScript/TypeScript project, builds a map of how its files and
functions connect, and answers questions like **"what breaks if I change
this?"**: for you in the terminal, and for AI coding agents over MCP. The core
is static analysis in Rust, so it is fast and needs no API key.

> **Status: early skeleton.** `kernel scan` finds source files. Parsing, the
> import graph and `impact` are next. See the [roadmap](#roadmap).

## Try it

```bash
cargo run -- scan                          # scan the current folder
cargo run -- scan --root path/to/project   # scan another project
cargo run -- scan --json                   # machine-readable output
cargo run -- --help                        # all commands
```

## Commands

| Command | What it does | Status |
|---|---|---|
| `kernel scan` | Index the project | Finds source files |
| `kernel impact [file\|file#symbol]` | What a change affects; your git diff if no target | Phase 2 |
| `kernel find <name>` | Where a symbol is defined and used | Phase 3 |
| `kernel tests [target]` | Which tests cover a change | Phase 3 |
| `kernel mcp` | Serve the same answers to AI agents | Phase 4 |

`--root <dir>` and `--json` work with every command.

## How it works

1. **Walk** every source file in parallel, respecting `.gitignore` (`ignore`)
2. **Parse** each file into a syntax tree (`oxc_parser`)
3. **Resolve** imports to real files, including tsconfig aliases (`oxc_resolver`)
4. **Link** each name to its declaration, following renames and re-exports (`oxc_semantic`)
5. **Mine git history** for files that change together (`gix`)
6. **Save** the graph to `.kernel/index.db` (SQLite) and answer every question from it

Questions that depend on types, such as `auth.login()`, go to a TypeScript
type checker (`tsgo`), but only for the few files the graph points to.

## Roadmap

- [x] **Phase 0**: CLI skeleton, file walking, fixture repos, CI
- [ ] **Phase 1**: parse, resolve imports, save the graph to SQLite
- [ ] **Phase 2**: `kernel impact <file>`, git diff, `--json`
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
