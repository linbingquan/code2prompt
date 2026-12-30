# `.gitignore` support

Implemented in `src/ignore.rs` on top of the pure glob engine in `src/glob.rs`, with no external crates. The boundary is defined by three criteria rather than an ad-hoc feature list.

## Boundary contract

1. **Single oracle: `git check-ignore -v --no-index`.** Every syntax the git documentation defines as supported is in scope: `*` (does not cross `/`), `?`, `[a-z]` character classes, `\` escaping, `!` negation, anchoring when `/` appears at the start or in the middle of a pattern, trailing `/` (directory-only), and the three special forms of `**` (leading `**/`, trailing `/**`, middle `/**/` matching zero or more directories). The engine never invents its own semantics for these.
2. **Only untracked-file ignore decisions.** `.gitignore` affects untracked files only; tracked files are never ignored by git. The tool does not infer tracking state and never reads the index (`git ls-files`) — `git check-ignore --no-index` is the oracle for that single promise. This deliberately excludes index-aware workflows from the tool's scope.
3. **Unsupported syntax is explicit and locked by tests.** Every excluded construct is listed in [Known Limitations](#known-limitations), with a dedicated test fixing the current behavior so it cannot drift silently.

## Implemented

- `#` comments, `!` negation (last matching rule wins; deeper `.gitignore` wins over shallower ones; all `.gitignore` files win over `.git/info/exclude`), `\#` / `\!` escapes, trailing unescaped spaces, CRLF line endings.
- Leading `/` anchoring, trailing `/` directory-only rules (including `\/` escapes), and any pattern containing a `/` anchored to the directory holding its rule file.
- `*`, `?` (never cross `/`), `**` only at a segment boundary (`**/`, `/**/`, trailing `/**`), `[abc]` / `[!a-z]` / `[^a-z]` character classes (never match `/`), `\` escaping the next byte.
- Unanchored patterns (no `/`) match a single path component at any depth, equivalent to git's implicit `**/` prefix.
- An ignored parent directory blocks re-inclusion of its contents via `!` (reported with `(via '<dir>')` in `--dry-run`).
- **Source precedence, highest to lowest**: nested `.gitignore` files from deepest to shallowest, `.gitignore` files in ancestors of `PATH` up to the git root, then `<git-dir>/info/exclude`. When `PATH` is a repository subdirectory, ancestor rules are evaluated against paths prefixed with `PATH`'s relative location so leading `/` rules stay anchored to their own file. A `.git` file pointing at an external gitdir (worktrees/submodules) is resolved for `info/exclude`. Outside a git repository, only `PATH/.gitignore` and nested ones are read.
- `--no-ignore` disables all `.gitignore` and `info/exclude` rules.

## Known Limitations

Each item below is fixed by a test in `tests/known_limitations.rs` (and unit tests in `src/ignore.rs`):

- **Symbolic-link directory `.gitignore` following**: symlinks are never traversed and `.gitignore` files behind a symlink are never read (git also refuses paths beyond a symbolic link).
- **Mixed `**` such as `a**b`**: per git's rules `**` is only special at a segment boundary, so `a**b` degrades to ordinary `a*b` (`*` does not cross `/`).
- **Illegal patterns such as a trailing unescaped backslash (`foo\`)**: defined as never matching, including negated forms (`!bar\`).
- **Windows 8.3 short paths and case folding**: matching is byte-exact and case-sensitive on every platform; no short-name expansion or `core.ignoreCase` emulation.
- **Global `core.excludesFile`** (`~/.gitconfig`, `XDG_CONFIG_HOME/git/config`, `GIT_CONFIG_GLOBAL`, `includeIf`): not read.
- **`.ignore` / `.rgignore` files**, `.gitattributes`, `core.sparseCheckout`, symlink traversal, and non-UTF-8 paths (skipped with a warning; classes operate on bytes).
- Brace expansion `{a,b}` inside `.gitignore` rules: expanded only for CLI `-i` / `-e` patterns in `cli.rs`, never in `.gitignore` files (matching git itself).

## Known Deviations

Per-path differences between the tool's `.gitignore` verdict and `git check-ignore -v --no-index` (see `tests/gitignore_parity.rs`), recorded so that any divergence is explicit rather than silent.

- **Oracle**: `git check-ignore -v --no-index --stdin`, covering untracked-file ignore decisions only. The tool does not read the index or infer tracking state; tracked files are unaffected by `.gitignore` rules, matching git itself.
- **Allowed, but visible**: a difference must be listed in the table below with the path, git's verdict, the engine's verdict, and the reason. The parity test reads this table: unlisted differences fail the test, while listed ones are printed to stderr as `deviation for '<path>'` so they cannot be silently swallowed.
- **No stale entries**: once a difference is fixed, remove its row; the test fails on any listed path in the current corpus that no longer diverges.
- Current deviation count: **0**.

### Deviations

| Path | Git | Engine | Reason |
| --- | --- | --- | --- |

## Verification

- `tests/gitignore_parity.rs` builds a fixture corpus **in a temporary directory at test time** from an in-code `CORPUS` table (nothing is checked into the repository). The table covers nested `.gitignore` files, parent-directory negation, `.git/info/exclude` rules, precedence conflicts and special filenames (`!bang.txt`, `#hash.txt`).
- `tests/gitignore_parity.rs` initializes a temporary git repository from that corpus and compares, **path by path**, the tool's verdict against `git check-ignore -v --no-index --stdin`, both from the repository root and from a subdirectory (exercising ancestor `.gitignore` loading). It auto-skips when `git` is unavailable.
- Differences are permitted only when recorded in [Known Deviations](#known-deviations), which is read by the test: unlisted deviations fail the test, recorded deviations are printed to stderr (visible, not silent), and stale entries fail the test. This makes the boundary an executable contract rather than a documentation promise.
- `tests/known_limitations.rs` locks the behavior of every unsupported construct listed above against the oracle where git has a comparable verdict.

## Why not full parity

Upstream `mufeedvh/code2prompt` delegates gitignore handling to the `ignore` crate (`gitignore.rs` + `dir.rs` alone are ~2150 lines, plus `walk.rs`), which also brings in `globset` / `regex`. Replicating git config parsing, global excludes, and multi-source matcher stacks without dependencies would be a project of its own and would raise binary size and memory footprint, so this project stops at the scope above.
