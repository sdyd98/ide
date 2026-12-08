use std::ops::Range;

pub trait VimText {
    fn len(&self) -> usize;
    fn line_count(&self) -> usize;
    fn line_of(&self, offset: usize) -> usize;
    fn line_start(&self, line: usize) -> usize;
    fn char_at(&self, offset: usize) -> Option<char>;
    fn char_before(&self, offset: usize) -> Option<char>;
    fn slice(&self, range: Range<usize>) -> String;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn line_end(&self, line: usize) -> usize {
        if line + 1 < self.line_count() {
            self.line_start(line + 1) - 1
        } else {
            self.len()
        }
    }

    fn line_text(&self, line: usize) -> String {
        self.slice(self.line_start(line)..self.line_end(line))
    }

    fn next_offset(&self, offset: usize) -> usize {
        self.char_at(offset)
            .map_or(offset, |c| (offset + c.len_utf8()).min(self.len()))
    }

    fn prev_offset(&self, offset: usize) -> usize {
        self.char_before(offset)
            .map_or(offset, |c| offset.saturating_sub(c.len_utf8()))
    }

    fn last_line(&self) -> usize {
        self.line_count().saturating_sub(1)
    }
}

pub struct StrText<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> StrText<'a> {
    pub fn new(text: &'a str) -> StrText<'a> {
        let mut starts = vec![0];
        starts.extend(
            text.bytes()
                .enumerate()
                .filter(|(_, b)| *b == b'\n')
                .map(|(i, _)| i + 1),
        );
        StrText { text, starts }
    }
}

impl VimText for StrText<'_> {
    fn len(&self) -> usize {
        self.text.len()
    }

    fn line_count(&self) -> usize {
        self.starts.len()
    }

    fn line_of(&self, offset: usize) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(line) => line,
            Err(next) => next - 1,
        }
    }

    fn line_start(&self, line: usize) -> usize {
        self.starts.get(line).copied().unwrap_or(self.text.len())
    }

    fn char_at(&self, offset: usize) -> Option<char> {
        self.text.get(offset..)?.chars().next()
    }

    fn char_before(&self, offset: usize) -> Option<char> {
        self.text.get(..offset)?.chars().next_back()
    }

    fn slice(&self, range: Range<usize>) -> String {
        self.text
            .get(range.start.min(self.text.len())..range.end.min(self.text.len()))
            .unwrap_or_default()
            .to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharClass {
    Blank,
    Newline,
    Punct,
    Word,
}

pub fn class_of(c: char, big: bool) -> CharClass {
    if c == '\n' {
        CharClass::Newline
    } else if c.is_whitespace() {
        CharClass::Blank
    } else if big || is_word_char(c) {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

pub fn is_word_char(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

pub fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

pub fn first_non_blank(text: &dyn VimText, line: usize) -> usize {
    let end = text.line_end(line);
    let mut at = text.line_start(line);
    while at < end && text.char_at(at).is_some_and(is_blank) {
        at = text.next_offset(at);
    }
    at
}

pub fn last_char_of_line(text: &dyn VimText, line: usize) -> usize {
    let start = text.line_start(line);
    let end = text.line_end(line);
    if end > start {
        text.prev_offset(end)
    } else {
        start
    }
}

pub fn clamp_normal(text: &dyn VimText, offset: usize) -> usize {
    let offset = offset.min(text.len());
    let line = text.line_of(offset);
    offset.min(last_char_of_line(text, line))
}

pub fn column_of(text: &dyn VimText, offset: usize) -> usize {
    let line = text.line_of(offset);
    let mut at = text.line_start(line);
    let mut col = 0;
    while at < offset {
        let next = text.next_offset(at);
        if next == at {
            break;
        }
        at = next;
        col += 1;
    }
    col
}

pub fn offset_at_column(text: &dyn VimText, line: usize, col: usize, past_end: bool) -> usize {
    let end = text.line_end(line);
    let mut at = text.line_start(line);
    let mut n = 0;
    while n < col && at < end {
        at = text.next_offset(at);
        n += 1;
    }
    if past_end {
        at
    } else {
        at.min(last_char_of_line(text, line))
    }
}

pub fn leading_indent(text: &dyn VimText, line: usize) -> String {
    let start = text.line_start(line);
    text.slice(start..first_non_blank(text, line))
}

pub fn line_is_blank(text: &dyn VimText, line: usize) -> bool {
    first_non_blank(text, line) == text.line_end(line)
}
