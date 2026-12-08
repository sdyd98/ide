#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExCommand {
    Nothing,
    GoToLine(usize),
    Write,
    Quit {
        force: bool,
    },
    WriteQuit,
    NoHighlight,
    Substitute {
        first: usize,
        last: usize,
        pattern: String,
        replacement: String,
        global: bool,
        ignore_case: bool,
    },
    Unknown(String),
}

#[derive(Debug, Clone, Copy)]
pub struct ExContext {
    pub current_line: usize,
    pub last_line: usize,
    pub visual: Option<(usize, usize)>,
}

struct Cursor<'a> {
    chars: Vec<char>,
    at: usize,
    source: &'a str,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn skip_spaces(&mut self) {
        while self.peek() == Some(' ') {
            self.at += 1;
        }
    }

    fn number(&mut self) -> Option<usize> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        (self.at > start)
            .then(|| self.chars[start..self.at].iter().collect::<String>())
            .and_then(|s| s.parse().ok())
    }

    fn rest(&self) -> String {
        self.chars[self.at.min(self.chars.len())..].iter().collect()
    }
}

fn address(cur: &mut Cursor<'_>, ctx: &ExContext) -> Result<Option<usize>, String> {
    let base = match cur.peek() {
        Some('.') => {
            cur.bump();
            Some(ctx.current_line)
        }
        Some('$') => {
            cur.bump();
            Some(ctx.last_line)
        }
        Some('\'') => {
            cur.bump();
            let mark = cur.bump();
            let Some((first, last)) = ctx.visual else {
                return Err("선택 영역이 없어요".into());
            };
            match mark {
                Some('<') => Some(first),
                Some('>') => Some(last),
                _ => return Err(format!("지원하지 않는 위치: {}", cur.source)),
            }
        }
        Some(c) if c.is_ascii_digit() => cur.number().map(|n| n.saturating_sub(1)),
        Some('+' | '-') => Some(ctx.current_line),
        _ => None,
    };
    let Some(mut line) = base else {
        return Ok(None);
    };
    while let Some(sign @ ('+' | '-')) = cur.peek() {
        cur.bump();
        let n = cur.number().unwrap_or(1);
        line = if sign == '+' {
            line.saturating_add(n)
        } else {
            line.saturating_sub(n)
        };
    }
    Ok(Some(line.min(ctx.last_line)))
}

pub fn parse(source: &str, ctx: &ExContext) -> ExCommand {
    match parse_inner(source, ctx) {
        Ok(cmd) => cmd,
        Err(msg) => ExCommand::Unknown(msg),
    }
}

fn parse_inner(source: &str, ctx: &ExContext) -> Result<ExCommand, String> {
    let mut cur = Cursor {
        chars: source.trim().chars().collect(),
        at: 0,
        source,
    };
    while cur.peek() == Some(':') {
        cur.bump();
    }
    cur.skip_spaces();
    let range = if cur.peek() == Some('%') {
        cur.bump();
        Some((0, ctx.last_line))
    } else {
        let first = address(&mut cur, ctx)?;
        if cur.peek() == Some(',') || cur.peek() == Some(';') {
            cur.bump();
            let last = address(&mut cur, ctx)?.unwrap_or(ctx.current_line);
            let first = first.unwrap_or(ctx.current_line);
            Some((first.min(last), first.max(last)))
        } else {
            first.map(|line| (line, line))
        }
    };
    cur.skip_spaces();
    let rest = cur.rest();
    if rest.is_empty() {
        return Ok(match range {
            Some((_, last)) => ExCommand::GoToLine(last),
            None => ExCommand::Nothing,
        });
    }
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let after = &rest[name.len()..];
    match name.as_str() {
        "w" | "write" if after.trim().trim_start_matches('!').is_empty() => Ok(ExCommand::Write),
        "q" | "quit" | "clo" | "close" if after.trim().is_empty() || after.trim() == "!" => {
            Ok(ExCommand::Quit {
                force: after.trim() == "!",
            })
        }
        "wq" | "x" | "xit" | "exi" | "exit" if after.trim().trim_start_matches('!').is_empty() => {
            Ok(ExCommand::WriteQuit)
        }
        "noh" | "nohl" | "nohlsearch" if after.trim().is_empty() => Ok(ExCommand::NoHighlight),
        "s" | "substitute" => {
            let (first, last) = range.unwrap_or((ctx.current_line, ctx.current_line));
            substitute(after, first, last)
                .ok_or_else(|| format!("바꾸기 형식이 맞지 않아요: {source}"))
        }
        _ => Err(format!("알 수 없는 명령: :{}", source.trim())),
    }
}

fn substitute(spec: &str, first: usize, last: usize) -> Option<ExCommand> {
    let mut chars = spec.chars();
    let delim = chars.next()?;
    if delim.is_alphanumeric() || delim == '\\' || delim == ' ' {
        return None;
    }
    let mut parts = vec![String::new()];
    let mut escaped = false;
    for c in chars {
        if escaped {
            if c != delim {
                parts.last_mut()?.push('\\');
            }
            parts.last_mut()?.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == delim && parts.len() < 3 {
            parts.push(String::new());
        } else {
            parts.last_mut()?.push(c);
        }
    }
    if escaped {
        parts.last_mut()?.push('\\');
    }
    let pattern = parts.first()?.clone();
    let replacement = parts.get(1).cloned().unwrap_or_default();
    let flags = parts.get(2).cloned().unwrap_or_default();
    if !flags.trim().chars().all(|f| matches!(f, 'g' | 'i' | 'I')) {
        return None;
    }
    Some(ExCommand::Substitute {
        first,
        last,
        pattern,
        replacement,
        global: flags.contains('g'),
        ignore_case: flags.contains('i'),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: ExContext = ExContext {
        current_line: 4,
        last_line: 99,
        visual: Some((2, 6)),
    };

    #[test]
    fn line_numbers_and_file_commands() {
        assert_eq!(parse("12", &CTX), ExCommand::GoToLine(11));
        assert_eq!(parse("$", &CTX), ExCommand::GoToLine(99));
        assert_eq!(parse("", &CTX), ExCommand::Nothing);
        assert_eq!(parse("w", &CTX), ExCommand::Write);
        assert_eq!(parse("q", &CTX), ExCommand::Quit { force: false });
        assert_eq!(parse("q!", &CTX), ExCommand::Quit { force: true });
        assert_eq!(parse("wq", &CTX), ExCommand::WriteQuit);
        assert_eq!(parse("x", &CTX), ExCommand::WriteQuit);
        assert_eq!(parse("noh", &CTX), ExCommand::NoHighlight);
        assert!(matches!(parse("bogus", &CTX), ExCommand::Unknown(_)));
    }

    #[test]
    fn substitute_ranges_and_flags() {
        assert_eq!(
            parse("%s/foo/bar/g", &CTX),
            ExCommand::Substitute {
                first: 0,
                last: 99,
                pattern: "foo".into(),
                replacement: "bar".into(),
                global: true,
                ignore_case: false,
            }
        );
        assert_eq!(
            parse("'<,'>s#a/b#c#", &CTX),
            ExCommand::Substitute {
                first: 2,
                last: 6,
                pattern: "a/b".into(),
                replacement: "c".into(),
                global: false,
                ignore_case: false,
            }
        );
        assert_eq!(
            parse("s/x\\/y/z", &CTX),
            ExCommand::Substitute {
                first: 4,
                last: 4,
                pattern: "x/y".into(),
                replacement: "z".into(),
                global: false,
                ignore_case: false,
            }
        );
        assert_eq!(
            parse(".,+2s/a/b/gi", &CTX),
            ExCommand::Substitute {
                first: 4,
                last: 6,
                pattern: "a".into(),
                replacement: "b".into(),
                global: true,
                ignore_case: true,
            }
        );
    }
}
