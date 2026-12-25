# code2prompt

Convert a codebase into a single prompt for LLMs. Written in Rust 1.101.0, single static binary, no external crates.

## Build

Built and tested with stable Rust 1.101.0 (edition 2024); no nightly features, no external crates.

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl  # static binary, low RSS (Linux)
cargo test              # unit and integration tests
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

On macOS and Windows, use `cargo build --release`. Linking musl statically on Linux avoids the glibc dynamic runtime (~1.7 MiB baseline RSS) and keeps the binary self-contained with minimal memory overhead.

## Usage

```sh
code2prompt [PATH] [options]
```

```
-i, --include PATTERN    Include files matching glob (repeatable or comma-separated)
-e, --exclude PATTERN    Exclude files matching glob (repeatable or comma-separated)
-O, --output-file FILE   Write prompt to FILE instead of stdout
-c, --clipboard          Copy prompt to system clipboard
    --staged             Include staged git diff (alias: --diff)
    --hidden             Accepted for compatibility; hidden files are included via -i
    --absolute-paths     Use absolute paths in file headers (home shown as ~)
-h, --help               Show help
-V, --version            Show version
```

## Examples

```sh
code2prompt                                # whole project to stdout
code2prompt src -i '*.rs,*.toml'           # only Rust and TOML files
code2prompt -e 'docs/**' -O prompt.md      # skip docs, write to file
code2prompt --staged -c                    # staged diff + code, to clipboard
code2prompt --absolute-paths               # absolute file headers, user name masked as ~
```

## Behavior

- Patterns without `/` match file names at any depth; exclude wins over include.
- Glob supports `*`, `?`, and `**` (matching across directories).
- An explicit `-i` overrides hidden-file and build-dir skips (`.git/` is always skipped).
- Root and nested `.gitignore` files are honored with standard precedence; binary files are skipped.
- `Project Path` and the source tree root always show the project folder name; each file follows in a fenced code block with a language hint.
- `--absolute-paths` only changes file headers to absolute paths; the home directory is masked as `~` so the user name is never exposed, and paths outside the home directory are printed as-is. `Project Path` and the source tree are unchanged.
- Files larger than 8 MiB are skipped with a warning on stderr instead of being silently omitted.
- Clipboard uses `wl-copy`/`xclip`/`xsel` on Linux, `pbcopy` on macOS, `clip` on Windows.
- Token estimate is a rough heuristic (`len / 4`) printed to stderr; stdout stays clean.
