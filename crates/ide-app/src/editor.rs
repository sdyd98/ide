use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{FoldRange, InputEditsEvent};
use gpui_kit::component::Icon;
use gpui_kit::component::diff::{
    Diff, DiffFile, DiffHoverHighlight, DiffLinePosition, DiffMode, DiffSide, DiffState,
};
use gpui_kit::component::input::{
    Editor, EditorState, GutterStyle, InputEvent, InputHitArea, LineDecorationCollection, Position,
    RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, Redo, RopeExt as _, Undo,
    default_context_menu,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::build::Diagnostic as BuildDiagnostic;
use ide_core::review::{ChangeSet, ChangeStatus, DiffOptions, FileChange, FilePatch};
use ide_core::symbols::{self, OutlineItem, Symbol, SymbolKind};
use ide_core::text::{self, Encoding, TextFormat};
use ide_core::vim::{Buffer, Effect, IdeCommand, Key, Mode, ScrollTo, Vim, clamp_normal};

use crate::build_diagnostics::{
    BuildDiagLineDecorations, TrackedDiagnostic, build_gpui_diagnostics, shift_tracked_for_edits,
    tracked_for_file,
};
use crate::changes_panel::{default_diff_options, normalize_rel_path, status_visual};
use crate::clangd_ui::{format_missing_includes_banner, normalize_clangd_path_key};
use crate::editor_folding;
use crate::keymap;
use crate::nav_history::NavLocation;
use crate::symbols_ui::{byte_col_to_char_col, extract_changed_line_ranges, symbol_kind_visual};
use crate::theme::{self, *};
use crate::vim_ui::{self, RopeText, VimInputProxy};

pub const LARGE_FILE_BYTES: usize = 1024 * 1024;
const SELF_SAVE_GRACE: Duration = Duration::from_secs(1);
const MAX_RECENT_FILES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveFileMeta {
    pub abs_path: PathBuf,
    pub file_name: String,
    pub line: u32,
}

#[derive(Debug, Clone)]
pub struct ActiveFileContext {
    pub abs_path: PathBuf,
    pub relative_path: PathBuf,
    pub file_name: String,
    pub text: String,
    pub line: u32,
    pub col: u32,
    pub caret_anchor: Option<Point<Pixels>>,
}

#[derive(Debug, Clone)]
pub struct DiffChangedTarget {
    pub relative_path: PathBuf,
    pub generation: u64,
    pub changed_ranges: Vec<(u32, u32)>,
}

pub enum EditorWorkspaceEvent {
    StatusChanged,
    DiffOptionsChanged(DiffOptions),
    OpenFileFromDiff {
        relative_path: PathBuf,
        line: Option<usize>,
    },
    RequestReloadDiff(PathBuf),
    FileSaved(PathBuf),
    ActiveBufferEdited,
    GoToDefinitionRequested {
        anchor: Option<Point<Pixels>>,
    },
    DiffPatchLoaded {
        relative_path: PathBuf,
        generation: u64,
        changed_ranges: Vec<(u32, u32)>,
    },
    JumpToSymbolFromDiff(Symbol),
    FindUsagesForSymbol(Symbol),
    OpenFileFailed(String),
    FileBufferSynced {
        path: PathBuf,
        text: String,
    },
    FileBufferEdited(PathBuf),
    FileClosed(PathBuf),
    TriggerSolutionBuild,
    DismissMissingIncludes {
        key: String,
        includes: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveFileStatus {
    pub relative_path: String,
    pub line: usize,
    pub column: usize,
    pub encoding_label: &'static str,
    pub line_ending_label: &'static str,
    pub is_lossy: bool,
    pub dirty: bool,
    pub large_file_degraded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDiffStatus {
    pub relative_path: String,
    pub status_label: Option<&'static str>,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub encoding_label: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveTabStatus {
    File(ActiveFileStatus),
    Diff(ActiveDiffStatus),
}

#[derive(Debug, Clone)]
pub struct DirtySaveJob {
    pub path: PathBuf,
    pub content: String,
    pub format: TextFormat,
}

struct OpenTab {
    path: PathBuf,
    name: String,
    relative_path: String,
    rel_path_buf: PathBuf,
    editor: Entity<EditorState>,
    diag_decorations: LineDecorationCollection,
    tracked_diagnostics: Vec<TrackedDiagnostic>,
    occurrence_decorations: RangeDecorationCollection,
    last_occurrence_key: Option<(String, usize)>,
    function_separator_rows: Vec<usize>,
    last_context_row: Rc<Cell<Option<usize>>>,
    format: TextFormat,
    byte_len: usize,
    dirty: bool,
    externally_changed: bool,
    large_file_degraded: bool,
    saving: bool,
    notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HunklessDiffReason {
    WhitespaceOrEolOnly,
    RenamedOnly { from: String },
    EmptyAdded,
    EmptyDeleted,
    NoChanges,
}

enum DiffContentState {
    Loading,
    Ready {
        encoding: Encoding,
    },
    Hunkless {
        reason: HunklessDiffReason,
        encoding: Option<Encoding>,
    },
    Binary,
    Error(String),
}

struct DiffTab {
    relative_path: PathBuf,
    display_path: String,
    abs_path: PathBuf,
    name: String,
    change: FileChange,
    diff_state: Entity<DiffState>,
    content: DiffContentState,
    generation: u64,
    changed_ranges: Vec<(u32, u32)>,
    changed_symbols: Vec<Symbol>,
    notice: Option<String>,
}

enum WorkspaceTab {
    File(OpenTab),
    Diff(DiffTab),
}

impl WorkspaceTab {
    fn as_file(&self) -> Option<&OpenTab> {
        match self {
            WorkspaceTab::File(t) => Some(t),
            WorkspaceTab::Diff(_) => None,
        }
    }

    fn as_file_mut(&mut self) -> Option<&mut OpenTab> {
        match self {
            WorkspaceTab::File(t) => Some(t),
            WorkspaceTab::Diff(_) => None,
        }
    }

    fn as_diff(&self) -> Option<&DiffTab> {
        match self {
            WorkspaceTab::Diff(t) => Some(t),
            WorkspaceTab::File(_) => None,
        }
    }

    fn as_diff_mut(&mut self) -> Option<&mut DiffTab> {
        match self {
            WorkspaceTab::Diff(t) => Some(t),
            WorkspaceTab::File(_) => None,
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            WorkspaceTab::File(t) => t.editor.focus_handle(cx),
            WorkspaceTab::Diff(t) => t.diff_state.focus_handle(cx),
        }
    }
}

pub struct EditorWorkspace {
    focus_handle: FocusHandle,
    tabs: Vec<WorkspaceTab>,
    active: Option<usize>,
    recent_files: Vec<PathBuf>,
    loading: HashSet<PathBuf>,
    pending_locations: HashMap<PathBuf, (usize, u32)>,
    recently_saved: HashMap<PathBuf, Instant>,
    cmd_click_down: Option<Point<Pixels>>,
    middle_click_down: Option<Point<Pixels>>,
    diff_mode: DiffMode,
    diff_options: DiffOptions,
    build_diagnostics: Vec<BuildDiagnostic>,
    missing_includes: HashMap<String, Vec<String>>,
    last_status: Option<ActiveTabStatus>,
    banner_error: Option<String>,
    vim: Option<VimSession>,
}

struct VimSession {
    engine: Vim,
    block_text: Rc<Cell<bool>>,
    proxy: Option<Entity<VimInputProxy>>,
    editor_id: Option<EntityId>,
}

impl VimSession {
    fn new() -> VimSession {
        VimSession {
            engine: Vim::new(),
            block_text: Rc::new(Cell::new(true)),
            proxy: None,
            editor_id: None,
        }
    }

    fn sync_gate(&self) {
        self.block_text.set(!self.engine.wants_text_input());
    }
}

#[derive(Default)]
pub struct VimKeyResult {
    pub handled: bool,
    pub commands: Vec<IdeCommand>,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VimStatus {
    pub mode: Mode,
    pub pending: String,
    pub command_line: Option<String>,
}

impl EventEmitter<EditorWorkspaceEvent> for EditorWorkspace {}

impl EditorWorkspace {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            tabs: Vec::new(),
            active: None,
            recent_files: Vec::new(),
            loading: HashSet::new(),
            pending_locations: HashMap::new(),
            recently_saved: HashMap::new(),
            cmd_click_down: None,
            middle_click_down: None,
            diff_mode: DiffMode::Split,
            diff_options: default_diff_options(),
            build_diagnostics: Vec::new(),
            missing_includes: HashMap::new(),
            last_status: None,
            banner_error: None,
            vim: None,
        }
    }

    pub fn set_vim_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled == self.vim.is_some() {
            return;
        }
        self.vim = enabled.then(VimSession::new);
        cx.notify();
    }

    pub fn vim_status(&self) -> Option<VimStatus> {
        let vim = self.vim.as_ref()?;
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        Some(VimStatus {
            mode: vim.engine.mode(),
            pending: vim.engine.pending_keys(),
            command_line: vim.engine.command_line(),
        })
    }

    pub fn vim_editor_focused(&self, window: &Window, cx: &App) -> bool {
        self.vim.is_some()
            && self
                .active
                .and_then(|ix| self.tabs.get(ix))
                .and_then(WorkspaceTab::as_file)
                .is_some_and(|tab| tab.editor.focus_handle(cx).is_focused(window))
    }

    fn reset_vim(&mut self) {
        if let Some(vim) = self.vim.as_mut() {
            vim.engine.reset();
            vim.editor_id = None;
            vim.sync_gate();
        }
    }

    pub fn handle_vim_key(
        &mut self,
        key: Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VimKeyResult {
        let mut result = VimKeyResult::default();
        if !self.vim_editor_focused(window, cx) {
            return result;
        }
        let Some(tab) = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)
        else {
            return result;
        };
        let editor = tab.editor.clone();
        let editable = !tab.format.is_lossy();
        self.attach_vim(&editor, cx);
        self.feed_vim(key, &editor, editable, true, window, cx, &mut result);
        if let Some(vim) = self.vim.as_ref() {
            vim.sync_gate();
        }
        cx.notify();
        result
    }

    fn attach_vim(&mut self, editor: &Entity<EditorState>, cx: &mut Context<Self>) {
        let Some(vim) = self.vim.as_mut() else {
            return;
        };
        let id = editor.entity_id();
        if vim.editor_id == Some(id) {
            return;
        }
        vim.engine.reset();
        vim.engine
            .set_indent_unit(vim_ui::detect_indent_unit(editor.read(cx).text()));
        vim.editor_id = Some(id);
    }

    #[allow(clippy::too_many_arguments)]
    fn feed_vim(
        &mut self,
        key: Key,
        editor: &Entity<EditorState>,
        editable: bool,
        allow_repeat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        result: &mut VimKeyResult,
    ) {
        let outcome = {
            let Some(vim) = self.vim.as_mut() else {
                return;
            };
            let state = editor.read(cx);
            let text = RopeText(state.text());
            let buf = Buffer {
                text: &text,
                selection: state.selected_range(),
                reversed: state.is_selection_reversed(),
                visible_lines: state.visible_row_range().unwrap_or(0..1),
                editable,
            };
            let app: &App = cx;
            let mut read_clipboard = || app.read_from_clipboard().and_then(|item| item.text());
            vim.engine.handle_key(key, &buf, &mut read_clipboard)
        };
        result.handled |= outcome.handled;
        for effect in outcome.effects {
            match effect {
                Effect::Select { range, reversed } => {
                    editor.update(cx, |s, cx| vim_select(s, range, reversed, window, cx));
                }
                Effect::Edit { range, text } => {
                    if range.is_empty() && text.is_empty() {
                        continue;
                    }
                    editor.update(cx, |s, cx| {
                        s.set_selected_range(range, cx);
                        s.replace(text, window, cx);
                    });
                }
                Effect::Undo | Effect::Redo => {
                    let action: Box<dyn Action> = if effect == Effect::Undo {
                        Box::new(Undo)
                    } else {
                        Box::new(Redo)
                    };
                    window.dispatch_action(action, cx);
                    let editor = editor.clone();
                    window.defer(cx, move |_, cx| {
                        editor.update(cx, |s, cx| {
                            let start = s.selected_range().start;
                            let at = clamp_normal(&RopeText(s.text()), start);
                            s.set_selected_range(at..at, cx);
                        });
                    });
                }
                Effect::Clipboard(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Effect::ScrollLines(lines) => editor.update(cx, |s, cx| {
                    let line = s
                        .line_height()
                        .map_or(f64::from(EDITOR_LINE_HEIGHT), |h| f64::from(f32::from(h)));
                    s.scroll_by_y_f64(-(lines as f64) * line, cx);
                }),
                Effect::ScrollCursor(to) => editor.update(cx, |s, cx| vim_scroll_cursor(s, to, cx)),
                Effect::Ide(IdeCommand::NextTab) => self.activate_relative_tab(1, window, cx),
                Effect::Ide(IdeCommand::PrevTab) => self.activate_relative_tab(-1, window, cx),
                Effect::Ide(command) => result.commands.push(command),
                Effect::Message(message) => result.messages.push(message),
                Effect::Repeat { keys, inserted } => {
                    if !allow_repeat {
                        continue;
                    }
                    for key in keys {
                        self.feed_vim(key, editor, editable, false, window, cx, result);
                    }
                    let inserting = self
                        .vim
                        .as_ref()
                        .is_some_and(|v| v.engine.mode() == Mode::Insert);
                    if inserting {
                        if let Some(text) = inserted {
                            editor.update(cx, |s, cx| s.insert(text, window, cx));
                        }
                        self.feed_vim(Key::Escape, editor, editable, false, window, cx, result);
                    }
                }
            }
        }
    }

    fn activate_relative_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        let Some(current) = self.active.filter(|_| count > 1) else {
            return;
        };
        let next = (current as isize + step).rem_euclid(count as isize) as usize;
        self.activate_tab(next, window, cx);
    }

    fn vim_overlay(
        &mut self,
        editor: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let vim = self.vim.as_mut()?;
        let proxy = match vim.proxy.as_ref() {
            Some(proxy) => {
                if proxy.read(cx).editor() != editor {
                    proxy.update(cx, |p, _| p.set_editor(editor.clone()));
                }
                proxy.clone()
            }
            None => {
                let gate = Rc::clone(&vim.block_text);
                let proxy = cx.new(|_| VimInputProxy::new(editor.clone(), gate));
                vim.proxy = Some(proxy.clone());
                proxy
            }
        };
        let attached = vim.editor_id == Some(editor.entity_id());
        if !attached {
            vim.block_text.set(true);
        }
        let mode = if attached {
            vim.engine.mode()
        } else {
            Mode::Normal
        };
        let block_at = match mode {
            Mode::Insert => None,
            Mode::Visual | Mode::VisualLine => vim.engine.visual_head(),
            Mode::Normal => Some(editor.read(cx).cursor()),
        };
        Some(vim_ui::vim_overlay(editor.clone(), proxy, block_at).into_any_element())
    }

    pub fn active_path(&self) -> Option<&Path> {
        match self.active.and_then(|ix| self.tabs.get(ix)) {
            Some(WorkspaceTab::File(t)) => Some(t.path.as_path()),
            Some(WorkspaceTab::Diff(t)) if t.change.status != ChangeStatus::Deleted => {
                Some(t.abs_path.as_path())
            }
            _ => None,
        }
    }

    pub fn active_diff_relative_path(&self) -> Option<&Path> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_diff)
            .map(|t| t.relative_path.as_path())
    }

    pub fn active_file_path(&self) -> Option<&Path> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)
            .map(|t| t.path.as_path())
    }

    pub fn type_into_active_file(&self, text: &str, window: &mut Window, cx: &mut App) -> bool {
        let Some(tab) = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)
        else {
            return false;
        };
        let text = text.to_string();
        tab.editor
            .update(cx, |state, cx| state.insert(text, window, cx));
        true
    }

    pub fn scroll_active_file_down(&self, px_down: f64, cx: &mut App) -> bool {
        let Some(tab) = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)
        else {
            return false;
        };
        tab.editor.update(cx, |state, cx| {
            let before = state.scroll_y_f64();
            state.scroll_by_y_f64(-px_down, cx);
            if (state.scroll_y_f64() - before).abs() < 0.5 {
                state.scroll_by_y_f64(-before, cx);
            }
        });
        true
    }

    pub fn active_relative_path(&self) -> Option<PathBuf> {
        match self.active.and_then(|ix| self.tabs.get(ix)) {
            Some(WorkspaceTab::File(t)) => Some(t.rel_path_buf.clone()),
            Some(WorkspaceTab::Diff(t)) if t.change.status != ChangeStatus::Deleted => {
                Some(t.relative_path.clone())
            }
            _ => None,
        }
    }

    pub fn active_nav_location(&self, cx: &App) -> Option<NavLocation> {
        match self.active.and_then(|ix| self.tabs.get(ix))? {
            WorkspaceTab::File(tab) => {
                let state = tab.editor.read(cx);
                let pt = state.text().offset_to_point(state.cursor());
                Some(NavLocation::file(
                    tab.path.clone(),
                    (pt.row as u32).saturating_add(1),
                    pt.column as u32,
                ))
            }
            WorkspaceTab::Diff(tab) => Some(NavLocation::diff(tab.relative_path.clone())),
        }
    }

    pub fn active_cursor_location(&self, cx: &App) -> Option<NavLocation> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        let state = tab.editor.read(cx);
        let pt = state.text().offset_to_point(state.cursor());
        Some(NavLocation::file(
            tab.path.clone(),
            (pt.row as u32).saturating_add(1),
            pt.column as u32,
        ))
    }

    pub fn active_file_meta(&self, cx: &App) -> Option<ActiveFileMeta> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        let state = tab.editor.read(cx);
        let pt = state.text().offset_to_point(state.cursor());
        Some(ActiveFileMeta {
            abs_path: tab.path.clone(),
            file_name: tab.name.clone(),
            line: (pt.row as u32).saturating_add(1),
        })
    }

    pub fn active_caret_anchor(&self, cx: &App) -> Option<Point<Pixels>> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        tab.editor
            .read(cx)
            .prepaint_caret_geometry()
            .map(|g| g.cursor_bounds().origin)
    }

    pub fn activate_diff_tab(
        &mut self,
        relative_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = normalize_rel_path(relative_path);
        let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_diff().is_some_and(|d| d.display_path == key))
        else {
            return false;
        };
        self.activate_tab(ix, window, cx);
        true
    }

    pub fn active_file_context(&self, cx: &App) -> Option<ActiveFileContext> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        let state = tab.editor.read(cx);
        let pt = state.text().offset_to_point(state.cursor());
        let caret_anchor = state
            .prepaint_caret_geometry()
            .map(|g| g.cursor_bounds().origin);
        Some(ActiveFileContext {
            abs_path: tab.path.clone(),
            relative_path: tab.rel_path_buf.clone(),
            file_name: tab.name.clone(),
            text: state.value().to_string(),
            line: (pt.row as u32).saturating_add(1),
            col: pt.column as u32,
            caret_anchor,
        })
    }

    pub fn active_diff_file_info(&self) -> Option<(PathBuf, PathBuf, String)> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_diff)?;
        if tab.change.status == ChangeStatus::Deleted {
            return None;
        }
        Some((
            tab.abs_path.clone(),
            tab.relative_path.clone(),
            tab.name.clone(),
        ))
    }

    pub fn open_diff_changed_targets(&self) -> Vec<DiffChangedTarget> {
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_diff)
            .filter(|t| {
                t.change.status != ChangeStatus::Deleted
                    && symbols::is_cpp_file(&t.relative_path)
                    && !t.changed_ranges.is_empty()
            })
            .map(|t| DiffChangedTarget {
                relative_path: t.relative_path.clone(),
                generation: t.generation,
                changed_ranges: t.changed_ranges.clone(),
            })
            .collect()
    }

    pub fn set_diff_changed_symbols(
        &mut self,
        relative_path: &Path,
        generation: u64,
        changed_symbols: Vec<Symbol>,
        cx: &mut Context<Self>,
    ) {
        let key = normalize_rel_path(relative_path);
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_diff_mut)
            .find(|t| t.display_path == key && t.generation == generation)
        {
            tab.changed_symbols = changed_symbols;
            cx.notify();
        }
    }

    pub fn recent_files(&self) -> &[PathBuf] {
        &self.recent_files
    }

    pub fn is_composing(&self, cx: &App) -> bool {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)
            .is_some_and(|t| t.editor.read(cx).is_composing())
    }

    pub fn set_build_diagnostics(
        &mut self,
        diagnostics: Vec<BuildDiagnostic>,
        cx: &mut Context<Self>,
    ) {
        self.build_diagnostics = diagnostics;
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_file_mut) {
            tab.tracked_diagnostics =
                tracked_for_file(&self.build_diagnostics, &tab.relative_path, &tab.path);
            refresh_file_tab_build_diagnostics(tab, cx);
        }
        cx.notify();
    }

    pub fn open_buffer_text(&self, relative_path: &Path, cx: &App) -> Option<String> {
        let target = normalize_rel_path(relative_path);
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .find(|t| t.relative_path == target)
            .map(|t| t.editor.read(cx).value().to_string())
    }

    pub fn active_focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(
            self.active
                .and_then(|ix| self.tabs.get(ix))
                .map(|t| t.focus_handle(cx))
                .unwrap_or_else(|| self.focus_handle.clone()),
        )
    }

    pub fn set_function_separator_rows(
        &mut self,
        abs_path: &Path,
        rows: Vec<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_file_mut)
            .find(|t| t.path == abs_path)
            && tab.function_separator_rows != rows
        {
            tab.function_separator_rows = rows;
            cx.notify();
        }
    }

    pub fn active_status(&self, cx: &App) -> Option<ActiveTabStatus> {
        match self.active.and_then(|ix| self.tabs.get(ix))? {
            WorkspaceTab::File(tab) => {
                let pos = tab.editor.read(cx).cursor_position();
                Some(ActiveTabStatus::File(ActiveFileStatus {
                    relative_path: tab.relative_path.clone(),
                    line: (pos.line as usize) + 1,
                    column: (pos.character as usize) + 1,
                    encoding_label: tab.format.encoding().label(),
                    line_ending_label: tab.format.line_ending().label(),
                    is_lossy: tab.format.is_lossy(),
                    dirty: tab.dirty,
                    large_file_degraded: tab.large_file_degraded,
                }))
            }
            WorkspaceTab::Diff(tab) => {
                let is_no_changes = matches!(
                    tab.content,
                    DiffContentState::Hunkless {
                        reason: HunklessDiffReason::NoChanges,
                        ..
                    }
                );
                let encoding_label = match &tab.content {
                    DiffContentState::Ready { encoding } => Some(encoding.label()),
                    DiffContentState::Hunkless { encoding, .. } => encoding.map(Encoding::label),
                    _ => None,
                };
                Some(ActiveTabStatus::Diff(ActiveDiffStatus {
                    relative_path: tab.display_path.clone(),
                    status_label: (!is_no_changes).then(|| tab.change.status.label()),
                    additions: tab.change.additions,
                    deletions: tab.change.deletions,
                    binary: tab.change.binary,
                    encoding_label,
                }))
            }
        }
    }

    pub fn set_diff_options(&mut self, options: DiffOptions, cx: &mut Context<Self>) {
        if self.diff_options != options {
            self.diff_options = options;
            cx.notify();
        }
    }

    pub fn set_missing_includes(
        &mut self,
        map: HashMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        if self.missing_includes != map {
            self.missing_includes = map;
            cx.notify();
        }
    }

    pub fn open_cpp_tab_buffers(&self, cx: &App) -> Vec<(PathBuf, String)> {
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .filter(|t| symbols::is_cpp_file(&t.path))
            .map(|t| (t.path.clone(), t.editor.read(cx).value().to_string()))
            .collect()
    }

    pub fn file_tab_text(&self, target_path: &Path, cx: &App) -> Option<String> {
        let target_key = normalize_clangd_path_key(target_path);
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .find(|t| {
                normalize_clangd_path_key(&t.path) == target_key
                    || normalize_clangd_path_key(&t.rel_path_buf) == target_key
            })
            .map(|t| t.editor.read(cx).value().to_string())
    }

    pub fn reset_for_project(&mut self, cx: &mut Context<Self>) {
        self.tabs.clear();
        self.active = None;
        self.recent_files.clear();
        self.loading.clear();
        self.pending_locations.clear();
        self.recently_saved.clear();
        self.cmd_click_down = None;
        self.middle_click_down = None;
        self.build_diagnostics.clear();
        self.missing_includes.clear();
        self.banner_error = None;
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    pub fn open_file_at_line(
        &mut self,
        path: PathBuf,
        project_root: Option<PathBuf>,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_at_location(path, project_root, line.map(|l| (l, 0)), window, cx);
    }

    pub fn open_file_at_location(
        &mut self,
        path: PathBuf,
        project_root: Option<PathBuf>,
        target: Option<(usize, u32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.banner_error = None;
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_file().is_some_and(|f| f.path == path))
        {
            self.activate_tab(ix, window, cx);
            if let Some((target_line, target_col)) = target
                && let Some(tab) = self.tabs[ix].as_file()
            {
                let editor = tab.editor.clone();
                jump_to_location(&editor, target_line, target_col, false, window, cx);
                self.emit_status_if_changed(cx);
            }
            return;
        }

        if let Some(loc) = target {
            self.pending_locations.insert(path.clone(), loc);
        }
        if !self.loading.insert(path.clone()) {
            return;
        }

        let started = Instant::now();
        let path_for_bg = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let meta_len = std::fs::metadata(&path_for_bg)
                        .map(|m| m.len() as usize)
                        .unwrap_or(0);
                    let decoded = text::load(&path_for_bg);
                    (decoded, meta_len, started.elapsed())
                })
                .await;

            let _ = this.update_in(cx, |workspace, window, cx| {
                workspace.loading.remove(&path);
                let target_loc = workspace.pending_locations.remove(&path);
                let (decoded_res, meta_len, read_took) = loaded;
                match decoded_res {
                    Ok(decoded) => {
                        if decoded.text.contains('\0') {
                            workspace.banner_error = Some(format!(
                                "바이너리 파일은 열 수 없어요: {}",
                                file_display_name(&path)
                            ));
                            cx.notify();
                            return;
                        }
                        let byte_len = meta_len.max(decoded.text.len());
                        workspace.finish_open_tab(
                            path,
                            project_root.as_deref(),
                            decoded.text,
                            decoded.format,
                            byte_len,
                            read_took,
                            target_loc,
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        let msg = if e.kind() == std::io::ErrorKind::NotFound {
                            format!("파일이 없어요: {}", file_display_name(&path))
                        } else {
                            format!("{} 열기 실패: {e}", file_display_name(&path))
                        };
                        workspace.banner_error = Some(msg.clone());
                        cx.emit(EditorWorkspaceEvent::OpenFileFailed(msg));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub fn open_diff_tab(
        &mut self,
        change: FileChange,
        project_root: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.banner_error = None;
        let display_path = normalize_rel_path(&change.path);
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_diff().is_some_and(|d| d.display_path == display_path))
        {
            let generation = if let Some(tab) = self.tabs[ix].as_diff_mut() {
                tab.change = change;
                tab.notice = None;
                tab.generation = tab.generation.wrapping_add(1);
                if matches!(tab.content, DiffContentState::Error(_)) {
                    tab.content = DiffContentState::Loading;
                }
                tab.generation
            } else {
                0
            };
            self.activate_tab(ix, window, cx);
            return generation;
        }

        let abs_path = match project_root {
            Some(root) => root.join(&change.path),
            None => change.path.clone(),
        };
        let mode = self.diff_mode;
        let diff_state = cx.new(|cx| DiffState::new(Vec::new(), cx).with_mode(mode));
        let content = if change.binary {
            DiffContentState::Binary
        } else {
            DiffContentState::Loading
        };
        let generation = 1;
        let tab = DiffTab {
            name: file_display_name(&change.path),
            relative_path: change.path.clone(),
            display_path,
            abs_path,
            change,
            diff_state,
            content,
            generation,
            changed_ranges: Vec::new(),
            changed_symbols: Vec::new(),
            notice: None,
        };
        self.tabs.push(WorkspaceTab::Diff(tab));
        let ix = self.tabs.len() - 1;
        self.activate_tab(ix, window, cx);
        generation
    }

    pub fn apply_diff_patch(
        &mut self,
        relative_path: &Path,
        generation: u64,
        result: Result<FilePatch, String>,
        cx: &mut Context<Self>,
    ) {
        let key = normalize_rel_path(relative_path);
        let mut emit_loaded: Option<DiffChangedTarget> = None;
        {
            let Some(tab) = self
                .tabs
                .iter_mut()
                .filter_map(WorkspaceTab::as_diff_mut)
                .find(|t| t.display_path == key)
            else {
                return;
            };
            if tab.generation != generation {
                return;
            }

            let diff_options = self.diff_options;
            tab.changed_ranges.clear();
            tab.changed_symbols.clear();
            match result {
                Ok(file_patch) => {
                    if file_patch.binary {
                        tab.diff_state
                            .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                        tab.content = DiffContentState::Binary;
                    } else if !patch_has_hunks(&file_patch.patch) {
                        tab.diff_state
                            .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                        let reason = classify_hunkless_patch(
                            tab.change.status,
                            tab.change.old_path.as_deref(),
                            diff_options,
                        );
                        tab.content = DiffContentState::Hunkless {
                            reason,
                            encoding: Some(file_patch.encoding),
                        };
                    } else {
                        match parse_diff_files(&file_patch.patch, &tab.relative_path) {
                            Ok(files) if files.is_empty() => {
                                tab.diff_state
                                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                                let reason = classify_hunkless_patch(
                                    tab.change.status,
                                    tab.change.old_path.as_deref(),
                                    diff_options,
                                );
                                tab.content = DiffContentState::Hunkless {
                                    reason,
                                    encoding: Some(file_patch.encoding),
                                };
                            }
                            Ok(files) if files.iter().all(DiffFile::is_binary) => {
                                tab.diff_state
                                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                                tab.content = DiffContentState::Binary;
                            }
                            Ok(files) => {
                                tab.diff_state.update(cx, |s, cx| s.set_files(files, cx));
                                tab.content = DiffContentState::Ready {
                                    encoding: file_patch.encoding,
                                };
                                if tab.change.status != ChangeStatus::Deleted
                                    && symbols::is_cpp_file(&tab.relative_path)
                                {
                                    let ranges = extract_changed_line_ranges(&file_patch.patch);
                                    if !ranges.is_empty() {
                                        tab.changed_ranges = ranges.clone();
                                        emit_loaded = Some(DiffChangedTarget {
                                            relative_path: tab.relative_path.clone(),
                                            generation,
                                            changed_ranges: ranges,
                                        });
                                    }
                                }
                            }
                            Err(err) => {
                                tab.diff_state
                                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                                tab.content = DiffContentState::Error(err);
                            }
                        }
                    }
                }
                Err(err) => {
                    tab.content = DiffContentState::Error(err);
                }
            }
        }
        if let Some(target) = emit_loaded {
            cx.emit(EditorWorkspaceEvent::DiffPatchLoaded {
                relative_path: target.relative_path,
                generation: target.generation,
                changed_ranges: target.changed_ranges,
            });
        }
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    pub fn prepare_refresh_open_diffs(
        &mut self,
        changeset: &ChangeSet,
        cx: &mut Context<Self>,
    ) -> Vec<(PathBuf, u64)> {
        let mut to_reload = Vec::new();
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_diff_mut) {
            let found = changeset
                .files
                .iter()
                .find(|c| normalize_rel_path(&c.path) == tab.display_path);
            tab.generation = tab.generation.wrapping_add(1);
            if let Some(change) = found {
                tab.change = change.clone();
                if change.binary {
                    tab.diff_state
                        .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                    tab.content = DiffContentState::Binary;
                } else {
                    to_reload.push((change.path.clone(), tab.generation));
                }
            } else {
                tab.change.additions = 0;
                tab.change.deletions = 0;
                tab.change.binary = false;
                tab.changed_ranges.clear();
                tab.changed_symbols.clear();
                tab.diff_state
                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                tab.content = DiffContentState::Hunkless {
                    reason: HunklessDiffReason::NoChanges,
                    encoding: None,
                };
            }
        }
        self.emit_status_if_changed(cx);
        cx.notify();
        to_reload
    }

    pub fn mark_all_diffs_reviewed(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_diff_mut) {
            tab.generation = tab.generation.wrapping_add(1);
            tab.change.additions = 0;
            tab.change.deletions = 0;
            tab.change.binary = false;
            tab.changed_ranges.clear();
            tab.changed_symbols.clear();
            tab.notice = None;
            tab.diff_state
                .update(cx, |s, cx| s.set_files(Vec::new(), cx));
            tab.content = DiffContentState::Hunkless {
                reason: HunklessDiffReason::NoChanges,
                encoding: None,
            };
            changed = true;
        }
        if changed {
            self.emit_status_if_changed(cx);
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_open_tab(
        &mut self,
        path: PathBuf,
        project_root: Option<&Path>,
        content: String,
        format: TextFormat,
        byte_len: usize,
        read_took: Duration,
        target_loc: Option<(usize, u32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_file().is_some_and(|f| f.path == path))
        {
            self.activate_tab(ix, window, cx);
            if let Some((line, col)) = target_loc
                && let Some(tab) = self.tabs[ix].as_file()
            {
                let editor = tab.editor.clone();
                jump_to_location(&editor, line, col, false, window, cx);
            }
            return;
        }

        let built = Instant::now();
        let is_large = byte_len >= LARGE_FILE_BYTES;
        let is_cpp = symbols::is_cpp_file(&path);
        let lang = if is_large {
            "text"
        } else {
            language_for_path(&path)
        };
        let include_groups = if !is_large && is_cpp {
            editor_folding::find_include_groups(&content)
        } else {
            Vec::new()
        };
        let content_for_sync = is_cpp.then(|| content.clone());
        let editor = build_configured_editor(
            lang,
            !is_large,
            content,
            &include_groups,
            target_loc.map(|(line, _)| line.saturating_sub(1)),
            window,
            cx,
        );
        let state_took = built.elapsed();

        let rel = relative_display(&path, project_root);
        let rel_path_buf = project_root
            .and_then(|root| path.strip_prefix(root).ok().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from(&rel));
        let rel_for_log = rel.clone();
        let read_ms = read_took.as_secs_f64() * 1000.0;
        let state_ms = state_took.as_secs_f64() * 1000.0;
        let kb = byte_len / 1024;
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, _| {
                let first_frame_ms = built.elapsed().as_secs_f64() * 1000.0;
                eprintln!(
                    "[ide] 파일 열기: {rel_for_log} ({kb} KB · 읽기 {read_ms:.1}ms · 상태 {state_ms:.1}ms · 첫 화면 {first_frame_ms:.1}ms{})",
                    if is_large { " · 큰 파일 간소화" } else { "" }
                );
            });
        });

        let tracked_diagnostics = tracked_for_file(&self.build_diagnostics, &rel, &path);
        let diag_provider = BuildDiagLineDecorations::from_tracked(&tracked_diagnostics);
        let diag_empty = diag_provider.is_empty();
        let (diag_decorations, occurrence_decorations) = editor.update(cx, |state, cx| {
            let diag_col = state.create_line_decorations_collection(Rc::new(diag_provider), cx);
            let occ_col = state.create_range_decorations_collection(Vec::new(), cx);
            if !tracked_diagnostics.is_empty() {
                let rope = state.text().clone();
                let gpui_diags = build_gpui_diagnostics(&tracked_diagnostics, &rope);
                if let Some(set) = state.diagnostics_mut() {
                    set.reset(&rope);
                    set.extend(gpui_diags);
                }
            }
            (diag_col, occ_col)
        });
        if diag_empty {
            diag_decorations.clear(cx);
        }

        let subscriptions = self.bind_editor_subscriptions(&path, &editor, cx);
        let tab = OpenTab {
            name: file_display_name(&path),
            relative_path: rel,
            rel_path_buf,
            path: path.clone(),
            editor: editor.clone(),
            diag_decorations,
            tracked_diagnostics,
            occurrence_decorations,
            last_occurrence_key: None,
            function_separator_rows: Vec::new(),
            last_context_row: Rc::new(Cell::new(None)),
            format,
            byte_len,
            dirty: false,
            externally_changed: false,
            large_file_degraded: is_large,
            saving: false,
            notice: None,
            _subscriptions: subscriptions,
        };

        self.tabs.push(WorkspaceTab::File(tab));
        let ix = self.tabs.len() - 1;
        let path_for_sync = path.clone();
        self.record_recent(path);
        self.activate_tab(ix, window, cx);
        if let Some((line, col)) = target_loc {
            jump_to_location(&editor, line, col, true, window, cx);
            self.emit_status_if_changed(cx);
        }
        self.refresh_active_occurrences(cx);
        if let Some(text) = content_for_sync {
            cx.emit(EditorWorkspaceEvent::FileBufferSynced {
                path: path_for_sync,
                text,
            });
        }
    }

    fn bind_editor_subscriptions(
        &self,
        path: &Path,
        editor: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let path_for_change = path.to_path_buf();
        let sub_change = cx.subscribe(editor, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let is_active = this
                    .active
                    .and_then(|ix| this.tabs.get(ix))
                    .and_then(WorkspaceTab::as_file)
                    .is_some_and(|t| t.path == path_for_change);
                if let Some(tab) = this
                    .tabs
                    .iter_mut()
                    .filter_map(WorkspaceTab::as_file_mut)
                    .find(|t| t.path == path_for_change)
                {
                    tab.last_occurrence_key = None;
                    if !tab.format.is_lossy() && !tab.dirty {
                        tab.dirty = true;
                        this.emit_status_if_changed(cx);
                        cx.notify();
                    }
                }
                if is_active {
                    this.refresh_active_occurrences(cx);
                    cx.emit(EditorWorkspaceEvent::ActiveBufferEdited);
                }
                if symbols::is_cpp_file(&path_for_change) {
                    cx.emit(EditorWorkspaceEvent::FileBufferEdited(
                        path_for_change.clone(),
                    ));
                }
            }
        });
        let path_for_edits = path.to_path_buf();
        let sub_edits = cx.subscribe(editor, move |this, _, event: &InputEditsEvent, cx| {
            if let Some(tab) = this
                .tabs
                .iter_mut()
                .filter_map(WorkspaceTab::as_file_mut)
                .find(|t| t.path == path_for_edits)
                && !tab.tracked_diagnostics.is_empty()
            {
                shift_tracked_for_edits(&mut tab.tracked_diagnostics, event.edits());
                refresh_file_tab_build_diagnostics(tab, cx);
            }
        });
        let sub_observe = cx.observe(editor, |this, _, cx| {
            this.emit_status_if_changed(cx);
            this.refresh_active_occurrences(cx);
        });
        vec![sub_change, sub_edits, sub_observe]
    }

    fn refresh_active_occurrences(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(ix).and_then(WorkspaceTab::as_file_mut) else {
            return;
        };
        if tab.large_file_degraded {
            if tab.last_occurrence_key.take().is_some() {
                tab.occurrence_decorations.clear(cx);
            }
            return;
        }
        let state = tab.editor.read(cx);
        let search = state.search_session();
        let search_active = search.is_active() && !search.query.is_empty();
        let search_query = search_active.then(|| (search.query.clone(), search.case_insensitive));
        let sel = state.selected_range();
        let cursor = state.cursor();
        let text = state.value();
        let text_len = text.len();

        if let Some((query, case_insensitive)) = search_query {
            let next_key = Some((format!("search:{case_insensitive}:{query}"), text_len));
            if tab.last_occurrence_key == next_key {
                return;
            }
            tab.last_occurrence_key = next_key;
            let ranges = find_substring_matches(&text, &query, case_insensitive, 500);
            if ranges.is_empty() {
                tab.occurrence_decorations.clear(cx);
            } else {
                let color: Hsla = rgb(EDITOR_SEARCH_MATCH_BG).into();
                let decorations = ranges
                    .into_iter()
                    .map(|r| {
                        RangeDecoration::new(r)
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(color)
                    })
                    .collect();
                tab.occurrence_decorations.set(decorations, cx);
            }
            return;
        }

        let word_opt = if sel.is_empty() {
            identifier_at_offset(&text, cursor).map(str::to_string)
        } else {
            text.get(sel.start..sel.end)
                .filter(|s| is_highlightable_identifier(s))
                .map(str::to_string)
        };

        let next_key = word_opt.as_ref().map(|w| (w.clone(), text_len));
        if tab.last_occurrence_key == next_key {
            return;
        }
        tab.last_occurrence_key = next_key;

        let Some(word) = word_opt else {
            tab.occurrence_decorations.clear(cx);
            return;
        };
        let ranges = find_word_occurrences(&text, &word, 500);
        if ranges.len() < 2 {
            tab.occurrence_decorations.clear(cx);
            return;
        }
        let color: Hsla = rgb(EDITOR_OCCURRENCE_BG).into();
        let decorations = ranges
            .into_iter()
            .map(|r| {
                RangeDecoration::new(r)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(color)
            })
            .collect();
        tab.occurrence_decorations.set(decorations, cx);
    }

    fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        if self.active != Some(ix) {
            self.cmd_click_down = None;
            self.middle_click_down = None;
            self.reset_vim();
        }
        self.active = Some(ix);
        if let Some(file_tab) = self.tabs[ix].as_file() {
            let path = file_tab.path.clone();
            self.record_recent(path);
        }
        let handle = self.tabs[ix].focus_handle(cx);
        window.focus(&handle, cx);
        self.refresh_active_occurrences(cx);
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    pub fn active_tab_dirty(&self) -> bool {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)
            .is_some_and(|tab| tab.dirty)
    }

    pub fn close_file_tab(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let found = self
            .tabs
            .iter()
            .position(|tab| tab.as_file().is_some_and(|t| t.path == path));
        if let Some(ix) = found {
            self.close_tab(ix, window, cx);
        }
    }

    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close_tab(ix, window, cx);
        }
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let removed = self.tabs.remove(ix);
        let closed_cpp_path = match &removed {
            WorkspaceTab::File(tab) if symbols::is_cpp_file(&tab.path) => Some(tab.path.clone()),
            _ => None,
        };
        if self.tabs.is_empty() {
            self.active = None;
            window.focus(&self.focus_handle, cx);
        } else {
            let next = match self.active {
                Some(cur) if cur == ix => ix.min(self.tabs.len() - 1),
                Some(cur) if cur > ix => cur - 1,
                Some(cur) => cur.min(self.tabs.len() - 1),
                None => 0,
            };
            self.active = Some(next);
            let handle = self.tabs[next].focus_handle(cx);
            window.focus(&handle, cx);
            self.refresh_active_occurrences(cx);
        }
        self.emit_status_if_changed(cx);
        if let Some(closed_path) = closed_cpp_path {
            cx.emit(EditorWorkspaceEvent::FileClosed(closed_path));
        }
        cx.notify();
    }

    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(ix).and_then(WorkspaceTab::as_file_mut) else {
            return;
        };
        if tab.saving {
            return;
        }
        if tab.format.is_lossy() {
            tab.notice = Some("깨진 글자가 있는 파일은 원본 보호를 위해 저장할 수 없어요".into());
            cx.notify();
            return;
        }

        let path = tab.path.clone();
        let format = tab.format.clone();
        let content = tab.editor.read(cx).value().to_string();
        tab.saving = true;
        tab.notice = None;
        self.recently_saved.insert(path.clone(), Instant::now());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let path_for_bg = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { text::save(&path_for_bg, &content, &format) })
                .await;
            let _ = this.update(cx, |workspace, cx| {
                workspace
                    .recently_saved
                    .insert(path.clone(), Instant::now());
                let saved_ok = result.is_ok();
                if let Some(tab) = workspace
                    .tabs
                    .iter_mut()
                    .filter_map(WorkspaceTab::as_file_mut)
                    .find(|t| t.path == path)
                {
                    tab.saving = false;
                    match result {
                        Ok(()) => {
                            tab.dirty = false;
                            tab.externally_changed = false;
                            tab.notice = None;
                        }
                        Err(err) => {
                            tab.notice = Some(err.to_string());
                        }
                    }
                    workspace.emit_status_if_changed(cx);
                    cx.notify();
                }
                if saved_ok {
                    cx.emit(EditorWorkspaceEvent::FileSaved(path));
                }
            });
        })
        .detach();
    }

    pub fn dirty_file_names(&self) -> Vec<String> {
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .filter(|t| t.dirty && !t.format.is_lossy())
            .map(|t| t.name.clone())
            .collect()
    }

    pub fn collect_dirty_save_jobs(&mut self, cx: &mut Context<Self>) -> Vec<DirtySaveJob> {
        let mut jobs = Vec::new();
        let now = Instant::now();
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_file_mut) {
            if !tab.dirty || tab.saving || tab.format.is_lossy() {
                continue;
            }
            let content = tab.editor.read(cx).value().to_string();
            tab.saving = true;
            tab.notice = None;
            self.recently_saved.insert(tab.path.clone(), now);
            jobs.push(DirtySaveJob {
                path: tab.path.clone(),
                content,
                format: tab.format.clone(),
            });
        }
        if !jobs.is_empty() {
            cx.notify();
        }
        jobs
    }

    pub fn finish_dirty_save_jobs(
        &mut self,
        results: Vec<(PathBuf, Result<(), String>)>,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        let mut saved_paths = Vec::new();
        let now = Instant::now();
        for (path, res) in results {
            self.recently_saved.insert(path.clone(), now);
            if let Some(tab) = self
                .tabs
                .iter_mut()
                .filter_map(WorkspaceTab::as_file_mut)
                .find(|t| t.path == path)
            {
                tab.saving = false;
                match res {
                    Ok(()) => {
                        tab.dirty = false;
                        tab.externally_changed = false;
                        tab.notice = None;
                        saved_paths.push(path);
                    }
                    Err(err) => {
                        tab.notice = Some(err.clone());
                        errors.push(format!("{}: {err}", tab.relative_path));
                    }
                }
            } else if let Err(err) = res {
                errors.push(format!("{}: {err}", path.display()));
            }
        }
        self.emit_status_if_changed(cx);
        for path in saved_paths {
            cx.emit(EditorWorkspaceEvent::FileSaved(path));
        }
        cx.notify();
        errors
    }

    pub fn handle_external_change(
        &mut self,
        changed_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(saved_at) = self.recently_saved.get(changed_path)
            && saved_at.elapsed() < SELF_SAVE_GRACE
        {
            return;
        }
        let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_file_mut)
            .find(|t| t.path == changed_path)
        else {
            return;
        };
        if tab.dirty {
            if !tab.externally_changed {
                tab.externally_changed = true;
                cx.notify();
            }
            return;
        }
        self.reload_tab(changed_path.to_path_buf(), false, window, cx);
    }

    fn reload_tab(
        &mut self,
        path: PathBuf,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        let path_for_bg = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { text::load(&path_for_bg) })
                .await;
            let _ = this.update_in(cx, |workspace, window, cx| {
                let Some(tab) = workspace
                    .tabs
                    .iter_mut()
                    .filter_map(WorkspaceTab::as_file_mut)
                    .find(|t| t.path == path)
                else {
                    return;
                };
                if !force && tab.dirty {
                    tab.externally_changed = true;
                    cx.notify();
                    return;
                }
                match loaded {
                    Ok(decoded) => {
                        let same_content = tab.editor.read(cx).value().as_str() == decoded.text;
                        let same_format = tab.format.encoding() == decoded.format.encoding()
                            && tab.format.line_ending() == decoded.format.line_ending()
                            && tab.format.is_lossy() == decoded.format.is_lossy();
                        if same_content && same_format {
                            tab.externally_changed = false;
                            cx.notify();
                            return;
                        }

                        let prev_pos = tab.editor.read(cx).cursor_position();
                        let prev_scroll = tab.editor.read(cx).scroll_offset();
                        let was_focused = tab.editor.focus_handle(cx).is_focused(window);

                        let synced_text = symbols::is_cpp_file(&path).then(|| decoded.text.clone());
                        tab.editor.update(cx, |state, cx| {
                            state.set_value(decoded.text, window, cx);
                            if was_focused {
                                state.set_cursor_position(prev_pos, window, cx);
                            }
                            state.set_scroll_offset(prev_scroll, cx);
                        });
                        tab.format = decoded.format;
                        tab.dirty = false;
                        tab.externally_changed = false;
                        tab.notice = None;
                        if !tab.tracked_diagnostics.is_empty() {
                            refresh_file_tab_build_diagnostics(tab, cx);
                        }
                        eprintln!(
                            "[ide] 자동 리로드: {} ({:.1}ms)",
                            tab.relative_path,
                            started.elapsed().as_secs_f64() * 1000.0
                        );
                        workspace.emit_status_if_changed(cx);
                        if workspace.active_path() == Some(path.as_path()) {
                            cx.emit(EditorWorkspaceEvent::ActiveBufferEdited);
                        }
                        if let Some(text) = synced_text {
                            cx.emit(EditorWorkspaceEvent::FileBufferSynced {
                                path: path.clone(),
                                text,
                            });
                        }
                        cx.notify();
                    }
                    Err(e) => {
                        tab.notice = Some(format!("다시 불러오기 실패: {e}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn enable_highlighting_on_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get(ix).and_then(WorkspaceTab::as_file) else {
            return;
        };
        if !tab.large_file_degraded {
            return;
        }
        let path = tab.path.clone();
        let text = tab.editor.read(cx).value().to_string();
        let prev_pos = tab.editor.read(cx).cursor_position();
        let prev_scroll = tab.editor.read(cx).scroll_offset();
        let lang = language_for_path(&path);
        let new_editor = build_configured_editor(lang, true, text, &[], None, window, cx);
        new_editor.update(cx, |state, cx| {
            state.set_cursor_position(prev_pos, window, cx);
            state.set_scroll_offset(prev_scroll, cx);
        });
        let subscriptions = self.bind_editor_subscriptions(&path, &new_editor, cx);
        let tracked_copy = self
            .tabs
            .get(ix)
            .and_then(WorkspaceTab::as_file)
            .map(|t| t.tracked_diagnostics.clone())
            .unwrap_or_default();
        let diag_provider = BuildDiagLineDecorations::from_tracked(&tracked_copy);
        let diag_empty = diag_provider.is_empty();
        let (new_diag_decorations, new_occurrences) = new_editor.update(cx, |state, cx| {
            let diag_col = state.create_line_decorations_collection(Rc::new(diag_provider), cx);
            let occ_col = state.create_range_decorations_collection(Vec::new(), cx);
            if !tracked_copy.is_empty() {
                let rope = state.text().clone();
                let gpui_diags = build_gpui_diagnostics(&tracked_copy, &rope);
                if let Some(set) = state.diagnostics_mut() {
                    set.reset(&rope);
                    set.extend(gpui_diags);
                }
            }
            (diag_col, occ_col)
        });
        if diag_empty {
            new_diag_decorations.clear(cx);
        }
        if let Some(tab) = self.tabs.get_mut(ix).and_then(WorkspaceTab::as_file_mut) {
            tab.editor = new_editor;
            tab.diag_decorations = new_diag_decorations;
            tab.occurrence_decorations = new_occurrences;
            tab.last_occurrence_key = None;
            tab.large_file_degraded = false;
            tab._subscriptions = subscriptions;
        }
        self.refresh_active_occurrences(cx);
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.diff_mode == mode {
            return;
        }
        self.diff_mode = mode;
        for tab in self.tabs.iter().filter_map(WorkspaceTab::as_diff) {
            tab.diff_state.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        cx.notify();
    }

    fn toggle_diff_ignore_whitespace(&mut self, cx: &mut Context<Self>) {
        self.diff_options.ignore_whitespace = !self.diff_options.ignore_whitespace;
        cx.emit(EditorWorkspaceEvent::DiffOptionsChanged(self.diff_options));
        cx.notify();
    }

    fn toggle_diff_ignore_line_endings(&mut self, cx: &mut Context<Self>) {
        self.diff_options.ignore_line_endings = !self.diff_options.ignore_line_endings;
        cx.emit(EditorWorkspaceEvent::DiffOptionsChanged(self.diff_options));
        cx.notify();
    }

    fn handle_diff_line_click(
        &mut self,
        display_path: &str,
        position: &DiffLinePosition,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_diff_mut)
            .find(|t| t.display_path == display_path)
        else {
            return;
        };
        if tab.change.status == ChangeStatus::Deleted {
            tab.notice = Some("삭제된 파일은 편집기로 열 수 없어요.".into());
            cx.notify();
            return;
        }
        let line = resolve_editor_line(tab.diff_state.read(cx).files(), position);
        let relative_path = tab.relative_path.clone();
        cx.emit(EditorWorkspaceEvent::OpenFileFromDiff {
            relative_path,
            line: Some(line),
        });
    }

    fn record_recent(&mut self, path: PathBuf) {
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    fn emit_status_if_changed(&mut self, cx: &mut Context<Self>) {
        let next = self.active_status(cx);
        if next != self.last_status {
            self.last_status = next;
            cx.emit(EditorWorkspaceEvent::StatusChanged);
        }
    }

    fn tab_bar(&self, window_active: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let inactive_tab_fg = Hsla::from(rgb(TEXT)).opacity(TAB_UNSELECTED_ALPHA);
        let active_bg = if window_active {
            TAB_ACTIVE_BG
        } else {
            TAB_INACTIVE_WIN_BG
        };
        let active_border = if window_active {
            TAB_ACTIVE_BORDER
        } else {
            TAB_INACTIVE_WIN_BORDER
        };

        div()
            .id("editor-tab-bar")
            .flex_shrink_0()
            .h(px(TAB_BAR_H))
            .px_2()
            .bg(rgb(ISLAND_BG))
            .border_b_1()
            .border_color(rgb(CANVAS_BG))
            .flex()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                let is_active = self.active == Some(ix);
                let (
                    name,
                    rel_tip,
                    is_diff,
                    is_lossy,
                    dirty,
                    externally_changed,
                    icon_name,
                    icon_color,
                ) = match tab {
                    WorkspaceTab::File(t) => {
                        let (icon, color) = file_type_icon(&t.path);
                        (
                            t.name.clone(),
                            t.relative_path.clone(),
                            false,
                            t.format.is_lossy(),
                            t.dirty,
                            t.externally_changed,
                            icon,
                            color,
                        )
                    }
                    WorkspaceTab::Diff(t) => {
                        let (_, color, _) = status_visual(t.change.status);
                        (
                            t.name.clone(),
                            format!("비교 · {}", t.display_path),
                            true,
                            false,
                            false,
                            false,
                            IconName::FileDiff,
                            color,
                        )
                    }
                };
                div()
                    .id(("editor-tab", ix))
                    .flex_shrink_0()
                    .h(px(TAB_ITEM_H))
                    .px_2()
                    .rounded(px(4.))
                    .border_1()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .when(is_active, |d| {
                        d.bg(rgb(active_bg))
                            .border_color(rgb(active_border))
                            .text_color(rgb(TEXT))
                    })
                    .when(!is_active, |d| {
                        d.border_color(transparent_black())
                            .text_color(inactive_tab_fg)
                            .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                    })
                    .tooltip(move |window, cx| Tooltip::new(rel_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_tab(ix, window, cx);
                    }))
                    .child(Icon::new(icon_name).size_3p5().text_color(rgb(icon_color)))
                    .when(is_lossy, |d| {
                        d.child(Icon::new(IconName::Lock).size_3().text_color(rgb(WARNING)))
                    })
                    .child(div().text_size(px(FONT_SMALL)).child(name))
                    .when(is_diff, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(SUBTLE))
                                .child("비교"),
                        )
                    })
                    .when(dirty, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(rgb(INFO)))
                    })
                    .when(externally_changed, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(rgb(WARNING)))
                    })
                    .child(
                        div()
                            .id(("editor-tab-close", ix))
                            .ml_0p5()
                            .size(px(16.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| {
                                Tooltip::new(keymap::tooltip_with_shortcut(
                                    "탭 닫기",
                                    keymap::ShortcutId::CloseTab,
                                ))
                                .build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, window, cx);
                            }))
                            .child(Icon::new(IconName::Close).size_3()),
                    )
            }))
    }

    fn diff_header_bar(&self, tab: &DiffTab, cx: &mut Context<Self>) -> Div {
        let is_no_changes = matches!(
            tab.content,
            DiffContentState::Hunkless {
                reason: HunklessDiffReason::NoChanges,
                ..
            }
        );
        let (status_label, status_color) = if is_no_changes {
            ("검토 완료", SUCCESS)
        } else {
            let (_, color, _) = status_visual(tab.change.status);
            (tab.change.status.label(), color)
        };
        let path_label = if let Some(old) = &tab.change.old_path {
            format!("{} → {}", normalize_rel_path(old), tab.display_path)
        } else {
            tab.display_path.clone()
        };
        let encoding_label = match &tab.content {
            DiffContentState::Ready { encoding } => Some(encoding.label()),
            DiffContentState::Hunkless { encoding, .. } => encoding.map(Encoding::label),
            _ => None,
        };
        let is_split = self.diff_mode == DiffMode::Split;
        let ignore_ws = self.diff_options.ignore_whitespace;
        let ignore_eol = self.diff_options.ignore_line_endings;
        let diff_state_prev = tab.diff_state.clone();
        let diff_state_next = tab.diff_state.clone();
        let can_open_file = tab.change.status != ChangeStatus::Deleted;
        let rel_for_open = tab.relative_path.clone();

        div()
            .flex_shrink_0()
            .h(px(34.))
            .px_3()
            .bg(rgb(PANEL_BG))
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(FONT_SMALL))
            .child(
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(rgb(HOVER_BG))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(status_color))
                    .child(status_label),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(TEXT))
                    .child(path_label),
            )
            .when(!tab.change.binary && tab.change.additions > 0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(SUCCESS))
                        .child(format!("+{}", tab.change.additions)),
                )
            })
            .when(!tab.change.binary && tab.change.deletions > 0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(DELETED))
                        .child(format!("-{}", tab.change.deletions)),
                )
            })
            .when_some(encoding_label, |d, enc| {
                d.child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child(enc))
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(rgb(EDITOR_BG))
                    .p_0p5()
                    .gap_0p5()
                    .child(
                        diff_toggle_button(
                            "diff-mode-split",
                            Some(IconName::Columns2),
                            "좌우",
                            "좌우 나란히 비교",
                            is_split,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_diff_mode(DiffMode::Split, cx);
                        })),
                    )
                    .child(
                        diff_toggle_button(
                            "diff-mode-unified",
                            Some(IconName::Rows2),
                            "한 줄",
                            "한 줄로 모아 비교",
                            !is_split,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_diff_mode(DiffMode::Unified, cx);
                        })),
                    ),
            )
            .child(
                diff_toggle_button(
                    "diff-opt-whitespace",
                    None,
                    "공백 무시",
                    "공백 변경을 비교에서 숨김",
                    ignore_ws,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_diff_ignore_whitespace(cx);
                })),
            )
            .child(
                diff_toggle_button(
                    "diff-opt-eol",
                    None,
                    "줄바꿈 무시",
                    "CRLF / LF 줄바꿈 차이를 비교에서 숨김",
                    ignore_eol,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_diff_ignore_line_endings(cx);
                })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        div()
                            .id("diff-prev-change")
                            .size(px(24.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| Tooltip::new("이전 변경").build(window, cx))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                diff_state_prev.update(cx, |s, cx| s.previous_change(cx));
                            }))
                            .child(Icon::new(IconName::ArrowUp).size_3p5()),
                    )
                    .child(
                        div()
                            .id("diff-next-change")
                            .size(px(24.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| Tooltip::new("다음 변경").build(window, cx))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                diff_state_next.update(cx, |s, cx| s.next_change(cx));
                            }))
                            .child(Icon::new(IconName::ArrowDown).size_3p5()),
                    ),
            )
            .when(can_open_file, |d| {
                d.child(
                    div()
                        .id("diff-open-source")
                        .flex_shrink_0()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(rgb(HOVER_BG))
                        .hover(|s| s.bg(rgb(SELECTED_BG)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(rgb(TEXT))
                        .tooltip(|window, cx| {
                            Tooltip::new("편집 탭으로 열기 (줄을 누르면 그 줄로 이동)")
                                .build(window, cx)
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(EditorWorkspaceEvent::OpenFileFromDiff {
                                relative_path: rel_for_open.clone(),
                                line: None,
                            });
                        }))
                        .child(Icon::new(IconName::ExternalLink).size_3())
                        .child("파일 열기"),
                )
            })
    }

    fn diff_changed_symbols_strip(&self, tab: &DiffTab, cx: &mut Context<Self>) -> Option<Div> {
        if tab.changed_symbols.is_empty() {
            return None;
        }
        Some(
            div()
                .flex_shrink_0()
                .h(px(30.))
                .px_3()
                .bg(rgb(PANEL_BG))
                .border_b_1()
                .border_color(rgb(SEAM))
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(11.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(MUTED))
                        .child(format!("바뀐 함수 {}개", tab.changed_symbols.len())),
                )
                .child(
                    div()
                        .id("diff-changed-symbols-list")
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .overflow_x_scroll()
                        .children(tab.changed_symbols.iter().enumerate().map(|(ix, sym)| {
                            let (icon, color) = symbol_kind_visual(sym.kind);
                            let name = sym.qualified_name();
                            let tip = format!(
                                "{name} (L{}) — 클릭: 함수로 이동 · 우클릭: 참조 찾기",
                                sym.line
                            );
                            let sym_jump = sym.clone();
                            let sym_right = sym.clone();
                            let sym_usages = sym.clone();

                            div()
                                .id(("diff-changed-sym-chip", ix))
                                .flex_shrink_0()
                                .h(px(22.))
                                .pl_1p5()
                                .pr_1()
                                .rounded(px(4.))
                                .bg(rgb(HOVER_BG))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap_1()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(EditorWorkspaceEvent::JumpToSymbolFromDiff(
                                        sym_jump.clone(),
                                    ));
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(EditorWorkspaceEvent::FindUsagesForSymbol(
                                            sym_right.clone(),
                                        ));
                                    }),
                                )
                                .child(Icon::new(icon).size_3().text_color(rgb(color)))
                                .child(div().text_color(rgb(TEXT)).child(name))
                                .child(
                                    div()
                                        .id(("diff-changed-sym-usages", ix))
                                        .size(px(16.))
                                        .rounded(px(3.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(rgb(MUTED))
                                        .hover(|s| s.bg(rgb(PANEL_BG)).text_color(rgb(LINK)))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("이 함수의 참조 찾기").build(window, cx)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.emit(EditorWorkspaceEvent::FindUsagesForSymbol(
                                                sym_usages.clone(),
                                            ));
                                        }))
                                        .child(Icon::new(IconName::Search).size_3()),
                                )
                        })),
                ),
        )
    }

    fn diff_body(&self, tab: &DiffTab, cx: &mut Context<Self>) -> AnyElement {
        match &tab.content {
            DiffContentState::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(MUTED))
                .child("변경 내용을 불러오는 중…")
                .into_any_element(),
            DiffContentState::Binary => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1p5()
                .child(Icon::new(IconName::File).size_6().text_color(rgb(SUBTLE)))
                .child(div().text_color(rgb(TEXT)).child("바이너리 파일"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child("텍스트 비교를 지원하지 않는 파일이에요"),
                )
                .into_any_element(),
            DiffContentState::Hunkless { reason, .. } => {
                let (title, detail, show_disable_ignore) = match reason {
                    HunklessDiffReason::WhitespaceOrEolOnly => (
                        "공백 또는 줄바꿈만 바뀌었어요".to_string(),
                        "위의 공백 무시·줄바꿈 무시 설정을 끄면 차이를 확인할 수 있어요"
                            .to_string(),
                        true,
                    ),
                    HunklessDiffReason::RenamedOnly { from } => (
                        "내용 변경 없이 이름만 바뀌었어요".to_string(),
                        format!("{from} → {}", tab.display_path),
                        false,
                    ),
                    HunklessDiffReason::EmptyAdded => (
                        "빈 파일이 새로 추가됐어요".to_string(),
                        tab.display_path.clone(),
                        false,
                    ),
                    HunklessDiffReason::EmptyDeleted => (
                        "빈 파일이 삭제됐어요".to_string(),
                        tab.display_path.clone(),
                        false,
                    ),
                    HunklessDiffReason::NoChanges => (
                        "표시할 변경 내용이 없어요".to_string(),
                        "검토 기준점과 내용이 같아요".to_string(),
                        false,
                    ),
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .size_6()
                            .text_color(rgb(if show_disable_ignore { INFO } else { SUCCESS })),
                    )
                    .child(div().text_color(rgb(TEXT)).child(title))
                    .child(
                        div()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(SUBTLE))
                            .child(detail),
                    )
                    .when(show_disable_ignore, |d| {
                        d.child(
                            div()
                                .id("diff-show-all-ws")
                                .mt_1()
                                .px_3()
                                .py_1()
                                .rounded(px(4.))
                                .bg(rgb(HOVER_BG))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(TEXT))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.diff_options = DiffOptions {
                                        ignore_whitespace: false,
                                        ignore_line_endings: false,
                                    };
                                    cx.emit(EditorWorkspaceEvent::DiffOptionsChanged(
                                        this.diff_options,
                                    ));
                                    cx.notify();
                                }))
                                .child("무시 끄고 보기"),
                        )
                    })
                    .into_any_element()
            }
            DiffContentState::Error(err) => {
                let rel = tab.relative_path.clone();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(px(6.))
                            .bg(rgb(WARNING_BG))
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(WARNING))
                            .child(err.clone()),
                    )
                    .child(
                        div()
                            .id("diff-retry")
                            .px_3()
                            .py_1()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .cursor_pointer()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(TEXT))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(EditorWorkspaceEvent::RequestReloadDiff(rel.clone()));
                            }))
                            .child("다시 시도"),
                    )
                    .into_any_element()
            }
            DiffContentState::Ready { .. } => {
                let weak_click = cx.weak_entity();
                let display_path_click = tab.display_path.clone();

                let mut wrapper = div().size_full().child(
                    Diff::new(&tab.diff_state)
                        .h_full()
                        .header_visible(false)
                        .line_number(true)
                        .syntax_highlight(true)
                        .soft_wrap(false)
                        .hover_highlight(DiffHoverHighlight::Line)
                        .on_line_click(move |position, _event, _window, cx| {
                            let _ = weak_click.update(cx, |ws, cx| {
                                ws.handle_diff_line_click(&display_path_click, position, cx);
                            });
                        }),
                );
                wrapper.style().text.font_fallbacks = Some(theme::editor_font_fallbacks(cx));
                wrapper.style().text.font_features = Some(theme::editor_no_ligatures());
                wrapper.into_any_element()
            }
        }
    }

    fn tab_banners(&self, tab: &OpenTab, cx: &mut Context<Self>) -> Option<Div> {
        let mut banners = Vec::new();

        if tab.format.is_lossy() {
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(WARNING))
                    .child(Icon::new(IconName::Lock).size_3p5())
                    .child("변환 중 깨진 글자가 있어 원본 보호를 위해 읽기 전용으로 열었어요."),
            );
        }

        if tab.externally_changed {
            let path = tab.path.clone();
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .child(
                        div()
                            .text_color(rgb(WARNING))
                            .child("이 파일이 밖에서 바뀌었어요 (저장하지 않은 편집이 있어요)."),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("banner-reload")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(ACCENT))
                            .text_color(rgb(0xffffff))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.reload_tab(path.clone(), true, window, cx);
                            }))
                            .child("다시 불러오기"),
                    )
                    .child(
                        div()
                            .id("banner-dismiss-ext")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .text_color(rgb(TEXT))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(tab) = this
                                    .active
                                    .and_then(|ix| this.tabs.get_mut(ix))
                                    .and_then(WorkspaceTab::as_file_mut)
                                {
                                    tab.externally_changed = false;
                                    cx.notify();
                                }
                            }))
                            .child("무시"),
                    ),
            );
        }

        if tab.large_file_degraded {
            let mb = tab.byte_len as f64 / (1024.0 * 1024.0);
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(PANEL_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .child(div().text_color(rgb(MUTED)).child(format!(
                        "큰 파일({mb:.1} MB)이라 구문 강조와 접기를 껐어요."
                    )))
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("banner-enable-highlight")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .text_color(rgb(TEXT))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.enable_highlighting_on_active(window, cx);
                            }))
                            .child("강조 켜기"),
                    ),
            );
        }

        let rel_key = normalize_clangd_path_key(&tab.rel_path_buf);
        let abs_key = normalize_clangd_path_key(&tab.path);
        let missing_entry = self
            .missing_includes
            .get(&rel_key)
            .map(|inc| (rel_key.clone(), inc))
            .or_else(|| {
                self.missing_includes
                    .get(&abs_key)
                    .map(|inc| (abs_key.clone(), inc))
            });
        if let Some((dismiss_key, includes)) = missing_entry
            && !includes.is_empty()
        {
            let banner_text = format_missing_includes_banner(includes);
            let includes_for_dismiss = includes.clone();
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(WARNING)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(TEXT))
                            .child(banner_text),
                    )
                    .child(
                        div()
                            .id("banner-missing-inc-build")
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(ACCENT))
                            .text_color(rgb(0xffffff))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(EditorWorkspaceEvent::TriggerSolutionBuild);
                            }))
                            .child("솔루션 빌드"),
                    )
                    .child(
                        div()
                            .id("banner-missing-inc-dismiss")
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .text_color(rgb(TEXT))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(EditorWorkspaceEvent::DismissMissingIncludes {
                                    key: dismiss_key.clone(),
                                    includes: includes_for_dismiss.clone(),
                                });
                            }))
                            .child("닫기"),
                    ),
            );
        }

        if let Some(notice) = &tab.notice {
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(WARNING))
                    .child(notice.clone()),
            );
        }

        if banners.is_empty() {
            None
        } else {
            Some(div().flex_shrink_0().flex().flex_col().children(banners))
        }
    }

    fn empty_state(&self) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .bg(rgb(EDITOR_BG))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .when_some(self.banner_error.clone(), |d, err| {
                d.child(
                    div()
                        .mb_3()
                        .px_3()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(rgb(WARNING_BG))
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(WARNING))
                        .child(err),
                )
            })
            .children(keymap::EMPTY_EDITOR_HINTS.iter().map(|&id| {
                let s = keymap::spec(id);
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(140.))
                            .flex()
                            .justify_end()
                            .text_color(rgb(MUTED))
                            .child(s.label),
                    )
                    .child(
                        div()
                            .w(px(190.))
                            .whitespace_nowrap()
                            .text_color(rgb(LINK))
                            .child(s.display()),
                    )
            }))
    }
}

impl Render for EditorWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_active = window.is_window_active();
        let Some(active_ix) = self.active.filter(|&ix| ix < self.tabs.len()) else {
            return div()
                .track_focus(&self.focus_handle)
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(EDITOR_BG))
                .child(self.empty_state());
        };

        let vim_overlay = match self.tabs[active_ix].as_file() {
            Some(tab) => {
                let editor = tab.editor.clone();
                self.vim_overlay(&editor, cx)
            }
            None => None,
        };
        match &self.tabs[active_ix] {
            WorkspaceTab::File(active_tab) => {
                let readonly = active_tab.format.is_lossy();
                let is_cpp = symbols::is_cpp_file(&active_tab.path);
                let editor_entity = active_tab.editor.clone();
                let editor_for_overlay = editor_entity.clone();
                let separator_rows = active_tab.function_separator_rows.clone();
                let editor_for_menu = editor_entity.clone();
                let editor_for_down = editor_entity.clone();
                let editor_for_up = editor_entity.clone();
                let editor_for_mid_down = editor_entity.clone();
                let editor_for_mid_up = editor_entity.clone();
                let last_context_row = Rc::clone(&active_tab.last_context_row);
                let banners = self.tab_banners(active_tab, cx);
                let fallbacks = theme::editor_font_fallbacks(cx);

                div()
                    .track_focus(&self.focus_handle)
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(rgb(EDITOR_BG))
                    .child(self.tab_bar(window_active, cx))
                    .when_some(banners, |d, b| d.child(b))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    if is_cpp
                                        && event.click_count == 1
                                        && event.modifiers.secondary(cx)
                                        && !event.modifiers.alt
                                        && !event.modifiers.shift
                                        && editor_for_down
                                            .read(cx)
                                            .input_bounds()
                                            .contains(&event.position)
                                    {
                                        this.cmd_click_down = Some(event.position);
                                    } else {
                                        this.cmd_click_down = None;
                                    }
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                                    if let Some(down_pos) = this.cmd_click_down.take()
                                        && event.modifiers.secondary(cx)
                                        && !event.modifiers.alt
                                        && !event.modifiers.shift
                                        && is_click_within_tolerance(down_pos, event.position)
                                        && editor_for_up.read(cx).selected_range().is_empty()
                                    {
                                        cx.emit(EditorWorkspaceEvent::GoToDefinitionRequested {
                                            anchor: Some(event.position),
                                        });
                                    }
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    if is_cpp
                                        && is_plain_middle_click(&event.modifiers)
                                        && matches!(
                                            editor_for_mid_down.read(cx).hit_test(event.position),
                                            Some(hit) if matches!(hit.area, InputHitArea::Text { .. })
                                        )
                                    {
                                        this.middle_click_down = Some(event.position);
                                    } else {
                                        this.middle_click_down = None;
                                    }
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Middle,
                                cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                                    if let Some(down_pos) = this.middle_click_down.take()
                                        && is_plain_middle_click(&event.modifiers)
                                        && is_click_within_tolerance(down_pos, event.position)
                                        && let Some(hit) =
                                            editor_for_mid_up.read(cx).hit_test(event.position)
                                        && let InputHitArea::Text { offset, .. } = hit.area
                                    {
                                        editor_for_mid_up.update(cx, |state, cx| {
                                            let pos = state.text().offset_to_position(offset);
                                            state.set_cursor_position(pos, window, cx);
                                        });
                                        this.emit_status_if_changed(cx);
                                        cx.emit(EditorWorkspaceEvent::GoToDefinitionRequested {
                                            anchor: Some(event.position),
                                        });
                                    }
                                }),
                            )
                            .child({
                                let mut ed = Editor::new(&editor_entity)
                                    .h_full()
                                    .bordered(false)
                                    .readonly(readonly)
                                    .text_color(rgb(EDITOR_TEXT))
                                    .font_family(EDITOR_FONT_FAMILY)
                                    .font_features(theme::editor_no_ligatures())
                                    .text_size(px(EDITOR_FONT_SIZE))
                                    .line_height(px(EDITOR_LINE_HEIGHT))
                                    .gutter_style(
                                        GutterStyle::default()
                                            .with_line_number_color(rgb(EDITOR_LINE_NUMBER).into())
                                            .with_active_line_number_color(
                                                rgb(EDITOR_LINE_NUMBER).into(),
                                            ),
                                    )
                                    .context_menu(move |menu, _, cx| {
                                        let state = editor_for_menu.read(cx);
                                        let hit_row =
                                            state.context_menu_hit().and_then(|hit| hit.row);
                                        last_context_row.set(hit_row);
                                        let mut menu = menu;
                                        if is_cpp {
                                            menu = menu
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "정의로 이동",
                                                        keymap::ShortcutId::GoToDefinition,
                                                    ),
                                                    Box::new(keymap::GoToDefinition),
                                                )
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "참조 찾기",
                                                        keymap::ShortcutId::FindUsages,
                                                    ),
                                                    Box::new(keymap::FindUsages),
                                                )
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "부르는 곳",
                                                        keymap::ShortcutId::ShowIncomingCalls,
                                                    ),
                                                    Box::new(keymap::ShowIncomingCalls),
                                                )
                                                .menu(
                                                    "부르는 대상",
                                                    Box::new(keymap::ShowOutgoingCalls),
                                                )
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "헤더↔소스 전환",
                                                        keymap::ShortcutId::SwitchHeaderSource,
                                                    ),
                                                    Box::new(keymap::SwitchHeaderSource),
                                                )
                                                .separator();
                                        }
                                        default_context_menu(
                                            menu,
                                            state.context_menu_capabilities(),
                                        )
                                    });
                                ed.style().text.font_fallbacks = Some(fallbacks);
                                ed
                            })
                            .child(editor_guides_overlay(editor_for_overlay, separator_rows))
                            .children(vim_overlay),
                    )
            }
            WorkspaceTab::Diff(active_diff) => {
                let header = self.diff_header_bar(active_diff, cx);
                let changed_strip = self.diff_changed_symbols_strip(active_diff, cx);
                let notice = active_diff.notice.clone();
                let body = self.diff_body(active_diff, cx);

                div()
                    .track_focus(&self.focus_handle)
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(rgb(EDITOR_BG))
                    .child(self.tab_bar(window_active, cx))
                    .child(header)
                    .when_some(changed_strip, |d, strip| d.child(strip))
                    .when_some(notice, |d, msg| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_3()
                                .py_1()
                                .bg(rgb(WARNING_BG))
                                .border_b_1()
                                .border_color(rgb(SEAM))
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(WARNING))
                                .child(msg),
                        )
                    })
                    .child(div().flex_1().min_h_0().size_full().child(body))
            }
        }
    }
}

pub fn file_type_icon(path: &Path) -> (IconName, u32) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("h" | "hpp" | "hh" | "hxx" | "inl" | "ixx") => (IconName::FileCode, ICON_HEADER),
        Some("cpp" | "cc" | "cxx" | "c" | "mm" | "m") => (IconName::FileCode, ICON_SOURCE),
        Some("sln") => (IconName::Layers, ACCENT),
        Some("vcxproj" | "filters" | "props" | "targets") => (IconName::Boxes, ICON_PROJECT),
        _ => (IconName::File, ICON_OTHER),
    }
}

fn build_configured_editor(
    lang: &'static str,
    folding: bool,
    content: String,
    include_groups: &[(usize, usize)],
    target_row_0: Option<usize>,
    window: &mut Window,
    cx: &mut Context<EditorWorkspace>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(lang)
            .line_number(true)
            .soft_wrap(false)
            .indent_guides(true)
            .searchable(true)
            .folding(folding)
            .default_value(content);
        if folding {
            state.set_highlighter_factory(editor_folding::editor_highlighter_factory(), cx);
            state.set_fold_placeholder_renderer(
                Some(Rc::new(|_buffer_line| {
                    div()
                        .ml_1p5()
                        .px_1p5()
                        .h(px(18.))
                        .rounded(px(3.))
                        .bg(rgb(SURFACE_BG))
                        .border_1()
                        .border_color(rgb(EDITOR_FOLD_BORDER))
                        .flex()
                        .items_center()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(EDITOR_FOLD_BORDER))
                        .child("...")
                        .into_any_element()
                })),
                cx,
            );
            if !include_groups.is_empty() {
                let candidates: Vec<FoldRange> = include_groups
                    .iter()
                    .map(|&(start, end_excl)| FoldRange::new(start, end_excl))
                    .collect();
                state.apply_highlighter_fold_candidates(candidates, cx);
                for &(start, end_excl) in include_groups {
                    let contains_target =
                        target_row_0.is_some_and(|row| row >= start && row < end_excl);
                    if !contains_target {
                        state.set_folded(start, true, cx);
                    }
                }
            }
        }
        state
    })
}

fn vim_select(
    state: &mut EditorState,
    range: Range<usize>,
    reversed: bool,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    if range.is_empty() {
        state.set_selected_range(range, cx);
        return;
    }
    state.set_selected_range_with_direction(range.clone(), reversed, cx);
    let rope = state.text();
    let utf16 = rope.offset_to_offset_utf16(range.start)..rope.offset_to_offset_utf16(range.end);
    EntityInputHandler::set_selected_text_range(state, utf16, window, cx);
}

fn vim_scroll_cursor(state: &mut EditorState, to: ScrollTo, cx: &mut Context<EditorState>) {
    let at = state.cursor();
    let Some(rect) = state.range_to_bounds(&(at..at)) else {
        return;
    };
    let viewport = state.input_bounds();
    let delta = match to {
        ScrollTo::Top => rect.top() - viewport.top(),
        ScrollTo::Center => {
            (rect.top() + rect.bottom()) / 2. - (viewport.top() + viewport.bottom()) / 2.
        }
        ScrollTo::Bottom => rect.bottom() - viewport.bottom(),
    };
    state.scroll_by_y_f64(-f64::from(f32::from(delta)), cx);
}

fn editor_guides_overlay(
    editor: Entity<EditorState>,
    separator_rows: Vec<usize>,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_bounds, (), window, cx| {
            let state = editor.read(cx);
            if state.text_bounds().is_none() {
                return;
            }
            let Some(text_origin_x) = state.text_origin_offset() else {
                return;
            };
            let viewport = state.input_bounds();
            let content_left = viewport.origin.x + text_origin_x;
            let content_right = viewport.right();
            if content_right <= content_left || viewport.size.height <= px(0.) {
                return;
            }
            let rule_color: Hsla = rgb(EDITOR_RULE).into();

            let run = TextRun {
                len: 1,
                font: Font {
                    family: EDITOR_FONT_FAMILY.into(),
                    features: theme::editor_no_ligatures(),
                    ..Default::default()
                },
                color: Hsla::transparent_black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let char_width = window
                .text_system()
                .shape_line(SharedString::from("0"), px(EDITOR_FONT_SIZE), &[run], None)
                .width;
            if char_width > px(0.) {
                let scroll_x = state.scroll_offset().x;
                let ruler_x =
                    content_left + char_width * (EDITOR_RIGHT_MARGIN_COL as f32) + scroll_x;
                if ruler_x >= content_left && ruler_x < content_right {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(ruler_x.round(), viewport.top()),
                            size(px(1.), viewport.size.height),
                        ),
                        rule_color,
                    ));
                }
            }

            let line_width = content_right - content_left;
            for &row in &separator_rows {
                if let Some(row_b) = state.row_bounds(row) {
                    let y = row_b.top().round();
                    if y >= viewport.top() && y < viewport.bottom() {
                        window.paint_quad(fill(
                            Bounds::new(point(content_left, y), size(line_width, px(1.))),
                            rule_color,
                        ));
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

pub fn compute_function_separator_rows(outline: &[OutlineItem]) -> Vec<usize> {
    let mut rows: Vec<usize> = outline
        .iter()
        .map(|item| &item.symbol)
        .filter(|s| {
            matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                && s.is_definition
                && s.line > 1
        })
        .map(|s| (s.line as usize).saturating_sub(1))
        .collect();
    rows.sort_unstable();
    rows.dedup();
    if rows.len() <= 1 {
        return Vec::new();
    }
    rows.split_off(1)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub fn is_highlightable_identifier(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    if !bytes.iter().all(|&b| is_ident_byte(b)) {
        return false;
    }
    !matches!(
        word,
        "if" | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "return"
            | "goto"
            | "void"
            | "bool"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "auto"
            | "const"
            | "constexpr"
            | "static"
            | "extern"
            | "inline"
            | "virtual"
            | "override"
            | "final"
            | "explicit"
            | "mutable"
            | "volatile"
            | "class"
            | "struct"
            | "enum"
            | "union"
            | "namespace"
            | "using"
            | "typedef"
            | "typename"
            | "template"
            | "public"
            | "protected"
            | "private"
            | "this"
            | "true"
            | "false"
            | "nullptr"
            | "new"
            | "delete"
            | "sizeof"
            | "try"
            | "catch"
            | "throw"
            | "noexcept"
            | "include"
            | "define"
            | "ifdef"
            | "ifndef"
            | "endif"
            | "pragma"
    )
}

pub fn identifier_at_offset(text: &str, offset: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let idx = if offset < bytes.len() && is_ident_byte(bytes[offset]) {
        offset
    } else if offset > 0 && offset <= bytes.len() && is_ident_byte(bytes[offset - 1]) {
        offset - 1
    } else {
        return None;
    };
    let mut start = idx;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    let word = text.get(start..end)?;
    is_highlightable_identifier(word).then_some(word)
}

pub fn find_word_occurrences(text: &str, word: &str, max_matches: usize) -> Vec<Range<usize>> {
    if word.is_empty() || max_matches == 0 {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let wlen = word.len();
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(word) {
        let start = cursor + rel;
        let end = start + wlen;
        let left_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            out.push(start..end);
            if out.len() >= max_matches {
                break;
            }
        }
        cursor = end;
    }
    out
}

pub fn find_substring_matches(
    text: &str,
    query: &str,
    case_insensitive: bool,
    max_matches: usize,
) -> Vec<Range<usize>> {
    if query.is_empty() || max_matches == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    if !case_insensitive {
        let mut cursor = 0;
        while let Some(rel) = text[cursor..].find(query) {
            let start = cursor + rel;
            let end = start + query.len();
            out.push(start..end);
            if out.len() >= max_matches {
                break;
            }
            cursor = end;
        }
        return out;
    }
    if query.is_ascii() {
        let qbytes = query.as_bytes();
        let bytes = text.as_bytes();
        let qlen = qbytes.len();
        let mut i = 0;
        while i + qlen <= bytes.len() {
            if bytes[i..i + qlen].eq_ignore_ascii_case(qbytes) {
                out.push(i..i + qlen);
                if out.len() >= max_matches {
                    break;
                }
                i += qlen;
            } else {
                i += 1;
            }
        }
        return out;
    }
    let q_lower = query.to_lowercase();
    let mut cursor = 0;
    while cursor < text.len() {
        if let Some(ch) = text[cursor..].chars().next() {
            let mut end = cursor;
            let mut acc = String::new();
            for c in text[cursor..].chars() {
                acc.extend(c.to_lowercase());
                end += c.len_utf8();
                if acc.len() >= q_lower.len() {
                    break;
                }
            }
            if acc == q_lower {
                out.push(cursor..end);
                if out.len() >= max_matches {
                    break;
                }
                cursor = end;
                continue;
            }
            cursor += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn refresh_file_tab_build_diagnostics(tab: &OpenTab, cx: &mut App) {
    tab.editor.update(cx, |state, cx| {
        let rope = state.text().clone();
        let gpui_diags = build_gpui_diagnostics(&tab.tracked_diagnostics, &rope);
        if let Some(set) = state.diagnostics_mut() {
            set.reset(&rope);
            set.extend(gpui_diags);
        }
        cx.notify();
    });
    let provider = BuildDiagLineDecorations::from_tracked(&tab.tracked_diagnostics);
    if provider.is_empty() {
        tab.diag_decorations.clear(cx);
    } else {
        tab.diag_decorations.set_provider(Rc::new(provider), cx);
    }
}

fn diff_toggle_button(
    id: &'static str,
    icon: Option<IconName>,
    label: &'static str,
    tip: &'static str,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .px_2()
        .py_0p5()
        .rounded(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1()
        .text_size(px(11.))
        .when(active, |d| {
            d.bg(rgb(TOGGLE_ACTIVE_BG)).text_color(rgb(TEXT))
        })
        .when(!active, |d| {
            d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(HOVER_BG)))
        })
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .when_some(icon, |d, ic| d.child(Icon::new(ic).size_3()))
        .child(label)
}

fn is_plain_middle_click(modifiers: &Modifiers) -> bool {
    !modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.platform
        && !modifiers.function
}

fn is_click_within_tolerance(down: Point<Pixels>, up: Point<Pixels>) -> bool {
    (up.x - down.x).abs() < px(4.) && (up.y - down.y).abs() < px(4.)
}

pub fn compute_target_scroll_y(
    display_row: usize,
    line_height: f64,
    viewport_height: f64,
    current_scroll_y: f64,
    force_recenter: bool,
) -> Option<f64> {
    if line_height <= 0.0 || viewport_height <= line_height {
        return None;
    }
    let row_y = (display_row as f64) * line_height;
    let visible_top = (-current_scroll_y).max(0.0);
    let comfort_top = visible_top + viewport_height * 0.15;
    let comfort_bottom = visible_top + viewport_height * 0.75 - line_height;

    if !force_recenter && row_y >= comfort_top && row_y <= comfort_bottom {
        return None;
    }
    let desired_top = (row_y - viewport_height / 3.0).max(0.0);
    Some(-desired_top)
}

fn recenter_editor_row(
    state: &mut EditorState,
    row: usize,
    force_recenter: bool,
    cx: &mut Context<EditorState>,
) -> bool {
    let Some(line_height) = state.line_height() else {
        return false;
    };
    let bounds = state.text_bounds().unwrap_or_else(|| state.input_bounds());
    let viewport_h = f64::from(f32::from(bounds.size.height));
    let line_h = f64::from(f32::from(line_height));
    if viewport_h <= line_h || line_h <= 0.0 {
        return false;
    }
    let display_row = state.display_map().buffer_line_to_display_row(row);
    let current_y = state.scroll_y_f64();
    if let Some(target_y) =
        compute_target_scroll_y(display_row, line_h, viewport_h, current_y, force_recenter)
    {
        state.set_scroll_y_f64(target_y, cx);
    }
    true
}

fn jump_to_location(
    editor: &Entity<EditorState>,
    line: usize,
    col_bytes: u32,
    newly_opened: bool,
    window: &mut Window,
    cx: &mut Context<EditorWorkspace>,
) {
    let row = line.saturating_sub(1);
    let char_col = if col_bytes == 0 {
        0
    } else {
        let state = editor.read(cx);
        let line_str = state.text().slice_line(row).to_string();
        byte_col_to_char_col(&line_str, col_bytes)
    };
    let pos = Position::new(row as u32, char_col);
    let centered_now = editor.update(cx, |state, cx| {
        state.set_cursor_position(pos, window, cx);
        recenter_editor_row(state, row, newly_opened, cx)
    });
    if !centered_now {
        let weak_editor = editor.downgrade();
        window.on_next_frame(move |window, cx| {
            let centered = weak_editor
                .update(cx, |state, cx| {
                    if state.cursor_position().line != pos.line {
                        return true;
                    }
                    recenter_editor_row(state, row, true, cx)
                })
                .unwrap_or(true);
            if !centered {
                let weak_again = weak_editor.clone();
                window.on_next_frame(move |_, cx| {
                    let _ = weak_again.update(cx, |state, cx| {
                        if state.cursor_position().line == pos.line {
                            recenter_editor_row(state, row, true, cx);
                        }
                    });
                });
            }
        });
    }
}

pub fn patch_has_hunks(patch: &str) -> bool {
    patch.lines().any(|line| line.starts_with("@@ "))
}

pub fn classify_hunkless_patch(
    status: ChangeStatus,
    old_path: Option<&Path>,
    options: DiffOptions,
) -> HunklessDiffReason {
    match status {
        ChangeStatus::Renamed => match old_path {
            Some(old) => HunklessDiffReason::RenamedOnly {
                from: normalize_rel_path(old),
            },
            None => HunklessDiffReason::NoChanges,
        },
        ChangeStatus::Modified if options.ignore_whitespace || options.ignore_line_endings => {
            HunklessDiffReason::WhitespaceOrEolOnly
        }
        ChangeStatus::Added => HunklessDiffReason::EmptyAdded,
        ChangeStatus::Deleted => HunklessDiffReason::EmptyDeleted,
        ChangeStatus::Modified => HunklessDiffReason::NoChanges,
    }
}

pub fn parse_diff_files(patch: &str, fallback_path: &Path) -> Result<Vec<DiffFile>, String> {
    let parsed = DiffFile::parse(patch).map_err(|e| format!("비교 내용 해석 실패: {e}"))?;
    let files = parsed
        .into_iter()
        .map(|file| {
            let file_path = if file.path().is_empty() {
                fallback_path
            } else {
                Path::new(file.path().as_str())
            };
            if language_for_path(file_path) == "cpp" {
                file.with_language("cpp")
            } else {
                file
            }
        })
        .collect();
    Ok(files)
}

pub fn resolve_editor_line(files: &[DiffFile], position: &DiffLinePosition) -> usize {
    if position.side() == DiffSide::Modified {
        return position.line().max(1);
    }
    let Some(file) = files
        .iter()
        .find(|f| f.path() == position.path())
        .or_else(|| files.first())
    else {
        return position.line().max(1);
    };

    let mut seen_target = false;
    let mut last_modified = None;
    for (line_pos, _) in file.source_lines() {
        if line_pos.side() == DiffSide::Modified {
            if seen_target {
                return line_pos.line().max(1);
            }
            last_modified = Some(line_pos.line());
        } else if line_pos.line() == position.line() {
            seen_target = true;
        }
    }
    last_modified.unwrap_or_else(|| position.line()).max(1)
}

pub fn language_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("cpp" | "cc" | "cxx" | "c" | "h" | "hpp" | "hxx" | "hh" | "inl" | "ipp" | "tpp") => {
            "cpp"
        }
        Some("json") => "json",
        _ => "text",
    }
}

fn file_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn relative_display(path: &Path, project_root: Option<&Path>) -> String {
    if let Some(root) = project_root
        && let Ok(rel) = path.strip_prefix(root)
    {
        return rel.to_string_lossy().replace('\\', "/");
    }
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use gpui_kit::component::diff::{DiffLinePosition, DiffSide};
    use ide_core::buildfiles::{self, IssueKind};
    use ide_core::project::Project;
    use ide_core::review::{ChangeStatus, DiffOptions, ReviewRepo};
    use ide_core::text::{self, Encoding, LineEnding};

    use crate::changes_panel::{default_diff_options, issues_for_change};

    use super::{
        HunklessDiffReason, classify_hunkless_patch, language_for_path, parse_diff_files,
        patch_has_hunks, relative_display, resolve_editor_line,
    };

    #[test]
    fn detects_cpp_for_all_game_server_extensions() {
        for name in [
            "Session.h",
            "Session.H",
            "PacketHandler.cpp",
            "PacketHandler.CPP",
            "Math.inl",
            "Buffer.hpp",
            "Legacy.c",
        ] {
            assert_eq!(language_for_path(Path::new(name)), "cpp", "{name}");
        }
        assert_eq!(language_for_path(Path::new("config.json")), "json");
        assert_eq!(language_for_path(Path::new("CMakeLists.txt")), "text");
    }

    #[test]
    fn formats_relative_path_with_forward_slashes() {
        let root = Path::new("/work/game-server");
        let file = root.join("src").join("net").join("Session.cpp");
        assert_eq!(relative_display(&file, Some(root)), "src/net/Session.cpp");
        assert_eq!(
            relative_display(Path::new("/other/a.cpp"), Some(root)),
            "/other/a.cpp"
        );
    }

    #[test]
    fn parses_cpp_header_diff_with_cpp_language_override() {
        let patch = concat!(
            "diff --git a/src/net/PacketHandler.h b/src/net/PacketHandler.h\n",
            "--- a/src/net/PacketHandler.h\n",
            "+++ b/src/net/PacketHandler.h\n",
            "@@ -10,3 +20,4 @@ class GAME_API PacketHandler\n",
            "     void OnLogin();\n",
            "-    int old_id = 0;\n",
            "+    int new_id = 1;\n",
            "+    // 한글 주석\n",
            " };\n",
        );
        let files = parse_diff_files(patch, Path::new("src/net/PacketHandler.h")).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].language().as_ref(), "cpp");
        assert_eq!(files[0].additions(), 2);
        assert_eq!(files[0].deletions(), 1);

        let mod_pos = DiffLinePosition::new("src/net/PacketHandler.h", DiffSide::Modified, 21);
        assert_eq!(resolve_editor_line(&files, &mod_pos), 21);

        let orig_pos = DiffLinePosition::new("src/net/PacketHandler.h", DiffSide::Original, 11);
        assert_eq!(resolve_editor_line(&files, &orig_pos), 21);
    }

    #[test]
    fn parses_deleted_tail_line_to_previous_modified_line() {
        let patch = concat!(
            "--- a/src/Item.inl\n",
            "+++ b/src/Item.inl\n",
            "@@ -5,2 +12,1 @@\n",
            " keep();\n",
            "-removed_tail();\n",
        );
        let files = parse_diff_files(patch, Path::new("src/Item.inl")).unwrap();
        assert_eq!(files[0].language().as_ref(), "cpp");
        let orig_pos = DiffLinePosition::new("src/Item.inl", DiffSide::Original, 6);
        assert_eq!(resolve_editor_line(&files, &orig_pos), 12);
    }

    #[test]
    fn opens_sample_game_server_with_engine() {
        let sample_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("game-server");
        let project = Project::open(&sample_root).expect("샘플 게임 서버 열기 실패");
        assert_eq!(project.name(), "game-server");

        let index = project.scan_files();
        assert!(!index.is_empty());
        let matches = index.search("olditem", 10);
        assert!(
            matches
                .iter()
                .any(|m| m.path.ends_with(Path::new("OldItem.cpp")))
        );

        let cp949 = text::load(&project.root().join("src/legacy/OldItem.cpp")).unwrap();
        assert_eq!(cp949.format.encoding(), Encoding::Cp949);
        assert_eq!(cp949.format.line_ending(), LineEnding::Crlf);
        assert!(!cp949.format.is_lossy());
        assert!(cp949.text.contains("오래된 아이템 코드"));
        assert_eq!(
            language_for_path(&project.root().join("src/legacy/OldItem.cpp")),
            "cpp"
        );

        let bom = text::load(&project.root().join("src/legacy/Config.h")).unwrap();
        assert_eq!(bom.format.encoding(), Encoding::Utf8Bom);
        assert_eq!(bom.format.line_ending(), LineEnding::Crlf);
        assert_eq!(
            language_for_path(&project.root().join("src/legacy/Config.h")),
            "cpp"
        );
    }

    #[test]
    fn classifies_hunkless_patches_for_whitespace_rename_and_empty_files() {
        assert!(!patch_has_hunks(""));
        assert!(!patch_has_hunks(
            "diff --git a/src/a.cpp b/src/a.cpp\nindex 111..222 100644\n"
        ));
        assert!(patch_has_hunks(
            "--- a/src/a.cpp\n+++ b/src/a.cpp\n@@ -1 +1 @@\n-a\n+b\n"
        ));

        let opt_default = default_diff_options();
        assert_eq!(
            classify_hunkless_patch(ChangeStatus::Modified, None, opt_default),
            HunklessDiffReason::WhitespaceOrEolOnly
        );
        assert_eq!(
            classify_hunkless_patch(
                ChangeStatus::Modified,
                None,
                DiffOptions {
                    ignore_whitespace: false,
                    ignore_line_endings: false,
                }
            ),
            HunklessDiffReason::NoChanges
        );
        assert_eq!(
            classify_hunkless_patch(
                ChangeStatus::Renamed,
                Some(Path::new(r"src\Old.cpp")),
                opt_default
            ),
            HunklessDiffReason::RenamedOnly {
                from: "src/Old.cpp".into()
            }
        );
        assert_eq!(
            classify_hunkless_patch(ChangeStatus::Added, None, opt_default),
            HunklessDiffReason::EmptyAdded
        );
        assert_eq!(
            classify_hunkless_patch(ChangeStatus::Deleted, None, opt_default),
            HunklessDiffReason::EmptyDeleted
        );
    }

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn copy_sample_tree(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name == ".ide" || name == "generated" {
                continue;
            }
            let from = entry.path();
            let to = dst.join(&name);
            if entry.file_type().unwrap().is_dir() {
                copy_sample_tree(&from, &to);
            } else {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }

    #[test]
    fn stage2_end_to_end_review_diff_and_buildfiles_on_temp_sample() {
        let sample_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("game-server");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp =
            std::env::temp_dir().join(format!("ide-stage2-ui-test-{}-{nonce}", std::process::id()));
        let _guard = TempDirGuard(tmp.clone());
        copy_sample_tree(&sample_root, &tmp);

        let project = Project::open(&tmp).expect("임시 샘플 프로젝트 열기 실패");
        let repo = ReviewRepo::open(&project).expect("ReviewRepo 초기화 실패");

        let initial = repo.changes().unwrap();
        assert!(initial.files.is_empty());
        assert!(buildfiles::check(&project, &initial).is_empty());

        let cp949_path = project.root().join("src/legacy/OldItem.cpp");
        let mut decoded = text::load(&cp949_path).unwrap();
        decoded.text.push_str("// 2단계 검토 테스트 한글\n");
        text::save(&cp949_path, &decoded.text, &decoded.format).unwrap();

        let ws_path = project.root().join("src/net/PacketHandler.h");
        let ws_orig = text::load(&ws_path).unwrap();
        let ws_modified = ws_orig.text.replace("class ", "class   ");
        text::save(&ws_path, &ws_modified, &ws_orig.format).unwrap();

        let new_cpp = project.root().join("src/game/QuestSystem.cpp");
        std::fs::write(&new_cpp, "void UpdateQuest() {}\n").unwrap();

        let changes = repo.changes().unwrap();
        assert_eq!(changes.files.len(), 3);

        let issues = buildfiles::check(&project, &changes);
        assert!(
            issues
                .iter()
                .any(|i| i.kind == IssueKind::Missing
                    && i.build_file.ends_with("GameServer.vcxproj")),
            "vcxproj 누락 경고 없음: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.kind == IssueKind::Missing && i.build_file.ends_with("CMakeLists.txt")),
            "CMakeLists.txt 누락 경고 없음: {issues:?}"
        );
        let added_change = changes
            .files
            .iter()
            .find(|f| f.path.ends_with("QuestSystem.cpp"))
            .unwrap();
        assert_eq!(added_change.status, ChangeStatus::Added);
        assert!(!issues_for_change(added_change, &issues).is_empty());

        let cp949_change = changes
            .files
            .iter()
            .find(|f| f.path.ends_with("OldItem.cpp"))
            .unwrap();
        let cp949_patch = repo
            .file_patch(&changes, &cp949_change.path, default_diff_options())
            .unwrap();
        assert_eq!(cp949_patch.encoding, Encoding::Cp949);
        assert!(!cp949_patch.binary);
        assert!(patch_has_hunks(&cp949_patch.patch));
        assert!(cp949_patch.patch.contains("2단계 검토 테스트 한글"));
        let parsed = parse_diff_files(&cp949_patch.patch, &cp949_change.path).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].language().as_ref(), "cpp");

        let ws_change = changes
            .files
            .iter()
            .find(|f| f.path.ends_with("PacketHandler.h"))
            .unwrap();
        let opt_ignore_ws = DiffOptions {
            ignore_whitespace: true,
            ignore_line_endings: true,
        };
        let ws_patch_hidden = repo
            .file_patch(&changes, &ws_change.path, opt_ignore_ws)
            .unwrap();
        assert!(!patch_has_hunks(&ws_patch_hidden.patch));
        assert_eq!(
            classify_hunkless_patch(
                ws_change.status,
                ws_change.old_path.as_deref(),
                opt_ignore_ws
            ),
            HunklessDiffReason::WhitespaceOrEolOnly
        );

        let ws_patch_shown = repo
            .file_patch(
                &changes,
                &ws_change.path,
                DiffOptions {
                    ignore_whitespace: false,
                    ignore_line_endings: true,
                },
            )
            .unwrap();
        assert!(patch_has_hunks(&ws_patch_shown.patch));
        let ws_parsed = parse_diff_files(&ws_patch_shown.patch, &ws_change.path).unwrap();
        assert_eq!(ws_parsed[0].language().as_ref(), "cpp");

        repo.mark_reviewed().unwrap();
        let after = repo.changes().unwrap();
        assert!(after.files.is_empty());
        assert!(buildfiles::check(&project, &after).is_empty());
    }

    #[test]
    fn stage4_end_to_end_symbols_navigation_usages_macros_and_diff_chips_on_temp_sample() {
        use ide_core::symbols::{MacroRules, SymbolFilter, SymbolIndex, SymbolKind, counterparts};

        use crate::changes_panel::normalize_rel_path;
        use crate::find_panel::{group_incoming_calls, group_usages};
        use crate::symbols_ui::{
            GotoDecision, active_outline_index, extract_changed_line_ranges, resolve_goto_decision,
        };

        fn find_pos(text: &str, needle_line: &str, word: &str) -> (u32, u32) {
            for (idx, line) in text.lines().enumerate() {
                if let Some(base) = line.find(needle_line) {
                    let off = line[base..].find(word).unwrap();
                    return ((idx + 1) as u32, (base + off) as u32);
                }
            }
            panic!("문장을 찾지 못함: {needle_line} ({word})");
        }

        let sample_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("game-server");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp =
            std::env::temp_dir().join(format!("ide-stage4-ui-test-{}-{nonce}", std::process::id()));
        let _guard = TempDirGuard(tmp.clone());
        copy_sample_tree(&sample_root, &tmp);

        let project = Project::open(&tmp).expect("임시 샘플 프로젝트 열기 실패");
        let file_index = project.scan_files();

        let (rules, warns) = MacroRules::load(&project).unwrap();
        assert!(warns.is_empty());
        let index = SymbolIndex::new(&project, rules);
        let mut last_progress = (0usize, 0usize);
        index.build(|done, total| {
            last_progress = (done, total);
        });
        assert!(index.is_ready());
        assert!(last_progress.1 > 0 && last_progress.0 == last_progress.1);

        let type_hits = index.search("PacketHandler", SymbolFilter::Types, 10);
        assert!(
            type_hits
                .iter()
                .any(|m| m.symbol.name == "PacketHandler" && m.symbol.kind == SymbolKind::Class),
            "GAME_API 클래스 자동 인식 실패: {type_hits:?}"
        );

        let cpp_rel = PathBuf::from("src/net/PacketHandler.cpp");
        let h_rel = PathBuf::from("src/net/PacketHandler.h");
        let cpp_text = text::load(&project.root().join(&cpp_rel)).unwrap().text;
        let h_text = text::load(&project.root().join(&h_rel)).unwrap().text;

        let (send_line, send_col) = find_pos(&cpp_text, "Send(SC_LoginResult::kId", "Send");
        let lk_send = index
            .lookup(&cpp_rel, &cpp_text, send_line, send_col)
            .unwrap();
        let send_def = match resolve_goto_decision(&lk_send, &cpp_rel, send_line) {
            GotoDecision::Jump(sym) => sym,
            other => panic!("단일 정의 이동이어야 함: {other:?}"),
        };
        assert_eq!(send_def.qualified_name(), "PacketHandler::Send");
        assert!(send_def.is_definition);
        assert_eq!(
            normalize_rel_path(&send_def.path),
            "src/net/PacketHandler.cpp"
        );

        let usages = index.usages_of(&send_def);
        assert!(
            usages.hidden_other_class >= 1,
            "다른 클래스(Session::Send) 제외 개수가 1 이상이어야 함: {usages:#?}"
        );
        let grouped = group_usages(&usages.items);
        assert!(grouped.calls.len() >= 2);
        assert!(!grouped.defs_decls.is_empty());

        let incoming = group_incoming_calls(&usages.items);
        let caller_names: Vec<&str> = incoming.callers.iter().map(|(c, _)| c.as_str()).collect();
        assert!(caller_names.contains(&"PacketHandler::OnLogin"));
        assert!(caller_names.contains(&"PacketHandler::OnChat"));

        let (on_login_line, on_login_col) =
            find_pos(&cpp_text, "void PacketHandler::OnLogin", "OnLogin");
        let lk_def = index
            .lookup(&cpp_rel, &cpp_text, on_login_line, on_login_col)
            .unwrap();
        match resolve_goto_decision(&lk_def, &cpp_rel, on_login_line) {
            GotoDecision::Jump(sym) => {
                assert_eq!(normalize_rel_path(&sym.path), "src/net/PacketHandler.h");
                assert!(!sym.is_definition);
            }
            other => panic!("정의에서 선언으로 이동해야 함: {other:?}"),
        }

        let (cls_line, cls_col) =
            find_pos(&h_text, "class GAME_API PacketHandler", "PacketHandler");
        let lk_cls = index.lookup(&h_rel, &h_text, cls_line, cls_col).unwrap();
        match resolve_goto_decision(&lk_cls, &h_rel, cls_line) {
            GotoDecision::FallbackToUsages(Some(here)) => {
                assert_eq!(here.name, "PacketHandler");
            }
            other => panic!("클래스 정의 위에서는 here로 참조 찾기 전환이어야 함: {other:?}"),
        }

        let (local_use_line, local_use_col) = find_pos(&cpp_text, "result.playerId =", "result");
        let lk_local = index
            .lookup(&cpp_rel, &cpp_text, local_use_line, local_use_col)
            .unwrap();
        let local_sym = match resolve_goto_decision(&lk_local, &cpp_rel, local_use_line) {
            GotoDecision::Jump(sym) => sym,
            other => panic!("지역 변수 선언으로 바로 이동해야 함: {other:?}"),
        };
        assert_eq!(local_sym.kind, SymbolKind::Local);
        let local_usages = index.usages_of(&local_sym);
        assert!(local_usages.items.len() >= 4);

        let macros_path = MacroRules::ensure_file(&project).unwrap();
        assert!(macros_path.exists());
        let mut macro_text = std::fs::read_to_string(&macros_path).unwrap();
        macro_text.push_str("\nDECLARE_PACKET(struct 1)\nEND_PACKET()\n");
        std::fs::write(&macros_path, macro_text).unwrap();

        let (new_rules, new_warns) = MacroRules::load(&project).unwrap();
        assert!(new_warns.is_empty(), "매크로 경고 없음 기대: {new_warns:?}");
        index.set_rules(new_rules);
        index.build(|_, _| {});

        let (pkt_line, pkt_col) = find_pos(&cpp_text, "const CS_Login& packet", "CS_Login");
        let lk_pkt = index
            .lookup(&cpp_rel, &cpp_text, pkt_line, pkt_col)
            .unwrap();
        let pkt_sym = match resolve_goto_decision(&lk_pkt, &cpp_rel, pkt_line) {
            GotoDecision::Jump(sym) => sym,
            other => {
                panic!("CS_Login은 Packets.h의 DECLARE_PACKET 줄로 바로 이동해야 함: {other:?}")
            }
        };
        assert_eq!(normalize_rel_path(&pkt_sym.path), "src/net/Packets.h");
        assert!(pkt_sym.from_macro);

        let outline = index.outline(&h_rel, &h_text);
        assert!(outline.iter().any(|i| i.symbol.name == "PacketHandler"));
        let (decl_login_line, _) = find_pos(&h_text, "void OnLogin", "OnLogin");
        let active_ix = active_outline_index(&outline, decl_login_line).unwrap();
        assert_eq!(outline[active_ix].symbol.name, "OnLogin");

        let h_pairs = counterparts(&file_index, &h_rel);
        assert_eq!(
            h_pairs.first().map(|p| normalize_rel_path(p)).as_deref(),
            Some("src/net/PacketHandler.cpp")
        );
        let cpp_pairs = counterparts(&file_index, &cpp_rel);
        assert_eq!(
            cpp_pairs.first().map(|p| normalize_rel_path(p)).as_deref(),
            Some("src/net/PacketHandler.h")
        );

        let repo = ReviewRepo::open(&project).unwrap();
        let loaded = text::load(&project.root().join(&cpp_rel)).unwrap();
        let edited = loaded.text.replace(
            "result.playerId = result.result == 0 ? session_.Id() : 0;",
            "result.playerId = result.result == 0 ? session_.Id() : 0; // 4단계 변경",
        );
        assert_ne!(edited, loaded.text);
        text::save(&project.root().join(&cpp_rel), &edited, &loaded.format).unwrap();
        index.update_file(&cpp_rel);

        let changes = repo.changes().unwrap();
        let patch = repo
            .file_patch(&changes, &cpp_rel, default_diff_options())
            .unwrap();
        let ranges = extract_changed_line_ranges(&patch.patch);
        assert!(!ranges.is_empty());
        let changed_syms = index.symbols_in_lines(&cpp_rel, &edited, &ranges);
        assert!(
            changed_syms
                .iter()
                .any(|s| s.qualified_name() == "PacketHandler::OnLogin"),
            "바뀐 함수에 PacketHandler::OnLogin이 잡혀야 함: {changed_syms:?}"
        );
    }

    #[test]
    fn computes_top_third_scroll_y_for_jumped_lines() {
        use super::compute_target_scroll_y;

        assert_eq!(compute_target_scroll_y(10, 20.0, 600.0, 0.0, false), None);

        assert_eq!(
            compute_target_scroll_y(10, 20.0, 600.0, 0.0, true),
            Some(0.0)
        );

        assert_eq!(
            compute_target_scroll_y(50, 20.0, 600.0, 0.0, false),
            Some(-800.0)
        );

        assert_eq!(
            compute_target_scroll_y(28, 20.0, 600.0, 0.0, false),
            Some(-360.0)
        );

        assert_eq!(
            compute_target_scroll_y(2, 20.0, 600.0, -500.0, false),
            Some(0.0)
        );
    }

    #[test]
    fn validates_plain_middle_click_and_click_tolerance() {
        use gpui_kit::{Modifiers, point, px};

        use super::{is_click_within_tolerance, is_plain_middle_click};

        assert!(is_plain_middle_click(&Modifiers::none()));
        assert!(!is_plain_middle_click(&Modifiers {
            control: true,
            ..Modifiers::none()
        }));
        assert!(!is_plain_middle_click(&Modifiers {
            alt: true,
            ..Modifiers::none()
        }));
        assert!(!is_plain_middle_click(&Modifiers {
            platform: true,
            ..Modifiers::none()
        }));

        let p0 = point(px(100.), px(200.));
        assert!(is_click_within_tolerance(p0, point(px(103.), px(197.))));
        assert!(!is_click_within_tolerance(p0, point(px(105.), px(200.))));
        assert!(!is_click_within_tolerance(p0, point(px(100.), px(204.))));
    }

    #[test]
    fn finds_cursor_identifier_and_whole_word_occurrences() {
        use super::{find_word_occurrences, identifier_at_offset};

        let code = "void Session::Send(int id) { session_id = id; Send(id); }";
        let send_at = code.find("Send").unwrap();
        assert_eq!(identifier_at_offset(code, send_at), Some("Send"));
        assert_eq!(identifier_at_offset(code, send_at + 4), Some("Send"));
        assert_eq!(identifier_at_offset(code, 0), None);
        let id_ranges = find_word_occurrences(code, "id", 100);
        assert_eq!(id_ranges.len(), 3);
        for r in &id_ranges {
            assert_eq!(&code[r.clone()], "id");
        }
    }

    #[test]
    fn computes_function_separator_rows_between_definitions() {
        use std::path::PathBuf;

        use ide_core::symbols::{OutlineItem, Symbol, SymbolKind};

        use super::compute_function_separator_rows;

        let mk = |name: &str, kind: SymbolKind, is_def: bool, line: u32| OutlineItem {
            symbol: Symbol {
                name: name.into(),
                scope: Some("Session".into()),
                kind,
                path: PathBuf::from("src/Session.cpp"),
                line,
                col: 0,
                end_line: line + 5,
                is_definition: is_def,
                from_macro: false,
            },
            depth: 0,
        };

        let syms = vec![
            mk("Session", SymbolKind::Class, true, 5),
            mk("Init", SymbolKind::Method, false, 7),
            mk("Init", SymbolKind::Method, true, 12),
            mk("Send", SymbolKind::Method, true, 25),
            mk("Close", SymbolKind::Function, true, 40),
        ];
        assert_eq!(compute_function_separator_rows(&syms), vec![24, 39]);
    }

    #[test]
    fn maps_file_extensions_to_rider_icon_colors() {
        use std::path::Path;

        use super::file_type_icon;
        use crate::theme::{ICON_HEADER, ICON_OTHER, ICON_SOURCE};

        assert_eq!(file_type_icon(Path::new("net/Session.h")).1, ICON_HEADER);
        assert_eq!(file_type_icon(Path::new("net/Session.hpp")).1, ICON_HEADER);
        assert_eq!(file_type_icon(Path::new("net/Session.cpp")).1, ICON_SOURCE);
        assert_eq!(file_type_icon(Path::new("README.md")).1, ICON_OTHER);
    }

    #[test]
    fn finds_substring_matches_case_sensitive_and_insensitive() {
        use super::find_substring_matches;

        let text = "SendPacket sendpacket 한글검색 SEND";
        let sens = find_substring_matches(text, "Send", false, 100);
        assert_eq!(sens.len(), 1);
        assert_eq!(&text[sens[0].clone()], "Send");

        let insens = find_substring_matches(text, "send", true, 100);
        assert_eq!(insens.len(), 3);
        assert_eq!(&text[insens[0].clone()], "Send");
        assert_eq!(&text[insens[1].clone()], "send");
        assert_eq!(&text[insens[2].clone()], "SEND");

        let kr = find_substring_matches(text, "한글", true, 100);
        assert_eq!(kr.len(), 1);
        assert_eq!(&text[kr[0].clone()], "한글");
    }
}
