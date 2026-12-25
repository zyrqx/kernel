# Kernel

Understand your codebase before you change it.

Kernel scans a JavaScript/TypeScript project, builds a map of how its files and
functions connect, and answers questions like **"what breaks if I change
this?"**: for you in the terminal, and for AI coding agents over MCP. The core
is static analysis in Rust, so it is fast and needs no API key.

> **Status: early.** Every command below works, on the command line and over
> MCP. See the [roadmap](#roadmap).

## Try it

```bash
cargo run -- scan                          # scan the current folder
cargo run -- scan --root path/to/project   # scan another project
cargo run -- scan --json                   # machine-readable output
cargo run -- scan --index /tmp/k.db        # keep the index somewhere else

cargo run -- impact src/auth/login.ts      # what depends on this file?
cargo run -- impact                        # what do my uncommitted changes affect?
cargo run -- impact --base main            # ...including commits on this branch
cargo run -- impact src/auth/login.ts#login  # only what uses this one function

cargo run -- find login                    # where it's defined and every use
cargo run -- tests                         # tests my changes reach, and how to run them
cargo run -- info                          # package manager, scripts, test runner
cargo run -- --help                        # all commands
```

```
$ kernel --root tests/fixtures/rename find login
login  defined at src/auth/login.ts:1
    export function login(email: string, password: string): boolean {
  Used in 1 file (1 place):
    src/admin/users.ts:5  return signIn(email, pw);  (as signIn)
```

grep for `login` would miss this use (it's renamed `signIn`) and would wrongly
list `src/legacy/session.ts`, which has a different `login` of its own.

```
$ kernel --root tests/fixtures/barrel impact src/auth/login.ts#login
Impact of src/auth/login.ts#login
  3 files affected (1 test among them)

  1 step away
    src/auth/index.ts:1    re-exports './login'
    tests/login.test.ts:3  imports '../src/auth/login'  [test]

  2 steps away
    src/api/routes.ts:4    imports '../auth'  via src/auth/index.ts

  Tests to run (1)
    tests/login.test.ts
```

`src/api/logout.ts` imports the same barrel but only uses `logout`, so it is
left out. Ask about the whole file and it's included.

## Commands

| Command | What it does | Status |
|---|---|---|
| `kernel scan` | Parse every file, resolve imports, save the graph | Works |
| `kernel impact [files]` | Files affected by a change, nearest first, with tests to run; your git changes if no files | Works |
| `kernel impact file#name` | The same for one exported symbol: only files that use it | Works |
| `kernel find <name>` | Where a symbol is defined, re-exported and used, renamed or not | Works |
| `kernel tests [files]` | Tests a change reaches, and the command that runs just those | Works |
| `kernel info` | Package manager, scripts, test runner, most used packages | Works |
| `kernel mcp` | Serve the same answers to AI agents over MCP (stdio) | Works |

`--root <dir>`, `--json` and `--index <file>` work with every command.

## Use it from an AI agent

Install the binary, then point your agent at `kernel mcp`:

```bash
cargo install --path .

# Claude Code, for one project
claude mcp add kernel -- kernel mcp --root /path/to/project
```

For Cursor and other clients, add it to the MCP config (`.cursor/mcp.json`):

```json
{
  "mcpServers": {
    "kernel": { "command": "kernel", "args": ["mcp", "--root", "/path/to/project"] }
  }
}
```

The agent gets these tools. Each checks the index and rescans first if the
code changed, so answers include edits made a moment ago.

| Tool | Answers |
|---|---|
| `kernel_impact` | What depends on these files or this `file#symbol`, nearest first, with the tests to run. No targets means the uncommitted git changes |
| `kernel_find` | Where a symbol is defined, re-exported and used, renamed or not |
| `kernel_tests` | The tests a change reaches, and the command that runs just those |
| `kernel_co_changes` | Files git history shows changing with this one, linked by an import or not |
| `kernel_info` | Package manager, scripts, test runner, most used packages |
| `kernel_scan` | Rebuild the index (rarely needed) |

Answers are compact JSON, capped at 30 files by default (`limit` to change it);
the full counts are always included.

## How it works

1. **Walk** every source file in parallel, respecting `.gitignore` (`ignore`)
2. **Parse** each file into a syntax tree (`oxc_parser`)
3. **Resolve** imports to real files, including tsconfig aliases (`oxc_resolver`)
4. **Link** each name to its declaration, following renames and re-exports (`oxc_semantic`)
5. **Mine git history** for files that change together, so `impact` can warn
   about links no import shows (`git log`, last 1000 commits)
6. **Save** the graph to `.kernel/index.db` (SQLite) and answer every question from it

Every question first checks that the index matches the code and rescans if
files were added, removed or edited, or new commits arrived, so answers
include uncommitted work.

Kernel works from imports and names, not types. A call through an object,
like `auth.login()` where `auth` was passed in, isn't linked yet; a later
version will ask a TypeScript type checker (`tsgo`) about those, only for the
few files the graph points to.

## Roadmap

- [x] **Phase 0**: CLI skeleton, file walking, fixture repos, CI
- [x] **Phase 1**: parse, resolve imports, save the graph to SQLite
- [x] **Phase 2**: `kernel impact <file>`, git diff, `--json`
- [x] **Phase 3**: symbol linking, `find`, `tests`, co-changes
- [x] **Phase 4**: `kernel mcp` for Claude Code, Cursor and other agents
- [ ] **Later**: file watcher, `tsgo` tier, GitHub Action, optional AI explanations

## Development

```bash
cargo test                              # unit, CLI, fixture and MCP tests
cargo clippy --all-targets -- -D warnings
cargo fmt
```

`tests/fixtures/` holds tiny projects with known right answers: barrel files,
renamed imports, import cycles and dynamic imports. Each has an
`expected.json` that later phases are tested against. See
[`tests/fixtures/README.md`](tests/fixtures/README.md).
