use regex::{Regex, RegexBuilder};

pub fn compile(pattern: &str, ignore_case: bool) -> Result<Regex, String> {
    let (translated, case) = translate(pattern);
    let ignore = case.map_or(ignore_case, |sensitive| !sensitive);
    let build = |source: &str| {
        RegexBuilder::new(source)
            .multi_line(true)
            .case_insensitive(ignore)
            .build()
    };
    match build(&translated) {
        Ok(re) => Ok(re),
        Err(_) => {
            let literal = strip_case_flags(pattern);
            build(&regex::escape(&literal)).map_err(|e| e.to_string())
        }
    }
}

fn strip_case_flags(pattern: &str) -> String {
    pattern.replace("\\c", "").replace("\\C", "")
}

fn translate(pattern: &str) -> (String, Option<bool>) {
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut case = None;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('<' | '>') => out.push_str("\\b"),
                Some(c @ ('(' | ')' | '|' | '+')) => out.push(c),
                Some('?' | '=') => out.push('?'),
                Some('{') => {
                    let mut body = String::new();
                    for c2 in chars.by_ref() {
                        if c2 == '}' {
                            break;
                        }
                        body.push(c2);
                    }
                    if let Some(lazy) = body.strip_prefix('-') {
                        if lazy.is_empty() {
                            out.push_str("*?");
                        } else {
                            out.push('{');
                            out.push_str(lazy);
                            out.push_str("}?");
                        }
                    } else if body.is_empty() {
                        out.push('*');
                    } else {
                        out.push('{');
                        out.push_str(&body);
                        out.push('}');
                    }
                }
                Some('c') => case = Some(false),
                Some('C') => case = Some(true),
                Some('/') => out.push('/'),
                Some('a') => out.push_str("[A-Za-z]"),
                Some('l') => out.push_str("[a-z]"),
                Some('u') => out.push_str("[A-Z]"),
                Some('x') => out.push_str("[0-9A-Fa-f]"),
                Some('h') => out.push_str("[A-Za-z_]"),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push_str("\\\\"),
            },
            '(' | ')' | '|' | '+' | '?' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    (out, case)
}

pub fn find(haystack: &str, re: &Regex, from: usize, forward: bool) -> Option<(usize, bool)> {
    if forward {
        let next = haystack
            .get(from..)
            .and_then(|s| s.chars().next())
            .map_or(haystack.len(), |c| from + c.len_utf8());
        if next <= haystack.len()
            && let Some(m) = re.find_at(haystack, next)
        {
            return Some((m.start(), false));
        }
        re.find(haystack).map(|m| (m.start(), true))
    } else {
        let mut before = None;
        let mut last = None;
        for m in re.find_iter(haystack) {
            if m.start() < from {
                before = Some(m.start());
            }
            last = Some(m.start());
        }
        before
            .map(|at| (at, false))
            .or_else(|| last.map(|at| (at, true)))
    }
}

pub fn expand_replacement(template: &str, caps: &regex::Captures<'_>) -> String {
    let mut out = String::new();
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => out.push_str(caps.get(0).map_or("", |m| m.as_str())),
            '\\' => match chars.next() {
                Some(d @ '0'..='9') => {
                    let ix = d as usize - '0' as usize;
                    out.push_str(caps.get(ix).map_or("", |m| m.as_str()));
                }
                Some('n' | 'r') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vim_pattern_becomes_rust_regex() {
        assert_eq!(translate(r"\<foo\>").0, r"\bfoo\b");
        assert_eq!(translate(r"a\(b\|c\)d").0, "a(b|c)d");
        assert_eq!(translate("f(x)").0, r"f\(x\)");
        assert_eq!(translate(r"a\{2,3}").0, "a{2,3}");
        assert_eq!(translate(r"a\{-}b").0, "a*?b");
        assert_eq!(translate(r"x\+y").0, "x+y");
        assert_eq!(translate(r"foo\c"), ("foo".to_string(), Some(false)));
    }

    #[test]
    fn broken_pattern_falls_back_to_literal() {
        let re = compile(r"a\1[", false).unwrap();
        assert!(re.is_match(r"xa\1["));
    }

    #[test]
    fn finds_forward_and_backward_with_wrap() {
        let re = compile("ab", false).unwrap();
        let s = "ab x ab y ab";
        assert_eq!(find(s, &re, 0, true), Some((5, false)));
        assert_eq!(find(s, &re, 10, true), Some((0, true)));
        assert_eq!(find(s, &re, 5, false), Some((0, false)));
        assert_eq!(find(s, &re, 0, false), Some((10, true)));
    }

    #[test]
    fn replacement_uses_groups_and_whole_match() {
        let re = compile(r"\(\w\+\)=\(\w\+\)", false).unwrap();
        let caps = re.captures("key=value").unwrap();
        assert_eq!(
            expand_replacement(r"\2=\1 [&]", &caps),
            "value=key [key=value]"
        );
    }
}
