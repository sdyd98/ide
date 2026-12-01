// Windows 배포 빌드에서는 콘솔 창 없이 GUI 앱으로 실행한다. (디버그 빌드는 로그를 보려고 콘솔 유지)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! IDE 작업 창. 배치는 Rider New UI를 따른다 (docs/plan.md 3-8):
//! 위 툴바 / 왼쪽·오른쪽 도구 창 막대 / 크기 조절 가능한 도구 창 / 가운데 에디터 / 아래 도구 창 / 상태바.

mod agents;
mod changes_panel;
mod editor;
mod find_panel;
mod keymap;
mod nav_history;
mod note_decorations;
mod notes_panel;
mod problems_panel;
mod project_tree;
mod quick_open;
mod structure_panel;
mod symbol_popup;
mod symbols_ui;
mod syntax;
mod theme;
mod watch_bridge;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, TitleBar};
use gpui_kit::{prelude::*, *};
use herdr_client::Client as HerdrClient;
use ide_core::buildfiles::{self, BuildFileIssue};
use ide_core::notes::{Note, NoteStatus, NoteStore, PreparedSend};
use ide_core::project::{FileIndex, Project};
use ide_core::review::{ChangeSet, DiffOptions, FileChange, ReviewRepo};
use ide_core::symbols::{self, MacroRules, Symbol, SymbolIndex};
use ide_core::text;
use ide_core::watch::{FileEvent, ProjectWatcher};

use agents::{AgentsPanel, AgentsPanelEvent};
use changes_panel::{ChangesPanel, ChangesPanelEvent, default_diff_options};
use editor::{ActiveTabStatus, EditorWorkspace, EditorWorkspaceEvent};
use find_panel::{FindPanel, FindPanelEvent, FindViewMode};
use keymap::{
    AddNote, CloseTab, DoubleShiftTracker, FileStructurePopup, FindUsages, FocusEditor, GoToClass,
    GoToDefinition, GoToFile, GoToSymbol, LocateCurrentFile, NavigateBack, NavigateForward,
    OpenMacroRules, OpenProject, RecentFiles, SaveFile, SearchEverywhere, ShortcutId,
    ShowIncomingCalls, ShowUsages, SwitchHeaderSource, ToggleFindPanel, ToggleProjectPanel,
    ToggleStructurePanel,
};
use nav_history::{NavHistory, NavLocation};
use notes_panel::{NotesPanel, NotesPanelEvent};
use problems_panel::{ProblemsPanel, ProblemsPanelEvent};
use project_tree::{ProjectPanel, ProjectPanelEvent};
use quick_open::{QuickCommand, QuickOpenEvent, QuickOpenInit, QuickOpenModal, QuickOpenMode};
use structure_panel::{StructurePanel, StructurePanelEvent};
use symbol_popup::{SymbolPopup, SymbolPopupEvent, SymbolPopupKind, UsageFollowUp};
use symbols_ui::{
    GotoDecision, dedup_targets_preferring_definitions, find_outline_symbol_at,
    resolve_goto_decision,
};
use theme::*;

// 기본 아이콘 묶음에 없는 Lucide 아이콘만 골라서 넣는다 (gpui-kit-assets 안내 방식).
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        ArrowLeftRight,
        Box,
        Boxes,
        Braces,
        CheckCheck,
        Clock,
        Columns2,
        Crosshair,
        Diamond,
        FileCode,
        FileDiff,
        FileMinus,
        FilePen,
        FilePlus,
        GitBranch,
        Hammer,
        Hash,
        Layers,
        ListOrdered,
        ListTree,
        Lock,
        MessageSquare,
        MessageSquarePlus,
        Package,
        Pencil,
        PhoneIncoming,
        Rows2,
        Save,
        SearchCode,
        Send,
        SlidersHorizontal,
        SquareCheck,
        SquareFunction,
        Tag,
        Trash,
        Type,
        Variable
    ]
);

/// 기본 아이콘 + 추가 아이콘.
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// 왼쪽 막대 위쪽 도구 창 (한 번에 하나만 열림).
#[derive(Clone, Copy, PartialEq)]
enum LeftTool {
    Project,
    Changes,
    Structure,
}

/// 왼쪽 막대 아래쪽 도구 창. 에디터 아래에 열린다.
#[derive(Clone, Copy, PartialEq)]
enum BottomTool {
    Find,
    Build,
    Problems,
}

/// 오른쪽 막대 도구 창.
#[derive(Clone, Copy, PartialEq)]
enum RightTool {
    Agents,
    Notes,
}

/// 에이전트가 작업 중일 때 IDE 안에 잠시 담아 두는 전송 대기 항목.
struct QueuedSend {
    pane_id: String,
    agent_label: String,
    prepared: PreparedSend,
}

struct Workbench {
    focus_handle: FocusHandle,
    left: Option<LeftTool>,
    bottom: Option<BottomTool>,
    right: Option<RightTool>,
    h_split: Entity<ResizableState>,
    v_split: Entity<ResizableState>,
    project_panel: Entity<ProjectPanel>,
    changes_panel: Entity<ChangesPanel>,
    structure_panel: Entity<StructurePanel>,
    find_panel: Entity<FindPanel>,
    problems_panel: Entity<ProblemsPanel>,
    notes_panel: Entity<NotesPanel>,
    editor: Entity<EditorWorkspace>,
    agents: Entity<AgentsPanel>,
    quick_open: Option<Entity<QuickOpenModal>>,
    _quick_open_sub: Option<Subscription>,
    symbol_popup: Option<Entity<SymbolPopup>>,
    _symbol_popup_sub: Option<Subscription>,
    project: Option<Project>,
    project_generation: u64,
    file_index: Option<Arc<FileIndex>>,
    indexing: bool,
    rescan_pending: bool,
    /// 심볼 색인 (4단계). 복제해도 같은 내부 색인을 공유한다.
    symbol_index: Option<SymbolIndex>,
    /// 전체 색인 진행률 `(완료, 전체)`. `None`이면 색인 중이 아님.
    symbol_indexing: Option<(usize, usize)>,
    symbol_generation: u64,
    /// 파일 감시·저장으로 바뀐 C/C++ 상대 경로 (`true` = 갱신, `false` = 제거).
    pending_symbol_updates: HashMap<PathBuf, bool>,
    symbol_update_pending: bool,
    /// 프로젝트 `.ide/macros.txt` 경로와 잘못된 줄 경고 목록.
    macro_rules_path: Option<PathBuf>,
    macro_warnings: Vec<String>,
    /// 구조 도구 창(`outline`) 갱신 세대·디바운스.
    outline_generation: u64,
    outline_last_file: Option<PathBuf>,
    outline_refresh_pending: bool,
    /// 구조 창이 닫혀 있는 동안 탭 전환·편집·재색인이 일어났으면 `true`로 표시해 열릴 때 다시 파싱한다.
    outline_dirty: bool,
    /// 커서 기반 비동기 탐색(`F12`, `⇧F12`, `⇧⌥F`, `⌥⌘F`의 `lookup`) 세대.
    goto_generation: u64,
    /// 하단 찾기 도구 창(`⇧F12`, `⌥⌘F`) 비동기 `usages_of` 세대.
    find_panel_generation: u64,
    /// 커서 옆 사용처 팝업(`⇧⌥F`) 비동기 `usages_of` 세대.
    usages_popup_generation: u64,
    /// 뒤로/앞으로 탐색 위치 기록 (4단계 8번).
    nav_history: NavHistory,
    /// 검토 기준점 그림자 저장소 (2단계).
    review_repo: Option<ReviewRepo>,
    changeset: Option<Arc<ChangeSet>>,
    diff_options: DiffOptions,
    review_refresh_pending: bool,
    review_generation: u64,
    /// 지시 기록 저장소 (3단계). 모든 읽기·쓰기는 백그라운드에서 직렬화한다.
    note_store: Option<Arc<Mutex<NoteStore>>>,
    /// 대상 에이전트가 `Working`/`Blocked`일 때 보류해 두는 전송 대기열.
    send_queue: Vec<QueuedSend>,
    /// 300ms 동안 모은 변경 파일 상대 경로(위치 추적용).
    pending_relocate_paths: HashSet<PathBuf>,
    relocate_pending: bool,
    /// 감시 중인 프로젝트 핸들. 프로젝트가 바뀌면 이전 핸들이 drop되어 감시가 멈춘다.
    _watcher: Option<ProjectWatcher>,
    _watch_task: Option<Task<()>>,
    /// 프로젝트 열기·감시 시작 실패·탐색 안내 등 짧은 상태 문구.
    status_notice: Option<String>,
    status_notice_generation: u64,
    double_shift: DoubleShiftTracker,
    _subscriptions: Vec<Subscription>,
}

impl Workbench {
    fn new(
        launched: Instant,
        initial_dir: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let h_split = cx.new(|_| ResizableState::default());
        let v_split = cx.new(|_| ResizableState::default());
        let project_panel = cx.new(|_| ProjectPanel::new());
        let changes_panel = cx.new(|_| ChangesPanel::new());
        let structure_panel = cx.new(|_| StructurePanel::new());
        let find_panel = cx.new(|_| FindPanel::new());
        let problems_panel = cx.new(|_| ProblemsPanel::new());
        let notes_panel = cx.new(|_| NotesPanel::new());
        let editor = cx.new(|_| EditorWorkspace::new());
        let agents = cx.new(|cx| AgentsPanel::new(launched, cx));

        let mut subscriptions = Vec::new();
        // 에이전트 목록·상태가 바뀌면 지시 창 대상 에이전트와 전송 대기열을 갱신한다.
        subscriptions.push(cx.subscribe(&agents, |this, _, _: &AgentsPanelEvent, cx| {
            let list = this.agents.read(cx).agents().to_vec();
            this.notes_panel.update(cx, |p, cx| p.set_agents(list, cx));
            this.flush_send_queue(cx);
            cx.notify();
        }));
        // 에디터·비교 탭 이벤트 처리.
        subscriptions.push(cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &EditorWorkspaceEvent, window, cx| match event {
                EditorWorkspaceEvent::StatusChanged => {
                    let active_diff = this
                        .editor
                        .read(cx)
                        .active_diff_relative_path()
                        .map(PathBuf::from);
                    this.changes_panel.update(cx, |panel, cx| {
                        panel.set_selected_path(active_diff.as_deref(), cx);
                    });
                    this.sync_structure_for_active_tab(cx);
                    cx.notify();
                }
                EditorWorkspaceEvent::DiffOptionsChanged(options) => {
                    this.apply_diff_options(*options, cx);
                }
                EditorWorkspaceEvent::OpenFileFromDiff {
                    relative_path,
                    line,
                } => {
                    this.navigate_to_location(
                        relative_path.clone(),
                        line.unwrap_or(1) as u32,
                        0,
                        true,
                        window,
                        cx,
                    );
                }
                EditorWorkspaceEvent::RequestReloadDiff(relative_path) => {
                    this.reload_single_diff(relative_path.clone(), cx);
                }
                EditorWorkspaceEvent::FileSaved(saved_path) => {
                    this.handle_file_saved(saved_path.clone(), cx);
                }
                EditorWorkspaceEvent::ActiveBufferEdited => {
                    this.goto_generation = this.goto_generation.wrapping_add(1);
                    this.usages_popup_generation = this.usages_popup_generation.wrapping_add(1);
                    this.outline_dirty = true;
                    if this.is_structure_visible(cx) {
                        this.schedule_outline_refresh(cx);
                    }
                }
                EditorWorkspaceEvent::GoToDefinitionRequested { anchor } => {
                    this.trigger_go_to_definition(*anchor, window, cx);
                }
                EditorWorkspaceEvent::DiffPatchLoaded {
                    relative_path,
                    generation,
                    changed_ranges,
                } => {
                    this.compute_diff_changed_symbols(
                        relative_path.clone(),
                        *generation,
                        changed_ranges.clone(),
                        cx,
                    );
                }
                EditorWorkspaceEvent::JumpToSymbolFromDiff(sym) => {
                    this.navigate_to_location(
                        sym.path.clone(),
                        sym.line,
                        sym.col,
                        true,
                        window,
                        cx,
                    );
                }
                EditorWorkspaceEvent::FindUsagesForSymbol(sym) => {
                    this.run_usages_for_symbol(
                        sym.clone(),
                        UsageFollowUp::FindPanelUsages,
                        None,
                        window,
                        cx,
                    );
                }
                EditorWorkspaceEvent::AddNote {
                    relative_path,
                    start_line,
                    end_line,
                    text,
                    file_text,
                } => {
                    this.add_note(
                        relative_path.clone(),
                        *start_line,
                        *end_line,
                        text.clone(),
                        file_text.clone(),
                        cx,
                    );
                }
                EditorWorkspaceEvent::EditNote { id, text } => {
                    this.edit_note(*id, text.clone(), cx);
                }
                EditorWorkspaceEvent::SetNoteStatus { id, status } => {
                    this.set_note_status(*id, *status, cx);
                }
                EditorWorkspaceEvent::DeleteNote(id) => {
                    this.delete_note(*id, cx);
                }
            },
        ));
        // 구조 도구 창 이벤트 처리 (4단계).
        subscriptions.push(cx.subscribe_in(
            &structure_panel,
            window,
            |this, _, event: &StructurePanelEvent, window, cx| match event {
                StructurePanelEvent::JumpTo { path, line, col } => {
                    this.navigate_to_location(path.clone(), *line, *col, true, window, cx);
                }
                StructurePanelEvent::FindUsages(sym) => {
                    this.run_usages_for_symbol(
                        sym.clone(),
                        UsageFollowUp::FindPanelUsages,
                        None,
                        window,
                        cx,
                    );
                }
                StructurePanelEvent::OpenMacroRules => {
                    this.open_macro_rules(window, cx);
                }
            },
        ));
        // 찾기 도구 창 이벤트 처리 (4단계).
        subscriptions.push(cx.subscribe_in(
            &find_panel,
            window,
            |this, _, event: &FindPanelEvent, window, cx| match event {
                FindPanelEvent::JumpTo { path, line, col } => {
                    this.navigate_to_location(path.clone(), *line, *col, true, window, cx);
                }
                FindPanelEvent::Refresh(sym) => {
                    let follow_up = match this.find_panel.read(cx).mode() {
                        FindViewMode::Usages => UsageFollowUp::FindPanelUsages,
                        FindViewMode::IncomingCalls => UsageFollowUp::IncomingCalls,
                    };
                    this.run_usages_for_symbol(sym.clone(), follow_up, None, window, cx);
                }
            },
        ));
        // 지시 기록 도구 창 이벤트 처리.
        subscriptions.push(cx.subscribe_in(
            &notes_panel,
            window,
            |this, _, event: &NotesPanelEvent, window, cx| match event {
                NotesPanelEvent::JumpToNote { path, line } => {
                    this.navigate_to_location(path.clone(), *line, 0, true, window, cx);
                }
                NotesPanelEvent::SendNotes { note_ids, pane_id } => {
                    this.send_notes(note_ids.clone(), pane_id.clone(), cx);
                }
                NotesPanelEvent::CancelQueuedSends => {
                    this.cancel_queued_sends(cx);
                }
                NotesPanelEvent::EditNote { id, text } => {
                    this.edit_note(*id, text.clone(), cx);
                }
                NotesPanelEvent::SetStatus { id, status } => {
                    this.set_note_status(*id, *status, cx);
                }
                NotesPanelEvent::DeleteNote(id) => {
                    this.delete_note(*id, cx);
                }
            },
        ));
        // 프로젝트 트리 이벤트 처리.
        subscriptions.push(cx.subscribe_in(
            &project_panel,
            window,
            |this, _, event: &ProjectPanelEvent, window, cx| match event {
                ProjectPanelEvent::OpenFile(path) => {
                    this.open_file_in_editor(path.clone(), window, cx);
                }
                ProjectPanelEvent::RequestOpenProject => {
                    this.on_open_project(&OpenProject, window, cx);
                }
                ProjectPanelEvent::RequestLocateCurrentFile => {
                    this.on_locate_current_file(&LocateCurrentFile, window, cx);
                }
            },
        ));
        // 변경 도구 창 이벤트 처리.
        subscriptions.push(cx.subscribe_in(
            &changes_panel,
            window,
            |this, _, event: &ChangesPanelEvent, window, cx| match event {
                ChangesPanelEvent::OpenDiff(change) => {
                    this.open_diff_for_change(change.clone(), window, cx);
                }
                ChangesPanelEvent::OpenBuildFile(path) => {
                    this.open_file_in_editor(path.clone(), window, cx);
                }
                ChangesPanelEvent::MarkReviewed => {
                    this.mark_reviewed(cx);
                }
                ChangesPanelEvent::Refresh => {
                    this.refresh_review_changes(cx);
                }
                ChangesPanelEvent::DiffOptionsChanged(options) => {
                    this.apply_diff_options(*options, cx);
                }
            },
        ));
        // 문제 도구 창 이벤트 처리.
        subscriptions.push(cx.subscribe_in(
            &problems_panel,
            window,
            |this, _, event: &ProblemsPanelEvent, window, cx| match event {
                ProblemsPanelEvent::OpenBuildFile(path)
                | ProblemsPanelEvent::OpenSourceFile(path) => {
                    this.open_file_in_editor(path.clone(), window, cx);
                }
            },
        ));

        // 일반 키가 입력되면 단독 Shift 두 번 시퀀스를 즉시 취소한다.
        // `observe_keystrokes` 콜백은 이미 `Workbench`를 빌린 상태이므로 첫 인자(`this`)를 그대로 쓴다.
        let window_handle = window.window_handle();
        subscriptions.push(cx.observe_keystrokes(move |this, _, win, _| {
            if win.window_handle() != window_handle {
                return;
            }
            this.double_shift.on_keystroke();
        }));

        window.focus(&focus_handle, cx);

        let mut wb = Self {
            focus_handle,
            left: Some(LeftTool::Project),
            bottom: None,
            right: Some(RightTool::Agents),
            h_split,
            v_split,
            project_panel,
            changes_panel,
            structure_panel,
            find_panel,
            problems_panel,
            notes_panel,
            editor,
            agents,
            quick_open: None,
            _quick_open_sub: None,
            symbol_popup: None,
            _symbol_popup_sub: None,
            project: None,
            project_generation: 0,
            file_index: None,
            indexing: false,
            rescan_pending: false,
            symbol_index: None,
            symbol_indexing: None,
            symbol_generation: 0,
            pending_symbol_updates: HashMap::new(),
            symbol_update_pending: false,
            macro_rules_path: None,
            macro_warnings: Vec::new(),
            outline_generation: 0,
            outline_last_file: None,
            outline_refresh_pending: false,
            outline_dirty: false,
            goto_generation: 0,
            find_panel_generation: 0,
            usages_popup_generation: 0,
            nav_history: NavHistory::new(),
            review_repo: None,
            changeset: None,
            diff_options: default_diff_options(),
            review_refresh_pending: false,
            review_generation: 0,
            note_store: None,
            send_queue: Vec::new(),
            pending_relocate_paths: HashSet::new(),
            relocate_pending: false,
            _watcher: None,
            _watch_task: None,
            status_notice: None,
            status_notice_generation: 0,
            double_shift: DoubleShiftTracker::new(),
            _subscriptions: subscriptions,
        };

        if let Some(dir) = initial_dir {
            wb.open_project_path(dir, window, cx);
        }

        wb
    }

    fn is_ime_composing(&self, cx: &App) -> bool {
        self.quick_open
            .as_ref()
            .is_some_and(|m| m.read(cx).is_composing(cx))
            || self.editor.read(cx).is_composing(cx)
            || self.notes_panel.read(cx).is_composing(cx)
    }

    fn open_project_path(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.project_generation = self.project_generation.wrapping_add(1);
        let generation = self.project_generation;
        self.status_notice = Some("프로젝트 여는 중…".into());
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move { Project::open(dir) })
                .await;
            let _ = this.update_in(cx, |wb, window, cx| {
                if wb.project_generation != generation {
                    return;
                }
                match opened {
                    Ok(project) => wb.install_project(project, generation, window, cx),
                    Err(e) => {
                        wb.status_notice = Some(format!("프로젝트 열기 실패: {e}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn install_project(
        &mut self,
        project: Project,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = project.name();
        window.set_window_title(&format!("{name} — IDE (가칭)"));
        self.project = Some(project.clone());
        self.file_index = None;
        self.indexing = false;
        self.rescan_pending = false;
        self.symbol_index = Some(SymbolIndex::new(&project, MacroRules::default()));
        self.symbol_indexing = None;
        self.symbol_generation = self.symbol_generation.wrapping_add(1);
        self.pending_symbol_updates.clear();
        self.symbol_update_pending = false;
        self.macro_rules_path = Some(project.root().join(".ide").join("macros.txt"));
        self.macro_warnings.clear();
        self.outline_generation = self.outline_generation.wrapping_add(1);
        self.outline_last_file = None;
        self.outline_refresh_pending = false;
        self.outline_dirty = false;
        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        self.nav_history.clear();
        self.review_repo = None;
        self.changeset = None;
        self.review_refresh_pending = false;
        self.review_generation = self.review_generation.wrapping_add(1);
        self.note_store = None;
        self.send_queue.clear();
        self.pending_relocate_paths.clear();
        self.relocate_pending = false;
        self.status_notice = None;
        self.close_quick_open(window, cx);
        self.close_symbol_popup(window, cx);
        self.left = Some(LeftTool::Project);

        self.project_panel.update(cx, |panel, cx| {
            panel.set_project(project.clone(), cx);
        });
        self.changes_panel.update(cx, |panel, cx| {
            panel.reset_for_project(true, cx);
            panel.set_diff_options(self.diff_options, cx);
        });
        self.structure_panel.update(cx, |panel, cx| {
            panel.reset_for_project(true, cx);
        });
        self.find_panel.update(cx, |panel, cx| {
            panel.reset_for_project(true, cx);
        });
        self.problems_panel.update(cx, |panel, cx| {
            panel.reset_for_project(true, cx);
        });
        self.notes_panel.update(cx, |panel, cx| {
            panel.reset_for_project(Some(project.root().to_path_buf()), cx);
        });
        self.editor.update(cx, |ed, cx| {
            ed.reset_for_project(cx);
            ed.set_diff_options(self.diff_options, cx);
        });

        self.start_file_scan(project.clone(), generation, cx);
        self.start_symbol_index(project.clone(), generation, cx);
        self.start_review_repo(project.clone(), generation, cx);
        self.start_note_store(project.clone(), generation, cx);
        self.start_watcher(project, generation, window, cx);
        cx.notify();
    }

    fn start_note_store(&mut self, project: Project, project_gen: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { NoteStore::load(&project) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match loaded {
                    Ok(store) => {
                        let notes = store.notes().to_vec();
                        wb.note_store = Some(Arc::new(Mutex::new(store)));
                        wb.sync_notes_to_views(notes, cx);
                    }
                    Err(e) => {
                        eprintln!("[ide] 지시 기록 불러오기 실패: {e}");
                        wb.notes_panel.update(cx, |p, cx| {
                            p.set_notice(Some((true, format!("지시 기록 불러오기 실패: {e}"))), cx);
                        });
                    }
                }
            });
        })
        .detach();
    }

    fn sync_notes_to_views(&mut self, notes: Vec<Note>, cx: &mut Context<Self>) {
        self.notes_panel
            .update(cx, |p, cx| p.set_notes(notes.clone(), cx));
        self.editor.update(cx, |ed, cx| ed.set_notes(notes, cx));
        self.sync_queue_to_notes_panel(cx);
        cx.notify();
    }

    fn sync_queue_to_notes_panel(&self, cx: &mut Context<Self>) {
        let queued_ids: HashSet<u64> = self
            .send_queue
            .iter()
            .flat_map(|q| q.prepared.note_ids.iter().copied())
            .collect();
        self.notes_panel
            .update(cx, |p, cx| p.set_queued_note_ids(queued_ids, cx));
    }

    fn add_note(
        &mut self,
        relative_path: PathBuf,
        start_line: u32,
        end_line: u32,
        text_body: String,
        file_text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (Some(store), Some(project)) = (self.note_store.clone(), self.project.clone()) else {
            return;
        };
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let content = match file_text {
                        Some(t) => t,
                        None => text::load(&project.root().join(&relative_path))
                            .map(|d| d.text)
                            .unwrap_or_default(),
                    };
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    guard.add(&relative_path, start_line, end_line, &content, &text_body);
                    guard.save()?;
                    Ok::<_, std::io::Error>(guard.notes().to_vec())
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match outcome {
                    Ok(notes) => wb.sync_notes_to_views(notes, cx),
                    Err(e) => {
                        wb.notes_panel.update(cx, |p, cx| {
                            p.set_notice(Some((true, format!("지시 저장 실패: {e}"))), cx);
                        });
                    }
                }
            });
        })
        .detach();
    }

    fn edit_note(&mut self, id: u64, new_text: String, cx: &mut Context<Self>) {
        let Some(store) = self.note_store.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    guard.set_text(id, &new_text);
                    guard.save()?;
                    Ok::<_, std::io::Error>(guard.notes().to_vec())
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match outcome {
                    Ok(notes) => wb.sync_notes_to_views(notes, cx),
                    Err(e) => {
                        wb.notes_panel.update(cx, |p, cx| {
                            p.set_notice(Some((true, format!("지시 수정 저장 실패: {e}"))), cx);
                        });
                    }
                }
            });
        })
        .detach();
    }

    fn set_note_status(&mut self, id: u64, status: NoteStatus, cx: &mut Context<Self>) {
        let Some(store) = self.note_store.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    guard.set_status(id, status);
                    guard.save()?;
                    Ok::<_, std::io::Error>(guard.notes().to_vec())
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match outcome {
                    Ok(notes) => wb.sync_notes_to_views(notes, cx),
                    Err(e) => {
                        wb.notes_panel.update(cx, |p, cx| {
                            p.set_notice(Some((true, format!("상태 저장 실패: {e}"))), cx);
                        });
                    }
                }
            });
        })
        .detach();
    }

    fn delete_note(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(store) = self.note_store.clone() else {
            return;
        };
        for queued in &mut self.send_queue {
            queued.prepared.note_ids.retain(|&nid| nid != id);
        }
        self.send_queue.retain(|q| !q.prepared.note_ids.is_empty());

        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(id);
                    guard.save()?;
                    Ok::<_, std::io::Error>(guard.notes().to_vec())
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match outcome {
                    Ok(notes) => wb.sync_notes_to_views(notes, cx),
                    Err(e) => {
                        wb.notes_panel.update(cx, |p, cx| {
                            p.set_notice(Some((true, format!("지시 삭제 저장 실패: {e}"))), cx);
                        });
                    }
                }
            });
        })
        .detach();
    }

    /// 선택한 지시들을 검토 파일로 준비해 에이전트에 전송하거나(준비됨), 대기열에 넣는다(작업 중).
    fn send_notes(&mut self, note_ids: Vec<u64>, pane_id: String, cx: &mut Context<Self>) {
        if note_ids.is_empty() {
            return;
        }
        let Some(store) = self.note_store.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        self.notes_panel.update(cx, |p, cx| {
            p.set_sending(true, cx);
            p.set_notice(None, cx);
        });

        let pane_for_bg = pane_id.clone();
        cx.spawn(async move |this, cx| {
            let prepared_res = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    let prepared = guard.prepare_send(&note_ids, &pane_for_bg)?;
                    guard.save()?;
                    Ok::<_, std::io::Error>((prepared, guard.notes().to_vec()))
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.notes_panel.update(cx, |p, cx| p.set_sending(false, cx));
                match prepared_res {
                    Ok((prepared, notes)) => {
                        wb.sync_notes_to_views(notes, cx);
                        let target_agent = wb
                            .agents
                            .read(cx)
                            .agents()
                            .iter()
                            .find(|a| a.pane_id == pane_id)
                            .cloned();
                        match target_agent {
                            Some(agent) if agent.agent_status.is_ready() => {
                                let label = notes_panel::agent_display_label(&agent);
                                wb.dispatch_prompt(pane_id, label, prepared, cx);
                            }
                            Some(agent) => {
                                let label = notes_panel::agent_display_label(&agent);
                                let count = prepared.note_ids.len();
                                wb.send_queue.push(QueuedSend {
                                    pane_id,
                                    agent_label: label.clone(),
                                    prepared,
                                });
                                wb.sync_queue_to_notes_panel(cx);
                                wb.notes_panel.update(cx, |p, cx| {
                                    p.set_notice(
                                        Some((
                                            false,
                                            format!(
                                                "{label} 에이전트가 작업 중이라 지시 {count}건을 대기열에 넣었어요"
                                            ),
                                        )),
                                        cx,
                                    );
                                });
                            }
                            None => {
                                wb.revert_notes_to_draft(
                                    prepared.note_ids,
                                    "선택한 에이전트가 종료되어 보내지 못했어요 (상태를 '작성 중'으로 되돌렸어요)"
                                        .into(),
                                    true,
                                    cx,
                                );
                            }
                        }
                    }
                    Err(e) => {
                        wb.notes_panel.update(cx, |p, cx| {
                            p.set_notice(Some((true, format!("지시 파일 만들기 실패: {e}"))), cx);
                        });
                    }
                }
            });
        })
        .detach();
    }

    /// 에이전트 상태가 `idle`/`done`으로 바뀌었을 때 대기 중인 묶음을 순서대로 전송한다.
    fn flush_send_queue(&mut self, cx: &mut Context<Self>) {
        if self.send_queue.is_empty() {
            return;
        }
        let ready_panes: HashSet<String> = self
            .agents
            .read(cx)
            .agents()
            .iter()
            .filter(|a| a.agent_status.is_ready())
            .map(|a| a.pane_id.clone())
            .collect();
        if ready_panes.is_empty() {
            return;
        }

        let mut remaining = Vec::new();
        let mut to_send = Vec::new();
        for item in self.send_queue.drain(..) {
            if ready_panes.contains(&item.pane_id) {
                to_send.push(item);
            } else {
                remaining.push(item);
            }
        }
        self.send_queue = remaining;
        self.sync_queue_to_notes_panel(cx);
        for item in to_send {
            self.dispatch_prompt(item.pane_id, item.agent_label, item.prepared, cx);
        }
    }

    /// 준비된 한 줄 지시를 herdr `agent.prompt`로 전송한다. 실패하면 지시들을 "작성 중"으로 되돌린다.
    fn dispatch_prompt(
        &mut self,
        pane_id: String,
        agent_label: String,
        prepared: PreparedSend,
        cx: &mut Context<Self>,
    ) {
        let project_gen = self.project_generation;
        let count = prepared.note_ids.len();
        let prompt = prepared.prompt.clone();
        let note_ids = prepared.note_ids.clone();
        let review_file = prepared.review_file.clone();
        let pane_for_bg = pane_id.clone();

        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let client = HerdrClient::discover()?;
                    client.prompt(&pane_for_bg, &prompt)
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match outcome {
                    Ok(()) => {
                        eprintln!(
                            "[ide] 지시 {count}건 전송 완료 → {agent_label} ({pane_id}, {}ms, {})",
                            started.elapsed().as_millis(),
                            review_file.display()
                        );
                        wb.notes_panel.update(cx, |p, cx| {
                            p.set_notice(
                                Some((false, format!("지시 {count}건을 {agent_label}에 보냈어요"))),
                                cx,
                            );
                        });
                    }
                    Err(e) => {
                        eprintln!("[ide] 지시 전송 실패({agent_label} / {pane_id}): {e}");
                        wb.revert_notes_to_draft(
                            note_ids,
                            format!("전송 실패: {e} (상태를 '작성 중'으로 되돌렸어요)"),
                            true,
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn cancel_queued_sends(&mut self, cx: &mut Context<Self>) {
        if self.send_queue.is_empty() {
            return;
        }
        let ids: Vec<u64> = self
            .send_queue
            .drain(..)
            .flat_map(|q| q.prepared.note_ids)
            .collect();
        self.sync_queue_to_notes_panel(cx);
        self.revert_notes_to_draft(ids, "전송 대기를 취소했어요".into(), false, cx);
    }

    fn revert_notes_to_draft(
        &mut self,
        note_ids: Vec<u64>,
        notice: String,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.note_store.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    for id in note_ids {
                        guard.set_status(id, NoteStatus::Draft);
                    }
                    guard.save()?;
                    Ok::<_, std::io::Error>(guard.notes().to_vec())
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                if let Ok(notes) = outcome {
                    wb.sync_notes_to_views(notes, cx);
                }
                wb.notes_panel
                    .update(cx, |p, cx| p.set_notice(Some((is_error, notice)), cx));
            });
        })
        .detach();
    }

    /// 파일 감시에서 바뀐 파일들의 지시 위치를 300ms 모아서 백그라운드 재추적한다 (docs/stage3-contract.md 4-5).
    fn schedule_note_relocate(&mut self, cx: &mut Context<Self>) {
        if self.relocate_pending
            || self.note_store.is_none()
            || self.pending_relocate_paths.is_empty()
        {
            return;
        }
        self.relocate_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.relocate_pending = false;
                wb.run_note_relocate(cx);
            });
        })
        .detach();
    }

    fn run_note_relocate(&mut self, cx: &mut Context<Self>) {
        let (Some(store), Some(project)) = (self.note_store.clone(), self.project.clone()) else {
            self.pending_relocate_paths.clear();
            return;
        };
        let paths: Vec<PathBuf> = self.pending_relocate_paths.drain().collect();
        if paths.is_empty() {
            return;
        }
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    let before = guard.notes().to_vec();
                    let mut newly_changed_count = 0usize;
                    for rel in paths {
                        let target_norm = changes_panel::normalize_rel_path(&rel);
                        // macOS(`/`)·Windows(`\`) 구분자가 달라도 저장된 원래 경로 키로 `relocate`한다.
                        let stored_paths: Vec<PathBuf> = guard
                            .notes()
                            .iter()
                            .filter(|n| changes_panel::normalize_rel_path(&n.path) == target_norm)
                            .map(|n| n.path.clone())
                            .collect();
                        if stored_paths.is_empty() {
                            continue;
                        }
                        if let Ok(decoded) = text::load(&project.root().join(&rel)) {
                            let mut seen = HashSet::new();
                            for stored in stored_paths {
                                if !seen.insert(stored.clone()) {
                                    continue;
                                }
                                let touched = guard.relocate(&stored, &decoded.text);
                                for id in touched {
                                    let was_changed = before
                                        .iter()
                                        .find(|n| n.id == id)
                                        .is_some_and(|n| n.status == NoteStatus::Changed);
                                    let now_changed = guard
                                        .get(id)
                                        .is_some_and(|n| n.status == NoteStatus::Changed);
                                    if !was_changed && now_changed {
                                        newly_changed_count += 1;
                                    }
                                }
                            }
                        }
                    }
                    let after = guard.notes().to_vec();
                    if after != before {
                        let _ = guard.save();
                        Some((after, newly_changed_count))
                    } else {
                        None
                    }
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                if let Some((notes, newly_changed_count)) = outcome {
                    if newly_changed_count > 0 {
                        eprintln!(
                            "[ide] 지시 위치 추적: {newly_changed_count}건이 바뀜(다시 볼 것)으로 표시됨"
                        );
                    }
                    wb.sync_notes_to_views(notes, cx);
                }
            });
        })
        .detach();
    }

    fn start_review_repo(&mut self, project: Project, project_gen: u64, cx: &mut Context<Self>) {
        self.review_generation = self.review_generation.wrapping_add(1);
        let review_gen = self.review_generation;
        self.changes_panel
            .update(cx, |p, cx| p.set_loading(true, cx));

        cx.spawn(async move |this, cx| {
            // 처음 여는 프로젝트인지(기준점 ref 부재) 백그라운드에서 먼저 확인해 진행 문구를 나눈다.
            let root_for_check = project.root().to_path_buf();
            let is_first_baseline = cx
                .background_executor()
                .spawn(async move {
                    !root_for_check
                        .join(".ide")
                        .join("shadow.git")
                        .join("refs")
                        .join("ide")
                        .join("baseline")
                        .exists()
                })
                .await;

            if is_first_baseline {
                let _ = this.update(cx, |wb, cx| {
                    if wb.project_generation != project_gen || wb.review_generation != review_gen {
                        return;
                    }
                    wb.changes_panel
                        .update(cx, |p, cx| p.set_initializing_baseline(true, cx));
                    cx.notify();
                });
            }

            let started = Instant::now();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let repo = ReviewRepo::open(&project)?;
                    let changeset = repo.changes()?;
                    let issues = buildfiles::check(&project, &changeset);
                    Ok::<_, ide_core::review::ReviewError>((repo, changeset, issues))
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.review_generation != review_gen {
                    return;
                }
                match outcome {
                    Ok((repo, changeset, issues)) => {
                        eprintln!(
                            "[ide] 검토 기준점 준비 완료: 변경 {}개 · 빌드 경고 {}개 ({}ms{})",
                            changeset.files.len(),
                            issues.len(),
                            started.elapsed().as_millis(),
                            if is_first_baseline {
                                " · 첫 기준점 생성"
                            } else {
                                ""
                            }
                        );
                        wb.review_repo = Some(repo);
                        wb.apply_review_result(changeset, issues, cx);
                    }
                    Err(e) => {
                        eprintln!("[ide] 변경 기준점 초기화 실패: {e}");
                        wb.changes_panel
                            .update(cx, |p, cx| p.set_error(e.to_string(), cx));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 파일 감시 이벤트를 300ms 모아서 변경 목록과 열린 비교 탭을 백그라운드 갱신한다 (docs/stage2-contract.md 4-6).
    fn schedule_review_refresh(&mut self, cx: &mut Context<Self>) {
        if self.review_refresh_pending || self.project.is_none() {
            return;
        }
        self.review_refresh_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.review_refresh_pending = false;
                wb.refresh_review_changes(cx);
            });
        })
        .detach();
    }

    fn refresh_review_changes(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        let Some(repo) = self.review_repo.clone() else {
            self.start_review_repo(project, project_gen, cx);
            return;
        };

        self.review_generation = self.review_generation.wrapping_add(1);
        let review_gen = self.review_generation;
        self.changes_panel
            .update(cx, |p, cx| p.set_loading(true, cx));

        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let changeset = repo.changes()?;
                    let issues = buildfiles::check(&project, &changeset);
                    Ok::<_, ide_core::review::ReviewError>((changeset, issues))
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.review_generation != review_gen {
                    return;
                }
                match outcome {
                    Ok((changeset, issues)) => {
                        eprintln!(
                            "[ide] 변경 목록 갱신: 파일 {}개 · 빌드 경고 {}개 ({}ms)",
                            changeset.files.len(),
                            issues.len(),
                            started.elapsed().as_millis()
                        );
                        wb.apply_review_result(changeset, issues, cx);
                    }
                    Err(e) => {
                        eprintln!("[ide] 변경 목록 갱신 실패: {e}");
                        wb.changes_panel
                            .update(cx, |p, cx| p.set_error(e.to_string(), cx));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn apply_review_result(
        &mut self,
        changeset: ChangeSet,
        issues: Vec<BuildFileIssue>,
        cx: &mut Context<Self>,
    ) {
        let arc = Arc::new(changeset.clone());
        self.changeset = Some(arc);
        self.changes_panel.update(cx, |panel, cx| {
            panel.set_result(changeset.clone(), issues.clone(), cx);
        });
        self.problems_panel.update(cx, |panel, cx| {
            panel.set_issues(issues, cx);
        });

        // 열려 있는 비교 탭도 새 변경 상태에 맞춰 백그라운드 갱신한다.
        let to_reload = self
            .editor
            .update(cx, |ed, cx| ed.prepare_refresh_open_diffs(&changeset, cx));
        for (rel_path, tab_gen) in to_reload {
            self.fetch_diff_patch(rel_path, tab_gen, cx);
        }
        cx.notify();
    }

    fn open_diff_for_change(
        &mut self,
        change: FileChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_diff_for_change_inner(change, true, window, cx);
    }

    fn open_diff_for_change_inner(
        &mut self,
        change: FileChange,
        record_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        if record_history && let Some(from) = self.editor.read(cx).active_nav_location(cx) {
            let to = NavLocation::diff(change.path.clone());
            self.nav_history.record_jump(from, &to);
        }
        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let is_binary = change.binary;
        let rel_path = change.path.clone();
        let tab_gen = self.editor.update(cx, |ed, cx| {
            ed.open_diff_tab(change, root.as_deref(), window, cx)
        });
        if !is_binary {
            self.fetch_diff_patch(rel_path, tab_gen, cx);
        }
        cx.notify();
    }

    fn reload_single_diff(&mut self, rel_path: PathBuf, cx: &mut Context<Self>) {
        let Some(changeset) = self.changeset.clone() else {
            self.refresh_review_changes(cx);
            return;
        };
        let to_reload = self
            .editor
            .update(cx, |ed, cx| ed.prepare_refresh_open_diffs(&changeset, cx));
        let target_norm = changes_panel::normalize_rel_path(&rel_path);
        for (path, tab_gen) in to_reload {
            if changes_panel::normalize_rel_path(&path) == target_norm {
                self.fetch_diff_patch(path, tab_gen, cx);
            }
        }
    }

    fn fetch_diff_patch(&self, rel_path: PathBuf, tab_gen: u64, cx: &mut Context<Self>) {
        let (Some(repo), Some(changeset)) = (self.review_repo.clone(), self.changeset.clone())
        else {
            return;
        };
        let options = self.diff_options;
        let project_gen = self.project_generation;
        let path_for_bg = rel_path.clone();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    repo.file_patch(&changeset, &path_for_bg, options)
                        .map_err(|e| e.to_string())
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.editor.update(cx, |ed, cx| {
                    ed.apply_diff_patch(&rel_path, tab_gen, result, cx);
                });
            });
        })
        .detach();
    }

    fn apply_diff_options(&mut self, options: DiffOptions, cx: &mut Context<Self>) {
        if self.diff_options == options {
            return;
        }
        self.diff_options = options;
        self.changes_panel
            .update(cx, |p, cx| p.set_diff_options(options, cx));
        self.editor
            .update(cx, |ed, cx| ed.set_diff_options(options, cx));

        if let Some(changeset) = self.changeset.clone() {
            let to_reload = self
                .editor
                .update(cx, |ed, cx| ed.prepare_refresh_open_diffs(&changeset, cx));
            for (rel_path, tab_gen) in to_reload {
                self.fetch_diff_patch(rel_path, tab_gen, cx);
            }
        }
        cx.notify();
    }

    fn mark_reviewed(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.review_repo.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        self.review_generation = self.review_generation.wrapping_add(1);
        let review_gen = self.review_generation;
        self.changes_panel
            .update(cx, |p, cx| p.set_marking_reviewed(true, cx));

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { repo.mark_reviewed() })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.review_generation != review_gen {
                    return;
                }
                match outcome {
                    Ok(baseline) => {
                        let empty = ChangeSet {
                            current_tree: baseline.tree.clone(),
                            baseline,
                            files: Vec::new(),
                        };
                        wb.changeset = Some(Arc::new(empty.clone()));
                        wb.changes_panel.update(cx, |p, cx| {
                            p.set_result(empty, Vec::new(), cx);
                        });
                        wb.problems_panel.update(cx, |p, cx| {
                            p.set_issues(Vec::new(), cx);
                        });
                        wb.editor.update(cx, |ed, cx| {
                            ed.mark_all_diffs_reviewed(cx);
                        });
                        cx.notify();
                    }
                    Err(e) => {
                        wb.changes_panel
                            .update(cx, |p, cx| p.set_error(e.to_string(), cx));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn start_file_scan(&mut self, project: Project, generation: u64, cx: &mut Context<Self>) {
        self.indexing = true;
        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            let index = cx
                .background_executor()
                .spawn(async move { project.scan_files() })
                .await;
            let took_ms = started.elapsed().as_millis();
            let count = index.len();
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != generation {
                    return;
                }
                eprintln!("[ide] 파일 색인 완료: {count}개 ({took_ms}ms)");
                let arc = Arc::new(index);
                wb.file_index = Some(Arc::clone(&arc));
                wb.indexing = false;
                if let Some(modal) = &wb.quick_open {
                    modal.update(cx, |m, cx| m.set_index(arc, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_file_rescan(&mut self, cx: &mut Context<Self>) {
        if self.rescan_pending {
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        self.rescan_pending = true;
        let generation = self.project_generation;
        cx.spawn(async move |this, cx| {
            // 파일 여러 개가 한꺼번에 생길 때 색인 중복 실행을 줄인다.
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != generation {
                    return;
                }
                wb.rescan_pending = false;
                wb.start_file_scan(project, generation, cx);
            });
        })
        .detach();
    }

    fn start_watcher(
        &mut self,
        project: Project,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._watcher = None;
        self._watch_task = None;

        let (tx, rx) = watch_bridge::channel();
        let project_for_start = project.clone();
        let root = project.root().to_path_buf();

        let task = cx.spawn_in(window, async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move {
                    ProjectWatcher::start(&project_for_start, move |events| {
                        tx.send(events);
                    })
                })
                .await;

            let ok = this.update(cx, |wb, cx| {
                if wb.project_generation != generation {
                    return false;
                }
                match started {
                    Ok(watcher) => {
                        wb._watcher = Some(watcher);
                        true
                    }
                    Err(e) => {
                        eprintln!("[ide] {e}");
                        wb.status_notice = Some(e.to_string());
                        cx.notify();
                        false
                    }
                }
            });
            if !matches!(ok, Ok(true)) {
                return;
            }

            while let Some(events) = rx.recv().await {
                let keep_going = this.update_in(cx, |wb, window, cx| {
                    if wb.project_generation != generation {
                        return false;
                    }
                    wb.handle_watch_events(&root, events, window, cx);
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        });
        self._watch_task = Some(task);
    }

    fn handle_watch_events(
        &mut self,
        root: &std::path::Path,
        events: Vec<FileEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if events.is_empty() {
            return;
        }
        let mut tree_events = Vec::new();
        let mut needs_rescan = false;

        for event in events {
            match &event {
                FileEvent::Changed(p) => {
                    let abs = project_tree::resolve_path(root, p);
                    if self
                        .outline_last_file
                        .as_ref()
                        .is_some_and(|last| paths_match(last, &abs))
                    {
                        self.outline_dirty = true;
                    }
                    if let Ok(rel) = abs.strip_prefix(root) {
                        let rel_buf = rel.to_path_buf();
                        self.pending_relocate_paths.insert(rel_buf.clone());
                        if symbols::is_cpp_file(&rel_buf) {
                            self.pending_symbol_updates.insert(rel_buf, true);
                        }
                    }
                    self.editor.update(cx, |ed, cx| {
                        ed.handle_external_change(&abs, window, cx);
                    });
                }
                FileEvent::Created(p) => {
                    let abs = project_tree::resolve_path(root, p);
                    if self
                        .outline_last_file
                        .as_ref()
                        .is_some_and(|last| paths_match(last, &abs))
                    {
                        self.outline_dirty = true;
                    }
                    if let Ok(rel) = abs.strip_prefix(root) {
                        let rel_buf = rel.to_path_buf();
                        self.pending_relocate_paths.insert(rel_buf.clone());
                        if symbols::is_cpp_file(&rel_buf) {
                            self.pending_symbol_updates.insert(rel_buf, true);
                        }
                    }
                    // 임시 파일로 쓰고 바꿔치기하는 저장은 열린 파일에 Changed 대신 Created로 온다.
                    self.editor.update(cx, |ed, cx| {
                        ed.handle_external_change(&abs, window, cx);
                    });
                    // 이미 색인에 있는 파일의 덮어쓰기 저장이면 전체 재색인을 건너뛴다.
                    let already_indexed = self.file_index.as_ref().is_some_and(|idx| {
                        abs.strip_prefix(root)
                            .is_ok_and(|rel| idx.paths().binary_search(&rel.to_path_buf()).is_ok())
                    });
                    if !already_indexed {
                        needs_rescan = true;
                        tree_events.push(event);
                    }
                }
                FileEvent::Removed(p) => {
                    let abs = project_tree::resolve_path(root, p);
                    if let Ok(rel) = abs.strip_prefix(root) {
                        let rel_buf = rel.to_path_buf();
                        if symbols::is_cpp_file(&rel_buf) {
                            self.pending_symbol_updates.insert(rel_buf, false);
                        }
                    }
                    needs_rescan = true;
                    tree_events.push(event);
                }
            }
        }
        if !tree_events.is_empty() {
            self.project_panel.update(cx, |panel, cx| {
                panel.handle_file_events(&tree_events, cx);
            });
        }
        if needs_rescan {
            self.schedule_file_rescan(cx);
        }
        self.schedule_review_refresh(cx);
        self.schedule_note_relocate(cx);
        self.schedule_symbol_updates(cx);
    }

    fn set_transient_notice(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) -> u64 {
        self.status_notice_generation = self.status_notice_generation.wrapping_add(1);
        let notice_gen = self.status_notice_generation;
        self.status_notice = Some(msg.into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |wb, cx| {
                if wb.status_notice_generation == notice_gen {
                    wb.status_notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        notice_gen
    }

    /// 프로젝트를 열었을 때 `.ide/macros.txt`를 읽고 백그라운드에서 전체 심볼 색인을 시작한다 (4단계 1번).
    fn start_symbol_index(&mut self, project: Project, project_gen: u64, cx: &mut Context<Self>) {
        let Some(index) = self.symbol_index.clone() else {
            return;
        };
        self.symbol_generation = self.symbol_generation.wrapping_add(1);
        let sym_gen = self.symbol_generation;
        self.symbol_indexing = Some((0, 0));
        if let Some(modal) = &self.quick_open {
            modal.update(cx, |m, cx| {
                m.set_symbol_indexing(Some(index.clone()), true, cx);
            });
        }
        cx.notify();

        let (progress_tx, progress_rx) = watch_bridge::channel::<(usize, usize)>();

        // 진행률 수신 루프 (상태바에 "심볼 색인 중 120/480" 표시).
        cx.spawn(async move |this, cx| {
            while let Some((done, total)) = progress_rx.recv().await {
                let keep = this.update(cx, |wb, cx| {
                    if wb.project_generation != project_gen || wb.symbol_generation != sym_gen {
                        return false;
                    }
                    wb.symbol_indexing = Some((done, total));
                    cx.notify();
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();

        // 실제 색인 작업 (블로킹 → 백그라운드).
        let index_for_bg = index.clone();
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let warnings = match MacroRules::load(&project) {
                        Ok((rules, warns)) => {
                            index_for_bg.set_rules(rules);
                            warns
                        }
                        Err(e) => vec![format!(".ide/macros.txt 읽기 실패: {e}")],
                    };
                    let mut last_sent = Instant::now() - Duration::from_secs(1);
                    index_for_bg.build(|done, total| {
                        if done == 0
                            || done >= total
                            || last_sent.elapsed() >= Duration::from_millis(50)
                        {
                            progress_tx.send((done, total));
                            last_sent = Instant::now();
                        }
                    });
                    drop(progress_tx);
                    (
                        warnings,
                        index_for_bg.file_count(),
                        index_for_bg.symbol_count(),
                        started.elapsed().as_millis(),
                    )
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.symbol_generation != sym_gen {
                    return;
                }
                let (warnings, files, syms, took_ms) = outcome;
                eprintln!("[ide] 심볼 색인 완료: 파일 {files}개 · 심볼 {syms}개 ({took_ms}ms)");
                wb.symbol_indexing = None;
                wb.macro_warnings = warnings.clone();
                if let Some(first) = warnings.first() {
                    wb.set_transient_notice(
                        format!("매크로 목록 경고 ({}건): {first}", warnings.len()),
                        cx,
                    );
                }
                if let Some(modal) = &wb.quick_open {
                    modal.update(cx, |m, cx| {
                        m.set_symbol_indexing(wb.symbol_index.clone(), false, cx);
                    });
                }
                wb.outline_dirty = true;
                if wb.is_structure_visible(cx) {
                    wb.outline_dirty = false;
                    wb.refresh_structure_outline(cx);
                }
                wb.refresh_open_diff_changed_symbols(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 파일 감시·저장 이벤트를 250ms 모아서 바뀐 C/C++ 파일만 증분 색인한다.
    fn schedule_symbol_updates(&mut self, cx: &mut Context<Self>) {
        if self.symbol_update_pending
            || self.symbol_index.is_none()
            || self.pending_symbol_updates.is_empty()
        {
            return;
        }
        self.symbol_update_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.symbol_update_pending = false;
                wb.run_symbol_updates(cx);
            });
        })
        .detach();
    }

    fn run_symbol_updates(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.symbol_index.clone() else {
            self.pending_symbol_updates.clear();
            return;
        };
        let batch: Vec<(PathBuf, bool)> = self.pending_symbol_updates.drain().collect();
        if batch.is_empty() {
            return;
        }
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let count = batch.len();
            cx.background_executor()
                .spawn(async move {
                    for (rel, exists) in batch {
                        if exists {
                            index.update_file(&rel);
                        } else {
                            index.remove_file(&rel);
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                eprintln!(
                    "[ide] 심볼 증분 갱신: C/C++ {count}개 ({}ms)",
                    started.elapsed().as_millis()
                );
                wb.refresh_open_diff_changed_symbols(cx);
            });
        })
        .detach();
    }

    fn handle_file_saved(&mut self, saved_abs_path: PathBuf, cx: &mut Context<Self>) {
        self.schedule_review_refresh(cx);
        let Some(project) = self.project.clone() else {
            return;
        };
        let is_macros = is_macro_rules_path(
            &saved_abs_path,
            project.root(),
            self.macro_rules_path.as_deref(),
        );
        if is_macros {
            self.reload_macro_rules_and_rebuild(cx);
            return;
        }
        if let Ok(rel) = saved_abs_path.strip_prefix(project.root())
            && symbols::is_cpp_file(rel)
        {
            self.pending_symbol_updates.insert(rel.to_path_buf(), true);
            self.schedule_symbol_updates(cx);
        }
    }

    /// 명령 "매크로 목록 열기" → `MacroRules::ensure_file` 후 탭으로 연다 (4단계 7번).
    fn open_macro_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            self.set_transient_notice("먼저 프로젝트 폴더를 열어 주세요", cx);
            return;
        };
        let project_gen = self.project_generation;
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { MacroRules::ensure_file(&project) })
                .await;
            let _ = this.update_in(cx, |wb, window, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match res {
                    Ok(abs_path) => {
                        wb.macro_rules_path = Some(abs_path.clone());
                        wb.open_file_in_editor(abs_path, window, cx);
                    }
                    Err(e) => {
                        wb.set_transient_notice(format!("매크로 목록 열기 실패: {e}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// `.ide/macros.txt` 저장 또는 수동 재색인 시 매크로 규칙을 다시 읽고 심볼을 재색인한다.
    fn reload_macro_rules_and_rebuild(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        self.set_transient_notice("매크로 규칙을 반영해 심볼을 다시 색인해요…", cx);
        self.start_symbol_index(project, project_gen, cx);
    }

    /// 구조 도구 창이나 파일 멤버 팝업(`⌥\`)이 열려 있어 `outline`을 유지해야 하는지 확인한다.
    fn is_structure_visible(&self, cx: &App) -> bool {
        self.left == Some(LeftTool::Structure)
            || self
                .quick_open
                .as_ref()
                .is_some_and(|m| m.read(cx).mode() == QuickOpenMode::FileStructure)
    }

    /// 활성 탭이나 커서가 바뀔 때 구조 도구 창을 맞춘다.
    /// 구조 창이 닫혀 있거나 커서만 움직였을 때는 버퍼 본문을 복사하거나 파싱하지 않는다.
    fn sync_structure_for_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(meta) = self.editor.read(cx).active_file_meta(cx) {
            if !self.is_structure_visible(cx) {
                if self.outline_last_file.as_ref() != Some(&meta.abs_path) {
                    self.outline_dirty = true;
                }
                return;
            }
            if !symbols::is_cpp_file(&meta.abs_path) {
                self.outline_last_file = Some(meta.abs_path);
                self.outline_dirty = false;
                self.structure_panel
                    .update(cx, |p, cx| p.set_unsupported_file(meta.file_name, cx));
                return;
            }
            if self.outline_last_file.as_ref() == Some(&meta.abs_path) && !self.outline_dirty {
                self.structure_panel
                    .update(cx, |p, cx| p.set_cursor_line(meta.line, cx));
                return;
            }
            self.outline_last_file = Some(meta.abs_path);
            self.outline_dirty = false;
            self.refresh_structure_outline(cx);
        } else if let Some((abs_path, _rel, file_name)) =
            self.editor.read(cx).active_diff_file_info()
        {
            if !self.is_structure_visible(cx) {
                if self.outline_last_file.as_ref() != Some(&abs_path) {
                    self.outline_dirty = true;
                }
                return;
            }
            if !symbols::is_cpp_file(&abs_path) {
                self.outline_last_file = Some(abs_path);
                self.outline_dirty = false;
                self.structure_panel
                    .update(cx, |p, cx| p.set_unsupported_file(file_name, cx));
                return;
            }
            if self.outline_last_file.as_ref() == Some(&abs_path) && !self.outline_dirty {
                return;
            }
            self.outline_last_file = Some(abs_path);
            self.outline_dirty = false;
            self.refresh_structure_outline(cx);
        } else {
            self.outline_last_file = None;
            self.outline_dirty = false;
            if self.is_structure_visible(cx) {
                self.structure_panel.update(cx, |p, cx| p.set_no_file(cx));
            }
        }
    }

    /// 편집 중 `outline` 호출을 250ms 디바운스한다. 구조 창이 보일 때만 실행한다.
    fn schedule_outline_refresh(&mut self, cx: &mut Context<Self>) {
        if self.outline_refresh_pending
            || self.symbol_index.is_none()
            || !self.is_structure_visible(cx)
        {
            return;
        }
        self.outline_refresh_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.outline_refresh_pending = false;
                if wb.is_structure_visible(cx) {
                    wb.outline_dirty = false;
                    wb.refresh_structure_outline(cx);
                }
            });
        })
        .detach();
    }

    fn refresh_structure_outline(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.symbol_index.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        self.outline_generation = self.outline_generation.wrapping_add(1);
        let outline_gen = self.outline_generation;

        if let Some(ctx) = self.editor.read(cx).active_file_context(cx) {
            if !symbols::is_cpp_file(&ctx.abs_path) {
                self.structure_panel
                    .update(cx, |p, cx| p.set_unsupported_file(ctx.file_name, cx));
                return;
            }
            let file_name = ctx.file_name.clone();
            let abs_path = ctx.abs_path.clone();
            let rel_path = ctx.relative_path.clone();
            let text = ctx.text;
            let cursor_line = ctx.line;

            self.structure_panel.update(cx, |p, cx| {
                p.set_loading(file_name.clone(), abs_path.clone(), cursor_line, cx);
            });

            cx.spawn(async move |this, cx| {
                let items = cx
                    .background_executor()
                    .spawn(async move { index.outline(&rel_path, &text) })
                    .await;
                let _ = this.update(cx, |wb, cx| {
                    if wb.project_generation != project_gen || wb.outline_generation != outline_gen
                    {
                        return;
                    }
                    let latest_line = wb
                        .editor
                        .read(cx)
                        .active_file_meta(cx)
                        .filter(|m| m.abs_path == abs_path)
                        .map(|m| m.line)
                        .unwrap_or(cursor_line);
                    if let Some(modal) = &wb.quick_open
                        && modal.read(cx).mode() == QuickOpenMode::FileStructure
                    {
                        let items_for_modal = items.clone();
                        modal.update(cx, |m, cx| m.set_outline_items(items_for_modal, cx));
                    }
                    wb.structure_panel.update(cx, |p, cx| {
                        p.set_outline(file_name, abs_path, items, latest_line, cx);
                    });
                });
            })
            .detach();
            return;
        }

        if let Some((abs_path, rel_path, file_name)) = self.editor.read(cx).active_diff_file_info()
        {
            if !symbols::is_cpp_file(&abs_path) {
                self.structure_panel
                    .update(cx, |p, cx| p.set_unsupported_file(file_name, cx));
                return;
            }
            let open_buf = self.editor.read(cx).open_buffer_text(&rel_path, cx);
            let abs_for_bg = abs_path.clone();
            self.structure_panel.update(cx, |p, cx| {
                p.set_loading(file_name.clone(), abs_path.clone(), 1, cx);
            });
            cx.spawn(async move |this, cx| {
                let items = cx
                    .background_executor()
                    .spawn(async move {
                        let content = match open_buf {
                            Some(t) => t,
                            None => text::load(&abs_for_bg).map(|d| d.text).unwrap_or_default(),
                        };
                        index.outline(&rel_path, &content)
                    })
                    .await;
                let _ = this.update(cx, |wb, cx| {
                    if wb.project_generation != project_gen || wb.outline_generation != outline_gen
                    {
                        return;
                    }
                    wb.structure_panel.update(cx, |p, cx| {
                        p.set_outline(file_name, abs_path, items, 1, cx);
                    });
                });
            })
            .detach();
        }
    }

    /// 비교 탭의 바뀐 줄 범위에 걸친 함수 목록(`symbols_in_lines`)을 백그라운드에서 구한다 (4단계 9번).
    /// 패치가 디스크 파일 기준이므로 열린 미저장 버퍼가 아니라 디스크 텍스트로 줄 번호를 맞춘다.
    fn compute_diff_changed_symbols(
        &self,
        relative_path: PathBuf,
        tab_gen: u64,
        changed_ranges: Vec<(u32, u32)>,
        cx: &mut Context<Self>,
    ) {
        let (Some(index), Some(project)) = (self.symbol_index.clone(), self.project.clone()) else {
            return;
        };
        if changed_ranges.is_empty() || !symbols::is_cpp_file(&relative_path) {
            return;
        }
        let project_gen = self.project_generation;
        let rel_for_bg = relative_path.clone();

        cx.spawn(async move |this, cx| {
            let syms = cx
                .background_executor()
                .spawn(async move {
                    let content = text::load(&project.root().join(&rel_for_bg))
                        .map(|d| d.text)
                        .unwrap_or_default();
                    if content.is_empty() {
                        return Vec::new();
                    }
                    index.symbols_in_lines(&rel_for_bg, &content, &changed_ranges)
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.editor.update(cx, |ed, cx| {
                    ed.set_diff_changed_symbols(&relative_path, tab_gen, syms, cx);
                });
            });
        })
        .detach();
    }

    fn refresh_open_diff_changed_symbols(&self, cx: &mut Context<Self>) {
        let targets = self.editor.read(cx).open_diff_changed_targets();
        for target in targets {
            self.compute_diff_changed_symbols(
                target.relative_path,
                target.generation,
                target.changed_ranges,
                cx,
            );
        }
    }

    /// 정의로 이동 (`F12`, `⌘/Ctrl+클릭`, 마우스 가운데 클릭, 4단계 2번).
    fn trigger_go_to_definition(
        &mut self,
        anchor_override: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.symbol_index.clone() else {
            self.set_transient_notice("먼저 프로젝트 폴더를 열어 주세요", cx);
            return;
        };
        let Some(ctx) = self.editor.read(cx).active_file_context(cx) else {
            return;
        };
        if !symbols::is_cpp_file(&ctx.abs_path) {
            self.set_transient_notice("C/C++ 파일에서만 정의로 이동할 수 있어요", cx);
            return;
        }
        let anchor = anchor_override.or(ctx.caret_anchor);
        let project_gen = self.project_generation;
        self.goto_generation = self.goto_generation.wrapping_add(1);
        let goto_gen = self.goto_generation;
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        let origin_loc = Some(NavLocation::file(ctx.abs_path.clone(), ctx.line, ctx.col));
        let rel_path = ctx.relative_path.clone();
        let line = ctx.line;
        let col = ctx.col;
        let text = ctx.text;

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let lookup = index.lookup(&rel_path, &text, line, col)?;
                    let decision = resolve_goto_decision(&lookup, &rel_path, line);
                    let fallback_sym = match &decision {
                        GotoDecision::FallbackToUsages(None) => {
                            let outline = index.outline(&rel_path, &text);
                            find_outline_symbol_at(&outline, line, &lookup.name)
                        }
                        GotoDecision::FallbackToUsages(Some(s)) => Some(s.clone()),
                        _ => None,
                    };
                    Some((lookup.name, decision, fallback_sym))
                })
                .await;

            let _ = this.update_in(cx, |wb, window, cx| {
                let current_loc = wb.editor.read(cx).active_cursor_location(cx);
                if !should_apply_cursor_request(
                    project_gen,
                    wb.project_generation,
                    goto_gen,
                    wb.goto_generation,
                    origin_loc.as_ref(),
                    current_loc.as_ref(),
                    wb.quick_open.is_some(),
                ) {
                    return;
                }
                let Some((name, decision, fallback_sym)) = outcome else {
                    wb.set_transient_notice("정의를 찾지 못했어요", cx);
                    return;
                };
                match decision {
                    GotoDecision::Jump(sym) => {
                        wb.navigate_to_location(sym.path, sym.line, sym.col, true, window, cx);
                    }
                    GotoDecision::Pick(targets) => {
                        wb.open_symbol_popup(
                            SymbolPopupKind::DefinitionCandidates {
                                name,
                                symbols: targets,
                            },
                            anchor,
                            window,
                            cx,
                        );
                    }
                    GotoDecision::FallbackToUsages(_) => {
                        if let Some(sym) = fallback_sym {
                            wb.run_usages_for_symbol(
                                sym,
                                UsageFollowUp::FindPanelUsages,
                                anchor,
                                window,
                                cx,
                            );
                        } else {
                            wb.set_transient_notice("참조할 심볼을 찾지 못했어요", cx);
                        }
                    }
                    GotoDecision::NotFound => {
                        wb.set_transient_notice("정의를 찾지 못했어요", cx);
                    }
                }
            });
        })
        .detach();
    }

    /// 참조 찾기 (`⇧F12`), 사용처 팝업 (`⇧⌥F`), 호출하는 곳 (`⌥⌘F`) 공용 진입점 (4단계 3번).
    fn trigger_usages(
        &mut self,
        follow_up: UsageFollowUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.symbol_index.clone() else {
            self.set_transient_notice("먼저 프로젝트 폴더를 열어 주세요", cx);
            return;
        };
        let Some(ctx) = self.editor.read(cx).active_file_context(cx) else {
            return;
        };
        if !symbols::is_cpp_file(&ctx.abs_path) {
            self.set_transient_notice("C/C++ 파일에서만 참조를 찾을 수 있어요", cx);
            return;
        }
        let anchor = ctx.caret_anchor;
        let project_gen = self.project_generation;
        self.goto_generation = self.goto_generation.wrapping_add(1);
        let goto_gen = self.goto_generation;
        if follow_up == UsageFollowUp::ShowUsagesPopup {
            self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        }
        let origin_loc = Some(NavLocation::file(ctx.abs_path.clone(), ctx.line, ctx.col));
        let rel_path = ctx.relative_path;
        let line = ctx.line;
        let col = ctx.col;
        let text = ctx.text;

        cx.spawn_in(window, async move |this, cx| {
            let resolved = cx
                .background_executor()
                .spawn(async move {
                    let lookup = index.lookup(&rel_path, &text, line, col)?;
                    let deduped = dedup_targets_preferring_definitions(&lookup.targets);
                    if lookup.ambiguous && deduped.len() > 1 {
                        return Some((lookup.name, deduped, true));
                    }
                    let target = lookup
                        .here
                        .or_else(|| deduped.into_iter().next())
                        .or_else(|| lookup.targets.into_iter().next())
                        .or_else(|| {
                            if lookup.on_declaration {
                                let outline = index.outline(&rel_path, &text);
                                find_outline_symbol_at(&outline, line, &lookup.name)
                            } else {
                                None
                            }
                        })?;
                    Some((lookup.name, vec![target], false))
                })
                .await;

            let _ = this.update_in(cx, |wb, window, cx| {
                let current_loc = wb.editor.read(cx).active_cursor_location(cx);
                if !should_apply_cursor_request(
                    project_gen,
                    wb.project_generation,
                    goto_gen,
                    wb.goto_generation,
                    origin_loc.as_ref(),
                    current_loc.as_ref(),
                    wb.quick_open.is_some(),
                ) {
                    return;
                }
                let Some((name, targets, ambiguous)) = resolved else {
                    wb.set_transient_notice("커서 아래에서 심볼을 찾지 못했어요", cx);
                    return;
                };
                if ambiguous {
                    wb.open_symbol_popup(
                        SymbolPopupKind::AmbiguousTarget {
                            name,
                            symbols: targets,
                            follow_up,
                        },
                        anchor,
                        window,
                        cx,
                    );
                } else if let Some(target) = targets.into_iter().next() {
                    wb.run_usages_for_symbol(target, follow_up, anchor, window, cx);
                }
            });
        })
        .detach();
    }

    /// 확정된 대상 심볼에 대해 `SymbolIndex::usages_of`를 백그라운드 실행해 찾기 창이나 사용처 팝업에 띄운다.
    fn run_usages_for_symbol(
        &mut self,
        target: Symbol,
        follow_up: UsageFollowUp,
        anchor: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.symbol_index.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        let target_name = target.qualified_name();

        let (req_gen, origin_nav, notice_gen) = match follow_up {
            UsageFollowUp::FindPanelUsages => {
                self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
                let panel_gen = self.find_panel_generation;
                self.bottom = Some(BottomTool::Find);
                self.find_panel.update(cx, |p, cx| {
                    p.set_loading(target_name.clone(), FindViewMode::Usages, cx);
                });
                cx.notify();
                (panel_gen, None, None)
            }
            UsageFollowUp::IncomingCalls => {
                self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
                let panel_gen = self.find_panel_generation;
                self.bottom = Some(BottomTool::Find);
                self.find_panel.update(cx, |p, cx| {
                    p.set_loading(target_name.clone(), FindViewMode::IncomingCalls, cx);
                });
                cx.notify();
                (panel_gen, None, None)
            }
            UsageFollowUp::ShowUsagesPopup => {
                self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
                let popup_gen = self.usages_popup_generation;
                let origin = self.editor.read(cx).active_nav_location(cx);
                let notice =
                    self.set_transient_notice(format!("'{target_name}' 사용처를 찾는 중…"), cx);
                (popup_gen, origin, Some(notice))
            }
        };

        let started = Instant::now();
        cx.spawn_in(window, async move |this, cx| {
            let usages = cx
                .background_executor()
                .spawn(async move { index.usages_of(&target) })
                .await;

            let _ = this.update_in(cx, |wb, window, cx| {
                match follow_up {
                    UsageFollowUp::FindPanelUsages | UsageFollowUp::IncomingCalls => {
                        if wb.project_generation != project_gen
                            || wb.find_panel_generation != req_gen
                        {
                            return;
                        }
                    }
                    UsageFollowUp::ShowUsagesPopup => {
                        let current_nav = wb.editor.read(cx).active_nav_location(cx);
                        if !should_apply_cursor_request(
                            project_gen,
                            wb.project_generation,
                            req_gen,
                            wb.usages_popup_generation,
                            origin_nav.as_ref(),
                            current_nav.as_ref(),
                            wb.quick_open.is_some(),
                        ) {
                            if notice_gen.is_some_and(|g| wb.status_notice_generation == g) {
                                wb.status_notice = None;
                                cx.notify();
                            }
                            return;
                        }
                    }
                }
                eprintln!(
                    "[ide] 참조 찾기 완료: {} ({}건, 다른 클래스 제외 {}건, {}ms)",
                    usages.target.qualified_name(),
                    usages.items.len(),
                    usages.hidden_other_class,
                    started.elapsed().as_millis()
                );
                match follow_up {
                    UsageFollowUp::FindPanelUsages => {
                        wb.bottom = Some(BottomTool::Find);
                        wb.find_panel.update(cx, |p, cx| {
                            p.set_result(usages, FindViewMode::Usages, cx);
                        });
                        cx.notify();
                    }
                    UsageFollowUp::IncomingCalls => {
                        wb.bottom = Some(BottomTool::Find);
                        wb.find_panel.update(cx, |p, cx| {
                            p.set_result(usages, FindViewMode::IncomingCalls, cx);
                        });
                        cx.notify();
                    }
                    UsageFollowUp::ShowUsagesPopup => {
                        if notice_gen.is_some_and(|g| wb.status_notice_generation == g) {
                            wb.status_notice = None;
                        }
                        wb.open_symbol_popup(
                            SymbolPopupKind::UsagesList {
                                usages,
                                show_uncertain: false,
                            },
                            anchor,
                            window,
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn open_symbol_popup(
        &mut self,
        kind: SymbolPopupKind,
        anchor: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_quick_open(window, cx);
        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        let popup = cx.new(|cx| SymbolPopup::new(kind, anchor, window, cx));
        let sub = cx.subscribe_in(
            &popup,
            window,
            |this, _, event: &SymbolPopupEvent, window, cx| match event {
                SymbolPopupEvent::JumpTo { path, line, col } => {
                    let path = path.clone();
                    let line = *line;
                    let col = *col;
                    this.close_symbol_popup(window, cx);
                    this.navigate_to_location(path, line, col, true, window, cx);
                }
                SymbolPopupEvent::PickedTarget {
                    symbol,
                    follow_up,
                    anchor,
                } => {
                    let sym = symbol.clone();
                    let fu = *follow_up;
                    let anc = *anchor;
                    this.close_symbol_popup(window, cx);
                    this.run_usages_for_symbol(sym, fu, anc, window, cx);
                }
                SymbolPopupEvent::OpenInFindPanel(usages) => {
                    let usages = usages.clone();
                    this.close_symbol_popup(window, cx);
                    this.find_panel_generation = this.find_panel_generation.wrapping_add(1);
                    this.bottom = Some(BottomTool::Find);
                    this.find_panel.update(cx, |p, cx| {
                        p.set_result(usages, FindViewMode::Usages, cx);
                    });
                    cx.notify();
                }
                SymbolPopupEvent::SelectFile(path) => {
                    let path = path.clone();
                    this.close_symbol_popup(window, cx);
                    this.open_file_in_editor(path, window, cx);
                }
                SymbolPopupEvent::Close => {
                    this.close_symbol_popup(window, cx);
                }
            },
        );
        self.symbol_popup = Some(popup);
        self._symbol_popup_sub = Some(sub);
        cx.notify();
    }

    fn close_symbol_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.symbol_popup.take().is_some() {
            self._symbol_popup_sub = None;
            let target = self
                .editor
                .read(cx)
                .active_focus_handle(cx)
                .unwrap_or_else(|| self.focus_handle.clone());
            window.focus(&target, cx);
            cx.notify();
        }
    }

    /// 뒤로/앞으로 탐색 기록 항목(`NavLocation`)으로 이동한다 (편집 탭·비교 탭 모두 지원).
    fn navigate_to_nav_location(
        &mut self,
        target: NavLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            NavLocation::File { path, line, col } => {
                self.navigate_to_location(path, line, col, false, window, cx);
            }
            NavLocation::Diff { relative_path } => {
                self.navigate_to_diff(relative_path, window, cx);
            }
        }
    }

    fn navigate_to_diff(
        &mut self,
        relative_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        if self.editor.update(cx, |ed, cx| {
            ed.activate_diff_tab(&relative_path, window, cx)
        }) {
            cx.notify();
            return;
        }
        let target_norm = changes_panel::normalize_rel_path(&relative_path);
        if let Some(change) = self.changeset.as_ref().and_then(|cs| {
            cs.files
                .iter()
                .find(|f| changes_panel::normalize_rel_path(&f.path) == target_norm)
                .cloned()
        }) {
            self.open_diff_for_change_inner(change, false, window, cx);
            return;
        }
        // 비교 탭이 닫혔고 검토 완료로 변경 목록에서도 빠졌다면 원본 파일을 연다.
        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let resolved = match &root {
            Some(r) => project_tree::resolve_path(r, &relative_path),
            None => relative_path,
        };
        self.editor.update(cx, |ed, cx| {
            ed.open_file_at_line(resolved, root, None, window, cx);
        });
        self.set_transient_notice("비교 탭이 닫혀 있어 파일을 열었어요", cx);
        cx.notify();
    }

    /// 지정 파일·줄·열로 이동하며 필요 시 뒤로/앞으로 기록(`nav_history`)에 출발 위치를 남긴다.
    fn navigate_to_location(
        &mut self,
        path: PathBuf,
        line: u32,
        col: u32,
        record_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let resolved = match &root {
            Some(r) => project_tree::resolve_path(r, &path),
            None => path,
        };
        if record_history && let Some(from) = self.editor.read(cx).active_nav_location(cx) {
            let to = NavLocation::file(resolved.clone(), line, col);
            self.nav_history.record_jump(from, &to);
        }
        self.editor.update(cx, |ed, cx| {
            ed.open_file_at_location(
                resolved,
                root,
                Some((line.max(1) as usize, col)),
                window,
                cx,
            );
        });
        cx.notify();
    }

    fn open_file_in_editor(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let resolved = match &root {
            Some(r) => project_tree::resolve_path(r, &path),
            None => path,
        };
        if let Some(from) = self.editor.read(cx).active_nav_location(cx) {
            let same_active_file =
                matches!(&from, NavLocation::File { path, .. } if paths_match(path, &resolved));
            if !same_active_file {
                let to = NavLocation::file(resolved.clone(), 1, 0);
                self.nav_history.record_jump(from, &to);
            }
        }
        self.editor.update(cx, |ed, cx| {
            ed.open_file_at_line(resolved, root, None, window, cx);
        });
        cx.notify();
    }

    fn open_quick_open(
        &mut self,
        mode: QuickOpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 이미 같은 모드로 열려 있으면 다시 눌러 닫는다.
        if let Some(existing) = &self.quick_open
            && existing.read(cx).mode() == mode
        {
            self.close_quick_open(window, cx);
            return;
        }
        self.close_symbol_popup(window, cx);

        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let file_index = self.file_index.clone();
        let file_indexing = self.indexing;
        let symbol_index = self.symbol_index.clone();
        let symbol_indexing = self.symbol_indexing.is_some();
        let recent_files = self.editor.read(cx).recent_files().to_vec();

        let (outline_items, outline_file_name, cursor_line, pending_outline_job) =
            if mode == QuickOpenMode::FileStructure {
                let Some(meta) = self.editor.read(cx).active_file_meta(cx) else {
                    self.set_transient_notice("먼저 C/C++ 파일을 열어 주세요", cx);
                    return;
                };
                if !symbols::is_cpp_file(&meta.abs_path) {
                    self.set_transient_notice("C/C++ 파일에서만 파일 멤버를 볼 수 있어요", cx);
                    return;
                }
                let cached = (!self.outline_dirty)
                    .then(|| {
                        self.structure_panel
                            .read(cx)
                            .current_items_for(&meta.abs_path)
                            .map(|s| s.to_vec())
                    })
                    .flatten();
                let job = if cached.is_none() {
                    self.editor.read(cx).active_file_context(cx).map(|ctx| {
                        (
                            ctx.abs_path,
                            ctx.relative_path,
                            ctx.file_name,
                            ctx.text,
                            ctx.line,
                        )
                    })
                } else {
                    None
                };
                (
                    cached.unwrap_or_default(),
                    Some(meta.file_name),
                    meta.line,
                    job,
                )
            } else {
                (Vec::new(), None, 1, None)
            };

        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);

        let init = QuickOpenInit {
            mode,
            project_root: root,
            file_index,
            file_indexing,
            symbol_index: symbol_index.clone(),
            symbol_indexing,
            recent_files,
            outline_items,
            outline_file_name,
            cursor_line,
        };
        let modal = cx.new(|cx| QuickOpenModal::new(init, window, cx));
        let sub = cx.subscribe_in(
            &modal,
            window,
            |this, _, event: &QuickOpenEvent, window, cx| match event {
                QuickOpenEvent::SelectFile(path) => {
                    let path = path.clone();
                    this.close_quick_open(window, cx);
                    this.open_file_in_editor(path, window, cx);
                }
                QuickOpenEvent::SelectLocation { path, line, col } => {
                    let path = path.clone();
                    let line = *line;
                    let col = *col;
                    this.close_quick_open(window, cx);
                    this.navigate_to_location(path, line, col, true, window, cx);
                }
                QuickOpenEvent::RunCommand(cmd) => {
                    let cmd = *cmd;
                    this.close_quick_open(window, cx);
                    match cmd {
                        QuickCommand::OpenMacroRules => this.open_macro_rules(window, cx),
                        QuickCommand::RebuildSymbols => this.reload_macro_rules_and_rebuild(cx),
                        QuickCommand::SwitchHeaderSource => {
                            this.on_switch_header_source(&SwitchHeaderSource, window, cx);
                        }
                    }
                }
                QuickOpenEvent::Close => {
                    this.close_quick_open(window, cx);
                }
            },
        );

        if let (Some((abs_path, rel_path, file_name, text, line)), Some(idx)) =
            (pending_outline_job, symbol_index)
        {
            let project_gen = self.project_generation;
            self.outline_generation = self.outline_generation.wrapping_add(1);
            let outline_gen = self.outline_generation;
            let weak_modal = modal.downgrade();
            cx.spawn(async move |this, cx| {
                let items = cx
                    .background_executor()
                    .spawn(async move { idx.outline(&rel_path, &text) })
                    .await;
                let items_for_panel = items.clone();
                let _ = weak_modal.update(cx, |m, cx| m.set_outline_items(items, cx));
                let _ = this.update(cx, |wb, cx| {
                    if wb.project_generation != project_gen || wb.outline_generation != outline_gen
                    {
                        return;
                    }
                    let latest_line = wb
                        .editor
                        .read(cx)
                        .active_file_meta(cx)
                        .filter(|m| m.abs_path == abs_path)
                        .map(|m| m.line)
                        .unwrap_or(line);
                    wb.outline_last_file = Some(abs_path.clone());
                    wb.outline_dirty = false;
                    wb.structure_panel.update(cx, |p, cx| {
                        p.set_outline(file_name, abs_path, items_for_panel, latest_line, cx);
                    });
                });
            })
            .detach();
        }

        self.quick_open = Some(modal);
        self._quick_open_sub = Some(sub);
        cx.notify();
    }

    fn close_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_open.take().is_some() {
            self._quick_open_sub = None;
            let target = self
                .editor
                .read(cx)
                .active_focus_handle(cx)
                .unwrap_or_else(|| self.focus_handle.clone());
            window.focus(&target, cx);
            cx.notify();
        }
    }

    fn on_toggle_project_panel(
        &mut self,
        _: &ToggleProjectPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.left = toggle(self.left, LeftTool::Project);
        cx.notify();
    }

    fn on_search_everywhere(
        &mut self,
        _: &SearchEverywhere,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_quick_open(QuickOpenMode::SearchEverywhere, window, cx);
    }

    fn on_go_to_file(&mut self, _: &GoToFile, window: &mut Window, cx: &mut Context<Self>) {
        self.open_quick_open(QuickOpenMode::GoToFile, window, cx);
    }

    fn on_recent_files(&mut self, _: &RecentFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.open_quick_open(QuickOpenMode::RecentFiles, window, cx);
    }

    fn on_open_project(&mut self, _: &OpenProject, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("프로젝트 폴더 열기".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |wb, window, cx| {
                wb.open_project_path(dir, window, cx);
            });
        })
        .detach();
    }

    fn on_locate_current_file(
        &mut self,
        _: &LocateCurrentFile,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active_path) = self.editor.read(cx).active_path().map(PathBuf::from) else {
            return;
        };
        self.left = Some(LeftTool::Project);
        self.project_panel.update(cx, |panel, cx| {
            panel.locate_file(&active_path, cx);
        });
        cx.notify();
    }

    fn on_save_file(&mut self, _: &SaveFile, _window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.save_active(cx);
        });
    }

    fn on_close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |ed, cx| {
            ed.close_active_tab(window, cx);
        });
    }

    fn on_add_note(&mut self, _: &AddNote, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            return;
        }
        self.editor.update(cx, |ed, cx| {
            ed.open_note_composer_on_active(window, cx);
        });
    }

    fn on_focus_editor(&mut self, _: &FocusEditor, window: &mut Window, cx: &mut Context<Self>) {
        if self.symbol_popup.is_some() {
            self.close_symbol_popup(window, cx);
            return;
        }
        if self.quick_open.is_some() {
            self.close_quick_open(window, cx);
            return;
        }
        let closed_note = self
            .editor
            .update(cx, |ed, cx| ed.dismiss_note_composer(window, cx));
        if closed_note {
            return;
        }
        let target = self
            .editor
            .read(cx)
            .active_focus_handle(cx)
            .unwrap_or_else(|| self.focus_handle.clone());
        window.focus(&target, cx);
    }

    fn on_go_to_definition(
        &mut self,
        _: &GoToDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_go_to_definition(None, window, cx);
    }

    fn on_find_usages(&mut self, _: &FindUsages, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_usages(UsageFollowUp::FindPanelUsages, window, cx);
    }

    fn on_show_usages(&mut self, _: &ShowUsages, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_usages(UsageFollowUp::ShowUsagesPopup, window, cx);
    }

    fn on_show_incoming_calls(
        &mut self,
        _: &ShowIncomingCalls,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_usages(UsageFollowUp::IncomingCalls, window, cx);
    }

    fn on_file_structure_popup(
        &mut self,
        _: &FileStructurePopup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_quick_open(QuickOpenMode::FileStructure, window, cx);
    }

    fn on_toggle_structure_panel(
        &mut self,
        _: &ToggleStructurePanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.left = toggle(self.left, LeftTool::Structure);
        if self.left == Some(LeftTool::Structure) {
            self.sync_structure_for_active_tab(cx);
        }
        cx.notify();
    }

    fn on_go_to_symbol(&mut self, _: &GoToSymbol, window: &mut Window, cx: &mut Context<Self>) {
        self.open_quick_open(QuickOpenMode::GoToSymbol, window, cx);
    }

    fn on_go_to_class(&mut self, _: &GoToClass, window: &mut Window, cx: &mut Context<Self>) {
        self.open_quick_open(QuickOpenMode::GoToClass, window, cx);
    }

    fn on_switch_header_source(
        &mut self,
        _: &SwitchHeaderSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rel_path) = self.editor.read(cx).active_relative_path() else {
            return;
        };
        let Some(files) = self.file_index.clone() else {
            self.set_transient_notice("파일 목록을 준비하는 중이에요", cx);
            return;
        };
        let matches = symbols::counterparts(&files, &rel_path);
        match matches.len() {
            0 => {
                self.set_transient_notice("짝이 되는 헤더/소스 파일을 찾지 못했어요", cx);
            }
            1 => {
                let target = matches.into_iter().next().unwrap();
                self.open_file_in_editor(target, window, cx);
            }
            _ => {
                let current_name = rel_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| changes_panel::normalize_rel_path(&rel_path));
                let anchor = self.editor.read(cx).active_caret_anchor(cx);
                self.open_symbol_popup(
                    SymbolPopupKind::Counterparts {
                        current_name,
                        files: matches,
                    },
                    anchor,
                    window,
                    cx,
                );
            }
        }
    }

    fn on_navigate_back(&mut self, _: &NavigateBack, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.editor.read(cx).active_nav_location(cx);
        if let Some(target) = self.nav_history.go_back(current) {
            self.navigate_to_nav_location(target, window, cx);
        }
    }

    fn on_navigate_forward(
        &mut self,
        _: &NavigateForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.editor.read(cx).active_nav_location(cx);
        if let Some(target) = self.nav_history.go_forward(current) {
            self.navigate_to_nav_location(target, window, cx);
        }
    }

    fn on_toggle_find_panel(
        &mut self,
        _: &ToggleFindPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bottom = toggle(self.bottom, BottomTool::Find);
        cx.notify();
    }

    fn on_open_macro_rules(
        &mut self,
        _: &OpenMacroRules,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_macro_rules(window, cx);
    }

    fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composing = self.is_ime_composing(cx);
        if self
            .double_shift
            .on_modifiers_changed(event.modifiers, composing, Instant::now())
        {
            self.on_search_everywhere(&SearchEverywhere, window, cx);
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (badge_char, project_label) = match &self.project {
            Some(p) => {
                let name = p.name();
                let ch = name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "P".into());
                (ch, name)
            }
            None => ("–".into(), "열린 프로젝트 없음".into()),
        };
        let changes_read = self.changes_panel.read(cx);
        let change_count = changes_read.change_count();
        let initializing_baseline = changes_read.is_initializing_baseline();
        let review_loading = changes_read.is_loading();
        let issue_count = self.problems_panel.read(cx).issue_count();
        let can_back = self.nav_history.can_go_back();
        let can_forward = self.nav_history.can_go_forward();

        // 라이브러리 기본은 위아래 그라데이션이라, Rider처럼 단색으로 덮는다.
        TitleBar::new().bg(rgb(PANEL_BG)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .size_full()
                .pr_2()
                .text_size(px(FONT))
                // 왼쪽: 프로젝트 위젯 + 뒤로/앞으로 + 검토 후 변경 요약 (Windows TitleBar 드래그 충돌 방지)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .id("toolbar-project")
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .px_2()
                                .py_1()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(HOVER_BG)))
                                .tooltip(|window, cx| {
                                    Tooltip::new(keymap::tooltip_with_shortcut(
                                        "프로젝트 열기",
                                        ShortcutId::OpenProject,
                                    ))
                                    .build(window, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.on_open_project(&OpenProject, window, cx);
                                }))
                                .child(
                                    div()
                                        .size_5()
                                        .rounded(px(4.))
                                        .bg(rgb(if self.project.is_some() {
                                            ACCENT
                                        } else {
                                            SELECTED_BG
                                        }))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(FONT_SMALL))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xffffff))
                                        .child(badge_char),
                                )
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(project_label))
                                .child(
                                    Icon::new(IconName::ChevronDown)
                                        .size_3()
                                        .text_color(rgb(MUTED)),
                                ),
                        )
                        .when(self.project.is_some(), |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .id("toolbar-nav-back")
                                            .size(px(24.))
                                            .rounded(px(5.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(rgb(if can_back { MUTED } else { SUBTLE }))
                                            .when(can_back, |b| {
                                                b.cursor_pointer()
                                                    .hover(|s| {
                                                        s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT))
                                                    })
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, window, cx| {
                                                            window.prevent_default();
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.on_navigate_back(
                                                            &NavigateBack,
                                                            window,
                                                            cx,
                                                        );
                                                    }))
                                            })
                                            .tooltip(|window, cx| {
                                                Tooltip::new(keymap::tooltip_with_shortcut(
                                                    "뒤로",
                                                    ShortcutId::NavigateBack,
                                                ))
                                                .build(window, cx)
                                            })
                                            .child(Icon::new(IconName::ArrowLeft).size_3p5()),
                                    )
                                    .child(
                                        div()
                                            .id("toolbar-nav-forward")
                                            .size(px(24.))
                                            .rounded(px(5.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(rgb(if can_forward {
                                                MUTED
                                            } else {
                                                SUBTLE
                                            }))
                                            .when(can_forward, |b| {
                                                b.cursor_pointer()
                                                    .hover(|s| {
                                                        s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT))
                                                    })
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, window, cx| {
                                                            window.prevent_default();
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.on_navigate_forward(
                                                            &NavigateForward,
                                                            window,
                                                            cx,
                                                        );
                                                    }))
                                            })
                                            .tooltip(|window, cx| {
                                                Tooltip::new(keymap::tooltip_with_shortcut(
                                                    "앞으로",
                                                    ShortcutId::NavigateForward,
                                                ))
                                                .build(window, cx)
                                            })
                                            .child(Icon::new(IconName::ArrowRight).size_3p5()),
                                    ),
                            )
                        })
                        .when(self.project.is_some(), |d| {
                            let (icon, icon_color, label) = if initializing_baseline {
                                (
                                    IconName::LoaderCircle,
                                    INFO,
                                    "처음 기준점을 찍는 중…".to_string(),
                                )
                            } else if review_loading {
                                (IconName::LoaderCircle, MUTED, "변경 확인 중…".to_string())
                            } else {
                                (
                                    IconName::FileDiff,
                                    if change_count > 0 { INFO } else { MUTED },
                                    format!("검토 후 변경 {change_count}개"),
                                )
                            };
                            d.child(
                                div()
                                    .id("toolbar-changes")
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .text_size(px(FONT_SMALL))
                                    .when(change_count > 0 || initializing_baseline, |b| {
                                        b.bg(rgb(TOGGLE_ACTIVE_BG))
                                            .text_color(rgb(TEXT))
                                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                                    })
                                    .when(change_count == 0 && !initializing_baseline, |b| {
                                        b.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(HOVER_BG)))
                                    })
                                    .tooltip(|window, cx| {
                                        Tooltip::new("변경 도구 창 열기").build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.left = Some(LeftTool::Changes);
                                        cx.notify();
                                    }))
                                    .child(Icon::new(icon).size_3p5().text_color(rgb(icon_color)))
                                    .child(label),
                            )
                        })
                        .when(issue_count > 0, |d| {
                            d.child(
                                div()
                                    .id("toolbar-build-issues")
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .bg(rgb(WARNING_BG))
                                    .hover(|s| s.bg(rgb(WARNING_BG_HOVER)))
                                    .cursor_pointer()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(WARNING))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("문제 도구 창에서 빌드 파일 누락 경고 보기")
                                            .build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.bottom = Some(BottomTool::Problems);
                                        cx.notify();
                                    }))
                                    .child(Icon::new(IconName::TriangleAlert).size_3p5())
                                    .child(format!("빌드 파일 경고 {issue_count}개")),
                            )
                        }),
                )
                // 오른쪽: 빌드 대상 + 빌드 버튼(5단계), 검색(1단계).
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(rgb(SUBTLE))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .child("빌드 대상 없음")
                                .child(Icon::new(IconName::ChevronDown).size_3()),
                        )
                        .child(toolbar_icon(IconName::Hammer))
                        .child(
                            div()
                                .id("toolbar-search")
                                .size(px(28.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .text_color(rgb(MUTED))
                                .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                                .tooltip(|window, cx| {
                                    Tooltip::new(keymap::tooltip_with_shortcut(
                                        "어디서나 검색",
                                        ShortcutId::SearchEverywhere,
                                    ))
                                    .build(window, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.on_search_everywhere(&SearchEverywhere, window, cx);
                                }))
                                .child(Icon::new(IconName::Search).size_4()),
                        ),
                ),
        )
    }

    fn left_stripe(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project_tip = keymap::tooltip_with_shortcut("프로젝트", ShortcutId::ToggleProjectPanel);
        let structure_tip = keymap::tooltip_with_shortcut("구조", ShortcutId::ToggleStructurePanel);
        let changes_read = self.changes_panel.read(cx);
        let change_count = changes_read.change_count();
        let initializing_baseline = changes_read.is_initializing_baseline();
        let issue_count = self.problems_panel.read(cx).issue_count();
        let find_count = self.find_panel.read(cx).result_count();
        let changes_tip = if initializing_baseline {
            "변경 (처음 기준점을 찍는 중…)".to_string()
        } else if change_count > 0 {
            format!("변경 ({change_count})")
        } else {
            "변경".to_string()
        };
        let find_tip = if find_count > 0 {
            format!(
                "찾기 ({find_count}) ({})",
                keymap::display(ShortcutId::ToggleFindPanel)
            )
        } else {
            keymap::tooltip_with_shortcut("찾기", ShortcutId::ToggleFindPanel)
        };
        let problems_tip = if issue_count > 0 {
            format!("문제 ({issue_count})")
        } else {
            "문제".to_string()
        };

        let top = [
            (
                LeftTool::Project,
                IconName::Folder,
                "left-project",
                project_tip,
                false,
            ),
            (
                LeftTool::Changes,
                IconName::FileDiff,
                "left-changes",
                changes_tip,
                change_count > 0,
            ),
            (
                LeftTool::Structure,
                IconName::ListTree,
                "left-structure",
                structure_tip,
                false,
            ),
        ];
        let bottom = [
            (
                BottomTool::Find,
                IconName::SearchCode,
                "bottom-find",
                find_tip,
                find_count > 0,
            ),
            (
                BottomTool::Build,
                IconName::Hammer,
                "bottom-build",
                "빌드".to_string(),
                false,
            ),
            (
                BottomTool::Problems,
                IconName::CircleAlert,
                "bottom-problems",
                problems_tip,
                issue_count > 0,
            ),
        ];
        stripe()
            .border_r_1()
            .children(top.map(|(tool, icon, id, label, badge)| {
                stripe_button(id, icon, label, self.left == Some(tool), badge).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.left = toggle(this.left, tool);
                        if this.left == Some(LeftTool::Structure) {
                            this.sync_structure_for_active_tab(cx);
                        }
                        cx.notify();
                    }),
                )
            }))
            .child(div().flex_1())
            .children(bottom.map(|(tool, icon, id, label, badge)| {
                stripe_button(id, icon, label, self.bottom == Some(tool), badge).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.bottom = toggle(this.bottom, tool);
                        cx.notify();
                    }),
                )
            }))
    }

    fn right_stripe(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let blocked = self.agents.read(cx).blocked_count() > 0;
        let notes_read = self.notes_panel.read(cx);
        let changed_notes = notes_read.changed_count();
        let active_notes = notes_read.active_count();
        let notes_tip = if changed_notes > 0 {
            format!("지시 기록 (다시 볼 것 {changed_notes})")
        } else if active_notes > 0 {
            format!("지시 기록 ({active_notes})")
        } else {
            "지시 기록".to_string()
        };

        let tools = [
            (
                RightTool::Agents,
                IconName::Bot,
                "right-agents",
                "에이전트".to_string(),
                blocked,
            ),
            (
                RightTool::Notes,
                IconName::MessageSquare,
                "right-notes",
                notes_tip,
                changed_notes > 0,
            ),
        ];
        stripe()
            .border_l_1()
            .children(tools.map(|(tool, icon, id, label, badge)| {
                stripe_button(id, icon, label, self.right == Some(tool), badge).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.right = toggle(this.right, tool);
                        cx.notify();
                    }),
                )
            }))
    }

    fn left_panel(&self) -> AnyElement {
        match self.left {
            Some(LeftTool::Project) => self.project_panel.clone().into_any_element(),
            Some(LeftTool::Changes) => self.changes_panel.clone().into_any_element(),
            Some(LeftTool::Structure) => self.structure_panel.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn right_panel(&self) -> AnyElement {
        match self.right {
            Some(RightTool::Agents) => self.agents.clone().into_any_element(),
            Some(RightTool::Notes) => self.notes_panel.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn bottom_panel(&self) -> AnyElement {
        let Some(tool) = self.bottom else {
            return div().into_any_element();
        };
        match tool {
            BottomTool::Find => self.find_panel.clone().into_any_element(),
            BottomTool::Build => tool_window(
                "빌드",
                None,
                placeholder(
                    "빌드 출력과 오류",
                    "5단계에서 만들어요 (Windows: Visual Studio, macOS: Linux 서버 원격 빌드)",
                ),
            )
            .into_any_element(),
            BottomTool::Problems => self.problems_panel.clone().into_any_element(),
        }
    }

    fn macro_warnings_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.macro_warnings.is_empty() {
            return None;
        }
        let summary = if self.macro_warnings.len() == 1 {
            format!(".ide/macros.txt 경고: {}", self.macro_warnings[0])
        } else {
            format!(
                ".ide/macros.txt 경고 {}건: {} …",
                self.macro_warnings.len(),
                self.macro_warnings[0]
            )
        };
        Some(
            div()
                .flex_shrink_0()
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
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size_3p5()
                        .flex_shrink_0(),
                )
                .child(div().flex_1().min_w_0().truncate().child(summary))
                .child(
                    div()
                        .id("macro-warn-open")
                        .flex_shrink_0()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(rgb(HOVER_BG))
                        .hover(|s| s.bg(rgb(SELECTED_BG)))
                        .cursor_pointer()
                        .text_color(rgb(TEXT))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_macro_rules(window, cx);
                        }))
                        .child("열기"),
                )
                .child(
                    div()
                        .id("macro-warn-dismiss")
                        .flex_shrink_0()
                        .size(px(20.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(WARNING_BG_HOVER)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.macro_warnings.clear();
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::Close).size_3()),
                ),
        )
    }

    fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let (herdr_color, herdr_text) = self.agents.read(cx).status_summary();
        let tab_status = self.editor.read(cx).active_status(cx);
        let symbol_progress = self.symbol_indexing.map(|(done, total)| {
            if total > 0 {
                format!("심볼 색인 중 {done}/{total}")
            } else {
                "심볼 색인 중…".to_string()
            }
        });
        let left_text = match (&self.status_notice, &tab_status) {
            (Some(notice), _) => notice.clone(),
            (None, Some(ActiveTabStatus::File(st))) => st.relative_path.clone(),
            (None, Some(ActiveTabStatus::Diff(st))) => format!("비교 · {}", st.relative_path),
            (None, None) => self
                .project
                .as_ref()
                .map(|p| p.root().display().to_string())
                .unwrap_or_else(|| "IDE (가칭)".into()),
        };

        div()
            .flex_shrink_0()
            .h(px(24.))
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(PANEL_BG))
            .border_t_1()
            .border_color(rgb(SEAM))
            .text_size(px(FONT_SMALL))
            .text_color(rgb(MUTED))
            .child(div().min_w_0().truncate().child(left_text))
            .child(div().flex_1())
            .when_some(symbol_progress, |d, text| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(rgb(INFO))
                        .child(Icon::new(IconName::LoaderCircle).size_3())
                        .child(text),
                )
                .child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("|"))
            })
            .when_some(tab_status, |d, status| match status {
                ActiveTabStatus::File(st) => d
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(format!("{}:{}", st.line, st.column)),
                    )
                    .child(div().flex_shrink_0().child(st.line_ending_label))
                    .child(
                        div()
                            .flex_shrink_0()
                            .when(st.is_lossy, |d| d.text_color(rgb(WARNING)))
                            .child(if st.is_lossy {
                                format!("{} (읽기 전용)", st.encoding_label)
                            } else {
                                st.encoding_label.to_string()
                            }),
                    )
                    .child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("|")),
                ActiveTabStatus::Diff(st) => d
                    .when_some(st.status_label, |d, label| {
                        d.child(div().flex_shrink_0().child(label))
                    })
                    .when(!st.binary && st.additions > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_color(rgb(SUCCESS))
                                .child(format!("+{}", st.additions)),
                        )
                    })
                    .when(!st.binary && st.deletions > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_color(rgb(DELETED))
                                .child(format!("-{}", st.deletions)),
                        )
                    })
                    .when_some(st.encoding_label, |d, enc| {
                        d.child(div().flex_shrink_0().child(enc))
                    })
                    .child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("|")),
            })
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().size_1p5().rounded_full().bg(rgb(herdr_color)))
                    .child(herdr_text),
            )
    }
}

impl Render for Workbench {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let center_split = v_resizable("workbench-v-split")
            .with_state(&self.v_split)
            .child(
                resizable_panel()
                    .size_range(px(160.)..Pixels::MAX)
                    .child(self.editor.clone()),
            )
            .child(
                resizable_panel()
                    .visible(self.bottom.is_some())
                    .fixed()
                    .size(px(200.))
                    .size_range(px(120.)..px(480.))
                    .child(self.bottom_panel()),
            );

        let main_split = h_resizable("workbench-h-split")
            .with_state(&self.h_split)
            .child(
                resizable_panel()
                    .visible(self.left.is_some())
                    .fixed()
                    .size(px(260.))
                    .size_range(px(180.)..px(520.))
                    .child(self.left_panel()),
            )
            .child(
                resizable_panel()
                    .size_range(px(320.)..Pixels::MAX)
                    .child(center_split),
            )
            .child(
                resizable_panel()
                    .visible(self.right.is_some())
                    .fixed()
                    .size(px(340.))
                    .size_range(px(220.)..px(560.))
                    .child(self.right_panel()),
            );

        let macro_banner = self.macro_warnings_banner(cx);

        div()
            .id("workbench-root")
            .relative()
            .key_context(keymap::WORKBENCH_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| {
                    this.on_navigate_back(&NavigateBack, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| {
                    this.on_navigate_forward(&NavigateForward, window, cx);
                }),
            )
            .on_action(cx.listener(Self::on_toggle_project_panel))
            .on_action(cx.listener(Self::on_search_everywhere))
            .on_action(cx.listener(Self::on_go_to_file))
            .on_action(cx.listener(Self::on_recent_files))
            .on_action(cx.listener(Self::on_open_project))
            .on_action(cx.listener(Self::on_locate_current_file))
            .on_action(cx.listener(Self::on_save_file))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_add_note))
            .on_action(cx.listener(Self::on_focus_editor))
            .on_action(cx.listener(Self::on_go_to_definition))
            .on_action(cx.listener(Self::on_find_usages))
            .on_action(cx.listener(Self::on_show_usages))
            .on_action(cx.listener(Self::on_show_incoming_calls))
            .on_action(cx.listener(Self::on_file_structure_popup))
            .on_action(cx.listener(Self::on_toggle_structure_panel))
            .on_action(cx.listener(Self::on_go_to_symbol))
            .on_action(cx.listener(Self::on_go_to_class))
            .on_action(cx.listener(Self::on_switch_header_source))
            .on_action(cx.listener(Self::on_navigate_back))
            .on_action(cx.listener(Self::on_navigate_forward))
            .on_action(cx.listener(Self::on_toggle_find_panel))
            .on_action(cx.listener(Self::on_open_macro_rules))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(EDITOR_BG))
            .text_color(rgb(TEXT))
            .text_size(px(FONT))
            .child(self.toolbar(cx))
            .when_some(macro_banner, |d, banner| d.child(banner))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    // 툴바 아래 경계선은 TitleBar가 그린다 (title_bar_border).
                    .child(self.left_stripe(cx))
                    .child(div().flex_1().min_w_0().h_full().child(main_split))
                    .child(self.right_stripe(cx)),
            )
            .child(self.status_bar(cx))
            .when_some(self.quick_open.clone(), |d, modal| d.child(modal))
            .when_some(self.symbol_popup.clone(), |d, popup| d.child(popup))
    }
}

/// 비동기 커서 기반 탐색(`F12`, `⇧F12`, `⇧⌥F`, `⌥⌘F`) 결과가 도착했을 때 적용해도 되는지 판정한다.
/// 프로젝트나 요청 세대가 바뀌었거나, 빠른 열기가 열렸거나, 활성 파일·커서가 요청 때와 달라졌으면 버린다.
fn should_apply_cursor_request(
    expected_project_gen: u64,
    current_project_gen: u64,
    expected_req_gen: u64,
    current_req_gen: u64,
    origin_loc: Option<&NavLocation>,
    current_loc: Option<&NavLocation>,
    quick_open_active: bool,
) -> bool {
    expected_project_gen == current_project_gen
        && expected_req_gen == current_req_gen
        && !quick_open_active
        && origin_loc.is_some()
        && origin_loc == current_loc
}

/// 저장된 경로가 프로젝트의 `.ide/macros.txt`인지 OS 구분자·대소문자(Windows)를 고려해 판정한다.
fn is_macro_rules_path(
    saved: &std::path::Path,
    project_root: &std::path::Path,
    known_macro_path: Option<&std::path::Path>,
) -> bool {
    if let Some(known) = known_macro_path
        && paths_match(saved, known)
    {
        return true;
    }
    let expected = project_root.join(".ide").join("macros.txt");
    paths_match(saved, &expected)
}

fn paths_match(a: &std::path::Path, b: &std::path::Path) -> bool {
    let na = a.to_string_lossy().replace('\\', "/");
    let nb = b.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        na.eq_ignore_ascii_case(&nb)
    } else {
        na == nb
    }
}

/// 같은 도구 창을 다시 누르면 닫고, 다른 것을 누르면 바꾼다.
fn toggle<T: PartialEq>(current: Option<T>, clicked: T) -> Option<T> {
    if current.as_ref() == Some(&clicked) {
        None
    } else {
        Some(clicked)
    }
}

/// 도구 창 아이콘 막대 (Rider의 왼쪽·오른쪽 세로 막대).
fn stripe() -> Div {
    div()
        .flex_shrink_0()
        .w(px(40.))
        .py_2()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .bg(rgb(PANEL_BG))
        .border_color(rgb(SEAM))
}

/// 막대 버튼. 마우스를 올리면 이름이 뜨고, `badge`면 오른쪽 위에 주황 점을 띄운다.
fn stripe_button(
    id: &'static str,
    icon: IconName,
    label: String,
    active: bool,
    badge: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(rgb(if active { TEXT } else { MUTED }))
        .when(active, |d| d.bg(rgb(SELECTED_BG)))
        .when(!active, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(Icon::new(icon).size_4())
        .when(badge, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .right(px(4.))
                    .size(px(7.))
                    .rounded_full()
                    .bg(rgb(WARNING)),
            )
        })
}

fn toolbar_icon(icon: IconName) -> Div {
    div()
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .child(Icon::new(icon).size_4())
}

/// Rider 도구 창: 위에 제목 줄, 아래 스크롤 가능한 내용.
pub(crate) fn tool_window(title: &'static str, badge: Option<String>, body: Div) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(rgb(PANEL_BG))
        .child(
            div()
                .flex_shrink_0()
                .h(px(36.))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .when_some(badge, |d, b| d.child(div().text_color(rgb(MUTED)).child(b))),
        )
        .child(
            div()
                .id(SharedString::from(format!("tool-body-{title}")))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
}

/// 아직 만들지 않은 도구 창의 안내.
pub(crate) fn placeholder(what: &'static str, when: &'static str) -> Div {
    div()
        .p_3()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(MUTED)).child(what))
        .child(
            div()
                .text_size(px(FONT_SMALL))
                .text_color(rgb(SUBTLE))
                .child(when),
        )
}

fn main() {
    let launched = Instant::now();
    let initial_dir = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            keymap::init(cx);
            theme::apply(cx);
            syntax::register_cpp();

            // macOS에서 GPUI는 마지막 창을 닫아도 계속 실행된다. 이 IDE는 창이 하나라서 그때 종료한다.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // 양쪽 도구 창과 막대를 열어도 가운데 에디터 영역이 남는 최소 크기.
                window_min_size: Some(size(px(900.), px(520.))),
                // 툴바를 제목 표시줄 자리에 그린다 (Rider New UI처럼). Windows 창 버튼도 TitleBar가 그린다.
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("IDE (가칭)");
                cx.new(|cx| Workbench::new(launched, initial_dir, window, cx))
            })
            .expect("창을 열지 못함");
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui_kit::AssetSource;
    use gpui_kit::assets::IconName;

    use super::{AppAssets, NavLocation, is_macro_rules_path, should_apply_cursor_request};

    /// 화면에서 쓰는 모든 Lucide 아이콘 SVG가 `AppAssets`에 등록되어 있는지 확인한다.
    #[test]
    fn all_used_icons_load_from_app_assets() {
        let used = [
            IconName::ArrowDown,
            IconName::ArrowLeft,
            IconName::ArrowLeftRight,
            IconName::ArrowRight,
            IconName::ArrowUp,
            IconName::Bot,
            IconName::Box,
            IconName::Boxes,
            IconName::Braces,
            IconName::Check,
            IconName::CheckCheck,
            IconName::ChevronDown,
            IconName::ChevronRight,
            IconName::CircleAlert,
            IconName::CircleCheck,
            IconName::Clock,
            IconName::Close,
            IconName::Columns2,
            IconName::Crosshair,
            IconName::Diamond,
            IconName::ExternalLink,
            IconName::File,
            IconName::FileCode,
            IconName::FileDiff,
            IconName::FileMinus,
            IconName::FilePen,
            IconName::FilePlus,
            IconName::Folder,
            IconName::FolderOpen,
            IconName::GitBranch,
            IconName::Hammer,
            IconName::Hash,
            IconName::Info,
            IconName::Layers,
            IconName::ListOrdered,
            IconName::ListTree,
            IconName::LoaderCircle,
            IconName::Lock,
            IconName::MessageSquare,
            IconName::MessageSquarePlus,
            IconName::Package,
            IconName::PanelBottomOpen,
            IconName::Pencil,
            IconName::PhoneIncoming,
            IconName::RefreshCw,
            IconName::Rows2,
            IconName::Save,
            IconName::Search,
            IconName::SearchCode,
            IconName::Send,
            IconName::SlidersHorizontal,
            IconName::Square,
            IconName::SquareCheck,
            IconName::SquareFunction,
            IconName::Tag,
            IconName::Trash,
            IconName::TriangleAlert,
            IconName::Type,
            IconName::Undo2,
            IconName::Variable,
        ];
        for icon in used {
            let path = icon.path();
            let loaded = AppAssets
                .load(path.as_ref())
                .unwrap_or_else(|e| panic!("아이콘 로드 오류 ({path}): {e}"));
            assert!(loaded.is_some(), "아이콘 SVG 누락: {path}");
        }
    }

    #[test]
    fn detects_project_macro_rules_file_on_save() {
        let root = Path::new("/proj/game-server");
        assert!(is_macro_rules_path(
            Path::new("/proj/game-server/.ide/macros.txt"),
            root,
            None
        ));
        assert!(!is_macro_rules_path(
            Path::new("/proj/game-server/src/main.cpp"),
            root,
            None
        ));
    }

    #[test]
    fn rejects_stale_async_cursor_requests_when_gen_or_cursor_changed() {
        let origin = NavLocation::file("/proj/src/A.cpp".into(), 42, 8);
        let moved = NavLocation::file("/proj/src/A.cpp".into(), 43, 8);
        let diff = NavLocation::diff("src/A.cpp".into());

        assert!(should_apply_cursor_request(
            1,
            1,
            5,
            5,
            Some(&origin),
            Some(&origin),
            false
        ));
        // 요청 세대가 바뀌면(다른 F12·편집·이동 등) 버린다
        assert!(!should_apply_cursor_request(
            1,
            1,
            5,
            6,
            Some(&origin),
            Some(&origin),
            false
        ));
        // 커서가 이동하면 버린다
        assert!(!should_apply_cursor_request(
            1,
            1,
            5,
            5,
            Some(&origin),
            Some(&moved),
            false
        ));
        // 비교 탭으로 바뀌어도 버린다
        assert!(!should_apply_cursor_request(
            1,
            1,
            5,
            5,
            Some(&origin),
            Some(&diff),
            false
        ));
        // 빠른 열기가 떠 있으면 포커스를 뺏지 않도록 버린다
        assert!(!should_apply_cursor_request(
            1,
            1,
            5,
            5,
            Some(&origin),
            Some(&origin),
            true
        ));
    }
}
