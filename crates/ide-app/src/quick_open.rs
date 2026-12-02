//! Rider 스타일 검색·이동 팝업 (`Entity<QuickOpenModal>`).
//!
//! - `⌥⌘J` / `Ctrl+Alt+J` 또는 `⇧ 두 번` / `Shift 두 번`: 어디서나 검색 (파일 + 심볼 + 명령)
//! - `⌥⌘L` / `Ctrl+Alt+L`: 파일로 이동 (`FileIndex::search`)
//! - `⌘,` / `Ctrl+,`: 최근 파일 목록
//! - `⌥⌘;` / `Ctrl+Alt+;`: 심볼로 이동 (`SymbolIndex::search`, `SymbolFilter::All`)
//! - `⌥⌘K` / `Ctrl+Alt+K`: 클래스로 이동 (`SymbolIndex::search`, `SymbolFilter::Types`)
//! - `⌥\` / `Alt+\`: 파일 멤버로 이동 (`SymbolIndex::outline`)

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{prelude::*, *};
use ide_core::project::FileIndex;
use ide_core::symbols::{OutlineItem, Symbol, SymbolFilter, SymbolIndex, SymbolMatch};

use crate::keymap::{self, ShortcutId};
use crate::symbols_ui::{active_outline_index, format_short_location, symbol_kind_visual};
use crate::theme::*;

const FILE_RESULT_LIMIT: usize = 50;
const SYMBOL_RESULT_LIMIT: usize = 50;
const EVERYWHERE_FILE_LIMIT: usize = 15;
const EVERYWHERE_SYMBOL_LIMIT: usize = 25;
/// 입력할 때마다 넓은 심볼 검색이 겹치지 않도록 기다리는 디바운스 시간.
const SYMBOL_SEARCH_DEBOUNCE: Duration = Duration::from_millis(60);

/// 팝업 모드.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickOpenMode {
    SearchEverywhere,
    GoToFile,
    RecentFiles,
    GoToSymbol,
    GoToClass,
    FileStructure,
}

impl QuickOpenMode {
    fn title(self) -> &'static str {
        match self {
            QuickOpenMode::SearchEverywhere => "어디서나 검색",
            QuickOpenMode::GoToFile => "파일로 이동",
            QuickOpenMode::RecentFiles => "최근 파일",
            QuickOpenMode::GoToSymbol => "심볼로 이동",
            QuickOpenMode::GoToClass => "클래스로 이동",
            QuickOpenMode::FileStructure => "파일 멤버로 이동",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            QuickOpenMode::SearchEverywhere => "파일, 심볼, 명령 검색 (예: 매크로 목록 열기)…",
            QuickOpenMode::GoToFile => "파일 경로 또는 이름 입력…",
            QuickOpenMode::RecentFiles => "최근 연 파일 거르기…",
            QuickOpenMode::GoToSymbol => "함수·클래스·변수·매크로 이름 검색…",
            QuickOpenMode::GoToClass => "클래스·구조체·열거형·타입 별칭 검색…",
            QuickOpenMode::FileStructure => "이 파일의 멤버 이름 거르기…",
        }
    }

    fn shortcut(self) -> ShortcutId {
        match self {
            QuickOpenMode::SearchEverywhere => ShortcutId::SearchEverywhere,
            QuickOpenMode::GoToFile => ShortcutId::GoToFile,
            QuickOpenMode::RecentFiles => ShortcutId::RecentFiles,
            QuickOpenMode::GoToSymbol => ShortcutId::GoToSymbol,
            QuickOpenMode::GoToClass => ShortcutId::GoToClass,
            QuickOpenMode::FileStructure => ShortcutId::FileStructurePopup,
        }
    }
}

/// 어디서나 검색에서 실행할 수 있는 IDE 명령.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickCommand {
    OpenProject,
    OpenFolder,
    OpenMacroRules,
    RebuildSymbols,
    SwitchHeaderSource,
    ShowOutgoingCalls,
    ToggleClangd,
    SetClangdPath,
    RestartClangd,
    BuildSolution,
    BuildCurrentProject,
    RebuildSolution,
    CleanSolution,
    CancelBuild,
    OpenBuildSettings,
}

struct CommandSpec {
    command: QuickCommand,
    label: &'static str,
    detail: &'static str,
    keywords: &'static str,
    icon: IconName,
    shortcut: Option<ShortcutId>,
}

const QUICK_COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        command: QuickCommand::OpenProject,
        label: "열기…",
        detail: "솔루션(.sln) 파일이나 프로젝트 폴더를 열어요",
        keywords: "열기 솔루션 프로젝트 open solution sln project",
        icon: IconName::FolderOpen,
        shortcut: Some(ShortcutId::OpenProject),
    },
    CommandSpec {
        command: QuickCommand::OpenFolder,
        label: "폴더 열기…",
        detail: "프로젝트 폴더를 직접 골라 열어요",
        keywords: "폴더 열기 디렉토리 open folder directory",
        icon: IconName::Folder,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::BuildSolution,
        label: "솔루션 빌드",
        detail: "저장 안 한 파일을 먼저 저장하고 현재 솔루션을 빌드해요",
        keywords: "솔루션 빌드 build solution msbuild",
        icon: IconName::Hammer,
        shortcut: Some(ShortcutId::BuildSolution),
    },
    CommandSpec {
        command: QuickCommand::BuildCurrentProject,
        label: "현재 프로젝트 빌드",
        detail: "열린 파일 또는 선택한 프로젝트만 빌드해요",
        keywords: "현재 프로젝트 빌드 build project",
        icon: IconName::Hammer,
        shortcut: Some(ShortcutId::BuildCurrentProject),
    },
    CommandSpec {
        command: QuickCommand::RebuildSolution,
        label: "솔루션 다시 빌드",
        detail: "솔루션 전체를 처음부터 다시 빌드해요 (Rebuild)",
        keywords: "솔루션 다시 빌드 rebuild solution",
        icon: IconName::RefreshCw,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::CleanSolution,
        label: "솔루션 정리",
        detail: "솔루션 빌드 중간 결과물을 지워요 (Clean)",
        keywords: "솔루션 정리 clean solution",
        icon: IconName::Trash,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::CancelBuild,
        label: "빌드 멈춤",
        detail: "실행 중인 MSBuild 빌드를 즉시 중단해요",
        keywords: "빌드 멈춤 중지 취소 cancel stop build",
        icon: IconName::Square,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::OpenBuildSettings,
        label: "빌드 설정 열기",
        detail: ".ide/build.json 열기 (도구 집합 지정·추가 인자 편집)",
        keywords: "빌드 설정 열기 build.json toolset settings",
        icon: IconName::SlidersHorizontal,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::OpenMacroRules,
        label: "매크로 목록 열기",
        detail: ".ide/macros.txt 열기 (저장하면 심볼을 다시 색인해요)",
        keywords: "매크로 목록 열기 macro macros.txt ignore",
        icon: IconName::SlidersHorizontal,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::RebuildSymbols,
        label: "심볼 다시 색인",
        detail: "프로젝트 전체 C/C++ 심볼 색인을 처음부터 다시 만들어요",
        keywords: "심볼 다시 색인 rebuild reindex symbols",
        icon: IconName::RefreshCw,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::SwitchHeaderSource,
        label: "헤더↔소스 전환",
        detail: "현재 파일의 짝 헤더/소스 파일로 전환해요",
        keywords: "헤더 소스 전환 switch header source cpp h",
        icon: IconName::ArrowLeftRight,
        shortcut: Some(ShortcutId::SwitchHeaderSource),
    },
    CommandSpec {
        command: QuickCommand::ShowOutgoingCalls,
        label: "부르는 대상",
        detail: "현재 함수가 부르는 함수 목록을 정밀 탐색(clangd)으로 보여 줘요",
        keywords: "부르는 대상 호출 outgoing calls call hierarchy",
        icon: IconName::PhoneOutgoing,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::ToggleClangd,
        label: "정밀 탐색 켜기/끄기",
        detail: "clangd 기반 C/C++ 정밀 탐색을 켜거나 꺼요",
        keywords: "정밀 탐색 켜기 끄기 clangd toggle enable disable",
        icon: IconName::Crosshair,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::SetClangdPath,
        label: "clangd 경로 지정…",
        detail: "직접 설치한 clangd 실행 파일 경로를 지정해요",
        keywords: "clangd 경로 지정 path binary executable",
        icon: IconName::FolderOpen,
        shortcut: None,
    },
    CommandSpec {
        command: QuickCommand::RestartClangd,
        label: "정밀 탐색 다시 시작",
        detail: "컴파일 명령을 다시 만들고 clangd를 재시작해요",
        keywords: "정밀 탐색 다시 시작 clangd restart compdb",
        icon: IconName::RefreshCw,
        shortcut: None,
    },
];

/// 팝업에서 워크벤치로 알리는 이벤트.
pub enum QuickOpenEvent {
    SelectFile(PathBuf),
    SelectLocation { path: PathBuf, line: u32, col: u32 },
    RunCommand(QuickCommand),
    Close,
}

/// 팝업이 열릴 때 받아 가는 초기 컨텍스트.
pub struct QuickOpenInit {
    pub mode: QuickOpenMode,
    pub project_root: Option<PathBuf>,
    pub file_index: Option<Arc<FileIndex>>,
    pub file_indexing: bool,
    pub symbol_index: Option<SymbolIndex>,
    pub symbol_indexing: bool,
    pub recent_files: Vec<PathBuf>,
    pub outline_items: Vec<OutlineItem>,
    pub outline_file_name: Option<String>,
    pub cursor_line: u32,
}

#[derive(Debug, Clone)]
enum QuickEntry {
    File {
        full_path: PathBuf,
        display_path: String,
        indices: Vec<usize>,
    },
    Symbol {
        symbol: Symbol,
        display_name: String,
        indices: Vec<usize>,
        depth: u32,
        show_file: bool,
    },
    Command {
        command: QuickCommand,
        label: &'static str,
        detail: &'static str,
        icon: IconName,
        shortcut: Option<ShortcutId>,
        indices: Vec<usize>,
    },
}

/// 목록 화면에서 섹션 구분선과 함께 그릴 항목.
enum DisplayRow {
    SectionHeader(&'static str),
    Entry(usize),
}

/// 화면 중앙 상단에 떠 있는 검색 팝업.
pub struct QuickOpenModal {
    mode: QuickOpenMode,
    input: Entity<InputState>,
    project_root: Option<PathBuf>,
    file_index: Option<Arc<FileIndex>>,
    file_indexing: bool,
    symbol_index: Option<SymbolIndex>,
    symbol_indexing: bool,
    recent_files: Vec<PathBuf>,
    outline_items: Vec<OutlineItem>,
    outline_file_name: Option<String>,
    cursor_line: u32,
    /// 최신 비동기 심볼 검색 세대 번호.
    search_generation: u64,
    searching_symbols: bool,
    /// 비동기 `SymbolIndex::search`의 최신 결과 캐시.
    symbol_matches: Vec<SymbolMatch>,
    /// 현재 화면에 표시 중인 합쳐진 결과 목록.
    entries: Vec<QuickEntry>,
    /// `SearchEverywhere`에서 파일·심볼·명령 섹션 헤더를 끼운 표시 행.
    display_rows: Vec<DisplayRow>,
    selected: usize,
    scroll_handle: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<QuickOpenEvent> for QuickOpenModal {}

impl QuickOpenModal {
    pub fn new(init: QuickOpenInit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mode = init.mode;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(mode.placeholder()));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.refresh_results(true, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.confirm_selected(cx);
                }
                _ => {}
            },
        );

        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);

        let mut modal = Self {
            mode,
            input,
            project_root: init.project_root,
            file_index: init.file_index,
            file_indexing: init.file_indexing,
            symbol_index: init.symbol_index,
            symbol_indexing: init.symbol_indexing,
            recent_files: init.recent_files,
            outline_items: init.outline_items,
            outline_file_name: init.outline_file_name,
            cursor_line: init.cursor_line,
            search_generation: 0,
            searching_symbols: false,
            symbol_matches: Vec::new(),
            entries: Vec::new(),
            display_rows: Vec::new(),
            selected: 0,
            scroll_handle: ScrollHandle::new(),
            _subscriptions: vec![sub],
        };
        modal.refresh_results(false, cx);
        modal
    }

    /// 현재 모드를 돌려준다 (같은 단축키를 다시 누르면 닫는 토글에 사용).
    pub fn mode(&self) -> QuickOpenMode {
        self.mode
    }

    /// 현재 검색 입력창이 IME 조합 중인지 확인한다.
    pub fn is_composing(&self, cx: &App) -> bool {
        self.input.read(cx).is_composing()
    }

    /// 백그라운드 `scan_files`가 끝나면 파일 색인을 주입하고 결과를 즉시 갱신한다.
    pub fn set_index(&mut self, index: Arc<FileIndex>, cx: &mut Context<Self>) {
        self.file_index = Some(index);
        self.file_indexing = false;
        self.refresh_results(false, cx);
        cx.notify();
    }

    /// 백그라운드 심볼 색인 상태가 바뀌면 갱신한다.
    pub fn set_symbol_indexing(
        &mut self,
        symbol_index: Option<SymbolIndex>,
        indexing: bool,
        cx: &mut Context<Self>,
    ) {
        self.symbol_index = symbol_index;
        self.symbol_indexing = indexing;
        if matches!(
            self.mode,
            QuickOpenMode::SearchEverywhere | QuickOpenMode::GoToSymbol | QuickOpenMode::GoToClass
        ) {
            self.refresh_results(false, cx);
        }
        cx.notify();
    }

    /// 비동기로 계산된 파일 구조(`outline`)를 주입한다 (`FileStructure` 모드용).
    pub fn set_outline_items(&mut self, items: Vec<OutlineItem>, cx: &mut Context<Self>) {
        self.outline_items = items;
        if self.mode == QuickOpenMode::FileStructure {
            self.refresh_results(false, cx);
            cx.notify();
        }
    }

    fn refresh_results(&mut self, debounce_symbols: bool, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        match self.mode {
            QuickOpenMode::GoToSymbol | QuickOpenMode::GoToClass => {
                let filter = if self.mode == QuickOpenMode::GoToClass {
                    SymbolFilter::Types
                } else {
                    SymbolFilter::All
                };
                self.spawn_symbol_search(query, filter, SYMBOL_RESULT_LIMIT, debounce_symbols, cx);
            }
            QuickOpenMode::SearchEverywhere => {
                self.rebuild_entries(&query);
                if query.trim().is_empty() {
                    self.search_generation = self.search_generation.wrapping_add(1);
                    self.searching_symbols = false;
                    self.symbol_matches.clear();
                    self.rebuild_entries(&query);
                } else {
                    self.spawn_symbol_search(
                        query,
                        SymbolFilter::All,
                        EVERYWHERE_SYMBOL_LIMIT,
                        debounce_symbols,
                        cx,
                    );
                }
            }
            QuickOpenMode::GoToFile | QuickOpenMode::RecentFiles | QuickOpenMode::FileStructure => {
                self.rebuild_entries(&query);
            }
        }
    }

    fn spawn_symbol_search(
        &mut self,
        query: String,
        filter: SymbolFilter,
        limit: usize,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        self.search_generation = self.search_generation.wrapping_add(1);
        let search_gen = self.search_generation;
        let Some(index) = self.symbol_index.clone() else {
            self.searching_symbols = false;
            self.symbol_matches.clear();
            self.rebuild_entries(&query);
            return;
        };
        self.searching_symbols = true;
        let q_for_bg = query.clone();
        cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor().timer(SYMBOL_SEARCH_DEBOUNCE).await;
                let still_current = this
                    .read_with(cx, |modal, _| modal.search_generation == search_gen)
                    .unwrap_or(false);
                if !still_current {
                    return;
                }
            }
            let matches = cx
                .background_executor()
                .spawn(async move { index.search(&q_for_bg, filter, limit) })
                .await;
            let _ = this.update(cx, |modal, cx| {
                if modal.search_generation != search_gen {
                    return;
                }
                modal.searching_symbols = false;
                modal.symbol_matches = matches;
                let latest_q = modal.input.read(cx).value().to_string();
                modal.rebuild_entries(&latest_q);
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild_entries(&mut self, query: &str) {
        self.entries.clear();
        self.display_rows.clear();

        match self.mode {
            QuickOpenMode::RecentFiles => {
                for (full_path, display_path, indices) in
                    filter_recent_files(&self.recent_files, self.project_root.as_deref(), query)
                {
                    let idx = self.entries.len();
                    self.entries.push(QuickEntry::File {
                        full_path,
                        display_path,
                        indices,
                    });
                    self.display_rows.push(DisplayRow::Entry(idx));
                }
                self.selected = 0;
            }
            QuickOpenMode::GoToFile => {
                self.push_file_entries(query, FILE_RESULT_LIMIT, false);
                self.selected = 0;
            }
            QuickOpenMode::GoToSymbol | QuickOpenMode::GoToClass => {
                for m in &self.symbol_matches {
                    let idx = self.entries.len();
                    self.entries.push(QuickEntry::Symbol {
                        display_name: m.symbol.qualified_name(),
                        symbol: m.symbol.clone(),
                        indices: m.indices.clone(),
                        depth: 0,
                        show_file: true,
                    });
                    self.display_rows.push(DisplayRow::Entry(idx));
                }
                self.selected = 0;
            }
            QuickOpenMode::FileStructure => {
                let filtered = filter_outline_items(&self.outline_items, query);
                let empty_query = query.trim().is_empty();
                for (item, indices) in &filtered {
                    let idx = self.entries.len();
                    let display_name = if empty_query && item.depth > 0 {
                        item.symbol.name.clone()
                    } else {
                        item.symbol.qualified_name()
                    };
                    self.entries.push(QuickEntry::Symbol {
                        symbol: item.symbol.clone(),
                        display_name,
                        indices: indices.clone(),
                        depth: if empty_query { item.depth } else { 0 },
                        show_file: false,
                    });
                    self.display_rows.push(DisplayRow::Entry(idx));
                }
                self.selected = if empty_query {
                    active_outline_index(&self.outline_items, self.cursor_line).unwrap_or(0)
                } else {
                    0
                };
            }
            QuickOpenMode::SearchEverywhere => {
                // 1) 파일 섹션
                self.push_file_entries(query, EVERYWHERE_FILE_LIMIT, true);

                // 2) 심볼 섹션 (파일 아래에 묶음)
                if !self.symbol_matches.is_empty() {
                    self.display_rows.push(DisplayRow::SectionHeader("심볼"));
                    for m in &self.symbol_matches {
                        let idx = self.entries.len();
                        self.entries.push(QuickEntry::Symbol {
                            display_name: m.symbol.qualified_name(),
                            symbol: m.symbol.clone(),
                            indices: m.indices.clone(),
                            depth: 0,
                            show_file: true,
                        });
                        self.display_rows.push(DisplayRow::Entry(idx));
                    }
                }

                // 3) 명령 섹션 ("매크로 목록 열기" 등)
                let matched_cmds = filter_commands(query);
                if !matched_cmds.is_empty() {
                    self.display_rows.push(DisplayRow::SectionHeader("명령"));
                    for (spec, indices) in matched_cmds {
                        let idx = self.entries.len();
                        self.entries.push(QuickEntry::Command {
                            command: spec.command,
                            label: spec.label,
                            detail: spec.detail,
                            icon: spec.icon,
                            shortcut: spec.shortcut,
                            indices,
                        });
                        self.display_rows.push(DisplayRow::Entry(idx));
                    }
                }

                self.selected = 0;
            }
        }

        if !self.entries.is_empty() {
            self.selected = self.selected.min(self.entries.len() - 1);
            self.scroll_selected_into_view();
        }
    }

    fn scroll_selected_into_view(&self) {
        if let Some(child_ix) = selected_scroll_child_index(&self.display_rows, self.selected) {
            self.scroll_handle.scroll_to_item(child_ix);
        }
    }

    fn push_file_entries(&mut self, query: &str, limit: usize, with_section_header: bool) {
        let (Some(index), Some(root)) = (&self.file_index, &self.project_root) else {
            return;
        };
        let matches = index.search(query, limit);
        if matches.is_empty() {
            return;
        }
        if with_section_header {
            self.display_rows.push(DisplayRow::SectionHeader("파일"));
        }
        for m in matches {
            let full_path = if m.path.is_absolute() {
                m.path.clone()
            } else {
                root.join(&m.path)
            };
            let display_path = m.path.to_string_lossy().replace('\\', "/");
            let idx = self.entries.len();
            self.entries.push(QuickEntry::File {
                full_path,
                display_path,
                indices: m.indices,
            });
            self.display_rows.push(DisplayRow::Entry(idx));
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.entries.len();
        if len == 0 {
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
        self.selected = next;
        self.scroll_selected_into_view();
        cx.notify();
    }

    fn confirm_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get(ix) else {
            return;
        };
        match entry {
            QuickEntry::File { full_path, .. } => {
                cx.emit(QuickOpenEvent::SelectFile(full_path.clone()));
            }
            QuickEntry::Symbol { symbol, .. } => {
                cx.emit(QuickOpenEvent::SelectLocation {
                    path: symbol.path.clone(),
                    line: symbol.line,
                    col: symbol.col,
                });
            }
            QuickEntry::Command { command, .. } => {
                cx.emit(QuickOpenEvent::RunCommand(*command));
            }
        }
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        self.confirm_index(self.selected, cx);
    }

    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // IME 조합 중에는 Esc/방향키를 입력기에 넘긴다.
        if self.is_composing(cx) {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" => {
                self.move_selection(-1, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.move_selection(1, cx);
                cx.stop_propagation();
            }
            "escape" => {
                cx.emit(QuickOpenEvent::Close);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn empty_hint(&self) -> &'static str {
        match self.mode {
            QuickOpenMode::RecentFiles => "최근 연 파일이 없어요",
            QuickOpenMode::FileStructure => {
                if self.outline_file_name.is_none() {
                    "열린 C/C++ 파일이 없어요"
                } else {
                    "일치하는 멤버가 없어요"
                }
            }
            QuickOpenMode::GoToSymbol | QuickOpenMode::GoToClass => {
                if self.project_root.is_none() {
                    "먼저 프로젝트 폴더를 열어 주세요"
                } else if self.searching_symbols || self.symbol_indexing {
                    "심볼을 색인하는 중…"
                } else {
                    "일치하는 심볼이 없어요"
                }
            }
            QuickOpenMode::GoToFile => {
                if self.project_root.is_none() {
                    "먼저 프로젝트 폴더를 열어 주세요"
                } else if self.file_indexing && self.file_index.is_none() {
                    "프로젝트 파일을 색인하는 중…"
                } else {
                    "일치하는 파일이 없어요"
                }
            }
            QuickOpenMode::SearchEverywhere => {
                if self.project_root.is_none() {
                    "먼저 프로젝트 폴더를 열어 주세요"
                } else {
                    "일치하는 파일·심볼·명령이 없어요"
                }
            }
        }
    }

    fn render_entry(&self, ix: usize, entry: &QuickEntry, cx: &mut Context<Self>) -> Stateful<Div> {
        let is_selected = ix == self.selected;
        match entry {
            QuickEntry::File {
                display_path,
                indices,
                ..
            } => {
                let spans = split_highlighted_spans(display_path, indices);
                div()
                    .id(("quick-open-row", ix))
                    .flex_shrink_0()
                    .h(px(28.))
                    .mx_1()
                    .px_2p5()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                    .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_index(ix, cx);
                    }))
                    .child(
                        Icon::new(IconName::FileCode)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(MUTED)),
                    )
                    .child(render_highlighted_spans(spans))
            }
            QuickEntry::Symbol {
                symbol,
                display_name,
                indices,
                depth,
                show_file,
            } => {
                let (icon, color) = symbol_kind_visual(symbol.kind);
                let spans = split_highlighted_spans(display_name, indices);
                let loc = if *show_file {
                    format_short_location(&symbol.path, symbol.line)
                } else {
                    format!("L{}", symbol.line)
                };
                let left_pad = px(10. + ((*depth).min(8) as f32) * 14.);

                div()
                    .id(("quick-open-row", ix))
                    .flex_shrink_0()
                    .h(px(28.))
                    .mx_1()
                    .pl(left_pad)
                    .pr_2p5()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                    .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_index(ix, cx);
                    }))
                    .child(
                        Icon::new(icon)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(color)),
                    )
                    .child(render_highlighted_spans(spans))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded(px(3.))
                            .bg(rgb(EDITOR_BG))
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child(symbol.kind.label()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child(loc),
                    )
            }
            QuickEntry::Command {
                label,
                detail,
                icon,
                shortcut,
                indices,
                ..
            } => {
                let spans = split_highlighted_spans(label, indices);
                div()
                    .id(("quick-open-row", ix))
                    .flex_shrink_0()
                    .h(px(28.))
                    .mx_1()
                    .px_2p5()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                    .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_index(ix, cx);
                    }))
                    .child(
                        Icon::new(*icon)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(INFO)),
                    )
                    .child(render_highlighted_spans(spans))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child(*detail),
                    )
                    .when_some(*shortcut, |d, id| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded(px(3.))
                                .bg(rgb(EDITOR_BG))
                                .text_size(px(10.))
                                .text_color(rgb(MUTED))
                                .child(keymap::display(id)),
                        )
                    })
            }
        }
    }
}

impl Render for QuickOpenModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode_badge = keymap::display(self.mode.shortcut());
        let status_tag: Option<&'static str> = match self.mode {
            QuickOpenMode::GoToFile if self.file_indexing => Some("파일 색인 중…"),
            QuickOpenMode::GoToSymbol | QuickOpenMode::GoToClass if self.symbol_indexing => {
                Some("심볼 색인 중… (부분 결과)")
            }
            QuickOpenMode::SearchEverywhere if self.file_indexing || self.symbol_indexing => {
                Some("색인 중…")
            }
            _ => None,
        };
        let header_title = if self.mode == QuickOpenMode::FileStructure {
            match &self.outline_file_name {
                Some(name) => format!("{} · {name}", self.mode.title()),
                None => self.mode.title().to_string(),
            }
        } else {
            self.mode.title().to_string()
        };

        div()
            .id("quick-open-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x00000066))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.emit(QuickOpenEvent::Close);
                }),
            )
            .child(
                div()
                    .id("quick-open-card")
                    .w(px(640.))
                    .max_h(px(480.))
                    .bg(rgb(PANEL_BG))
                    .border_1()
                    .border_color(rgb(SELECTED_BG))
                    .rounded(px(8.))
                    .shadow_lg()
                    .occlude()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child(header_title),
                            )
                            .when_some(status_tag, |d, tag| {
                                d.child(
                                    div()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(MUTED))
                                        .child(tag),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(SUBTLE))
                                    .child(mode_badge),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Search).size_4().text_color(rgb(MUTED)))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.input).appearance(false).bordered(false),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("quick-open-list")
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .py_1()
                            .when(self.entries.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .px_4()
                                        .py_6()
                                        .flex()
                                        .justify_center()
                                        .text_color(rgb(MUTED))
                                        .child(self.empty_hint()),
                                )
                            })
                            .when(!self.entries.is_empty(), |d| {
                                d.children(self.display_rows.iter().map(|row| {
                                    match row {
                                        DisplayRow::SectionHeader(title) => div()
                                            .flex_shrink_0()
                                            .px_3()
                                            .pt_1p5()
                                            .pb_0p5()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(SUBTLE))
                                            .child(*title)
                                            .into_any_element(),
                                        DisplayRow::Entry(ix) => self
                                            .render_entry(*ix, &self.entries[*ix], cx)
                                            .into_any_element(),
                                    }
                                }))
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_3()
                            .py_1()
                            .border_t_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child("↑↓ 이동")
                            .child("Enter 열기")
                            .child("Esc 닫기"),
                    ),
            )
    }
}

/// `ScrollHandle::scroll_to_item`에 넘길 직계 자식 인덱스를 계산한다 (`SectionHeader` 건너뜀).
fn selected_scroll_child_index(display_rows: &[DisplayRow], selected: usize) -> Option<usize> {
    display_rows
        .iter()
        .position(|row| matches!(row, DisplayRow::Entry(ix) if *ix == selected))
}

fn render_highlighted_spans(spans: Vec<(String, bool)>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .flex()
        .items_center()
        .children(spans.into_iter().map(|(text, matched)| {
            div()
                .when(matched, |d| {
                    d.text_color(rgb(LINK)).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!matched, |d| d.text_color(rgb(TEXT)))
                .child(text)
        }))
}

/// 상대 경로 문자열을 `indices`(char 위치)에 따라 (조각, 강조 여부) 쌍으로 나눈다.
fn split_highlighted_spans(text: &str, indices: &[usize]) -> Vec<(String, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    if indices.is_empty() {
        return vec![(text.to_string(), false)];
    }

    let mut out = Vec::new();
    let mut buf = String::new();
    let mut cur_matched = false;
    let mut idx_pos = 0usize;

    for (char_ix, ch) in text.chars().enumerate() {
        while idx_pos < indices.len() && indices[idx_pos] < char_ix {
            idx_pos += 1;
        }
        let matched = idx_pos < indices.len() && indices[idx_pos] == char_ix;
        if matched != cur_matched && !buf.is_empty() {
            out.push((std::mem::take(&mut buf), cur_matched));
        }
        cur_matched = matched;
        buf.push(ch);
    }
    if !buf.is_empty() {
        out.push((buf, cur_matched));
    }
    out
}

/// 대소문자 무시 부분 수열 매칭. 맞은 char 인덱스를 돌려준다.
fn subsequence_match(haystack: &str, query: &str) -> Option<Vec<usize>> {
    let q: Vec<char> = query.trim().to_lowercase().chars().collect();
    if q.is_empty() {
        return Some(Vec::new());
    }
    let lower_chars: Vec<char> = haystack.to_lowercase().chars().collect();
    let mut indices = Vec::with_capacity(q.len());
    let mut search_from = 0;
    for &qc in &q {
        let found = lower_chars[search_from..]
            .iter()
            .position(|&c| c == qc)
            .map(|off| search_from + off)?;
        indices.push(found);
        search_from = found + 1;
    }
    Some(indices)
}

/// 최근 연 파일 목록을 대소문자 무시 부분 일치로 거른다.
fn filter_recent_files(
    recent: &[PathBuf],
    project_root: Option<&Path>,
    query: &str,
) -> Vec<(PathBuf, String, Vec<usize>)> {
    recent
        .iter()
        .filter_map(|full| {
            let display_path = match project_root.and_then(|r| full.strip_prefix(r).ok()) {
                Some(rel) => rel.to_string_lossy().replace('\\', "/"),
                None => full.to_string_lossy().replace('\\', "/"),
            };
            let indices = subsequence_match(&display_path, query)?;
            Some((full.clone(), display_path, indices))
        })
        .collect()
}

/// 파일 멤버 목록(`OutlineItem`)을 검색어로 거른다.
fn filter_outline_items(items: &[OutlineItem], query: &str) -> Vec<(OutlineItem, Vec<usize>)> {
    if query.trim().is_empty() {
        return items.iter().cloned().map(|i| (i, Vec::new())).collect();
    }
    items
        .iter()
        .filter_map(|item| {
            let qname = item.symbol.qualified_name();
            let indices = subsequence_match(&qname, query)?;
            Some((item.clone(), indices))
        })
        .collect()
}

/// 어디서나 검색의 IDE 명령 목록을 검색어로 거른다.
/// 빈 검색어일 때도 주요 명령을 아래에 보여 주어 "매크로 목록 열기"에 바로 접근할 수 있다.
fn filter_commands(query: &str) -> Vec<(&'static CommandSpec, Vec<usize>)> {
    let trimmed = query.trim().trim_start_matches('>').trim();
    if trimmed.is_empty() {
        return QUICK_COMMANDS
            .iter()
            .map(|spec| (spec, Vec::new()))
            .collect();
    }
    QUICK_COMMANDS
        .iter()
        .filter_map(|spec| {
            if let Some(indices) = subsequence_match(spec.label, trimmed) {
                return Some((spec, indices));
            }
            if subsequence_match(spec.keywords, trimmed).is_some() {
                return Some((spec, Vec::new()));
            }
            None
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use ide_core::symbols::{OutlineItem, Symbol, SymbolKind};

    use super::{
        DisplayRow, QuickCommand, filter_commands, filter_outline_items, filter_recent_files,
        selected_scroll_child_index, split_highlighted_spans,
    };

    #[test]
    fn splits_korean_and_ascii_highlight_spans() {
        let spans = split_highlighted_spans("src/한글/Session.cpp", &[4, 5, 7, 10]);
        assert_eq!(
            spans,
            vec![
                ("src/".into(), false),
                ("한글".into(), true),
                ("/".into(), false),
                ("S".into(), true),
                ("es".into(), false),
                ("s".into(), true),
                ("ion.cpp".into(), false),
            ]
        );
        assert_eq!(
            split_highlighted_spans("abc", &[99]),
            vec![("abc".into(), false)]
        );
    }

    #[test]
    fn filters_recent_files_by_subsequence() {
        let root = Path::new("/proj");
        let recent = vec![
            root.join("src/net/Session.cpp"),
            root.join("src/game/Player.h"),
        ];
        let items = filter_recent_files(&recent, Some(root), "snc");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].1, "src/net/Session.cpp");
        assert_eq!(items[0].2.len(), 3);
    }

    #[test]
    fn filters_commands_in_korean_and_english() {
        let ko = filter_commands("매크로");
        assert_eq!(ko.len(), 1);
        assert_eq!(ko[0].0.command, QuickCommand::OpenMacroRules);

        let en = filter_commands("macro");
        assert_eq!(en.len(), 1);
        assert_eq!(en[0].0.command, QuickCommand::OpenMacroRules);

        let folder = filter_commands("폴더 열기");
        assert!(
            folder
                .iter()
                .any(|(c, _)| c.command == QuickCommand::OpenFolder)
        );

        assert!(
            filter_commands("부르는 대상")
                .iter()
                .any(|(c, _)| c.command == QuickCommand::ShowOutgoingCalls)
        );
        assert!(
            filter_commands("정밀 탐색 켜기")
                .iter()
                .any(|(c, _)| c.command == QuickCommand::ToggleClangd)
        );
        assert!(
            filter_commands("clangd 경로")
                .iter()
                .any(|(c, _)| c.command == QuickCommand::SetClangdPath)
        );
        assert!(
            filter_commands("정밀 탐색 다시 시작")
                .iter()
                .any(|(c, _)| c.command == QuickCommand::RestartClangd)
        );
    }

    #[test]
    fn filters_outline_items_for_file_structure_popup() {
        let items = vec![
            OutlineItem {
                symbol: Symbol {
                    name: "PacketHandler".into(),
                    scope: None,
                    kind: SymbolKind::Class,
                    path: PathBuf::from("src/net/PacketHandler.h"),
                    line: 5,
                    col: 6,
                    end_line: 40,
                    is_definition: true,
                    from_macro: false,
                },
                depth: 0,
            },
            OutlineItem {
                symbol: Symbol {
                    name: "OnLogin".into(),
                    scope: Some("PacketHandler".into()),
                    kind: SymbolKind::Method,
                    path: PathBuf::from("src/net/PacketHandler.h"),
                    line: 12,
                    col: 10,
                    end_line: 12,
                    is_definition: false,
                    from_macro: false,
                },
                depth: 1,
            },
        ];

        let filtered = filter_outline_items(&items, "onl");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0.symbol.name, "OnLogin");
    }

    #[test]
    fn maps_selected_entry_to_scroll_child_index_skipping_section_headers() {
        let rows = vec![
            DisplayRow::SectionHeader("파일"),
            DisplayRow::Entry(0),
            DisplayRow::Entry(1),
            DisplayRow::SectionHeader("심볼"),
            DisplayRow::Entry(2),
            DisplayRow::SectionHeader("명령"),
            DisplayRow::Entry(3),
        ];
        assert_eq!(selected_scroll_child_index(&rows, 0), Some(1));
        assert_eq!(selected_scroll_child_index(&rows, 1), Some(2));
        assert_eq!(selected_scroll_child_index(&rows, 2), Some(4));
        assert_eq!(selected_scroll_child_index(&rows, 3), Some(6));
        assert_eq!(selected_scroll_child_index(&rows, 4), None);
    }
}
