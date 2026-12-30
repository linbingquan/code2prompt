# code2prompt

Convert a codebase into a single prompt for LLMs. Written in Rust 1.101.0, single static binary, no external crates.

## Build

```sh
cargo build --release
cargo test
```

Static musl build on Linux and full development commands: [docs/build.md](docs/build.md).

## Usage

```sh
code2prompt [PATH] [options]
```

```
-i, --include PATTERN        Include files matching glob (repeatable, comma-separated, {a,b} braces)
-e, --exclude PATTERN        Exclude files matching glob (repeatable, comma-separated, {a,b} braces)
-O, --output-file FILE       Write prompt to FILE instead of stdout
    --instructions FILE      Prepend FILE contents to the prompt
-c, --clipboard              Copy prompt to system clipboard
    --staged                 Include staged git diff (alias: --diff)
    --unstaged               Include unstaged git diff (tracked files only)
    --git-diff-branch A..B   Include diff between two revisions (or: A B)
    --git-log-branch A..B    Include commit log between two revisions (or: A B)
    --only-changed           Limit scanned files to those in the git diff(s)
    --no-files               Skip source file scanning (only git sections and --instructions)
    --hidden                 Include hidden files and directories (except .git/)
    --no-ignore              Skip .gitignore rules
    --absolute-paths         Use absolute paths in file headers (home shown as ~)
    --format FORMAT          Output format: md (default), xml or json
    --dry-run                Show scan report (counts, bytes, top files, ignored dirs) without writing output
    --completions SHELL      Print shell completion script (bash, zsh, fish)
-h, --help                   Show this help
-V, --version                Show version
```

## Examples

```sh
code2prompt                                # whole project to stdout
code2prompt src -i '*.{rs,toml}'           # only Rust and TOML files (brace expansion)
code2prompt -i '*.rs,*.toml'               # same, comma-separated
code2prompt -e 'docs/**' -O prompt.md      # skip docs, write to file
code2prompt --instructions rules.txt       # put instructions first in the prompt
code2prompt --staged -c                    # staged diff + code, to clipboard
code2prompt --staged --unstaged            # staged and unstaged diffs + code
code2prompt --git-diff-branch main..dev    # branch diff + code (also: --git-diff-branch main dev)
code2prompt --staged --only-changed        # staged diff + only the staged files (also: --unstaged, --git-diff-branch)
code2prompt --no-files --staged            # only staged diff, no source files
code2prompt --git-log-branch main..dev     # commit log + code (also: --git-log-branch main dev)
code2prompt . --git-diff-branch main dev --git-log-branch main dev -c  # diff + log + code, to clipboard
code2prompt --absolute-paths               # absolute file headers, user name masked as ~
code2prompt --format xml -O prompt.xml     # <file path="..."> elements
code2prompt --format json -O prompt.json   # JSON array of file objects
```

## Shell completions

`--completions bash|zsh|fish` writes a zero-dependency completion script to stdout covering all options, their arguments and the `--completions` shell values.

```sh
# bash (current session)
source <(code2prompt --completions bash)
# bash (persistent, user-wide)
code2prompt --completions bash > ~/.local/share/bash-completion/completions/code2prompt

# zsh (with compinit enabled; save in a directory listed in $fpath)
mkdir -p ~/.zsh/completions
code2prompt --completions zsh > ~/.zsh/completions/_code2prompt

# fish (auto-loaded from ~/.config/fish/completions)
mkdir -p ~/.config/fish/completions
code2prompt --completions fish > ~/.config/fish/completions/code2prompt.fish
```

## Behavior

- Patterns without `/` match file names at any depth; exclude wins over include. CLI patterns support nested `{a,b}` brace expansion (with `\{` / `\}` escapes); `.gitignore` rules do not. Precedence and default skips: [docs/behavior.md](docs/behavior.md).
- The `.gitignore` engine aligns with `git check-ignore` for untracked-file ignore decisions, including nested `.gitignore` files, `<git-dir>/info/exclude`, negation, anchoring, directory-only rules and segment-boundary `**`. Binary files are skipped. Boundary contract and syntax: [docs/gitignore.md](docs/gitignore.md).
- `--staged`/`--diff`, `--unstaged`, `--git-diff-branch` and `--git-log-branch` append git sections in option order and can be combined; accepted range forms and deduplication: [docs/behavior.md](docs/behavior.md).
- `--only-changed` restricts the scanned files to the diff output, requires at least one diff option, and errors when no files changed. Filtering rules still apply: [docs/behavior.md](docs/behavior.md).
- `--no-files` skips source file scanning entirely and emits only git sections and `--instructions`, omitting the `md` Source Tree block. It requires at least one git option or `--instructions`, and cannot be combined with `--only-changed`: [docs/behavior.md](docs/behavior.md).
- `--instructions FILE` prepends FILE contents verbatim at the start of the prompt (no heading or code fence in `md`) and excludes that file from the scanned body. `--format md|xml|json` selects the output layout. Both: [docs/behavior.md](docs/behavior.md).
- Output is streamed file by file; `--dry-run` reports counts, bytes, top files and ignored directories without writing anything. Output paths, size limits, clipboard tools and token estimates: [docs/behavior.md](docs/behavior.md).

## Known Limitations

Unsupported `.gitignore` syntax and the untracked-file-only boundary are documented in [docs/gitignore.md](docs/gitignore.md#known-limitations).

## Documentation

- [docs/gitignore.md](docs/gitignore.md) — boundary contract, supported `.gitignore` syntax, known limitations, deviations and verification
- [docs/build.md](docs/build.md) — build, musl static linking and checks
- [docs/behavior.md](docs/behavior.md) — filtering and output details
