use std::ops::Range;

use super::ex::{self, ExCommand, ExContext};
use super::motion::{self, MotionKind, line_range_end};
use super::search;
use super::text::{
    VimText, clamp_normal, class_of, column_of, first_non_blank, is_blank, is_word_char,
    leading_indent, offset_at_column,
};
use super::{
    Buffer, CmdLine, Command, Effect, IdeCommand, InsertAt, InsertSession, Key, Mode, Motion,
    Operator, Outcome, READONLY_MESSAGE, Register, Repeat, SearchState, Target, Vim,
};

type Step = Option<(Vec<Effect>, bool)>;

fn cursor_at(at: usize) -> Effect {
    Effect::Select {
        range: at..at,
        reversed: false,
    }
}

fn blank_prefix_len(s: &str) -> usize {
    s.chars()
        .take_while(|c| is_blank(*c))
        .map(char::len_utf8)
        .sum()
}

pub(super) fn toggle_case(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            if c.is_lowercase() {
                c.to_uppercase().collect::<Vec<_>>()
            } else {
                c.to_lowercase().collect::<Vec<_>>()
            }
        })
        .collect()
}

pub(super) fn word_under(text: &dyn VimText, at: usize) -> Option<String> {
    let line = text.line_of(at);
    let end = text.line_end(line);
    let mut probe = at;
    while probe < end && !text.char_at(probe).is_some_and(is_word_char) {
        probe = text.next_offset(probe);
    }
    if probe >= end {
        return None;
    }
    let start = word_start(text, probe);
    let mut stop = probe;
    while stop < end && text.char_at(stop).is_some_and(is_word_char) {
        stop = text.next_offset(stop);
    }
    Some(text.slice(start..stop))
}

pub(super) fn word_start(text: &dyn VimText, at: usize) -> usize {
    let line_start = text.line_start(text.line_of(at));
    let mut probe = at;
    let end = text.line_end(text.line_of(at));
    while probe < end && !text.char_at(probe).is_some_and(is_word_char) {
        probe = text.next_offset(probe);
    }
    while probe > line_start && text.char_before(probe).is_some_and(is_word_char) {
        probe = text.prev_offset(probe);
    }
    probe
}

pub(super) fn escape_vim(word: &str) -> String {
    let mut out = String::new();
    for c in word.chars() {
        if matches!(c, '\\' | '.' | '*' | '[' | ']' | '~' | '^' | '$' | '/') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn cursor_after_char_delete(text: &dyn VimText, range: &Range<usize>) -> usize {
    let line_start = text.line_start(text.line_of(range.start));
    match text.char_at(range.end) {
        None | Some('\n') if range.start > line_start => text.prev_offset(range.start),
        _ => range.start,
    }
}

fn last_line_of(text: &dyn VimText, range: &Range<usize>) -> usize {
    text.line_of(range.end.saturating_sub(1).max(range.start))
}

impl Vim {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn operate(
        &mut self,
        op: Operator,
        target: Target,
        n: usize,
        count: Option<usize>,
        reg: Option<char>,
        cursor: usize,
        buf: &Buffer<'_>,
    ) -> Step {
        let text = buf.text;
        let (range, linewise) = match target {
            Target::Lines => {
                let line = text.line_of(cursor);
                let last = (line + n - 1).min(text.last_line());
                (text.line_start(line)..line_range_end(text, last), true)
            }
            Target::Search(forward) => {
                self.cmdline = Some(CmdLine {
                    prefix: if forward { '/' } else { '?' },
                    text: String::new(),
                    visual: None,
                    origin: cursor,
                    operator: Some((op, reg)),
                });
                return Some((Vec::new(), false));
            }
            Target::Object(object, inner) => {
                match motion::text_object(text, cursor, object, inner) {
                    Some(found) => found,
                    None => return Some((Vec::new(), false)),
                }
            }
            Target::Motion(m) => {
                self.want_col = None;
                if op == Operator::Change
                    && let Motion::WordStart(big) = m
                    && text.char_at(cursor).is_some_and(|c| !c.is_whitespace())
                {
                    (change_word_range(text, cursor, n, big), false)
                } else {
                    let (to, kind) = match self.eval_motion(buf, cursor, m, count, true) {
                        Ok(found) => found,
                        Err(msg) => {
                            return Some((msg.into_iter().map(Effect::Message).collect(), false));
                        }
                    };
                    motion_range(text, cursor, to, kind)
                }
            }
        };
        self.apply_operator(op, range, linewise, reg, cursor, text)
    }

    pub(super) fn apply_operator(
        &mut self,
        op: Operator,
        range: Range<usize>,
        linewise: bool,
        reg: Option<char>,
        cursor: usize,
        text: &dyn VimText,
    ) -> Step {
        let len = text.len();
        if range.is_empty() && !linewise {
            if op == Operator::Change {
                return Some(self.start_insert(range.start, Vec::new(), len, 1, Repeat::Text));
            }
            return Some((Vec::new(), false));
        }
        let first = text.line_of(range.start);
        let last = last_line_of(text, &range);
        let mut fx = Vec::new();
        match op {
            Operator::Delete => {
                if linewise {
                    let (del, saved, after) = delete_lines(text, first, last);
                    fx.extend(self.store(reg, saved, true, false));
                    fx.push(Effect::Edit {
                        range: del,
                        text: String::new(),
                    });
                    fx.push(cursor_at(after));
                } else {
                    fx.extend(self.store(reg, text.slice(range.clone()), false, false));
                    let after = cursor_after_char_delete(text, &range);
                    fx.push(Effect::Edit {
                        range,
                        text: String::new(),
                    });
                    fx.push(cursor_at(after));
                }
            }
            Operator::Yank => {
                let mut saved = text.slice(range.clone());
                if linewise && !saved.ends_with('\n') {
                    saved.push('\n');
                }
                fx.extend(self.store(reg, saved, linewise, true));
                let after = if linewise {
                    if first < text.line_of(cursor) {
                        offset_at_column(text, first, column_of(text, cursor), false)
                    } else {
                        cursor
                    }
                } else {
                    range.start
                };
                fx.push(cursor_at(clamp_normal(text, after)));
                if linewise && last - first >= 2 {
                    fx.push(Effect::Message(format!("{}줄 복사함", last - first + 1)));
                }
            }
            Operator::Change => {
                if linewise {
                    let indent = leading_indent(text, first);
                    let mut saved = text.slice(text.line_start(first)..line_range_end(text, last));
                    if !saved.ends_with('\n') {
                        saved.push('\n');
                    }
                    fx.extend(self.store(reg, saved, true, false));
                    let replace = text.line_start(first)..text.line_end(last);
                    let expected = len - replace.len() + indent.len();
                    let at = replace.start + indent.len();
                    fx.push(Effect::Edit {
                        range: replace,
                        text: indent,
                    });
                    return Some(self.start_insert(at, fx, expected, 1, Repeat::Text));
                }
                fx.extend(self.store(reg, text.slice(range.clone()), false, false));
                let expected = len - range.len();
                let at = range.start;
                fx.push(Effect::Edit {
                    range,
                    text: String::new(),
                });
                return Some(self.start_insert(at, fx, expected, 1, Repeat::Text));
            }
            Operator::Indent | Operator::Outdent => {
                let start = text.line_start(first);
                let end = text.line_end(last);
                let block = text.slice(start..end);
                let shifted: Vec<String> = block
                    .split('\n')
                    .map(|line| {
                        if op == Operator::Indent {
                            if line.is_empty() {
                                String::new()
                            } else {
                                format!("{}{line}", self.indent_unit)
                            }
                        } else {
                            outdent(line, &self.indent_unit)
                        }
                    })
                    .collect();
                let joined = shifted.join("\n");
                let lead = blank_prefix_len(shifted.first().map_or("", String::as_str));
                if joined != block {
                    fx.push(Effect::Edit {
                        range: start..end,
                        text: joined,
                    });
                }
                fx.push(cursor_at(start + lead));
            }
            Operator::Lower | Operator::Upper | Operator::Toggle => {
                let original = text.slice(range.clone());
                let mapped = match op {
                    Operator::Lower => original.to_lowercase(),
                    Operator::Upper => original.to_uppercase(),
                    _ => toggle_case(&original),
                };
                if mapped != original {
                    fx.push(Effect::Edit {
                        range: range.clone(),
                        text: mapped,
                    });
                }
                let after = if linewise { cursor } else { range.start };
                fx.push(cursor_at(clamp_normal(text, after)));
            }
        }
        Some((fx, false))
    }

    pub(super) fn paste(
        &mut self,
        text: &dyn VimText,
        cursor: usize,
        reg: &Register,
        n: usize,
        before: bool,
    ) -> Vec<Effect> {
        let body = reg.text.repeat(n);
        if body.is_empty() {
            return Vec::new();
        }
        let line = text.line_of(cursor);
        if reg.linewise {
            let mut body = body;
            if !body.ends_with('\n') {
                body.push('\n');
            }
            let lead = blank_prefix_len(&body);
            if before || line < text.last_line() {
                let at = if before {
                    text.line_start(line)
                } else {
                    text.line_start(line + 1)
                };
                return vec![
                    Effect::Edit {
                        range: at..at,
                        text: body,
                    },
                    cursor_at(at + lead),
                ];
            }
            let at = text.len();
            let inserted = format!("\n{}", body.strip_suffix('\n').unwrap_or(&body));
            return vec![
                Effect::Edit {
                    range: at..at,
                    text: inserted,
                },
                cursor_at(at + 1 + lead),
            ];
        }
        let line_end = text.line_end(line);
        let at = if before || cursor >= line_end {
            cursor
        } else {
            text.next_offset(cursor)
        };
        let last_len = body.chars().last().map_or(0, char::len_utf8);
        let after = if body.contains('\n') {
            at
        } else {
            at + body.len() - last_len
        };
        vec![
            Effect::Edit {
                range: at..at,
                text: body,
            },
            cursor_at(after),
        ]
    }

    pub(super) fn join_lines(
        &mut self,
        text: &dyn VimText,
        first: usize,
        last: usize,
    ) -> Vec<Effect> {
        let base = text.line_end(first);
        let mut out = String::new();
        let mut ends_blank = text.char_before(base).is_some_and(is_blank);
        let mut empty = text.line_start(first) == base;
        let mut join_at = base;
        for line in first + 1..=last {
            let content = text.slice(first_non_blank(text, line)..text.line_end(line));
            join_at = base + out.len();
            if !content.is_empty() && !ends_blank && !empty && !content.starts_with(')') {
                out.push(' ');
            }
            if !content.is_empty() {
                ends_blank = content.ends_with([' ', '\t']);
                empty = false;
            }
            out.push_str(&content);
        }
        let end = base + out.len();
        if join_at >= end {
            join_at = match out.chars().last() {
                Some(c) => end - c.len_utf8(),
                None if base > text.line_start(first) => text.prev_offset(base),
                None => base,
            };
        }
        vec![
            Effect::Edit {
                range: base..text.line_end(last),
                text: out,
            },
            cursor_at(join_at),
        ]
    }

    fn auto_indent(&self, text: &dyn VimText, line: usize) -> String {
        let indent = leading_indent(text, line);
        let content = text.line_text(line);
        if content.trim_end().ends_with('{') {
            format!("{indent}{}", self.indent_unit)
        } else {
            indent
        }
    }

    pub(super) fn insert_command(
        &mut self,
        text: &dyn VimText,
        cursor: usize,
        at: InsertAt,
        n: usize,
    ) -> (Vec<Effect>, bool) {
        let line = text.line_of(cursor);
        let len = text.len();
        match at {
            InsertAt::Cursor => self.start_insert(cursor, Vec::new(), len, n, Repeat::Text),
            InsertAt::After => {
                let pos = if cursor >= text.line_end(line) {
                    cursor
                } else {
                    text.next_offset(cursor)
                };
                self.start_insert(pos, Vec::new(), len, n, Repeat::Text)
            }
            InsertAt::LineStart => self.start_insert(
                first_non_blank(text, line),
                Vec::new(),
                len,
                n,
                Repeat::Text,
            ),
            InsertAt::LineEnd => {
                self.start_insert(text.line_end(line), Vec::new(), len, n, Repeat::Text)
            }
            InsertAt::Below => {
                let indent = self.auto_indent(text, line);
                let at = text.line_end(line);
                let inserted = format!("\n{indent}");
                let pos = at + inserted.len();
                let expected = len + inserted.len();
                let fx = vec![Effect::Edit {
                    range: at..at,
                    text: inserted,
                }];
                self.start_insert(pos, fx, expected, n, Repeat::Lines { indent })
            }
            InsertAt::Above => {
                let indent = leading_indent(text, line);
                let at = text.line_start(line);
                let inserted = format!("{indent}\n");
                let pos = at + indent.len();
                let expected = len + inserted.len();
                let fx = vec![Effect::Edit {
                    range: at..at,
                    text: inserted,
                }];
                self.start_insert(pos, fx, expected, n, Repeat::Lines { indent })
            }
        }
    }

    pub(super) fn start_insert(
        &mut self,
        at: usize,
        mut fx: Vec<Effect>,
        expected_len: usize,
        count: usize,
        repeat: Repeat,
    ) -> (Vec<Effect>, bool) {
        self.mode = Mode::Insert;
        self.want_col = None;
        self.expected = None;
        self.insert = Some(InsertSession {
            start: at,
            expected_len,
            count: count.max(1),
            repeat,
            change: None,
        });
        fx.push(cursor_at(at));
        (fx, true)
    }

    pub(super) fn exit_insert(&mut self, buf: &Buffer<'_>) -> Outcome {
        self.mode = Mode::Normal;
        self.keys.clear();
        let text = buf.text;
        let cursor = buf.cursor().min(text.len());
        let mut fx = Vec::new();
        let mut after = None;
        if let Some(session) = self.insert.take() {
            let grown = text.len() as isize - session.expected_len as isize;
            let inserted = if cursor >= session.start && grown >= 0 {
                let typed = cursor - session.start;
                let end = if grown as usize >= typed {
                    session.start + grown as usize
                } else {
                    cursor
                };
                Some(text.slice(session.start..end.min(text.len())))
            } else {
                None
            };
            if session.count > 1
                && let Some(typed) = inserted.as_deref().filter(|t| !t.is_empty())
            {
                let piece = match &session.repeat {
                    Repeat::Text => typed.to_string(),
                    Repeat::Lines { indent } => format!("\n{indent}{typed}"),
                };
                let extra = piece.repeat(session.count - 1);
                let at = session.start + typed.len();
                let last_len = extra.chars().last().map_or(0, char::len_utf8);
                after = Some(at + extra.len() - last_len);
                fx.push(Effect::Edit {
                    range: at..at,
                    text: extra,
                });
            }
            if let Some(mut change) = session.change {
                change.inserted = inserted;
                self.last_change = Some(change);
            }
        }
        let after = after.unwrap_or_else(|| {
            let line_start = text.line_start(text.line_of(cursor));
            if cursor > line_start {
                text.prev_offset(cursor)
            } else {
                cursor
            }
        });
        fx.push(cursor_at(after));
        Outcome::done(fx)
    }

    pub(super) fn command_line_key(&mut self, key: Key, buf: &Buffer<'_>) -> Outcome {
        let Some(line) = self.cmdline.as_mut() else {
            return Outcome::pass();
        };
        match key {
            Key::Char(c) => line.text.push(c),
            Key::Backspace => {
                if line.text.pop().is_none() {
                    self.cmdline = None;
                }
            }
            Key::Escape | Key::Ctrl('c') => self.cmdline = None,
            Key::Ctrl('u') => line.text.clear(),
            Key::Ctrl('w') => {
                let trimmed = line.text.trim_end_matches(' ').len();
                line.text.truncate(trimmed);
                while line.text.chars().last().is_some_and(|c| c != ' ') {
                    line.text.pop();
                }
            }
            Key::Enter => {
                let Some(line) = self.cmdline.take() else {
                    return Outcome::pass();
                };
                let mut fx = self.run_command_line(line, buf);
                if let Some(msg) = self.notice.take() {
                    fx.push(Effect::Message(msg));
                }
                return Outcome::done(fx);
            }
            _ => {}
        }
        Outcome::done(Vec::new())
    }

    fn run_command_line(&mut self, line: CmdLine, buf: &Buffer<'_>) -> Vec<Effect> {
        let text = buf.text;
        if line.prefix != ':' {
            let forward = line.prefix == '/';
            let pattern = if line.text.is_empty() {
                match self.search.as_ref() {
                    Some(s) => s.pattern.clone(),
                    None => return vec![Effect::Message("찾을 낱말이 없어요".into())],
                }
            } else {
                line.text.clone()
            };
            self.search = Some(SearchState {
                pattern: pattern.clone(),
                forward,
            });
            return match self.search_repeat(text, line.origin, &pattern, forward, 1) {
                Ok(at) => {
                    self.want_col = None;
                    if let Some((op, reg)) = line.operator {
                        if op != Operator::Yank && !buf.editable {
                            return vec![Effect::Message(READONLY_MESSAGE.into())];
                        }
                        let (range, linewise) =
                            motion_range(text, line.origin, at, MotionKind::Exclusive);
                        return self
                            .apply_operator(op, range, linewise, reg, line.origin, text)
                            .map(|(fx, _)| fx)
                            .unwrap_or_default();
                    }
                    if self.mode.is_visual() {
                        self.head = at;
                        vec![self.select_visual(text)]
                    } else {
                        vec![self.select_cursor(text, at)]
                    }
                }
                Err(msg) => msg.into_iter().map(Effect::Message).collect(),
            };
        }
        let cursor = clamp_normal(text, line.origin);
        let visual = line.visual.or_else(|| {
            self.last_visual.map(|(_, a, h)| {
                let (lo, hi) = (a.min(h).min(text.len()), a.max(h).min(text.len()));
                (text.line_of(lo), text.line_of(hi))
            })
        });
        let ctx = ExContext {
            current_line: text.line_of(cursor),
            last_line: text.last_line(),
            visual,
        };
        match ex::parse(&line.text, &ctx) {
            ExCommand::Nothing | ExCommand::NoHighlight => Vec::new(),
            ExCommand::GoToLine(target) => {
                self.want_col = None;
                vec![self.select_cursor(text, first_non_blank(text, target.min(text.last_line())))]
            }
            ExCommand::Write => vec![Effect::Ide(IdeCommand::Save)],
            ExCommand::Quit { force } => vec![Effect::Ide(if force {
                IdeCommand::ForceClose
            } else {
                IdeCommand::Close
            })],
            ExCommand::WriteQuit => vec![Effect::Ide(IdeCommand::SaveAndClose)],
            ExCommand::Substitute {
                first,
                last,
                pattern,
                replacement,
                global,
                ignore_case,
            } => {
                if !buf.editable {
                    return vec![Effect::Message(READONLY_MESSAGE.into())];
                }
                self.substitute(
                    text,
                    first,
                    last,
                    &pattern,
                    &replacement,
                    global,
                    ignore_case,
                )
            }
            ExCommand::Unknown(msg) => vec![Effect::Message(msg)],
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn substitute(
        &mut self,
        text: &dyn VimText,
        first: usize,
        last: usize,
        pattern: &str,
        replacement: &str,
        global: bool,
        ignore_case: bool,
    ) -> Vec<Effect> {
        let pattern = if pattern.is_empty() {
            match self.search.as_ref() {
                Some(s) => s.pattern.clone(),
                None => return vec![Effect::Message("찾을 낱말이 없어요".into())],
            }
        } else {
            pattern.to_string()
        };
        let re = match search::compile(&pattern, ignore_case) {
            Ok(re) => re,
            Err(e) => return vec![Effect::Message(e)],
        };
        let start = text.line_start(first);
        let end = text.line_end(last.max(first));
        let block = text.slice(start..end);
        let mut out = String::with_capacity(block.len());
        let mut replaced = 0usize;
        let mut last_changed = None;
        for (i, line) in block.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let line_out = out.len();
            let mut tail = 0;
            let mut changed = false;
            for caps in re.captures_iter(line) {
                let Some(m) = caps.get(0) else {
                    continue;
                };
                out.push_str(&line[tail..m.start()]);
                out.push_str(&search::expand_replacement(replacement, &caps));
                tail = m.end();
                replaced += 1;
                changed = true;
                if !global {
                    break;
                }
            }
            out.push_str(&line[tail..]);
            if changed {
                last_changed = Some(line_out);
            }
        }
        self.search = Some(SearchState {
            pattern: pattern.clone(),
            forward: true,
        });
        let Some(line_out) = last_changed else {
            return vec![Effect::Message(format!("찾지 못함: {pattern}"))];
        };
        let lead = blank_prefix_len(&out[line_out..]);
        vec![
            Effect::Edit {
                range: start..end,
                text: out,
            },
            cursor_at(start + line_out + lead),
            Effect::Message(format!("{replaced}곳 바꿈")),
        ]
    }

    fn remember_visual(&mut self) {
        self.last_visual = Some((self.mode, self.anchor, self.head));
    }

    fn leave_visual(&mut self, text: &dyn VimText) -> Vec<Effect> {
        self.remember_visual();
        self.mode = Mode::Normal;
        vec![self.select_cursor(text, self.head)]
    }

    fn visual_lines(&self, text: &dyn VimText) -> (usize, usize) {
        let lo = self.anchor.min(self.head).min(text.len());
        let hi = self.anchor.max(self.head).min(text.len());
        (text.line_of(lo), text.line_of(hi))
    }

    pub(super) fn execute_visual(
        &mut self,
        command: Command,
        n: usize,
        count: Option<usize>,
        reg: Option<char>,
        buf: &Buffer<'_>,
        clipboard: &mut dyn FnMut() -> Option<String>,
    ) -> Step {
        let text = buf.text;
        let mut fx = Vec::new();
        match command {
            Command::Move(m) => {
                let from = self.head;
                match self.eval_motion(buf, from, m, count, false) {
                    Ok((to, _)) => {
                        self.after_motion(text, m, from);
                        self.head = clamp_normal(text, to);
                    }
                    Err(msg) => {
                        return Some((msg.into_iter().map(Effect::Message).collect(), false));
                    }
                }
                fx.push(self.select_visual(text));
            }
            Command::VisualObject(object, inner) => {
                if let Some((range, linewise)) = motion::text_object(text, self.head, object, inner)
                    && !range.is_empty()
                {
                    if linewise {
                        self.mode = Mode::VisualLine;
                    }
                    let last = text.prev_offset(range.end).max(range.start);
                    if self.anchor == self.head {
                        self.anchor = range.start;
                        self.head = last;
                    } else if self.head > self.anchor {
                        self.head = last;
                    } else {
                        self.head = range.start;
                    }
                }
                fx.push(self.select_visual(text));
            }
            Command::SwapEnds => {
                std::mem::swap(&mut self.anchor, &mut self.head);
                fx.push(self.select_visual(text));
            }
            Command::EnterVisual(mode) => {
                if self.mode == mode {
                    fx.extend(self.leave_visual(text));
                } else {
                    self.mode = mode;
                    fx.push(self.select_visual(text));
                }
            }
            Command::Cancel => fx.extend(self.leave_visual(text)),
            Command::VisualOperate(op, force_lines) => {
                let linewise = force_lines || self.mode == Mode::VisualLine;
                let range = if linewise {
                    let (lo, hi) = self.visual_lines(text);
                    text.line_start(lo)..line_range_end(text, hi)
                } else {
                    self.visual_range(text)
                };
                let start = self.anchor.min(self.head);
                self.remember_visual();
                self.mode = Mode::Normal;
                let mut out = self.apply_operator(op, range, linewise, reg, start, text)?;
                if matches!(op, Operator::Indent | Operator::Outdent) && n > 1 {
                    out.0.push(Effect::Message(
                        "여러 번 들여쓰기는 . 으로 반복하세요".into(),
                    ));
                }
                return Some(out);
            }
            Command::VisualReplace(c) => {
                let range = if self.mode == Mode::VisualLine {
                    let (lo, hi) = self.visual_lines(text);
                    text.line_start(lo)..text.line_end(hi)
                } else {
                    self.visual_range(text)
                };
                let start = range.start;
                let replaced: String = text
                    .slice(range.clone())
                    .chars()
                    .map(|ch| if ch == '\n' { ch } else { c })
                    .collect();
                self.remember_visual();
                self.mode = Mode::Normal;
                fx.push(Effect::Edit {
                    range,
                    text: replaced,
                });
                fx.push(cursor_at(start));
            }
            Command::VisualJoin => {
                let (lo, hi) = self.visual_lines(text);
                let hi = if hi == lo {
                    (lo + 1).min(text.last_line())
                } else {
                    hi
                };
                self.remember_visual();
                self.mode = Mode::Normal;
                if hi == lo {
                    fx.push(self.select_cursor(text, self.head));
                } else {
                    fx.extend(self.join_lines(text, lo, hi));
                }
            }
            Command::VisualPaste { before } => {
                let Some(register) = self.fetch(reg, clipboard) else {
                    return Some((
                        vec![Effect::Message("붙여 넣을 내용이 없어요".into())],
                        false,
                    ));
                };
                let linewise = self.mode == Mode::VisualLine;
                let range = if linewise {
                    let (lo, hi) = self.visual_lines(text);
                    text.line_start(lo)..line_range_end(text, hi)
                } else {
                    self.visual_range(text)
                };
                let replaced = text.slice(range.clone());
                self.remember_visual();
                self.mode = Mode::Normal;
                if !before {
                    fx.extend(self.store(None, replaced, linewise, false));
                }
                let mut body = register.text.clone();
                if linewise && !body.ends_with('\n') && range.end < text.len() {
                    body.push('\n');
                } else if !linewise && register.linewise {
                    body = body.trim_end_matches('\n').to_string();
                }
                let start = range.start;
                fx.push(Effect::Edit { range, text: body });
                fx.push(cursor_at(start));
            }
            Command::OpenCommandLine(':') => {
                let (lo, hi) = self.visual_lines(text);
                self.remember_visual();
                self.mode = Mode::Normal;
                let origin = self.head;
                self.cmdline = Some(CmdLine {
                    prefix: ':',
                    text: "'<,'>".into(),
                    visual: Some((lo, hi)),
                    origin,
                    operator: None,
                });
                fx.push(self.select_cursor(text, origin));
            }
            Command::OpenCommandLine(prefix) => {
                self.cmdline = Some(CmdLine {
                    prefix,
                    text: String::new(),
                    visual: None,
                    origin: self.head,
                    operator: None,
                });
                fx.push(self.select_visual(text));
            }
            Command::HalfPage { down } => fx.extend(self.half_page(buf, self.head, count, down)),
            Command::ScrollLines { down } => {
                let n = n as isize;
                fx.push(Effect::ScrollLines(if down { n } else { -n }));
            }
            Command::Unsupported(c) => {
                fx.push(Effect::Message(format!(
                    "Vim: 아직 지원하지 않는 키예요 ({c})"
                )));
            }
            _ => {}
        }
        Some((fx, false))
    }
}

fn change_word_range(text: &dyn VimText, cursor: usize, n: usize, big: bool) -> Range<usize> {
    let mut at = cursor;
    for i in 0..n {
        let next = text.next_offset(at);
        let class = text.char_at(at).map(|c| class_of(c, big));
        let at_word_end =
            next >= text.len() || text.char_at(next).map(|c| class_of(c, big)) != class;
        if i == 0 && at_word_end {
            continue;
        }
        at = motion::word_end(text, at, big);
    }
    cursor..text.next_offset(at)
}

pub(super) fn motion_range(
    text: &dyn VimText,
    from: usize,
    to: usize,
    kind: MotionKind,
) -> (Range<usize>, bool) {
    let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
    match kind {
        MotionKind::Linewise => {
            let first = text.line_of(lo);
            let last = text.line_of(hi);
            (text.line_start(first)..line_range_end(text, last), true)
        }
        MotionKind::Inclusive => (lo..text.next_offset(hi).max(lo), false),
        MotionKind::Exclusive => {
            let lo_line = text.line_of(lo);
            let hi_line = text.line_of(hi);
            if hi_line > lo_line && hi == text.line_start(hi_line) && hi < text.len() {
                if lo <= first_non_blank(text, lo_line) {
                    return (
                        text.line_start(lo_line)..line_range_end(text, hi_line - 1),
                        true,
                    );
                }
                return (lo..text.line_end(hi_line - 1), false);
            }
            (lo..hi, false)
        }
    }
}

fn delete_lines(text: &dyn VimText, first: usize, last: usize) -> (Range<usize>, String, usize) {
    let start = text.line_start(first);
    let end = line_range_end(text, last);
    let mut saved = text.slice(start..end);
    if !saved.ends_with('\n') {
        saved.push('\n');
    }
    if last < text.last_line() {
        let next_lead = first_non_blank(text, last + 1) - end;
        (start..end, saved, start + next_lead)
    } else if first > 0 {
        (start - 1..end, saved, first_non_blank(text, first - 1))
    } else {
        (0..text.len(), saved, 0)
    }
}

fn outdent(line: &str, unit: &str) -> String {
    if let Some(rest) = line.strip_prefix('\t') {
        return rest.to_string();
    }
    let width = if unit == "\t" { 4 } else { unit.len().max(1) };
    let spaces = line.chars().take(width).take_while(|c| *c == ' ').count();
    line[spaces..].to_string()
}
