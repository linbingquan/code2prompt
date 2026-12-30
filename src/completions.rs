//! Zero-dependency, hand-written shell completion scripts.
//!
//! Every option and enum value declared in `cli.rs` must appear in all three
//! scripts; `completions::tests` checks that invariant. Depends only on
//! [`Shell`] from `cli.rs`; invoked by `main.rs` for `--completions`.

use crate::cli::Shell;

pub fn script(shell: Shell) -> &'static str {
    match shell {
        Shell::Bash => BASH,
        Shell::Zsh => ZSH,
        Shell::Fish => FISH,
    }
}

const BASH: &str = r#"# bash completion for code2prompt
_code2prompt() {
    local cur prev opts
    COMPREPLY=()
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    opts="-i --include -e --exclude -O --output-file --instructions -c --clipboard --staged --diff --unstaged --git-diff-branch --git-log-branch --only-changed --hidden --no-ignore --no-files --absolute-paths --format --dry-run --completions -h --help -V --version"

    case "$prev" in
        -i|--include|-e|--exclude|-O|--output-file|--instructions)
            COMPREPLY=( $(compgen -f -- "$cur") )
            return 0
            ;;
        --format)
            COMPREPLY=( $(compgen -W "md xml json" -- "$cur") )
            return 0
            ;;
        --completions)
            COMPREPLY=( $(compgen -W "bash zsh fish" -- "$cur") )
            return 0
            ;;
    esac

    if [[ "$cur" == -* ]]; then
        COMPREPLY=( $(compgen -W "$opts" -- "$cur") )
    else
        COMPREPLY=( $(compgen -d -- "$cur") )
    fi
}
complete -F _code2prompt code2prompt
"#;

const ZSH: &str = r"#compdef code2prompt
_code2prompt() {
    local -a opts
    opts=(
        '(-i --include)'{-i,--include}'[Include files matching glob]:pattern:'
        '(-e --exclude)'{-e,--exclude}'[Exclude files matching glob]:pattern:'
        '(-O --output-file)'{-O,--output-file}'[Write prompt to FILE]:output file:_files'
        '--instructions[Prepend FILE contents to the prompt]:instructions file:_files'
        '(-c --clipboard)'{-c,--clipboard}'[Copy prompt to system clipboard]'
        '--staged[Include staged git diff]'
        '--diff[Alias for --staged]'
        '--unstaged[Include unstaged git diff]'
        '--git-diff-branch[Include diff between two revisions]:revision:'
        '--git-log-branch[Include commit log between two revisions]:revision:'
        '--only-changed[Limit scanned files to those in the git diff(s)]'
        '--hidden[Include hidden files and directories]'
        '--no-ignore[Skip .gitignore rules]'
        '--no-files[Skip source file scanning; emit only git sections and --instructions]'
        '--absolute-paths[Use absolute paths in file headers]'
        '--format[Output format]:format:(md xml json)'
        '--dry-run[Show scan report (counts, bytes, top files, ignored dirs) without writing output]'
        '--completions[Print shell completion script]:shell:(bash zsh fish)'
        '(-h --help)'{-h,--help}'[Show help]'
        '(-V --version)'{-V,--version}'[Show version]'
    )
    _arguments -s -S $opts '*:directory:_files -/'
}
compdef _code2prompt code2prompt
";

const FISH: &str = r"# fish completion for code2prompt
complete -c code2prompt -f
complete -c code2prompt -f -a '(__fish_complete_directories)'
complete -c code2prompt -s i -l include -d 'Include files matching glob' -r -F
complete -c code2prompt -s e -l exclude -d 'Exclude files matching glob' -r -F
complete -c code2prompt -s O -l output-file -d 'Write prompt to FILE' -r -F
complete -c code2prompt -l instructions -d 'Prepend FILE contents to the prompt' -r -F
complete -c code2prompt -s c -l clipboard -d 'Copy prompt to system clipboard'
complete -c code2prompt -l staged -d 'Include staged git diff'
complete -c code2prompt -l diff -d 'Alias for --staged'
complete -c code2prompt -l unstaged -d 'Include unstaged git diff'
complete -c code2prompt -l git-diff-branch -d 'Include diff between two revisions' -r
complete -c code2prompt -l git-log-branch -d 'Include commit log between two revisions' -r
complete -c code2prompt -l only-changed -d 'Limit scanned files to those in the git diff(s)'
complete -c code2prompt -l hidden -d 'Include hidden files and directories'
complete -c code2prompt -l no-ignore -d 'Skip .gitignore rules'
complete -c code2prompt -l no-files -d 'Skip source file scanning; emit only git sections and --instructions'
complete -c code2prompt -l absolute-paths -d 'Use absolute paths in file headers'
complete -c code2prompt -l format -d 'Output format' -r -a 'md xml json'
complete -c code2prompt -l dry-run -d 'Show scan report (counts, bytes, top files, ignored dirs) without writing output'
complete -c code2prompt -l completions -d 'Print shell completion script' -r -a 'bash zsh fish'
complete -c code2prompt -s h -l help -d 'Show help'
complete -c code2prompt -s V -l version -d 'Show version'
";

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_OPTIONS: &[&str] = &[
        "-i",
        "--include",
        "-e",
        "--exclude",
        "-O",
        "--output-file",
        "--instructions",
        "-c",
        "--clipboard",
        "--staged",
        "--diff",
        "--unstaged",
        "--git-diff-branch",
        "--git-log-branch",
        "--only-changed",
        "--hidden",
        "--no-ignore",
        "--no-files",
        "--absolute-paths",
        "--format",
        "md",
        "xml",
        "json",
        "--dry-run",
        "--completions",
        "-h",
        "--help",
        "-V",
        "--version",
        "bash",
        "zsh",
        "fish",
    ];

    #[test]
    fn every_script_covers_all_options_and_enum_values() {
        for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
            let text = script(shell);
            for option in ALL_OPTIONS {
                // fish declares options with `-l <name>` / `-s <char>`.
                let found = text.contains(option)
                    || (matches!(shell, Shell::Fish)
                        && (option
                            .strip_prefix("--")
                            .is_some_and(|name| text.contains(&format!("-l {name}")))
                            || option
                                .strip_prefix('-')
                                .is_some_and(|name| text.contains(&format!("-s {name}")))));
                assert!(found, "{shell:?} is missing {option}");
            }
            assert!(
                text.starts_with('#'),
                "{shell:?} should start with a comment"
            );
            assert!(text.ends_with('\n'), "{shell:?} should end with a newline");
        }
    }
}
