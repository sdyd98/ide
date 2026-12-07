#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Truth {
    Yes,
    No,
    Unknown,
}

impl Truth {
    fn from_bool(b: bool) -> Truth {
        if b { Truth::Yes } else { Truth::No }
    }

    fn not(self) -> Truth {
        match self {
            Truth::Yes => Truth::No,
            Truth::No => Truth::Yes,
            Truth::Unknown => Truth::Unknown,
        }
    }

    fn and(self, other: Truth) -> Truth {
        match (self, other) {
            (Truth::No, _) | (_, Truth::No) => Truth::No,
            (Truth::Yes, Truth::Yes) => Truth::Yes,
            _ => Truth::Unknown,
        }
    }

    fn or(self, other: Truth) -> Truth {
        match (self, other) {
            (Truth::Yes, _) | (_, Truth::Yes) => Truth::Yes,
            (Truth::No, Truth::No) => Truth::No,
            _ => Truth::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Quoted(String),
    Word(String),
    Open,
    Close,
    Comma,
    Not,
    Op(Cmp),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

fn tokenize(text: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    let next_is = |i: usize, c: char| chars.get(i + 1) == Some(&c);
    while i < chars.len() {
        let c = chars[i];
        match c {
            c if c.is_whitespace() => i += 1,
            '(' => {
                tokens.push(Token::Open);
                i += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '\'' => {
                let end = chars[i + 1..].iter().position(|&c| c == '\'')? + i + 1;
                tokens.push(Token::Quoted(chars[i + 1..end].iter().collect()));
                i = end + 1;
            }
            '!' if next_is(i, '=') => {
                tokens.push(Token::Op(Cmp::Ne));
                i += 2;
            }
            '!' => {
                tokens.push(Token::Not);
                i += 1;
            }
            '=' if next_is(i, '=') => {
                tokens.push(Token::Op(Cmp::Eq));
                i += 2;
            }
            '<' | '>' => {
                let or_equal = next_is(i, '=');
                tokens.push(Token::Op(match (c, or_equal) {
                    ('<', false) => Cmp::Lt,
                    ('<', true) => Cmp::Le,
                    (_, false) => Cmp::Gt,
                    (_, true) => Cmp::Ge,
                }));
                i += if or_equal { 2 } else { 1 };
            }
            '=' => return None,
            _ => {
                let start = i;
                while i < chars.len() {
                    let c = chars[i];
                    if matches!(c, '$' | '@' | '%') && next_is(i, '(') {
                        i += chars[i..].iter().position(|&c| c == ')')? + 1;
                        continue;
                    }
                    if c.is_whitespace() || "()',!=<>".contains(c) {
                        break;
                    }
                    i += 1;
                }
                tokens.push(Token::Word(chars[start..i].iter().collect()));
            }
        }
    }
    Some(tokens)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Operand {
    Text(String),
    Call,
}

struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    configuration: &'a str,
    platform: &'a str,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn keyword(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Token::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn or(&mut self) -> Option<Truth> {
        let mut value = self.and()?;
        while self.keyword("or") {
            self.pos += 1;
            value = value.or(self.and()?);
        }
        Some(value)
    }

    fn and(&mut self) -> Option<Truth> {
        let mut value = self.unary()?;
        while self.keyword("and") {
            self.pos += 1;
            value = value.and(self.unary()?);
        }
        Some(value)
    }

    fn unary(&mut self) -> Option<Truth> {
        if self.peek() == Some(&Token::Not) {
            self.pos += 1;
            return Some(self.unary()?.not());
        }
        if self.peek() == Some(&Token::Open) {
            self.pos += 1;
            let value = self.or()?;
            return (self.bump()? == Token::Close).then_some(value);
        }
        let left = self.operand()?;
        let Some(Token::Op(cmp)) = self.peek().cloned() else {
            return Some(match left {
                Operand::Text(t) if t.eq_ignore_ascii_case("true") => Truth::Yes,
                Operand::Text(t) if t.eq_ignore_ascii_case("false") => Truth::No,
                _ => Truth::Unknown,
            });
        };
        self.pos += 1;
        let right = self.operand()?;
        Some(compare(&left, cmp, &right))
    }

    fn operand(&mut self) -> Option<Operand> {
        match self.bump()? {
            Token::Quoted(text) => Some(Operand::Text(self.expand(&text))),
            Token::Word(word) => {
                if self.peek() == Some(&Token::Open) {
                    self.skip_call_arguments()?;
                    return Some(Operand::Call);
                }
                Some(Operand::Text(self.expand(&word)))
            }
            _ => None,
        }
    }

    fn skip_call_arguments(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            match self.bump()? {
                Token::Open => depth += 1,
                Token::Close => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                _ => {}
            }
        }
    }

    fn expand(&self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(start) = rest.find("$(") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find(')') else {
                out.push_str(&rest[start..]);
                return out;
            };
            let name = after[..end].trim();
            if name.eq_ignore_ascii_case("Configuration") {
                out.push_str(self.configuration);
            } else if name.eq_ignore_ascii_case("Platform") {
                out.push_str(self.platform);
            } else {
                out.push_str(&rest[start..start + 2 + end + 1]);
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        out
    }
}

fn compare(left: &Operand, cmp: Cmp, right: &Operand) -> Truth {
    let (Operand::Text(a), Operand::Text(b)) = (left, right) else {
        return Truth::Unknown;
    };
    match cmp {
        Cmp::Eq => Truth::from_bool(a.eq_ignore_ascii_case(b)),
        Cmp::Ne => Truth::from_bool(!a.eq_ignore_ascii_case(b)),
        _ => {
            let (Ok(x), Ok(y)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) else {
                return Truth::Unknown;
            };
            Truth::from_bool(match cmp {
                Cmp::Lt => x < y,
                Cmp::Le => x <= y,
                Cmp::Gt => x > y,
                _ => x >= y,
            })
        }
    }
}

pub(crate) fn matches(condition: Option<&str>, configuration: &str) -> bool {
    let Some(text) = condition.map(str::trim).filter(|c| !c.is_empty()) else {
        return true;
    };
    let (config, platform) = configuration.split_once('|').unwrap_or((configuration, ""));
    let platform = if platform.eq_ignore_ascii_case("x86") {
        "Win32"
    } else {
        platform
    };
    let Some(tokens) = tokenize(&crate::solution::unescape(text)) else {
        return true;
    };
    let mut parser = Parser {
        tokens,
        pos: 0,
        configuration: config,
        platform,
    };
    match parser.or() {
        Some(value) if parser.pos == parser.tokens.len() => value != Truth::No,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn evaluates_single_comparisons_like_before() {
        let c = "'$(Configuration)|$(Platform)'=='Debug|x64'";
        assert!(matches(Some(c), "Debug|x64"));
        assert!(!matches(Some(c), "Release|x64"));
        assert!(matches(Some(c), "debug|X64"));
        assert!(matches(Some("'$(Configuration)'=='Debug'"), "Debug|x64"));
        assert!(!matches(Some("'$(Configuration)'!='Debug'"), "Debug|x64"));
        assert!(matches(
            Some("'$(Configuration)|$(Platform)'=='Debug|Win32'"),
            "Debug|x86"
        ));
        assert!(!matches(Some("'$(Platform)'!='Win32'"), "Debug|x86"));
        assert!(matches(Some("Exists('a.props')"), "Debug|x64"));
        assert!(matches(None, "Debug|x64"));
        assert!(matches(Some("  "), "Debug|x64"));
        assert!(!matches(
            Some("'$(UseDebugLibraries)'=='true'"),
            "Debug|x64"
        ));
        assert!(matches(Some("'$(UseDebugLibraries)'!='true'"), "Debug|x64"));
        assert!(matches(Some("'$(configuration)' == 'DEBUG'"), "Debug|x64"));
        assert!(matches(
            Some("&apos;$(Configuration)&apos;==&apos;Debug&apos;"),
            "Debug|x64"
        ));
    }

    #[test]
    fn evaluates_and_or_not_and_parentheses() {
        let both = "'$(Configuration)'=='Debug' and '$(Platform)'=='Win32'";
        assert!(matches(Some(both), "Debug|Win32"));
        assert!(!matches(Some(both), "Debug|x64"));
        assert!(!matches(Some(both), "Release|Win32"));
        assert!(matches(Some(&both.replace(" and ", " AND ")), "Debug|x86"));
        assert!(!matches(Some(&both.replace(" and ", " And ")), "Debug|x64"));

        let either = "'$(Configuration)'=='Debug' Or '$(Configuration)'=='Checked'";
        assert!(matches(Some(either), "Checked|x64"));
        assert!(!matches(Some(either), "Release|x64"));

        let grouped =
            "('$(Configuration)'=='Debug' or '$(Configuration)'=='Test') and '$(Platform)'=='x64'";
        assert!(matches(Some(grouped), "Test|x64"));
        assert!(!matches(Some(grouped), "Test|Win32"));
        assert!(!matches(Some(grouped), "Release|x64"));

        let negated = "!('$(Configuration)'=='Release')";
        assert!(matches(Some(negated), "Debug|x64"));
        assert!(!matches(Some(negated), "Release|x64"));

        assert!(matches(
            Some("'$(Configuration)'=='Debug'and'$(Platform)'=='x64'"),
            "Debug|x64"
        ));
    }

    #[test]
    fn unknown_parts_only_decide_when_the_rest_does_not() {
        let guarded = "'$(Configuration)'=='Debug' and Exists('$(SolutionDir)\\debug.props')";
        assert!(matches(Some(guarded), "Debug|x64"));
        assert!(!matches(Some(guarded), "Release|x64"));

        let fallback = "'$(Platform)'=='x64' or !Exists('x.props')";
        assert!(matches(Some(fallback), "Debug|x64"));
        assert!(matches(Some(fallback), "Debug|Win32"));

        assert!(matches(Some("'$(Foo)' > '3'"), "Debug|x64"));
        assert!(!matches(Some("'2' > '3' and true"), "Debug|x64"));
        assert!(!matches(Some("false"), "Debug|x64"));
        assert!(matches(Some("'$(Configuration)'=="), "Release|x64"));
        assert!(matches(Some("'unterminated"), "Release|x64"));
        assert!(matches(Some("('$(Configuration)'=='Debug'"), "Release|x64"));
    }
}
