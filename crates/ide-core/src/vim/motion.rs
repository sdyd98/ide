use std::ops::Range;

use super::text::{
    CharClass, VimText, class_of, first_non_blank, is_blank, last_char_of_line, line_is_blank,
};

const MAX_PAIR_SCAN: usize = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    Exclusive,
    Inclusive,
    Linewise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindKind {
    Forward,
    ForwardTill,
    Backward,
    BackwardTill,
}

impl FindKind {
    pub fn from_key(c: char) -> Option<FindKind> {
        match c {
            'f' => Some(FindKind::Forward),
            't' => Some(FindKind::ForwardTill),
            'F' => Some(FindKind::Backward),
            'T' => Some(FindKind::BackwardTill),
            _ => None,
        }
    }

    pub fn reversed(self) -> FindKind {
        match self {
            FindKind::Forward => FindKind::Backward,
            FindKind::ForwardTill => FindKind::BackwardTill,
            FindKind::Backward => FindKind::Forward,
            FindKind::BackwardTill => FindKind::ForwardTill,
        }
    }

    pub fn kind(self) -> MotionKind {
        match self {
            FindKind::Forward | FindKind::ForwardTill => MotionKind::Inclusive,
            FindKind::Backward | FindKind::BackwardTill => MotionKind::Exclusive,
        }
    }
}

fn cls(text: &dyn VimText, at: usize, big: bool) -> Option<CharClass> {
    text.char_at(at).map(|c| class_of(c, big))
}

fn is_space_class(c: Option<CharClass>) -> bool {
    matches!(c, Some(CharClass::Blank | CharClass::Newline))
}

fn is_empty_line_at(text: &dyn VimText, at: usize) -> bool {
    text.char_at(at) == Some('\n') && (at == 0 || text.char_before(at) == Some('\n'))
}

pub fn word_forward(text: &dyn VimText, from: usize, big: bool) -> usize {
    let len = text.len();
    if from >= len {
        return len;
    }
    let start_class = cls(text, from, big);
    let mut at = from;
    if !is_space_class(start_class) {
        while at < len && cls(text, at, big) == start_class {
            at = text.next_offset(at);
        }
    }
    while at < len && is_space_class(cls(text, at, big)) {
        if at != from && is_empty_line_at(text, at) {
            break;
        }
        at = text.next_offset(at);
    }
    at
}

pub fn word_end(text: &dyn VimText, from: usize, big: bool) -> usize {
    let len = text.len();
    let mut at = text.next_offset(from);
    if at >= len {
        return from;
    }
    while at < len && is_space_class(cls(text, at, big)) {
        at = text.next_offset(at);
    }
    if at >= len {
        return text.prev_offset(len).max(from);
    }
    let class = cls(text, at, big);
    loop {
        let next = text.next_offset(at);
        if next >= len || cls(text, next, big) != class {
            return at;
        }
        at = next;
    }
}

pub fn word_backward(text: &dyn VimText, from: usize, big: bool) -> usize {
    if from == 0 {
        return 0;
    }
    let mut at = text.prev_offset(from);
    while at > 0 && is_space_class(cls(text, at, big)) {
        if is_empty_line_at(text, at) {
            return at;
        }
        at = text.prev_offset(at);
    }
    let class = cls(text, at, big);
    while at > 0 {
        let prev = text.prev_offset(at);
        if cls(text, prev, big) != class {
            break;
        }
        at = prev;
    }
    at
}

pub fn word_end_backward(text: &dyn VimText, from: usize, big: bool) -> usize {
    let class = cls(text, from, big);
    let mut at = from;
    if !is_space_class(class) {
        while at > 0 && cls(text, at, big) == class {
            at = text.prev_offset(at);
        }
        if at == 0 && cls(text, 0, big) == class {
            return 0;
        }
    } else if at == 0 {
        return 0;
    } else {
        at = text.prev_offset(at);
    }
    while at > 0 && is_space_class(cls(text, at, big)) {
        if is_empty_line_at(text, at) {
            return at;
        }
        at = text.prev_offset(at);
    }
    at
}

pub fn find_in_line(
    text: &dyn VimText,
    from: usize,
    kind: FindKind,
    target: char,
    count: usize,
    repeating: bool,
) -> Option<usize> {
    let line = text.line_of(from);
    let start = text.line_start(line);
    let end = text.line_end(line);
    let mut at = from;
    for n in 0..count.max(1) {
        match kind {
            FindKind::Forward | FindKind::ForwardTill => {
                let mut probe = text.next_offset(at);
                if kind == FindKind::ForwardTill && n == 0 && repeating {
                    probe = text.next_offset(probe);
                }
                loop {
                    if probe >= end {
                        return None;
                    }
                    if text.char_at(probe) == Some(target) {
                        break;
                    }
                    probe = text.next_offset(probe);
                }
                at = probe;
            }
            FindKind::Backward | FindKind::BackwardTill => {
                let mut probe = at;
                if kind == FindKind::BackwardTill && n == 0 && repeating && probe > start {
                    probe = text.prev_offset(probe);
                }
                loop {
                    if probe <= start {
                        return None;
                    }
                    probe = text.prev_offset(probe);
                    if text.char_at(probe) == Some(target) {
                        break;
                    }
                }
                at = probe;
            }
        }
    }
    Some(match kind {
        FindKind::ForwardTill => text.prev_offset(at),
        FindKind::BackwardTill => text.next_offset(at),
        _ => at,
    })
}

fn pair_of(c: char) -> Option<(char, char, bool)> {
    match c {
        '(' => Some(('(', ')', true)),
        ')' => Some(('(', ')', false)),
        '[' => Some(('[', ']', true)),
        ']' => Some(('[', ']', false)),
        '{' => Some(('{', '}', true)),
        '}' => Some(('{', '}', false)),
        _ => None,
    }
}

fn scan_forward_close(text: &dyn VimText, after: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = after;
    let len = text.len();
    let limit = after.saturating_add(MAX_PAIR_SCAN);
    while at < len && at < limit {
        match text.char_at(at) {
            Some(c) if c == open => depth += 1,
            Some(c) if c == close => {
                if depth == 0 {
                    return Some(at);
                }
                depth -= 1;
            }
            _ => {}
        }
        at = text.next_offset(at);
    }
    None
}

fn scan_backward_open(text: &dyn VimText, before: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = before;
    let limit = before.saturating_sub(MAX_PAIR_SCAN);
    while at > limit {
        at = text.prev_offset(at);
        match text.char_at(at) {
            Some(c) if c == close => depth += 1,
            Some(c) if c == open => {
                if depth == 0 {
                    return Some(at);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

pub fn match_pair(text: &dyn VimText, from: usize) -> Option<usize> {
    let line = text.line_of(from);
    let end = text.line_end(line);
    let mut at = from;
    while at < end {
        if let Some(c) = text.char_at(at)
            && let Some((open, close, is_open)) = pair_of(c)
        {
            return if is_open {
                scan_forward_close(text, text.next_offset(at), open, close)
            } else {
                scan_backward_open(text, at, open, close)
            };
        }
        at = text.next_offset(at);
    }
    None
}

pub fn paragraph_forward(text: &dyn VimText, from: usize, count: usize) -> usize {
    let last = text.last_line();
    let mut line = text.line_of(from);
    for _ in 0..count.max(1) {
        while line < last && text.line_start(line) == text.line_end(line) {
            line += 1;
        }
        while line < last && text.line_start(line) != text.line_end(line) {
            line += 1;
        }
        if line >= last {
            return text.len();
        }
    }
    text.line_start(line)
}

pub fn paragraph_backward(text: &dyn VimText, from: usize, count: usize) -> usize {
    let mut line = text.line_of(from);
    for _ in 0..count.max(1) {
        while line > 0 && text.line_start(line) == text.line_end(line) {
            line -= 1;
        }
        while line > 0 && text.line_start(line) != text.line_end(line) {
            line -= 1;
        }
        if line == 0 {
            return 0;
        }
    }
    text.line_start(line)
}

pub fn text_object(
    text: &dyn VimText,
    cursor: usize,
    object: char,
    inner: bool,
) -> Option<(Range<usize>, bool)> {
    match object {
        'w' => word_object(text, cursor, inner, false).map(|r| (r, false)),
        'W' => word_object(text, cursor, inner, true).map(|r| (r, false)),
        '(' | ')' | 'b' => bracket_object(text, cursor, '(', ')', inner),
        '{' | '}' | 'B' => bracket_object(text, cursor, '{', '}', inner),
        '[' | ']' => bracket_object(text, cursor, '[', ']', inner),
        '<' | '>' => bracket_object(text, cursor, '<', '>', inner),
        '"' | '\'' | '`' => quote_object(text, cursor, object, inner).map(|r| (r, false)),
        'p' => paragraph_object(text, cursor, inner).map(|r| (r, true)),
        _ => None,
    }
}

fn word_object(text: &dyn VimText, cursor: usize, inner: bool, big: bool) -> Option<Range<usize>> {
    let line = text.line_of(cursor);
    let line_start = text.line_start(line);
    let line_end = text.line_end(line);
    if cursor >= line_end {
        return None;
    }
    let class = cls(text, cursor, big);
    let same = |at: usize| cls(text, at, big) == class;
    let mut start = cursor;
    while start > line_start && same(text.prev_offset(start)) {
        start = text.prev_offset(start);
    }
    let mut end = text.next_offset(cursor);
    while end < line_end && same(end) {
        end = text.next_offset(end);
    }
    if inner {
        return Some(start..end);
    }
    let blank_at = |at: usize| text.char_at(at).is_some_and(is_blank);
    if class == Some(CharClass::Blank) {
        if end < line_end {
            let word_class = cls(text, end, big);
            while end < line_end && cls(text, end, big) == word_class {
                end = text.next_offset(end);
            }
        }
        return Some(start..end);
    }
    if end < line_end && blank_at(end) {
        while end < line_end && blank_at(end) {
            end = text.next_offset(end);
        }
    } else {
        let indent_end = first_non_blank(text, line);
        while start > indent_end && blank_at(text.prev_offset(start)) {
            start = text.prev_offset(start);
        }
    }
    Some(start..end)
}

fn bracket_object(
    text: &dyn VimText,
    cursor: usize,
    open: char,
    close: char,
    inner: bool,
) -> Option<(Range<usize>, bool)> {
    let here = text.char_at(cursor);
    let (start, end) = if here == Some(open) {
        (
            cursor,
            scan_forward_close(text, text.next_offset(cursor), open, close)?,
        )
    } else if here == Some(close) {
        (scan_backward_open(text, cursor, open, close)?, cursor)
    } else {
        let start = scan_backward_open(text, cursor, open, close)?;
        (
            start,
            scan_forward_close(text, text.next_offset(start), open, close)?,
        )
    };
    if !inner {
        return Some((start..text.next_offset(end), false));
    }
    let inner_start = text.next_offset(start);
    let open_line = text.line_of(start);
    let close_line = text.line_of(end);
    let open_is_last = inner_start == text.line_end(open_line);
    let close_is_first = first_non_blank(text, close_line) == end;
    if close_line > open_line && open_is_last && close_is_first {
        let first = open_line + 1;
        if first >= close_line {
            return Some((inner_start..inner_start, false));
        }
        return Some((text.line_start(first)..text.line_start(close_line), true));
    }
    Some((inner_start..end, false))
}

fn quote_positions(text: &dyn VimText, line: usize, quote: char) -> Vec<usize> {
    let mut out = Vec::new();
    let end = text.line_end(line);
    let mut at = text.line_start(line);
    let mut escaped = false;
    while at < end {
        let c = text.char_at(at);
        if escaped {
            escaped = false;
        } else if c == Some('\\') {
            escaped = true;
        } else if c == Some(quote) {
            out.push(at);
        }
        at = text.next_offset(at);
    }
    out
}

fn quote_object(
    text: &dyn VimText,
    cursor: usize,
    quote: char,
    inner: bool,
) -> Option<Range<usize>> {
    let line = text.line_of(cursor);
    let quotes = quote_positions(text, line, quote);
    let pairs: Vec<(usize, usize)> = quotes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (p[0], p[1]))
        .collect();
    let (open, close) = pairs
        .iter()
        .copied()
        .find(|&(a, b)| a <= cursor && cursor <= b)
        .or_else(|| pairs.iter().copied().find(|&(a, _)| a > cursor))?;
    if inner {
        return Some(text.next_offset(open)..close);
    }
    let line_start = text.line_start(line);
    let line_end = text.line_end(line);
    let blank_at = |at: usize| text.char_at(at).is_some_and(is_blank);
    let mut start = open;
    let mut end = text.next_offset(close);
    if end < line_end && blank_at(end) {
        while end < line_end && blank_at(end) {
            end = text.next_offset(end);
        }
    } else {
        while start > line_start && blank_at(text.prev_offset(start)) {
            start = text.prev_offset(start);
        }
    }
    Some(start..end)
}

fn paragraph_object(text: &dyn VimText, cursor: usize, inner: bool) -> Option<Range<usize>> {
    let last = text.last_line();
    let line = text.line_of(cursor);
    let blank = line_is_blank(text, line);
    let mut first = line;
    while first > 0 && line_is_blank(text, first - 1) == blank {
        first -= 1;
    }
    let mut end = line;
    while end < last && line_is_blank(text, end + 1) == blank {
        end += 1;
    }
    if !inner {
        if end < last {
            let next_blank = line_is_blank(text, end + 1);
            end += 1;
            while end < last && line_is_blank(text, end + 1) == next_blank {
                end += 1;
            }
        } else if !blank {
            while first > 0 && line_is_blank(text, first - 1) {
                first -= 1;
            }
        }
    }
    Some(text.line_start(first)..line_range_end(text, end))
}

pub fn line_range_end(text: &dyn VimText, line: usize) -> usize {
    if line < text.last_line() {
        text.line_start(line + 1)
    } else {
        text.len()
    }
}

pub fn last_non_blank(text: &dyn VimText, line: usize) -> usize {
    let start = text.line_start(line);
    let mut at = text.line_end(line);
    while at > start {
        let prev = text.prev_offset(at);
        if !text.char_at(prev).is_some_and(is_blank) {
            return prev;
        }
        at = prev;
    }
    last_char_of_line(text, line)
}
