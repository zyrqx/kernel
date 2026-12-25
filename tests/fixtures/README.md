# Fixture repos

Tiny projects where the right answer is known in advance. Each folder is one
case that grep gets wrong and Kernel must get right.

| Fixture    | What it tests |
|------------|---------------|
| `barrel`   | Following `export * from './login'`; ignoring files that only mention the word; a symbol's impact leaving out users of its neighbour `logout` |
| `rename`   | `import { login as signIn }` through a tsconfig `@/` alias; a different function with the same name |
| `circular` | Detecting the cycle a → b → c → a, and impact flowing through it |
| `dynamic`  | Resolving `import('./literal')`, and reporting `import(variable)` as unresolved |

## `expected.json`

Every fixture has one, with the same keys:

- `impact`: for each `target` (a file, or `file#symbol`), files that must and must not appear
- `references`: for each `symbol` (`file#name`), every `file:line` that uses it, renamed or not
- `tests_for`: the tests that cover a target
- `cycles`: import cycles, each listed from its alphabetically first file
- `unresolved`: places Kernel cannot follow and must report

Paths are relative to the fixture root. `tests/fixtures.rs` checks that every
path named here exists, so the answers can't drift from the code.
