#[derive(Clone, Copy, Debug)]
enum Token {
    Literal(u8),
    Any,
    Star,
    GlobStar,
    GlobStarSlash,
}

#[derive(Clone, Debug)]
pub struct Pattern {
    raw: String,
    tokens: Vec<Token>,
}

impl Pattern {
    pub fn parse(raw: &str) -> Self {
        Self {
            raw: raw.to_string(),
            tokens: tokenize(raw),
        }
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    #[inline]
    pub fn matches(&self, text: &str) -> bool {
        match_tokens(&self.tokens, text)
    }
}

pub fn parse_all(raw: &[String]) -> Vec<Pattern> {
    raw.iter().map(|s| Pattern::parse(s)).collect()
}

fn tokenize(pattern: &str) -> Vec<Token> {
    let bytes = pattern.as_bytes();
    let mut tokens = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => {
                i += 1;
                tokens.push(Token::Literal(bytes[i]));
                i += 1;
            }
            b'*' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    i += 2;
                    while i < bytes.len() && bytes[i] == b'*' {
                        i += 1;
                    }
                    if i < bytes.len() && bytes[i] == b'/' {
                        tokens.push(Token::GlobStarSlash);
                        i += 1;
                    } else {
                        tokens.push(Token::GlobStar);
                    }
                } else {
                    tokens.push(Token::Star);
                    i += 1;
                }
            }
            b'?' => {
                tokens.push(Token::Any);
                i += 1;
            }
            b => {
                tokens.push(Token::Literal(b));
                i += 1;
            }
        }
    }
    tokens
}

#[inline]
fn get(bits: &[u64], i: usize) -> bool {
    (bits[i >> 6] >> (i & 63)) & 1 != 0
}

#[inline]
fn set(bits: &mut [u64], i: usize) {
    bits[i >> 6] |= 1 << (i & 63);
}

#[inline]
fn step(token: Token, bytes: &[u8], dp: &[u64], next: &mut [u64]) {
    let n = bytes.len();
    match token {
        Token::Literal(c) => {
            for (j, &b) in bytes.iter().enumerate() {
                if get(dp, j) && b == c {
                    set(next, j + 1);
                }
            }
        }
        Token::Any => {
            for (j, &b) in bytes.iter().enumerate() {
                if get(dp, j) && b != b'/' {
                    set(next, j + 1);
                }
            }
        }
        Token::Star => {
            next.copy_from_slice(dp);
            for (j, &b) in bytes.iter().enumerate() {
                if get(next, j) && b != b'/' {
                    set(next, j + 1);
                }
            }
        }
        Token::GlobStar => {
            next.copy_from_slice(dp);
            for j in 0..n {
                if get(next, j) {
                    set(next, j + 1);
                }
            }
        }
        Token::GlobStarSlash => {
            let mut dp_seen = false;
            let mut carry = false;
            for j in 0..=n {
                dp_seen |= get(dp, j);
                if j > 0 && bytes[j - 1] == b'/' && dp_seen {
                    carry = true;
                }
                if get(dp, j) || carry {
                    set(next, j);
                }
            }
        }
    }
}

fn run_tokens(tokens: &[Token], bytes: &[u8], words: usize) -> bool {
    let mut stack = [0u64; 16];
    let mut heap;
    let (dp, next): (&mut [u64], &mut [u64]) = if words <= 8 {
        stack[..words * 2].split_at_mut(words)
    } else {
        heap = vec![0u64; words * 2];
        heap.split_at_mut(words)
    };
    set(dp, 0);
    let n = bytes.len();
    for &token in tokens {
        next.fill(0);
        step(token, bytes, dp, next);
        if !next.iter().any(|&w| w != 0) {
            return false;
        }
        dp.swap_with_slice(next);
    }
    get(dp, n)
}

#[optimize(speed)]
#[inline]
fn match_tokens(tokens: &[Token], text: &str) -> bool {
    let bytes = text.as_bytes();
    let words = (bytes.len() >> 6) + 1;
    run_tokens(tokens, bytes, words)
}

#[cfg(test)]
pub fn glob_match(pattern: &str, text: &str) -> bool {
    match_tokens(&tokenize(pattern), text)
}

pub fn strip_dot_slash(pattern: &str) -> &str {
    pattern.strip_prefix("./").unwrap_or(pattern)
}

pub fn matches_any(patterns: &[Pattern], rel: &str) -> bool {
    let basename = rel.rsplit('/').next().unwrap_or(rel);
    for pattern in patterns {
        let raw = strip_dot_slash(pattern.raw());
        if raw.is_empty() {
            continue;
        }
        if raw.contains('/') {
            if pattern.matches(rel) {
                return true;
            }
        } else if pattern.matches(basename) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_glob_semantics() {
        assert!(glob_match("*.py", "main.py"));
        assert!(!glob_match("*.py", "src/main.py"));
        assert!(glob_match("src/**.py", "src/a/b/main.py"));
        assert!(glob_match("src/?est.py", "src/test.py"));
        assert!(!glob_match("src/*.py", "src/a/main.py"));
        assert!(glob_match("docs/guide.md", "docs/guide.md"));
        assert!(glob_match(r"\!foo", "!foo"));
    }

    #[test]
    fn globstar_spans_directories() {
        assert!(glob_match("a/**/b", "a/b"));
        assert!(glob_match("a/**/b", "a/x/b"));
        assert!(glob_match("a/**/b", "a/x/y/b"));
        assert!(!glob_match("a/**/b", "a/x/b/c"));
        assert!(glob_match("**/foo.rs", "foo.rs"));
        assert!(glob_match("**/foo.rs", "a/b/foo.rs"));
        assert!(glob_match("docs/**", "docs/a/b.md"));
        assert!(!glob_match("docs/**", "docs"));
    }

    #[test]
    fn multiple_stars_do_not_cross_slash() {
        assert!(glob_match("a/*/c*", "a/b/cat"));
        assert!(!glob_match("a/*/c*", "a/b/c/d"));
        assert!(!glob_match("a*b*c", "a/x/b/y/c"));
    }

    #[test]
    fn matches_any_uses_basename_without_slash() {
        let patterns = parse_all(&["*.py".to_string()]);
        assert!(matches_any(&patterns, "src/main.py"));
        assert!(!matches_any(&patterns, "src/main.rs"));
    }

    #[test]
    fn long_paths_use_heap_bitmap() {
        let long = format!("a/{}/b.rs", "x/".repeat(400));
        assert!(glob_match("a/**/b.rs", &long));
        assert!(!glob_match("a/*/b.rs", &long));
    }
}
