use std::ops::Range;

use super::*;

struct Harness {
    vim: Vim,
    text: String,
    sel: Range<usize>,
    reversed: bool,
    clipboard: Option<String>,
    history: Vec<(String, usize)>,
    future: Vec<(String, usize)>,
    messages: Vec<String>,
    ide: Vec<IdeCommand>,
    scrolls: Vec<Effect>,
    editable: bool,
    visible: Range<usize>,
}

fn parse_keys(spec: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut chars = spec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' && chars.peek().is_some_and(|n| n.is_ascii_alphabetic()) {
            let mut name = String::new();
            for n in chars.by_ref() {
                if n == '>' {
                    break;
                }
                name.push(n);
            }
            let key = match name.as_str() {
                "Esc" => Key::Escape,
                "CR" => Key::Enter,
                "BS" => Key::Backspace,
                "Del" => Key::Delete,
                "Tab" => Key::Tab,
                "Up" => Key::Up,
                "Down" => Key::Down,
                "Left" => Key::Left,
                "Right" => Key::Right,
                "lt" => Key::Char('<'),
                other if other.starts_with("C-") => {
                    Key::Ctrl(other.chars().nth(2).expect("ctrl key"))
                }
                other => panic!("모르는 키 이름: {other}"),
            };
            keys.push(key);
        } else {
            keys.push(Key::Char(c));
        }
    }
    keys
}

impl Harness {
    fn new(marked: &str) -> Harness {
        let cursor = marked.find('|').expect("커서 표시 | 가 필요함");
        let text = marked.replacen('|', "", 1);
        Harness {
            vim: Vim::new(),
            text,
            sel: cursor..cursor,
            reversed: false,
            clipboard: None,
            history: Vec::new(),
            future: Vec::new(),
            messages: Vec::new(),
            ide: Vec::new(),
            scrolls: Vec::new(),
            editable: true,
            visible: 0..40,
        }
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.sel.start
        } else {
            self.sel.end
        }
    }

    fn keys(&mut self, spec: &str) -> &mut Self {
        for key in parse_keys(spec) {
            self.feed(key);
        }
        self
    }

    fn type_text(&mut self, s: &str) {
        let at = self.cursor();
        self.history.push((self.text.clone(), at));
        self.text.insert_str(at, s);
        let after = at + s.len();
        self.sel = after..after;
        self.reversed = false;
    }

    fn feed(&mut self, key: Key) {
        if self.vim.mode() == Mode::Insert && key != Key::Escape {
            match key {
                Key::Char(c) => self.type_text(&c.to_string()),
                Key::Enter => self.type_text("\n"),
                Key::Backspace => {
                    let at = self.cursor();
                    if let Some(c) = self.text[..at].chars().next_back() {
                        self.text.replace_range(at - c.len_utf8()..at, "");
                        let after = at - c.len_utf8();
                        self.sel = after..after;
                    }
                }
                _ => {}
            }
            return;
        }
        let outcome = {
            let view = StrText::new(&self.text);
            let buf = Buffer {
                text: &view,
                selection: self.sel.clone(),
                reversed: self.reversed,
                visible_lines: self.visible.clone(),
                editable: self.editable,
            };
            let clip = self.clipboard.clone();
            let mut read = move || clip.clone();
            self.vim.handle_key(key, &buf, &mut read)
        };
        self.apply(outcome.effects);
    }

    fn apply(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Select { range, reversed } => {
                    self.sel = range;
                    self.reversed = reversed;
                }
                Effect::Edit { range, text } => {
                    self.history.push((self.text.clone(), range.start));
                    self.future.clear();
                    self.text.replace_range(range.clone(), &text);
                    let after = range.start + text.len();
                    self.sel = after..after;
                    self.reversed = false;
                }
                Effect::Undo => {
                    if let Some((previous, at)) = self.history.pop() {
                        self.future
                            .push((std::mem::replace(&mut self.text, previous), at));
                        self.sel = at..at;
                    }
                }
                Effect::Redo => {
                    if let Some((next, at)) = self.future.pop() {
                        self.history
                            .push((std::mem::replace(&mut self.text, next), at));
                        self.sel = at..at;
                    }
                }
                Effect::Clipboard(text) => self.clipboard = Some(text),
                Effect::Message(msg) => self.messages.push(msg),
                Effect::Ide(cmd) => self.ide.push(cmd),
                Effect::Repeat { keys, inserted } => {
                    for key in keys {
                        self.feed(key);
                    }
                    if self.vim.mode() == Mode::Insert {
                        if let Some(text) = inserted {
                            self.type_text(&text);
                        }
                        self.feed(Key::Escape);
                    }
                }
                other @ (Effect::ScrollLines(_) | Effect::ScrollCursor(_)) => {
                    self.scrolls.push(other)
                }
            }
        }
    }

    fn state(&self) -> String {
        let mut out = self.text.clone();
        out.insert(self.cursor().min(out.len()), '|');
        out
    }

    fn selected(&self) -> &str {
        &self.text[self.sel.clone()]
    }
}

fn run(start: &str, keys: &str) -> String {
    let mut h = Harness::new(start);
    h.keys(keys);
    h.state()
}

#[test]
fn moves_by_characters_and_lines() {
    assert_eq!(run("a|bc\ndef", "l"), "ab|c\ndef");
    assert_eq!(run("a|bc\ndef", "lll"), "ab|c\ndef");
    assert_eq!(run("a|bc\ndef", "h"), "|abc\ndef");
    assert_eq!(run("a|bc\ndef", "j"), "abc\nd|ef");
    assert_eq!(run("abc|\ndef", "j"), "abc\nde|f");
    assert_eq!(run("|abcdef\nx\nabcdef", "$jj"), "abcdef\nx\nabcde|f");
    assert_eq!(run("ab|cdef\nx\nabcdef", "jj"), "abcdef\nx\nab|cdef");
    assert_eq!(run("a\nb\nc\n|d", "2k"), "a\n|b\nc\nd");
    assert_eq!(run("  |  x  y", "0"), "|    x  y");
    assert_eq!(run("|    x  y", "^"), "    |x  y");
    assert_eq!(run("|abc", "$"), "ab|c");
    assert_eq!(run("a\n|b\nc", "G"), "a\nb\n|c");
    assert_eq!(run("a\nb\n|c", "gg"), "|a\nb\nc");
    assert_eq!(run("a\nb\n|c", "2G"), "a\n|b\nc");
    assert_eq!(run("|a\n  b\nc", "<CR>"), "a\n  |b\nc");
}

#[test]
fn moves_by_words() {
    assert_eq!(run("|foo bar.baz", "w"), "foo |bar.baz");
    assert_eq!(run("|foo bar.baz", "ww"), "foo bar|.baz");
    assert_eq!(run("|foo bar.baz", "W"), "foo |bar.baz");
    assert_eq!(run("|foo bar.baz qux", "WW"), "foo bar.baz |qux");
    assert_eq!(run("|foo\n\nbar", "w"), "foo\n|\nbar");
    assert_eq!(run("|foo\n  bar", "w"), "foo\n  |bar");
    assert_eq!(run("foo bar|", "b"), "foo |bar");
    assert_eq!(run("foo |bar", "b"), "|foo bar");
    assert_eq!(run("|foo bar", "e"), "fo|o bar");
    assert_eq!(run("fo|o bar", "e"), "foo ba|r");
    assert_eq!(run("foo b|ar", "ge"), "fo|o bar");
    assert_eq!(run("|한글 단어", "w"), "한글 |단어");
    assert_eq!(run("한글 단|어", "b"), "한글 |단어");
}

#[test]
fn finds_characters_in_line() {
    assert_eq!(run("|a,b,c,d", "f,"), "a|,b,c,d");
    assert_eq!(run("|a,b,c,d", "2f,"), "a,b|,c,d");
    assert_eq!(run("|a,b,c,d", "f,;"), "a,b|,c,d");
    assert_eq!(run("|a,b,c,d", "f,;,"), "a|,b,c,d");
    assert_eq!(run("|a,b,c,d", "t,"), "|a,b,c,d");
    assert_eq!(run("|ab,b,c,d", "t,"), "a|b,b,c,d");
    assert_eq!(run("|ab,cd,ef", "t,;"), "ab,c|d,ef");
    assert_eq!(run("a,b,c|,d", "F,"), "a,b|,c,d");
    assert_eq!(run("a,b,c|,d", "T,"), "a,b,|c,d");
}

#[test]
fn matches_brackets_and_paragraphs() {
    assert_eq!(run("|f(a[1], b)", "%"), "f(a[1], b|)");
    assert_eq!(run("f(a[1], b|)", "%"), "f|(a[1], b)");
    assert_eq!(run("|a\nb\n\nc\nd", "}"), "a\nb\n|\nc\nd");
    assert_eq!(run("|a\nb\n\nc\nd", "}}"), "a\nb\n\nc\n|d");
    assert_eq!(run("a\nb\n\nc\n|d", "{"), "a\nb\n|\nc\nd");
}

#[test]
fn deletes_with_motions_and_objects() {
    assert_eq!(run("|foo bar baz", "dw"), "|bar baz");
    assert_eq!(run("|foo bar baz", "2dw"), "|baz");
    assert_eq!(run("|foo bar baz", "d2w"), "|baz");
    assert_eq!(run("foo |bar\nbaz", "dw"), "foo| \nbaz");
    assert_eq!(run("foo b|ar baz", "diw"), "foo | baz");
    assert_eq!(run("foo b|ar baz", "daw"), "foo |baz");
    assert_eq!(run("foo b|ar", "daw"), "fo|o");
    assert_eq!(run("call(a, |b)", "di("), "call(|)");
    assert_eq!(run("call(a, |b)", "da("), "cal|l");
    assert_eq!(run("say \"he|llo\" now", "di\""), "say \"|\" now");
    assert_eq!(run("say \"he|llo\" now", "da\""), "say |now");
    assert_eq!(run("ab|cdef", "d$"), "a|b");
    assert_eq!(run("ab|cdef", "D"), "a|b");
    assert_eq!(run("ab|cdef", "dfe"), "ab|f");
    assert_eq!(run("ab|cdef", "dte"), "ab|ef");
    assert_eq!(run("ab|c", "x"), "a|b");
    assert_eq!(run("|abc", "3x"), "|");
    assert_eq!(run("ab|c", "X"), "a|c");
    assert_eq!(
        run("if (x) {\n    a;\n  |  b;\n}\n", "di{"),
        "if (x) {\n|}\n"
    );
}

#[test]
fn deletes_whole_lines() {
    assert_eq!(run("a\n|b\nc", "dd"), "a\n|c");
    assert_eq!(run("a\nb\n|c", "dd"), "a\n|b");
    assert_eq!(run("|a", "dd"), "|");
    assert_eq!(run("a\n|b\nc\nd", "2dd"), "a\n|d");
    assert_eq!(run("a\n|b\nc\nd", "dj"), "a\n|d");
    assert_eq!(run("a\nb\n|c\nd", "dk"), "a\n|d");
    assert_eq!(run("x\n  |a\n  b\n\nz", "d}"), "x\n|\nz");
    assert_eq!(run("a\n|b\n    c", "dd"), "a\n    |c");
}

#[test]
fn changes_and_inserts() {
    assert_eq!(run("|foo bar", "cwxy<Esc>"), "x|y bar");
    assert_eq!(run("fo|o bar", "cwx<Esc>"), "fo|x bar");
    assert_eq!(run("foo b|ar baz", "ciwQ<Esc>"), "foo |Q baz");
    assert_eq!(run("  a|bc\nd", "ccx<Esc>"), "  |x\nd");
    assert_eq!(run("a|bc", "C!<Esc>"), "a|!");
    assert_eq!(run("a|bc", "sZ<Esc>"), "a|Zc");
    assert_eq!(run("a|bc", "ix<Esc>"), "a|xbc");
    assert_eq!(run("a|bc", "ax<Esc>"), "ab|xc");
    assert_eq!(run("  a|bc", "Ix<Esc>"), "  |xabc");
    assert_eq!(run("a|bc", "Ax<Esc>"), "abc|x");
    assert_eq!(run("  a|b\nc", "ox<Esc>"), "  ab\n  |x\nc");
    assert_eq!(run("  a|b\nc", "Ox<Esc>"), "  |x\n  ab\nc");
    assert_eq!(run("if (a) {|\n}", "ox<Esc>"), "if (a) {\n    |x\n}");
    assert_eq!(run("|a", "3ix<Esc>"), "xx|xa");
    assert_eq!(run("|a", "2ox<Esc>"), "a\nx\n|x");
    assert_eq!(run("call(a, |b)", "ci(z<Esc>"), "call(|z)");
}

#[test]
fn small_edits() {
    assert_eq!(run("a|bc", "rZ"), "a|Zc");
    assert_eq!(run("a|bcd", "2rZ"), "aZ|Zd");
    assert_eq!(run("a|bc", "5rZ"), "a|bc");
    assert_eq!(run("a|Bc", "~"), "ab|c");
    assert_eq!(run("a|bc", "3~"), "aB|C");
    assert_eq!(run("|foo\n   bar\nbaz", "J"), "foo| bar\nbaz");
    assert_eq!(run("|foo\n   bar\nbaz", "3J"), "foo bar| baz");
    assert_eq!(run("|foo(\n  )", "J"), "foo(|)");
    assert_eq!(run("|  a\nb", ">>"), "      |a\nb");
    assert_eq!(run("|      a\nb", "<lt><lt>"), "  |a\nb");
    assert_eq!(run("|a\nb\nc", "2>>"), "    |a\n    b\nc");
    assert_eq!(run("foo b|ar", "gUiw"), "foo |BAR");
    assert_eq!(run("|Foo Bar", "guu"), "|foo bar");
    assert_eq!(run("|Foo Bar", "g~~"), "|fOO bAR");
}

#[test]
fn yanks_and_pastes() {
    let mut h = Harness::new("|a\nb");
    h.keys("yyp");
    assert_eq!(h.state(), "a\n|a\nb");
    assert_eq!(h.clipboard.as_deref(), Some("a\n"));
    assert_eq!(run("|a\nb", "yyP"), "|a\na\nb");
    assert_eq!(run("a\n|b", "yyp"), "a\nb\n|b");
    assert_eq!(run("|  a\nb", "yyjp"), "  a\nb\n  |a");
    assert_eq!(run("|foo bar", "yiwP"), "fo|ofoo bar");
    assert_eq!(run("|foo bar", "yiw$p"), "foo barfo|o");
    assert_eq!(run("|ab", "xp"), "b|a");
    assert_eq!(run("|a\nb", "ddp"), "b\n|a");
    assert_eq!(run("|a\nb\nc", "yj2p"), "a\n|a\nb\na\nb\nb\nc");
    let mut named = Harness::new("|one two");
    named.keys("\"ayiww\"ap");
    assert_eq!(named.state(), "one ton|ewo");
    assert_eq!(named.clipboard, None);
}

#[test]
fn pastes_from_outside_clipboard() {
    let mut h = Harness::new("|ab");
    h.clipboard = Some("XY".into());
    h.keys("p");
    assert_eq!(h.state(), "aX|Yb");
    let mut lines = Harness::new("|ab\ncd");
    lines.clipboard = Some("L1\r\nL2\r\n".into());
    lines.keys("p");
    assert_eq!(lines.state(), "ab\n|L1\nL2\ncd");
}

#[test]
fn undo_redo_and_repeat() {
    assert_eq!(run("a\n|b\nc", "ddu"), "a\n|b\nc");
    assert_eq!(run("a\n|b\nc", "ddu<C-r>"), "a\n|c");
    assert_eq!(run("|a b c d", "dw."), "|c d");
    assert_eq!(run("|a b c d", "dw2."), "|d");
    assert_eq!(run("|foo bar", "ciwX<Esc>w."), "X |X");
    assert_eq!(run("|a\nb", "Az<Esc>j."), "az\nb|z");
    assert_eq!(run("|a\nb\nc", "ox<Esc>j."), "a\nx\nb\n|x\nc");
    assert_eq!(run("|abc", "x."), "|c");
    assert_eq!(run("|a b", "yw."), "|a b");
}

#[test]
fn visual_mode_selects_and_operates() {
    let mut h = Harness::new("a|bcd");
    h.keys("vl");
    assert_eq!(h.vim.mode(), Mode::Visual);
    assert_eq!(h.selected(), "bc");
    h.keys("d");
    assert_eq!(h.state(), "a|d");
    assert_eq!(h.vim.mode(), Mode::Normal);

    let mut back = Harness::new("ab|cd");
    back.keys("vh");
    assert_eq!(back.selected(), "bc");
    assert!(back.reversed);

    assert_eq!(run("a\n|b\nc\nd", "Vjd"), "a\n|d");
    assert_eq!(run("foo b|ar baz", "viwd"), "foo | baz");
    assert_eq!(run("foo b|ar baz", "viwc!<Esc>"), "foo |! baz");
    assert_eq!(run("a|bc", "vly$p"), "abcb|c");
    assert_eq!(run("a|bcd", "vlU"), "a|BCd");
    assert_eq!(run("a|bcd", "vlrx"), "a|xxd");
    assert_eq!(run("|a\nb\nc", "Vj>"), "    |a\n    b\nc");
    assert_eq!(run("|a\nb\nc", "VjJ"), "a| b\nc");
    assert_eq!(run("a|bcd", "vl<Esc>"), "ab|cd");
    assert_eq!(run("a|bcd", "vlo"), "a|bcd");

    let mut paste = Harness::new("|one two");
    paste.keys("yiwwviwp");
    assert_eq!(paste.state(), "one |one");
    assert_eq!(paste.clipboard.as_deref(), Some("two"));
}

#[test]
fn mouse_selection_becomes_visual() {
    let mut h = Harness::new("|hello world");
    h.sel = 0..5;
    h.keys("d");
    assert_eq!(h.state(), "| world");
    let mut v = Harness::new("|hello world");
    v.keys("v");
    v.sel = 6..8;
    v.keys("l");
    assert_eq!(v.selected(), "wor");
}

#[test]
fn searches_forward_and_back() {
    assert_eq!(run("|ab foo cd foo", "/foo<CR>"), "ab |foo cd foo");
    assert_eq!(run("|ab foo cd foo", "/foo<CR>n"), "ab foo cd |foo");
    let mut wrap = Harness::new("|ab foo cd foo");
    wrap.keys("/foo<CR>nn");
    assert_eq!(wrap.state(), "ab |foo cd foo");
    assert!(wrap.messages.iter().any(|m| m.contains("처음부터")));
    assert_eq!(run("|ab foo cd foo", "/foo<CR>N"), "ab foo cd |foo");
    assert_eq!(run("ab foo cd fo|o", "?foo<CR>"), "ab foo cd |foo");
    assert_eq!(run("|foo x foobar foo", "*"), "foo x foobar |foo");
    assert_eq!(run("foo x foobar |foo", "#"), "|foo x foobar foo");
    assert_eq!(run("|a(b)", "/(<CR>"), "a|(b)");
    let mut missing = Harness::new("|abc");
    missing.keys("/zzz<CR>");
    assert_eq!(missing.state(), "|abc");
    assert!(missing.messages.iter().any(|m| m.contains("찾지 못함")));
    assert_eq!(run("|ab foo\nfoo", "d/foo<CR>"), "|foo\nfoo");
    assert_eq!(run("|ab foo", "c/foo<CR>x<Esc>"), "|xfoo");
    assert_eq!(run("|ab\nc foo", "y/foo<CR>P"), "|ab\nc ab\nc foo");
}

#[test]
fn command_line_runs_ex_commands() {
    assert_eq!(run("|a\nb\nc", ":3<CR>"), "a\nb\n|c");
    let mut h = Harness::new("|a");
    h.keys(":w<CR>:q<CR>:q!<CR>:wq<CR>");
    assert_eq!(
        h.ide,
        [
            IdeCommand::Save,
            IdeCommand::Close,
            IdeCommand::ForceClose,
            IdeCommand::SaveAndClose
        ]
    );
    assert_eq!(run("|a a\nb a", ":%s/a/x/g<CR>"), "x x\n|b x");
    assert_eq!(run("|a a\nb a", ":s/a/x/<CR>"), "|x a\nb a");
    assert_eq!(run("|a\na\na", "Vj:s/a/b/<CR>"), "b\n|b\na");
    assert_eq!(
        run("|key=value", r":s/\(\w\+\)=\(\w\+\)/\2=\1/<CR>"),
        "|value=key"
    );
    let mut cancel = Harness::new("|a");
    cancel.keys(":w<Esc>");
    assert!(cancel.ide.is_empty());
    assert_eq!(cancel.vim.command_line(), None);
    let mut typing = Harness::new("|a");
    typing.keys(":wq");
    assert_eq!(typing.vim.command_line().as_deref(), Some(":wq"));
    typing.keys("<BS><BS><BS><BS>");
    assert_eq!(typing.vim.command_line(), None);
    let mut unknown = Harness::new("|a");
    unknown.keys(":bogus<CR>");
    assert!(
        unknown
            .messages
            .iter()
            .any(|m| m.contains("알 수 없는 명령"))
    );
}

#[test]
fn ide_commands_and_scrolling() {
    let mut h = Harness::new("|a");
    h.keys("gdgtgT<C-o><C-i><Tab>ZZZQ");
    assert_eq!(
        h.ide,
        [
            IdeCommand::GoToDefinition,
            IdeCommand::NextTab,
            IdeCommand::PrevTab,
            IdeCommand::NavigateBack,
            IdeCommand::NavigateForward,
            IdeCommand::NavigateForward,
            IdeCommand::SaveAndClose,
            IdeCommand::ForceClose,
        ]
    );
    let lines: String = (0..100).map(|i| format!("line{i}\n")).collect();
    let mut s = Harness::new(&format!("|{lines}"));
    s.visible = 0..20;
    s.keys("<C-d>");
    assert_eq!(s.vim.mode(), Mode::Normal);
    assert_eq!(s.text[..s.cursor()].matches('\n').count(), 10);
    assert_eq!(s.scrolls, [Effect::ScrollLines(10)]);
    s.keys("zz<C-e>");
    assert_eq!(
        s.scrolls[1..],
        [
            Effect::ScrollCursor(ScrollTo::Center),
            Effect::ScrollLines(1)
        ]
    );
    s.keys("L");
    assert_eq!(s.text[..s.cursor()].matches('\n').count(), 19);
    s.keys("H");
    assert_eq!(s.text[..s.cursor()].matches('\n').count(), 0);
}

#[test]
fn unknown_keys_are_swallowed_but_ide_keys_pass() {
    let mut vim = Vim::new();
    let view = StrText::new("abc");
    let buf = Buffer {
        text: &view,
        selection: 0..0,
        reversed: false,
        visible_lines: 0..10,
        editable: true,
    };
    let mut none = || None;
    assert!(!vim.handle_key(Key::Escape, &buf, &mut none).handled);
    assert!(!vim.handle_key(Key::Ctrl('s'), &buf, &mut none).handled);
    let q = vim.handle_key(Key::Char('q'), &buf, &mut none);
    assert!(q.handled);
    assert!(matches!(q.effects.as_slice(), [Effect::Message(_)]));
    assert!(vim.handle_key(Key::Char('d'), &buf, &mut none).handled);
    assert_eq!(vim.pending_keys(), "d");
    assert!(vim.handle_key(Key::Escape, &buf, &mut none).handled);
    assert_eq!(vim.pending_keys(), "");
    assert!(vim.handle_key(Key::Char('i'), &buf, &mut none).handled);
    assert_eq!(vim.mode(), Mode::Insert);
    assert!(!vim.handle_key(Key::Char('x'), &buf, &mut none).handled);
    assert!(!vim.handle_key(Key::Enter, &buf, &mut none).handled);
    assert!(vim.handle_key(Key::Escape, &buf, &mut none).handled);
    assert_eq!(vim.mode(), Mode::Normal);
}

#[test]
fn readonly_buffer_refuses_changes_but_moves() {
    let mut h = Harness::new("|a\nb");
    h.editable = false;
    h.keys("ddxix");
    assert_eq!(h.text, "a\nb");
    assert_eq!(h.vim.mode(), Mode::Normal);
    assert!(h.messages.iter().all(|m| m.contains("읽기 전용")));
    h.keys("jyy");
    assert_eq!(h.state(), "a\n|b");
    assert_eq!(h.clipboard.as_deref(), Some("b\n"));
}

#[test]
fn cursor_stays_off_line_end_in_normal_mode() {
    let mut h = Harness::new("abc|\nd");
    h.keys("h");
    assert_eq!(h.state(), "a|bc\nd");
    assert_eq!(run("ab|c", "ix<Esc>"), "ab|xc");
    assert_eq!(run("abc|", "<Esc>"), "abc|");
}
