# code2prompt

Convert a codebase into a single prompt for LLMs. Written in Zig, single static binary.

## Build

Built and tested with Zig 0.17.1

```sh
zig build          # installs to zig-out/bin/code2prompt
zig build test     # run unit tests
```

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
-h, --help               Show help
-V, --version            Show version
```

## Examples

```sh
code2prompt                                # whole project to stdout
code2prompt src -i '*.zig,*.toml'          # only Zig and TOML files
code2prompt -e 'docs/**' -O prompt.md     # skip docs, write to file
code2prompt --staged -c                    # staged diff + code, to clipboard
```

## Behavior

- Patterns without `/` match file names at any depth; exclude wins over include.
- An explicit `-i` overrides hidden-file and build-dir skips (`.git/` is always skipped).
- Files ignored by `.gitignore` and binary files are skipped.
- Output includes a file tree and each file in a fenced code block with a language hint.
- Clipboard uses `wl-copy`/`xclip`/`xsel` on Linux, `pbcopy` on macOS, `clip` on Windows.
- Token estimate is a rough heuristic (`len / 4`) printed to stderr; stdout stays clean.
