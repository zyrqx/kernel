<p align="center">
  <img src="assets/mark.svg" alt="Kernel logo" width="130">
</p>

<h1 align="center"><i>Kernel ⚡</i></h1>

<p align="center"><i>Understand Your Codebase | Know What Breaks Before You Change It</i></p>

```
Give a Star & Fork to this project ... Happy coding!
```

<p align="center"><i>Kernel is a fast codebase-understanding tool for JavaScript and TypeScript, built in Rust. It maps how every file and function connects, then answers "what breaks if I change this?" in milliseconds, for you in the terminal and for AI coding agents over MCP. No API key, no cloud: just static analysis.</i></p>

## *Key Features :*

| Feature | What it does |
|---|---|
| **Change Impact** | Every file a change affects, nearest first, with the exact import line that links it |
| **Symbol Impact** | Impact of one function (`file#name`), not the whole file |
| **Find References** | Where a symbol is defined and every line that uses it, even when renamed |
| **Smart Test Selection** | Only the tests a change reaches, plus the command to run them |
| **Git Diff Mode** | Impact of your uncommitted changes, or of a whole branch vs `main` |
| **Hidden Links** | Files that often change together in git history but share no import |
| **MCP Server** | The same answers for Claude Code, Cursor and other AI agents |
| **Live Map** | See the whole codebase in the browser; click any file to watch what it affects light up |
| **Always Fresh** | Rescans automatically when code changes, so answers include unsaved work |

## *Why Kernel :*

| Situation | grep | Kernel |
|---|---|---|
| Function imported under another name (`login as signIn`) | Misses it | Finds it |
| Two different functions with the same name | Mixes them up | Keeps them apart |
| Re-exported through a barrel file (`index.ts`) | Loses the trail | Follows it |
| Files two or more imports away | Can't see them | Lists them with the path |
| Which tests to run | Guesswork | Exact list and command |
| Import paths built at runtime | Silent | Reported, never hidden |

## *Quick Start :*

| Command | What it does |
|---|---|
| `kernel scan` | Index the project: parse every file, resolve imports |
| `kernel impact src/auth/login.ts` | What depends on this file |
| `kernel impact src/auth/login.ts#login` | What uses this one function |
| `kernel impact` | What your uncommitted changes affect |
| `kernel impact --base main` | What your whole branch affects |
| `kernel find login` | Where `login` is defined and every place it's used |
| `kernel tests` | Tests your changes reach, and how to run them |
| `kernel info` | Package manager, scripts, test runner |
| `kernel mcp` | Start the MCP server for AI agents |
| `kernel map` | Open a live map of the codebase that updates as you edit |
| `kernel graph` | Save the map as one HTML file that works offline and can be shared |
| `kernel graph --mermaid` | Print a Mermaid diagram for a README or pull request |

| Option | Works with | What it does |
|---|---|---|
| `--root <dir>` | every command | Project folder (default: current folder) |
| `--json` | every command | Machine-readable output |
| `--index <file>` | every command | Keep the index somewhere other than `.kernel/` |
| `--limit <n>` | `impact` | Show at most n files (0 = all) |
| `--depth <n>` | `impact`, `graph` | Stop after n import steps |
| `--out <file>` | `graph` | Where to save the HTML file |
| `--port <n>` | `map` | Port for the map (default: 4747) |
| `--no-open` | `map` | Don't open the browser |

## *Example :*

```
$ kernel find login
login  defined at src/auth/login.ts:1
    export function login(email: string, password: string): boolean {
  Used in 1 file (1 place):
    src/admin/users.ts:5  return signIn(email, pw);  (as signIn)
```

## *Use with AI Agents :*

| Client | Setup |
|---|---|
| **Claude Code** | `claude mcp add kernel -- kernel mcp --root /path/to/project` |
| **Cursor** | Add to `.cursor/mcp.json`: `{"mcpServers": {"kernel": {"command": "kernel", "args": ["mcp", "--root", "/path/to/project"]}}}` |

| Tool | What the agent gets |
|---|---|
| `kernel_impact` | Files and tests affected by a change, a symbol, or the git diff |
| `kernel_find` | Definition, re-exports and every use of a symbol |
| `kernel_tests` | Tests to run and the exact command |
| `kernel_co_changes` | Files that usually change together with this one |
| `kernel_info` | Package manager, scripts, test runner, top packages |
| `kernel_scan` | Rebuild the index (rarely needed) |

## *How It Works :*

| Step | What happens | Built with |
|---|---|---|
| 1. Walk | Find every source file in parallel, respecting `.gitignore` | `ignore` |
| 2. Parse | Turn each file into a syntax tree | `oxc_parser` |
| 3. Resolve | Follow imports to real files, including tsconfig and Vite aliases | `oxc_resolver` |
| 4. Link | Connect every name to its declaration, through renames and re-exports | `oxc_semantic` |
| 5. History | Learn which files change together from the last 1000 commits | `git log` |
| 6. Save | Store the graph and answer every question from it | SQLite |

## *Tech Stack :*

| Part | Technology |
|---|---|
| Language | Rust |
| Parser | oxc |
| Database | SQLite (`rusqlite`) |
| CLI | clap |
| Parallelism | rayon |
| AI integration | Model Context Protocol (stdio) |
| Map | HTML canvas and DejaVu Sans Mono, built into the binary |
