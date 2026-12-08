mod ex;
mod motion;
mod ops;
mod search;
mod settings;
mod text;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ops::Range;

use motion::{FindKind, MotionKind, line_range_end};
use ops::{escape_vim, toggle_case, word_start, word_under};
pub use settings::VimSettings;
pub use text::{StrText, VimText, clamp_normal};
use text::{column_of, first_non_blank, last_char_of_line, offset_at_column};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "보통",
            Mode::Insert => "입력",
            Mode::Visual => "비주얼",
            Mode::VisualLine => "비주얼 줄",
        }
    }

    fn is_visual(self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Escape,
    Enter,
    Backspace,
    Delete,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
}

impl Key {
    pub fn label(&self) -> String {
        match self {
            Key::Char(c) => c.to_string(),
            Key::Ctrl(c) => format!("^{}", c.to_ascii_uppercase()),
            Key::Escape => "<Esc>".into(),
            Key::Enter => "<CR>".into(),
            Key::Backspace => "<BS>".into(),
            Key::Delete => "<Del>".into(),
            Key::Tab => "<Tab>".into(),
            Key::Up => "<Up>".into(),
            Key::Down => "<Down>".into(),
            Key::Left => "<Left>".into(),
            Key::Right => "<Right>".into(),
            Key::Home => "<Home>".into(),
            Key::End => "<End>".into(),
        }
    }
}

pub struct Buffer<'a> {
    pub text: &'a dyn VimText,
    pub selection: Range<usize>,
    pub reversed: bool,
    pub visible_lines: Range<usize>,
    pub editable: bool,
}

impl Buffer<'_> {
    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdeCommand {
    Save,
    Close,
    ForceClose,
    SaveAndClose,
    GoToDefinition,
    NavigateBack,
    NavigateForward,
    NextTab,
    PrevTab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTo {
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Select {
        range: Range<usize>,
        reversed: bool,
    },
    Edit {
        range: Range<usize>,
        text: String,
    },
    Undo,
    Redo,
    Clipboard(String),
    ScrollLines(isize),
    ScrollCursor(ScrollTo),
    Ide(IdeCommand),
    Message(String),
    Repeat {
        keys: Vec<Key>,
        inserted: Option<String>,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub handled: bool,
    pub effects: Vec<Effect>,
}

impl Outcome {
    fn pass() -> Outcome {
        Outcome::default()
    }

    fn done(effects: Vec<Effect>) -> Outcome {
        Outcome {
            handled: true,
            effects,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Register {
    text: String,
    linewise: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    register: Option<char>,
    count: Option<usize>,
    body: Vec<Key>,
    inserted: Option<String>,
}

impl Change {
    fn keys(&self, count: Option<usize>) -> Vec<Key> {
        let mut keys = Vec::new();
        if let Some(r) = self.register {
            keys.push(Key::Char('"'));
            keys.push(Key::Char(r));
        }
        if let Some(n) = count.or(self.count) {
            keys.extend(n.to_string().chars().map(Key::Char));
        }
        keys.extend(self.body.iter().copied());
        keys
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Repeat {
    Text,
    Lines { indent: String },
}

#[derive(Debug, Clone)]
struct InsertSession {
    start: usize,
    expected_len: usize,
    count: usize,
    repeat: Repeat,
    change: Option<Change>,
}

#[derive(Debug, Clone)]
struct CmdLine {
    prefix: char,
    text: String,
    visual: Option<(usize, usize)>,
    origin: usize,
    operator: Option<(Operator, Option<char>)>,
}

#[derive(Debug, Clone)]
struct SearchState {
    pattern: String,
    forward: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    LeftWrap,
    RightWrap,
    Up,
    Down,
    NextLine,
    PrevLine,
    LineStart,
    FirstNonBlank,
    LineEnd,
    LastNonBlank,
    WordStart(bool),
    WordEnd(bool),
    WordBack(bool),
    WordEndBack(bool),
    Find(FindKind, char),
    RepeatFind(bool),
    MatchPair,
    ParagraphBack,
    ParagraphForward,
    FileStart,
    FileEnd,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    SearchNext(bool),
    SearchWord(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Lower,
    Upper,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Motion(Motion),
    Object(char, bool),
    Lines,
    Search(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsertAt {
    Cursor,
    After,
    LineStart,
    LineEnd,
    Below,
    Above,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Move(Motion),
    Operate(Operator, Target),
    DeleteChar,
    DeleteCharBefore,
    SubstituteChar,
    DeleteToEnd,
    ChangeToEnd,
    YankLine,
    Paste { before: bool },
    Join,
    ToggleCaseChar,
    Replace(char),
    Undo,
    Redo,
    Repeat,
    Insert(InsertAt),
    EnterVisual(Mode),
    Reselect,
    OpenCommandLine(char),
    Ide(IdeCommand),
    Scroll(ScrollTo),
    HalfPage { down: bool },
    ScrollLines { down: bool },
    Cancel,
    SwapEnds,
    VisualOperate(Operator, bool),
    VisualReplace(char),
    VisualJoin,
    VisualPaste { before: bool },
    VisualObject(char, bool),
    Unsupported(char),
}

#[derive(Debug, Clone, Copy)]
struct Parsed {
    register: Option<char>,
    count: Option<usize>,
    command: Command,
    body_start: usize,
}

enum Parse {
    Incomplete,
    Invalid,
    NotOurs,
    Done(Parsed),
}

enum MotionParse {
    Done(Motion, usize),
    Incomplete,
    Invalid,
    NotMotion,
}

fn parse_count(keys: &[Key], mut at: usize) -> (Option<usize>, usize) {
    let mut count: Option<usize> = None;
    while let Some(Key::Char(c)) = keys.get(at) {
        let Some(d) = c.to_digit(10) else {
            break;
        };
        if d == 0 && count.is_none() {
            break;
        }
        count = Some(
            count
                .unwrap_or(0)
                .saturating_mul(10)
                .saturating_add(d as usize),
        );
        at += 1;
    }
    (count, at)
}

fn parse_motion(key: Key, rest: &[Key]) -> MotionParse {
    let motion = match key {
        Key::Char('h') | Key::Left => Motion::Left,
        Key::Backspace => Motion::LeftWrap,
        Key::Char('l') | Key::Right => Motion::Right,
        Key::Char(' ') => Motion::RightWrap,
        Key::Char('j') | Key::Down | Key::Ctrl('n') | Key::Ctrl('j') => Motion::Down,
        Key::Char('k') | Key::Up | Key::Ctrl('p') => Motion::Up,
        Key::Enter | Key::Char('+') => Motion::NextLine,
        Key::Char('-') => Motion::PrevLine,
        Key::Char('0') | Key::Home => Motion::LineStart,
        Key::Char('^') => Motion::FirstNonBlank,
        Key::Char('$') | Key::End => Motion::LineEnd,
        Key::Char('w') => Motion::WordStart(false),
        Key::Char('W') => Motion::WordStart(true),
        Key::Char('e') => Motion::WordEnd(false),
        Key::Char('E') => Motion::WordEnd(true),
        Key::Char('b') => Motion::WordBack(false),
        Key::Char('B') => Motion::WordBack(true),
        Key::Char('G') => Motion::FileEnd,
        Key::Char(';') => Motion::RepeatFind(false),
        Key::Char(',') => Motion::RepeatFind(true),
        Key::Char('%') => Motion::MatchPair,
        Key::Char('{') => Motion::ParagraphBack,
        Key::Char('}') => Motion::ParagraphForward,
        Key::Char('H') => Motion::ScreenTop,
        Key::Char('M') => Motion::ScreenMiddle,
        Key::Char('L') => Motion::ScreenBottom,
        Key::Char('n') => Motion::SearchNext(false),
        Key::Char('N') => Motion::SearchNext(true),
        Key::Char('*') => Motion::SearchWord(true),
        Key::Char('#') => Motion::SearchWord(false),
        Key::Char(c @ ('f' | 't' | 'F' | 'T')) => {
            let kind = FindKind::from_key(c).unwrap_or(FindKind::Forward);
            return match rest.first() {
                None => MotionParse::Incomplete,
                Some(Key::Char(target)) => MotionParse::Done(Motion::Find(kind, *target), 1),
                Some(Key::Tab) => MotionParse::Done(Motion::Find(kind, '\t'), 1),
                Some(_) => MotionParse::Invalid,
            };
        }
        Key::Char('g') => {
            return match rest.first() {
                None => MotionParse::Incomplete,
                Some(Key::Char('g')) => MotionParse::Done(Motion::FileStart, 1),
                Some(Key::Char('e')) => MotionParse::Done(Motion::WordEndBack(false), 1),
                Some(Key::Char('E')) => MotionParse::Done(Motion::WordEndBack(true), 1),
                Some(Key::Char('_')) => MotionParse::Done(Motion::LastNonBlank, 1),
                Some(Key::Char('j') | Key::Down) => MotionParse::Done(Motion::Down, 1),
                Some(Key::Char('k') | Key::Up) => MotionParse::Done(Motion::Up, 1),
                Some(Key::Char('0')) => MotionParse::Done(Motion::LineStart, 1),
                Some(Key::Char('$')) => MotionParse::Done(Motion::LineEnd, 1),
                Some(_) => MotionParse::NotMotion,
            };
        }
        _ => return MotionParse::NotMotion,
    };
    MotionParse::Done(motion, 0)
}

fn operator_of(c: char) -> Option<Operator> {
    match c {
        'd' => Some(Operator::Delete),
        'c' => Some(Operator::Change),
        'y' => Some(Operator::Yank),
        '>' => Some(Operator::Indent),
        '<' => Some(Operator::Outdent),
        _ => None,
    }
}

fn g_operator_of(c: char) -> Option<Operator> {
    match c {
        'u' => Some(Operator::Lower),
        'U' => Some(Operator::Upper),
        '~' => Some(Operator::Toggle),
        _ => None,
    }
}

fn valid_register(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '"' | '_' | '+' | '*' | '-')
}

fn parse_operator_target(
    double: &[Key],
    rest: &[Key],
) -> Result<(Target, Option<usize>), Option<()>> {
    let (count, at) = parse_count(rest, 0);
    let tail = &rest[at..];
    if tail.is_empty() {
        return Err(None);
    }
    if tail.len() < double.len() && double.starts_with(tail) {
        return Err(None);
    }
    if tail.starts_with(double) {
        return if tail.len() == double.len() {
            Ok((Target::Lines, count))
        } else {
            Err(Some(()))
        };
    }
    if let Key::Char(c @ ('/' | '?')) = tail[0] {
        return if tail.len() == 1 {
            Ok((Target::Search(c == '/'), count))
        } else {
            Err(Some(()))
        };
    }
    if let Key::Char(c @ ('i' | 'a')) = tail[0] {
        return match tail.get(1) {
            None => Err(None),
            Some(Key::Char(object)) if tail.len() == 2 => {
                Ok((Target::Object(*object, c == 'i'), count))
            }
            _ => Err(Some(())),
        };
    }
    match parse_motion(tail[0], &tail[1..]) {
        MotionParse::Done(m, used) if used + 1 == tail.len() => Ok((Target::Motion(m), count)),
        MotionParse::Incomplete => Err(None),
        _ => Err(Some(())),
    }
}

fn multiply(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.saturating_mul(y)),
        (x, y) => x.or(y),
    }
}

fn parse(keys: &[Key], visual: bool) -> Parse {
    let mut at = 0;
    let mut register = None;
    if keys.first() == Some(&Key::Char('"')) {
        match keys.get(1) {
            None => return Parse::Incomplete,
            Some(Key::Char(c)) if valid_register(*c) => {
                register = Some(*c);
                at = 2;
            }
            _ => return Parse::Invalid,
        }
    }
    let (count, at) = parse_count(keys, at);
    let body_start = at;
    let Some(&key) = keys.get(at) else {
        return Parse::Incomplete;
    };
    let rest = &keys[at + 1..];
    let fresh = at == 0;
    let done = |command: Command, count: Option<usize>, used: usize| {
        if used != rest.len() {
            return Parse::Invalid;
        }
        Parse::Done(Parsed {
            register,
            count,
            command,
            body_start,
        })
    };

    if !visual {
        if let Key::Char(c) = key
            && let Some(op) = operator_of(c)
        {
            return match parse_operator_target(&[Key::Char(c)], rest) {
                Ok((target, count2)) => Parse::Done(Parsed {
                    register,
                    count: multiply(count, count2),
                    command: Command::Operate(op, target),
                    body_start,
                }),
                Err(None) => Parse::Incomplete,
                Err(Some(())) => Parse::Invalid,
            };
        }
        if key == Key::Char('g') {
            match rest.first() {
                None => return Parse::Incomplete,
                Some(Key::Char(c)) => {
                    if let Some(op) = g_operator_of(*c) {
                        let after = &rest[1..];
                        let double = if after.first() == Some(&Key::Char('g')) {
                            vec![Key::Char('g'), Key::Char(*c)]
                        } else {
                            vec![Key::Char(*c)]
                        };
                        return match parse_operator_target(&double, after) {
                            Ok((target, count2)) => Parse::Done(Parsed {
                                register,
                                count: multiply(count, count2),
                                command: Command::Operate(op, target),
                                body_start,
                            }),
                            Err(None) => Parse::Incomplete,
                            Err(Some(())) => Parse::Invalid,
                        };
                    }
                    let simple = match c {
                        'd' => Some(Command::Ide(IdeCommand::GoToDefinition)),
                        't' => Some(Command::Ide(IdeCommand::NextTab)),
                        'T' => Some(Command::Ide(IdeCommand::PrevTab)),
                        'v' => Some(Command::Reselect),
                        _ => None,
                    };
                    if let Some(cmd) = simple {
                        return done(cmd, count, 1);
                    }
                }
                Some(_) => {}
            }
        }
    } else if key == Key::Char('g')
        && let Some(Key::Char(c)) = rest.first()
        && let Some(op) = g_operator_of(*c)
    {
        return done(Command::VisualOperate(op, false), count, 1);
    }

    match parse_motion(key, rest) {
        MotionParse::Done(m, used) => return done(Command::Move(m), count, used),
        MotionParse::Incomplete => return Parse::Incomplete,
        MotionParse::Invalid => return Parse::Invalid,
        MotionParse::NotMotion => {}
    }

    let need_char = |make: fn(char) -> Command| match rest.first() {
        None => Parse::Incomplete,
        Some(Key::Char(c)) => done(make(*c), count, 1),
        Some(Key::Enter) => done(make('\n'), count, 1),
        Some(Key::Tab) => done(make('\t'), count, 1),
        Some(_) => Parse::Invalid,
    };

    if visual {
        let command = match key {
            Key::Char(c @ ('i' | 'a')) => {
                return match rest.first() {
                    None => Parse::Incomplete,
                    Some(Key::Char(object)) => {
                        done(Command::VisualObject(*object, c == 'i'), count, 1)
                    }
                    Some(_) => Parse::Invalid,
                };
            }
            Key::Char('o' | 'O') => Command::SwapEnds,
            Key::Char('d' | 'x') | Key::Delete => Command::VisualOperate(Operator::Delete, false),
            Key::Char('X' | 'D') => Command::VisualOperate(Operator::Delete, true),
            Key::Char('y') => Command::VisualOperate(Operator::Yank, false),
            Key::Char('Y') => Command::VisualOperate(Operator::Yank, true),
            Key::Char('c' | 's') => Command::VisualOperate(Operator::Change, false),
            Key::Char('C' | 'S' | 'R') => Command::VisualOperate(Operator::Change, true),
            Key::Char('>') => Command::VisualOperate(Operator::Indent, true),
            Key::Char('<') => Command::VisualOperate(Operator::Outdent, true),
            Key::Char('~') => Command::VisualOperate(Operator::Toggle, false),
            Key::Char('u') => Command::VisualOperate(Operator::Lower, false),
            Key::Char('U') => Command::VisualOperate(Operator::Upper, false),
            Key::Char('r') => return need_char(Command::VisualReplace),
            Key::Char('J') => Command::VisualJoin,
            Key::Char('p') => Command::VisualPaste { before: false },
            Key::Char('P') => Command::VisualPaste { before: true },
            Key::Char(':') => Command::OpenCommandLine(':'),
            Key::Char('/') => Command::OpenCommandLine('/'),
            Key::Char('?') => Command::OpenCommandLine('?'),
            Key::Char('v') => Command::EnterVisual(Mode::Visual),
            Key::Char('V') => Command::EnterVisual(Mode::VisualLine),
            Key::Escape => Command::Cancel,
            Key::Ctrl('d') => Command::HalfPage { down: true },
            Key::Ctrl('u') => Command::HalfPage { down: false },
            Key::Ctrl('e') => Command::ScrollLines { down: true },
            Key::Ctrl('y') => Command::ScrollLines { down: false },
            Key::Char(c) => Command::Unsupported(c),
            _ if fresh => return Parse::NotOurs,
            _ => return Parse::Invalid,
        };
        return done(command, count, 0);
    }

    let command = match key {
        Key::Char('x') | Key::Delete => Command::DeleteChar,
        Key::Char('X') => Command::DeleteCharBefore,
        Key::Char('s') => Command::SubstituteChar,
        Key::Char('S') => Command::Operate(Operator::Change, Target::Lines),
        Key::Char('D') => Command::DeleteToEnd,
        Key::Char('C') => Command::ChangeToEnd,
        Key::Char('Y') => Command::YankLine,
        Key::Char('p') => Command::Paste { before: false },
        Key::Char('P') => Command::Paste { before: true },
        Key::Char('J') => Command::Join,
        Key::Char('~') => Command::ToggleCaseChar,
        Key::Char('r') => return need_char(Command::Replace),
        Key::Char('u') => Command::Undo,
        Key::Ctrl('r') => Command::Redo,
        Key::Char('.') => Command::Repeat,
        Key::Char('i') => Command::Insert(InsertAt::Cursor),
        Key::Char('a') => Command::Insert(InsertAt::After),
        Key::Char('I') => Command::Insert(InsertAt::LineStart),
        Key::Char('A') => Command::Insert(InsertAt::LineEnd),
        Key::Char('o') => Command::Insert(InsertAt::Below),
        Key::Char('O') => Command::Insert(InsertAt::Above),
        Key::Char('v') => Command::EnterVisual(Mode::Visual),
        Key::Char('V') => Command::EnterVisual(Mode::VisualLine),
        Key::Char(':') => Command::OpenCommandLine(':'),
        Key::Char('/') => Command::OpenCommandLine('/'),
        Key::Char('?') => Command::OpenCommandLine('?'),
        Key::Char('z') => {
            return match rest.first() {
                None => Parse::Incomplete,
                Some(Key::Char('z' | '.')) => done(Command::Scroll(ScrollTo::Center), count, 1),
                Some(Key::Char('t') | Key::Enter) => done(Command::Scroll(ScrollTo::Top), count, 1),
                Some(Key::Char('b' | '-')) => done(Command::Scroll(ScrollTo::Bottom), count, 1),
                Some(_) => Parse::Invalid,
            };
        }
        Key::Char('Z') => {
            return match rest.first() {
                None => Parse::Incomplete,
                Some(Key::Char('Z')) => done(Command::Ide(IdeCommand::SaveAndClose), count, 1),
                Some(Key::Char('Q')) => done(Command::Ide(IdeCommand::ForceClose), count, 1),
                Some(_) => Parse::Invalid,
            };
        }
        Key::Ctrl('o') => Command::Ide(IdeCommand::NavigateBack),
        Key::Ctrl('i') | Key::Tab => Command::Ide(IdeCommand::NavigateForward),
        Key::Ctrl('d') => Command::HalfPage { down: true },
        Key::Ctrl('u') => Command::HalfPage { down: false },
        Key::Ctrl('e') => Command::ScrollLines { down: true },
        Key::Ctrl('y') => Command::ScrollLines { down: false },
        Key::Escape if fresh => return Parse::NotOurs,
        Key::Escape => Command::Cancel,
        Key::Char(c) => Command::Unsupported(c),
        _ if fresh => return Parse::NotOurs,
        _ => return Parse::Invalid,
    };
    done(command, count, 0)
}

pub struct Vim {
    mode: Mode,
    keys: Vec<Key>,
    anchor: usize,
    head: usize,
    want_col: Option<usize>,
    registers: HashMap<char, Register>,
    last_find: Option<(FindKind, char)>,
    search: Option<SearchState>,
    last_change: Option<Change>,
    insert: Option<InsertSession>,
    cmdline: Option<CmdLine>,
    last_visual: Option<(Mode, usize, usize)>,
    indent_unit: String,
    expected: Option<(Range<usize>, bool)>,
    notice: Option<String>,
}

impl Default for Vim {
    fn default() -> Self {
        Vim::new()
    }
}

const READONLY_MESSAGE: &str = "읽기 전용 파일이라 고칠 수 없어요";

impl Vim {
    pub fn new() -> Vim {
        Vim {
            mode: Mode::Normal,
            keys: Vec::new(),
            anchor: 0,
            head: 0,
            want_col: None,
            registers: HashMap::new(),
            last_find: None,
            search: None,
            last_change: None,
            insert: None,
            cmdline: None,
            last_visual: None,
            indent_unit: "    ".into(),
            expected: None,
            notice: None,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_indent_unit(&mut self, unit: impl Into<String>) {
        let unit = unit.into();
        if !unit.is_empty() {
            self.indent_unit = unit;
        }
    }

    pub fn pending_keys(&self) -> String {
        self.keys.iter().map(Key::label).collect()
    }

    pub fn command_line(&self) -> Option<String> {
        self.cmdline
            .as_ref()
            .map(|c| format!("{}{}", c.prefix, c.text))
    }

    pub fn visual_head(&self) -> Option<usize> {
        self.mode.is_visual().then_some(self.head)
    }

    pub fn wants_text_input(&self) -> bool {
        self.mode == Mode::Insert
    }

    pub fn reset(&mut self) {
        self.mode = Mode::Normal;
        self.keys.clear();
        self.insert = None;
        self.cmdline = None;
        self.expected = None;
        self.want_col = None;
    }

    pub fn handle_key(
        &mut self,
        key: Key,
        buf: &Buffer<'_>,
        clipboard: &mut dyn FnMut() -> Option<String>,
    ) -> Outcome {
        if self.mode == Mode::Insert {
            return if key == Key::Escape {
                self.exit_insert(buf)
            } else {
                Outcome::pass()
            };
        }
        if self.cmdline.is_some() {
            return self.command_line_key(key, buf);
        }
        self.sync_selection(buf);
        self.keys.push(key);
        match parse(&self.keys, self.mode.is_visual()) {
            Parse::Incomplete => Outcome::done(Vec::new()),
            Parse::Invalid => {
                self.keys.clear();
                Outcome::done(Vec::new())
            }
            Parse::NotOurs => {
                self.keys.clear();
                Outcome::pass()
            }
            Parse::Done(parsed) => {
                let keys = std::mem::take(&mut self.keys);
                let mut effects = self.execute(parsed, &keys, buf, clipboard);
                if let Some(msg) = self.notice.take() {
                    effects.push(Effect::Message(msg));
                }
                Outcome::done(effects)
            }
        }
    }

    fn sync_selection(&mut self, buf: &Buffer<'_>) {
        let expected = self.expected.take();
        let actual = (buf.selection.clone(), buf.reversed);
        match self.mode {
            Mode::Normal | Mode::Insert => {
                if !buf.selection.is_empty() {
                    self.adopt_selection(buf, Mode::Visual);
                }
            }
            Mode::Visual | Mode::VisualLine => {
                if expected.as_ref() != Some(&actual) {
                    if buf.selection.is_empty() {
                        self.mode = Mode::Normal;
                    } else {
                        let mode = self.mode;
                        self.adopt_selection(buf, mode);
                    }
                }
            }
        }
    }

    fn adopt_selection(&mut self, buf: &Buffer<'_>, mode: Mode) {
        let text = buf.text;
        let last = text.prev_offset(buf.selection.end).max(buf.selection.start);
        if buf.reversed {
            self.head = buf.selection.start;
            self.anchor = last;
        } else {
            self.anchor = buf.selection.start;
            self.head = last;
        }
        self.mode = mode;
    }

    fn select_cursor(&mut self, text: &dyn VimText, at: usize) -> Effect {
        let at = clamp_normal(text, at);
        self.expected = None;
        Effect::Select {
            range: at..at,
            reversed: false,
        }
    }

    fn visual_range(&self, text: &dyn VimText) -> Range<usize> {
        let (lo, hi) = if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        };
        if self.mode == Mode::VisualLine {
            text.line_start(text.line_of(lo))..line_range_end(text, text.line_of(hi))
        } else {
            lo..text.next_offset(hi).max(lo).min(text.len())
        }
    }

    fn select_visual(&mut self, text: &dyn VimText) -> Effect {
        let range = self.visual_range(text);
        let reversed = self.head < self.anchor;
        self.expected = Some((range.clone(), reversed && !range.is_empty()));
        Effect::Select {
            range,
            reversed: reversed && !self.visual_range(text).is_empty(),
        }
    }

    fn store(
        &mut self,
        register: Option<char>,
        text: String,
        linewise: bool,
        yank: bool,
    ) -> Vec<Effect> {
        let reg = Register { text, linewise };
        match register {
            Some('_') => Vec::new(),
            Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {
                self.registers.insert(c, reg);
                Vec::new()
            }
            Some(c) if c.is_ascii_uppercase() => {
                let entry = self.registers.entry(c.to_ascii_lowercase()).or_default();
                if reg.linewise && !entry.text.is_empty() && !entry.text.ends_with('\n') {
                    entry.text.push('\n');
                }
                entry.text.push_str(&reg.text);
                entry.linewise |= reg.linewise;
                Vec::new()
            }
            _ => {
                if yank {
                    self.registers.insert('0', reg.clone());
                }
                let clip = reg.text.clone();
                self.registers.insert('"', reg);
                vec![Effect::Clipboard(clip)]
            }
        }
    }

    fn fetch(
        &self,
        register: Option<char>,
        clipboard: &mut dyn FnMut() -> Option<String>,
    ) -> Option<Register> {
        match register {
            Some(c) if c.is_ascii_alphanumeric() => {
                self.registers.get(&c.to_ascii_lowercase()).cloned()
            }
            Some('_') => None,
            _ => {
                let unnamed = self.registers.get(&'"').cloned();
                match clipboard().map(|c| c.replace("\r\n", "\n")) {
                    Some(clip) if !clip.is_empty() => {
                        if unnamed.as_ref().is_some_and(|r| r.text == clip) {
                            unnamed
                        } else {
                            Some(Register {
                                linewise: clip.ends_with('\n'),
                                text: clip,
                            })
                        }
                    }
                    _ => unnamed,
                }
            }
        }
    }

    fn is_change(command: Command) -> bool {
        match command {
            Command::Operate(op, _) => op != Operator::Yank,
            Command::DeleteChar
            | Command::DeleteCharBefore
            | Command::SubstituteChar
            | Command::DeleteToEnd
            | Command::ChangeToEnd
            | Command::Paste { .. }
            | Command::Join
            | Command::ToggleCaseChar
            | Command::Replace(_)
            | Command::Insert(_)
            | Command::VisualOperate(_, _)
            | Command::VisualReplace(_)
            | Command::VisualJoin
            | Command::VisualPaste { .. } => true,
            _ => false,
        }
    }

    fn execute(
        &mut self,
        parsed: Parsed,
        keys: &[Key],
        buf: &Buffer<'_>,
        clipboard: &mut dyn FnMut() -> Option<String>,
    ) -> Vec<Effect> {
        let text = buf.text;
        let visual = self.mode.is_visual();
        let cursor = if visual {
            self.head.min(text.len())
        } else {
            clamp_normal(text, buf.cursor())
        };
        let command = parsed.command;
        if Self::is_change(command)
            && !matches!(command, Command::VisualOperate(Operator::Yank, _))
            && !buf.editable
        {
            if visual {
                self.mode = Mode::Normal;
                return vec![
                    self.select_cursor(text, cursor),
                    Effect::Message(READONLY_MESSAGE.into()),
                ];
            }
            return vec![Effect::Message(READONLY_MESSAGE.into())];
        }
        let change = Change {
            register: parsed.register,
            count: parsed.count,
            body: keys[parsed.body_start..].to_vec(),
            inserted: None,
        };
        let count = parsed.count;
        let n = count.unwrap_or(1).max(1);
        let reg = parsed.register;

        let result = if visual {
            self.execute_visual(command, n, count, reg, buf, clipboard)
        } else {
            self.execute_normal(command, n, count, reg, cursor, buf, clipboard)
        };
        let Some((effects, entered_insert)) = result else {
            return Vec::new();
        };
        if !visual && Self::is_change(command) && !effects.is_empty() {
            if entered_insert {
                if let Some(session) = self.insert.as_mut() {
                    session.change = Some(change);
                }
            } else if effects.iter().any(|e| matches!(e, Effect::Edit { .. })) {
                self.last_change = Some(change);
            }
        }
        effects
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_normal(
        &mut self,
        command: Command,
        n: usize,
        count: Option<usize>,
        reg: Option<char>,
        cursor: usize,
        buf: &Buffer<'_>,
        clipboard: &mut dyn FnMut() -> Option<String>,
    ) -> Option<(Vec<Effect>, bool)> {
        let text = buf.text;
        let line = text.line_of(cursor);
        let mut fx = Vec::new();
        match command {
            Command::Move(m) => {
                let (target, _) = match self.eval_motion(buf, cursor, m, count, false) {
                    Ok(t) => t,
                    Err(msg) => {
                        return Some((msg.into_iter().map(Effect::Message).collect(), false));
                    }
                };
                self.after_motion(text, m, cursor);
                fx.push(self.select_cursor(text, target));
            }
            Command::Operate(op, target) => {
                return self.operate(op, target, n, count, reg, cursor, buf);
            }
            Command::DeleteChar => {
                if text.line_start(line) == text.line_end(line) {
                    return Some((Vec::new(), false));
                }
                return self.operate(
                    Operator::Delete,
                    Target::Motion(Motion::Right),
                    n,
                    count,
                    reg,
                    cursor,
                    buf,
                );
            }
            Command::DeleteCharBefore => {
                return self.operate(
                    Operator::Delete,
                    Target::Motion(Motion::Left),
                    n,
                    count,
                    reg,
                    cursor,
                    buf,
                );
            }
            Command::SubstituteChar => {
                if text.line_start(line) == text.line_end(line) {
                    return Some(self.start_insert(
                        cursor,
                        Vec::new(),
                        text.len(),
                        1,
                        Repeat::Text,
                    ));
                }
                return self.operate(
                    Operator::Change,
                    Target::Motion(Motion::Right),
                    n,
                    count,
                    reg,
                    cursor,
                    buf,
                );
            }
            Command::DeleteToEnd | Command::ChangeToEnd => {
                let op = if command == Command::DeleteToEnd {
                    Operator::Delete
                } else {
                    Operator::Change
                };
                return self.operate(
                    op,
                    Target::Motion(Motion::LineEnd),
                    n,
                    count,
                    reg,
                    cursor,
                    buf,
                );
            }
            Command::YankLine => {
                return self.operate(Operator::Yank, Target::Lines, n, count, reg, cursor, buf);
            }
            Command::Paste { before } => {
                let Some(register) = self.fetch(reg, clipboard) else {
                    return Some((
                        vec![Effect::Message("붙여 넣을 내용이 없어요".into())],
                        false,
                    ));
                };
                fx.extend(self.paste(text, cursor, &register, n, before));
            }
            Command::Join => {
                let last = (line + n.max(2) - 1).min(text.last_line());
                if last == line {
                    return Some((Vec::new(), false));
                }
                fx.extend(self.join_lines(text, line, last));
            }
            Command::ToggleCaseChar => {
                let end_limit = text.line_end(line);
                if cursor >= end_limit {
                    return Some((Vec::new(), false));
                }
                let mut end = cursor;
                for _ in 0..n {
                    if end >= end_limit {
                        break;
                    }
                    end = text.next_offset(end);
                }
                let replaced = toggle_case(&text.slice(cursor..end));
                fx.push(Effect::Edit {
                    range: cursor..end,
                    text: replaced,
                });
                let after = if end >= end_limit {
                    text.prev_offset(end)
                } else {
                    end
                };
                fx.push(self.select_cursor(text, after));
            }
            Command::Replace(c) => {
                let end_limit = text.line_end(line);
                let mut end = cursor;
                for _ in 0..n {
                    if end >= end_limit {
                        return Some((Vec::new(), false));
                    }
                    end = text.next_offset(end);
                }
                let (replacement, after) = if c == '\n' {
                    ("\n".to_string(), cursor + 1)
                } else {
                    let s: String = std::iter::repeat_n(c, n).collect();
                    let last = cursor + s.len() - c.len_utf8();
                    (s, last)
                };
                fx.push(Effect::Edit {
                    range: cursor..end,
                    text: replacement,
                });
                fx.push(Effect::Select {
                    range: after..after,
                    reversed: false,
                });
            }
            Command::Undo => {
                fx.extend(std::iter::repeat_n(Effect::Undo, n));
            }
            Command::Redo => {
                fx.extend(std::iter::repeat_n(Effect::Redo, n));
            }
            Command::Repeat => {
                let Some(change) = self.last_change.clone() else {
                    return Some((Vec::new(), false));
                };
                fx.push(Effect::Repeat {
                    keys: change.keys(count),
                    inserted: change.inserted.clone(),
                });
            }
            Command::Insert(at) => return Some(self.insert_command(text, cursor, at, n)),
            Command::EnterVisual(mode) => {
                self.mode = mode;
                self.anchor = cursor;
                self.head = cursor;
                fx.push(self.select_visual(text));
            }
            Command::Reselect => {
                let Some((mode, anchor, head)) = self.last_visual else {
                    return Some((Vec::new(), false));
                };
                self.mode = mode;
                self.anchor = anchor.min(text.len());
                self.head = head.min(text.len());
                fx.push(self.select_visual(text));
            }
            Command::OpenCommandLine(prefix) => {
                self.cmdline = Some(CmdLine {
                    prefix,
                    text: String::new(),
                    visual: None,
                    origin: cursor,
                    operator: None,
                });
            }
            Command::Ide(cmd) => fx.push(Effect::Ide(cmd)),
            Command::Scroll(to) => fx.push(Effect::ScrollCursor(to)),
            Command::HalfPage { down } => fx.extend(self.half_page(buf, cursor, count, down)),
            Command::ScrollLines { down } => {
                let n = n as isize;
                fx.push(Effect::ScrollLines(if down { n } else { -n }));
            }
            Command::Cancel => {}
            Command::Unsupported(c) => {
                fx.push(Effect::Message(format!(
                    "Vim: 아직 지원하지 않는 키예요 ({c})"
                )));
            }
            Command::SwapEnds
            | Command::VisualOperate(_, _)
            | Command::VisualReplace(_)
            | Command::VisualJoin
            | Command::VisualPaste { .. }
            | Command::VisualObject(_, _) => {}
        }
        Some((fx, false))
    }

    fn after_motion(&mut self, text: &dyn VimText, m: Motion, from: usize) {
        match m {
            Motion::Up | Motion::Down => {
                if self.want_col.is_none() {
                    self.want_col = Some(column_of(text, from));
                }
            }
            Motion::LineEnd => self.want_col = Some(usize::MAX),
            _ => self.want_col = None,
        }
    }

    fn half_page(
        &mut self,
        buf: &Buffer<'_>,
        cursor: usize,
        count: Option<usize>,
        down: bool,
    ) -> Vec<Effect> {
        let text = buf.text;
        let visible = buf
            .visible_lines
            .end
            .saturating_sub(buf.visible_lines.start);
        let n = count.unwrap_or((visible / 2).max(1));
        let line = text.line_of(cursor);
        let target_line = if down {
            (line + n).min(text.last_line())
        } else {
            line.saturating_sub(n)
        };
        let delta = n as isize;
        let target = first_non_blank(text, target_line);
        let mut fx = vec![Effect::ScrollLines(if down { delta } else { -delta })];
        if self.mode.is_visual() {
            self.head = target;
            fx.push(self.select_visual(text));
        } else {
            fx.push(self.select_cursor(text, target));
        }
        self.want_col = None;
        fx
    }

    fn eval_motion(
        &mut self,
        buf: &Buffer<'_>,
        from: usize,
        m: Motion,
        count: Option<usize>,
        op: bool,
    ) -> Result<(usize, MotionKind), Option<String>> {
        let text = buf.text;
        let n = count.unwrap_or(1).max(1);
        let line = text.line_of(from);
        let line_start = text.line_start(line);
        let line_end = text.line_end(line);
        let fail = Err(None);
        let result = match m {
            Motion::Left => {
                if from <= line_start {
                    return fail;
                }
                let mut at = from;
                for _ in 0..n {
                    if at <= line_start {
                        break;
                    }
                    at = text.prev_offset(at);
                }
                (at, MotionKind::Exclusive)
            }
            Motion::Right => {
                let limit = if op {
                    line_end
                } else {
                    last_char_of_line(text, line)
                };
                if from >= limit {
                    return fail;
                }
                let mut at = from;
                for _ in 0..n {
                    if at >= limit {
                        break;
                    }
                    at = text.next_offset(at);
                }
                (at.min(limit), MotionKind::Exclusive)
            }
            Motion::LeftWrap => {
                let mut at = from;
                for _ in 0..n {
                    if at == 0 {
                        break;
                    }
                    let l = text.line_of(at);
                    at = if at == text.line_start(l) && l > 0 {
                        last_char_of_line(text, l - 1)
                    } else {
                        text.prev_offset(at)
                    };
                }
                if at == from {
                    return fail;
                }
                (at, MotionKind::Exclusive)
            }
            Motion::RightWrap => {
                let mut at = from;
                for _ in 0..n {
                    let l = text.line_of(at);
                    if at >= last_char_of_line(text, l) {
                        if l >= text.last_line() {
                            if op && at < text.line_end(l) {
                                at = text.line_end(l);
                            }
                            break;
                        }
                        at = text.line_start(l + 1);
                    } else {
                        at = text.next_offset(at);
                    }
                }
                if at == from {
                    return fail;
                }
                (at, MotionKind::Exclusive)
            }
            Motion::Up | Motion::Down => {
                let target_line = if m == Motion::Down {
                    (line + n).min(text.last_line())
                } else {
                    line.saturating_sub(n)
                };
                if target_line == line {
                    return fail;
                }
                let col = self.want_col.unwrap_or_else(|| column_of(text, from));
                (
                    offset_at_column(text, target_line, col, false),
                    MotionKind::Linewise,
                )
            }
            Motion::NextLine | Motion::PrevLine => {
                let target_line = if m == Motion::NextLine {
                    (line + n).min(text.last_line())
                } else {
                    line.saturating_sub(n)
                };
                if target_line == line {
                    return fail;
                }
                (first_non_blank(text, target_line), MotionKind::Linewise)
            }
            Motion::LineStart => (line_start, MotionKind::Exclusive),
            Motion::FirstNonBlank => (first_non_blank(text, line), MotionKind::Exclusive),
            Motion::LineEnd => {
                let target_line = (line + n - 1).min(text.last_line());
                if op {
                    (text.line_end(target_line), MotionKind::Exclusive)
                } else {
                    (last_char_of_line(text, target_line), MotionKind::Inclusive)
                }
            }
            Motion::LastNonBlank => {
                let target_line = (line + n - 1).min(text.last_line());
                (
                    motion::last_non_blank(text, target_line),
                    MotionKind::Inclusive,
                )
            }
            Motion::WordStart(big) => {
                let mut at = from;
                let mut before_last = from;
                for _ in 0..n {
                    before_last = at;
                    let next = motion::word_forward(text, at, big);
                    if next == at {
                        break;
                    }
                    at = next;
                }
                if at == from {
                    return fail;
                }
                if op {
                    let prev_line = text.line_of(before_last);
                    if text.line_of(at) > prev_line || at >= text.len() {
                        let end = text.line_end(prev_line);
                        if before_last < end {
                            at = end;
                        }
                    }
                }
                (at, MotionKind::Exclusive)
            }
            Motion::WordEnd(big) => {
                let mut at = from;
                for _ in 0..n {
                    let next = motion::word_end(text, at, big);
                    if next == at {
                        break;
                    }
                    at = next;
                }
                if at == from {
                    return fail;
                }
                (at, MotionKind::Inclusive)
            }
            Motion::WordBack(big) => {
                let mut at = from;
                for _ in 0..n {
                    at = motion::word_backward(text, at, big);
                }
                if at == from {
                    return fail;
                }
                (at, MotionKind::Exclusive)
            }
            Motion::WordEndBack(big) => {
                let mut at = from;
                for _ in 0..n {
                    at = motion::word_end_backward(text, at, big);
                }
                if at == from {
                    return fail;
                }
                (at, MotionKind::Inclusive)
            }
            Motion::Find(kind, c) => {
                self.last_find = Some((kind, c));
                let at = motion::find_in_line(text, from, kind, c, n, false).ok_or(None)?;
                (at, kind.kind())
            }
            Motion::RepeatFind(reverse) => {
                let (kind, c) = self.last_find.ok_or(None)?;
                let kind = if reverse { kind.reversed() } else { kind };
                let at = motion::find_in_line(text, from, kind, c, n, true).ok_or(None)?;
                (at, kind.kind())
            }
            Motion::MatchPair => {
                if let Some(percent) = count {
                    let lines = text.line_count();
                    let target = ((percent.min(100) * lines).div_ceil(100)).max(1) - 1;
                    (
                        first_non_blank(text, target.min(text.last_line())),
                        MotionKind::Linewise,
                    )
                } else {
                    (
                        motion::match_pair(text, from).ok_or(None)?,
                        MotionKind::Inclusive,
                    )
                }
            }
            Motion::ParagraphForward => (
                motion::paragraph_forward(text, from, n),
                MotionKind::Exclusive,
            ),
            Motion::ParagraphBack => (
                motion::paragraph_backward(text, from, n),
                MotionKind::Exclusive,
            ),
            Motion::FileStart | Motion::FileEnd => {
                let target_line = match count {
                    Some(c) => (c.max(1) - 1).min(text.last_line()),
                    None if m == Motion::FileStart => 0,
                    None => text.last_line(),
                };
                (first_non_blank(text, target_line), MotionKind::Linewise)
            }
            Motion::ScreenTop | Motion::ScreenMiddle | Motion::ScreenBottom => {
                let top = buf.visible_lines.start.min(text.last_line());
                let bottom = buf
                    .visible_lines
                    .end
                    .saturating_sub(1)
                    .clamp(top, text.last_line());
                let target_line = match m {
                    Motion::ScreenTop => (top + n - 1).min(bottom),
                    Motion::ScreenMiddle => top + (bottom - top) / 2,
                    _ => bottom.saturating_sub(n - 1).max(top),
                };
                (first_non_blank(text, target_line), MotionKind::Linewise)
            }
            Motion::SearchNext(reverse) => {
                let Some(state) = self.search.clone() else {
                    return Err(Some("찾을 낱말이 없어요".into()));
                };
                let forward = state.forward != reverse;
                let at = self.search_repeat(text, from, &state.pattern, forward, n)?;
                (at, MotionKind::Exclusive)
            }
            Motion::SearchWord(forward) => {
                let Some(word) = word_under(text, from) else {
                    return Err(Some("커서 아래에 낱말이 없어요".into()));
                };
                let pattern = format!("\\<{}\\>", escape_vim(&word));
                self.search = Some(SearchState {
                    pattern: pattern.clone(),
                    forward,
                });
                let start = word_start(text, from);
                let at = self.search_repeat(text, start, &pattern, forward, n)?;
                (at, MotionKind::Exclusive)
            }
        };
        Ok(result)
    }

    fn search_repeat(
        &mut self,
        text: &dyn VimText,
        from: usize,
        pattern: &str,
        forward: bool,
        n: usize,
    ) -> Result<usize, Option<String>> {
        let re = search::compile(pattern, false).map_err(Some)?;
        let haystack = text.slice(0..text.len());
        let mut at = from;
        let mut wrapped = false;
        for _ in 0..n {
            let Some((found, w)) = search::find(&haystack, &re, at, forward) else {
                return Err(Some(format!("찾지 못함: {pattern}")));
            };
            wrapped |= w;
            at = found;
        }
        if wrapped {
            self.notice = Some(if forward {
                "끝까지 찾아서 처음부터 다시 찾았어요".into()
            } else {
                "처음까지 찾아서 끝부터 다시 찾았어요".into()
            });
        }
        Ok(at)
    }
}
