// Windows 배포 빌드에서는 콘솔 창 없이 GUI 앱으로 실행한다. (디버그 빌드는 로그를 보려고 콘솔 유지)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! IDE 작업 창. 배치는 Rider New UI를 따른다 (docs/plan.md 3-8):
//! 위 툴바 / 왼쪽·오른쪽 도구 창 막대 / 크기 조절 가능한 도구 창 / 가운데 에디터 / 아래 도구 창 / 상태바.

mod agents;
mod build_diagnostics;
mod build_panel;
mod changes_panel;
mod clangd_ui;
mod editor;
mod editor_folding;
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
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::{ResizeHandleContext, ResizeHandleRenderer, ResizeHandleState};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, TitleBar};
use gpui_kit::{prelude::*, *};
use herdr_client::Client as HerdrClient;
use ide_core::build::{
    self, BuildAction, BuildEvent, BuildHandle, BuildOutcome, BuildRequest, BuildSettings,
    Diagnostic as BuildDiagnostic, VsInstall,
};
use ide_core::buildfiles::{self, BuildFileIssue};
use ide_core::clangd::{
    self, AskError, CallDir, Clangd, ClangdBinary, ClangdConfig, ClangdEvent, ClangdSettings,
    DOWNLOAD_MB, FileState,
};
use ide_core::compdb::{self, CdbReport, CdbRequest};
use ide_core::notes::{Note, NoteStatus, NoteStore, PreparedSend};
use ide_core::project::{FileIndex, Project};
use ide_core::recent::{RecentEntry, RecentList};
use ide_core::review::{ChangeSet, DiffOptions, FileChange, ReviewRepo};
use ide_core::solution::{self, OpenPlan, Solution, SolutionProject};
use ide_core::symbols::{
    self, MacroRules, OutlineItem, Symbol, SymbolIndex, SymbolKind, UsageScope,
};
use ide_core::text;
use ide_core::watch::{FileEvent, ProjectWatcher};

use agents::{AgentsPanel, AgentsPanelEvent};
use build_panel::{BuildPanel, BuildPanelEvent, BuildSetupBanner, format_diagnostic_note_text};
use changes_panel::{ChangesPanel, ChangesPanelEvent, default_diff_options};
use clangd_ui::{
    ClangdPhase, MissingIncludesState, format_failed_projects_notice, status_bar_view,
    top_prefetch_paths_from_calls, top_prefetch_paths_from_usages,
};
use editor::{ActiveTabStatus, EditorWorkspace, EditorWorkspaceEvent};
use find_panel::{FindPanel, FindPanelEvent, FindViewMode};
use keymap::{
    AddNote, BuildCurrentProject, BuildSolution, CancelBuild, CleanSolution, CloseTab,
    DoubleShiftTracker, FileStructurePopup, FindUsages, FocusEditor, GoToClass, GoToDefinition,
    GoToFile, GoToSymbol, LocateCurrentFile, NavigateBack, NavigateForward, NextBuildError,
    OpenFolder, OpenMacroRules, OpenProject, PrevBuildError, RebuildSolution, RecentFiles,
    SaveFile, SearchEverywhere, ShortcutId, ShowIncomingCalls, ShowOutgoingCalls, ShowUsages,
    SwitchHeaderSource, ToggleBuildPanel, ToggleFindPanel, ToggleProblemsPanel, ToggleProjectPanel,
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
        Download,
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
        PhoneOutgoing,
        Play,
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

/// 제목 줄 드롭다운 선택기 열림 상태.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolbarDropdown {
    ProjectMenu,
    SolutionPicker,
    BuildConfig,
    RunTarget,
    BuildActions,
}

/// 최근 목록 항목 열기 백그라운드 결과.
enum RecentOpenOutcome {
    Opened {
        project: Project,
        plan: OpenPlan,
        recent_items: Vec<(RecentEntry, bool)>,
    },
    Missing(Vec<(RecentEntry, bool)>),
    Failed(std::io::Error),
}

/// Visual Studio 확인이나 도구 집합 선택을 마친 뒤 바로 이어서 실행할 빌드 요청.
#[derive(Clone, Copy, Debug)]
struct PendingBuild {
    action: BuildAction,
    only_current_project: bool,
}

/// 상태바 왼쪽 위치 경로 한 조각을 눌렀을 때 이동할 대상.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BreadcrumbTarget {
    SolutionRoot,
    SolutionProject {
        project_name: String,
    },
    SolutionFilter {
        project_name: String,
        filter_prefix: String,
    },
    ProjectRoot,
    Directory(PathBuf),
    File(PathBuf),
    Symbol {
        path: PathBuf,
        line: u32,
        col: u32,
    },
}

/// 상태바 왼쪽 위치 경로 항목.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BreadcrumbItem {
    label: String,
    target: BreadcrumbTarget,
}

/// 저장하지 않은 편집이 있을 때 창 안에 띄우는 한국어 종료 확인 모달 상태.
/// Windows 기본 `TaskDialogIndirect`의 영어 `"Warning"` 제목을 피하고
/// macOS·Windows 모두에서 같은 한국어 `"종료 확인"` 대화 상자를 보여 준다.
struct CloseConfirmState {
    focus_handle: FocusHandle,
    dirty_names: Vec<String>,
    /// 0: 모두 저장하고 종료, 1: 저장하지 않고 종료, 2: 취소.
    selected_button: usize,
    /// `[모두 저장하고 종료]` 선택 후 백그라운드 저장이 진행 중인지 여부.
    saving: bool,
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
    build_panel: Entity<BuildPanel>,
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
    /// 열기 요청(`plan_open`) 세대. 실패한 열기 시도가 이미 열린 프로젝트 작업을 끊지 않게 분리한다.
    open_request_generation: u64,
    /// 현재 프로젝트에서 열린 솔루션(`.sln`). 없으면 `None`.
    solution: Option<Solution>,
    /// 프로젝트 루트 아래에서 찾은 모든 솔루션 목록 (루트 기준 상대 경로).
    available_solutions: Vec<PathBuf>,
    /// 현재 선택된 솔루션 (루트 기준 상대 경로). 파일 감시로 다시 읽을 때도 유지한다.
    selected_solution_path: Option<PathBuf>,
    solution_generation: u64,
    solution_reload_pending: bool,
    /// 앱 전체 최근 프로젝트·솔루션 목록과 각 루트 폴더의 존재 여부(백그라운드에서 확인).
    recent_items: Vec<(RecentEntry, bool)>,
    /// 현재 git 브랜치(또는 분리된 HEAD 짧은 해시). 없으면 제목 줄에서 숨긴다.
    git_branch: Option<String>,
    /// 제목 줄에서 선택한 빌드 구성 (예: `"Release|x64"`). `.ide/build.json`에도 저장된다.
    selected_configuration: Option<String>,
    /// 제목 줄에서 선택한 실행·프로젝트 빌드 대상 프로젝트 이름.
    selected_run_target: Option<String>,
    /// 제목 줄 드롭다운(빌드 구성 / 실행 대상 / 빌드 작업) 열림 상태.
    toolbar_dropdown: Option<ToolbarDropdown>,
    /// 이 PC에서 찾은 Visual Studio / Build Tools 설치 목록 (최신순).
    vs_installs: Vec<VsInstall>,
    vs_scanned: bool,
    vs_scanning: bool,
    /// 프로젝트별 빌드 설정 (`.ide/build.json`).
    build_settings: BuildSettings,
    /// 솔루션 안 `.vcxproj`들이 요구하는 플랫폼 도구 집합 목록 (예: `["v143"]`).
    required_toolsets: Vec<String>,
    /// 현재 실행 중인 빌드 핸들 (멈춤·프로젝트 전환 시 취소용).
    active_build: Option<BuildHandle>,
    build_generation: u64,
    /// 도구 집합 확인 또는 VS 탐색이 끝나면 바로 실행할 보류 빌드 요청.
    pending_build: Option<PendingBuild>,
    /// 최근 빌드의 모든 진단 (열린 편집기 표시 동기화용).
    build_diagnostics: Vec<BuildDiagnostic>,
    _build_task: Option<Task<()>>,
    _build_tick_task: Option<Task<()>>,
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
    /// 구조 도구 창·함수 구분선·상태바 위치 경로가 공유하는 활성 파일 `outline` 캐시.
    outline_generation: u64,
    outline_last_file: Option<PathBuf>,
    outline_refresh_pending: bool,
    active_outline: Option<(PathBuf, Vec<OutlineItem>)>,
    /// 편집·파일 감시·재색인으로 다시 파싱해야 할 때 `true`.
    outline_dirty: bool,
    /// 커서 기반 비동기 탐색(`F12`, `⇧F12`, `⇧⌥F`, `⌥⌘F`의 `lookup`) 세대.
    goto_generation: u64,
    /// 하단 찾기 도구 창(`⇧F12`, `⌥⌘F`) 비동기 `usages_in` 세대.
    find_panel_generation: u64,
    /// 커서 옆 사용처 팝업(`⇧⌥F`) 비동기 `usages_in` 세대.
    usages_popup_generation: u64,
    /// 사용처 팝업에 `clangd` 정확 답이 이미 적용되었는지 여부 (SymbolIndex보다 먼저 도착할 때 대비).
    usages_popup_exact_ready: bool,
    /// 6단계 정밀 탐색(clangd) 프로세스 핸들.
    clangd: Option<Clangd>,
    /// 6단계 정밀 탐색 현재 상태 (상태바·팝오버·질의 가드용).
    clangd_phase: ClangdPhase,
    /// 6단계 정밀 탐색 설정 (`clangd.json`).
    clangd_settings: ClangdSettings,
    /// 감지된 `clangd` 실행 파일·버전 정보 (상태바 툴팁용).
    clangd_binary: Option<ClangdBinary>,
    /// 마지막으로 만든 `compile_commands.json` 보고서 (출처·파일 수·실패 프로젝트).
    clangd_cdb: Option<CdbReport>,
    /// clangd 시작·재시작 세대 (오래된 백그라운드 결과 무시용).
    clangd_generation: u64,
    /// 상태바 "정밀 탐색 꺼짐" 클릭 시 열리는 팝오버 열림 여부.
    clangd_popover_open: bool,
    /// `compdb::affects_commands` 파일 변경 또는 빌드 구성 변경 시 300ms 디바운스 재시작 예약 여부.
    clangd_restart_pending: bool,
    /// 현재 열린 프로젝트에 대해 초기 clangd 시작 파이프라인을 탔는지 여부.
    clangd_started_for_project: bool,
    /// 현재 열린 프로젝트의 초기 솔루션 로드가 끝났는지 여부 (솔루션+VS 확인 후 compdb 생성).
    solution_loaded_for_clangd: bool,
    /// 편집 뒤 300ms 묶어 `Clangd::did_change`를 보낼 C/C++ 파일 절대 경로 집합.
    pending_clangd_sync: HashSet<PathBuf>,
    clangd_sync_pending: bool,
    /// 마지막으로 헤더↔소스 짝 `prefetch`를 수행한 활성 파일 경로.
    last_prefetched_active: Option<PathBuf>,
    /// 파일별 못 찾은 생성 헤더 배너와 닫기 기억 상태.
    clangd_missing_includes: MissingIncludesState,
    _clangd_event_task: Option<Task<()>>,
    _clangd_download_task: Option<Task<()>>,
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
    /// 저장하지 않은 편집 종료 확인 대화 상자가 열려 있거나 저장 중인지 여부 (재진입 방지).
    confirming_close: bool,
    /// 저장하지 않은 편집 종료 확인 모달 상태 (`Some`이면 화면 최상단에 표시).
    close_confirm: Option<CloseConfirmState>,
    /// 사용자가 종료를 확인한 뒤 창 닫기/종료를 바로 허용할지 여부.
    allow_close_confirmed: bool,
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
        let project_panel = cx.new(ProjectPanel::new);
        let changes_panel = cx.new(|_| ChangesPanel::new());
        let structure_panel = cx.new(|_| StructurePanel::new());
        let find_panel = cx.new(|_| FindPanel::new());
        let build_panel = cx.new(BuildPanel::new);
        let problems_panel = cx.new(|_| ProblemsPanel::new());
        let notes_panel = cx.new(|_| NotesPanel::new());
        let editor = cx.new(EditorWorkspace::new);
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
                    this.prefetch_counterparts_for_active_tab(cx);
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
                    this.schedule_outline_refresh(cx);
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
                        None,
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
                EditorWorkspaceEvent::OpenFileFailed(msg) => {
                    this.set_transient_notice(msg.clone(), cx);
                }
                EditorWorkspaceEvent::FileBufferSynced { path, text } => {
                    this.pending_clangd_sync.remove(path);
                    if let Some(clangd) = &this.clangd {
                        clangd.did_change(path, text);
                    }
                    this.prefetch_counterparts_for_active_tab(cx);
                }
                EditorWorkspaceEvent::FileBufferEdited(path) => {
                    this.schedule_clangd_file_sync(path.clone(), cx);
                }
                EditorWorkspaceEvent::FileClosed(path) => {
                    this.pending_clangd_sync.remove(path);
                    if let Some(clangd) = &this.clangd {
                        clangd.did_close(path);
                    }
                }
                EditorWorkspaceEvent::TriggerSolutionBuild => {
                    this.trigger_build(BuildAction::Build, false, cx);
                }
                EditorWorkspaceEvent::DismissMissingIncludes { key, includes } => {
                    this.clangd_missing_includes
                        .dismiss(key.clone(), includes.clone());
                    this.sync_missing_includes_to_editor(cx);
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
                        None,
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
        // 찾기 도구 창 이벤트 처리 (4단계 + 참조 찾기 범위 + 6단계 부르는 대상·정밀 탐색).
        subscriptions.push(cx.subscribe_in(
            &find_panel,
            window,
            |this, _, event: &FindPanelEvent, window, cx| match event {
                FindPanelEvent::JumpTo { path, line, col } => {
                    this.navigate_to_location(path.clone(), *line, *col, true, window, cx);
                }
                FindPanelEvent::Refresh {
                    target,
                    mode,
                    query_pos,
                } => {
                    let follow_up = follow_up_for_find_mode(*mode);
                    this.run_usages_for_symbol(
                        target.clone(),
                        query_pos.clone(),
                        follow_up,
                        None,
                        window,
                        cx,
                    );
                }
                FindPanelEvent::ScopeChanged {
                    target,
                    mode,
                    query_pos,
                }
                | FindPanelEvent::ModeChanged {
                    target,
                    mode,
                    query_pos,
                } => {
                    if let Some(sym) = target {
                        let follow_up = follow_up_for_find_mode(*mode);
                        this.run_usages_for_symbol(
                            sym.clone(),
                            query_pos.clone(),
                            follow_up,
                            None,
                            window,
                            cx,
                        );
                    }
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
                ProjectPanelEvent::RequestOpenFolder => {
                    this.on_open_folder(&OpenFolder, window, cx);
                }
                ProjectPanelEvent::RequestLocateCurrentFile => {
                    this.on_locate_current_file(&LocateCurrentFile, window, cx);
                }
                ProjectPanelEvent::RequestReloadSolution => {
                    this.schedule_solution_reload(cx);
                }
                ProjectPanelEvent::Notice(msg) => {
                    this.set_transient_notice(msg.clone(), cx);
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
        // 빌드 도구 창 이벤트 처리 (5단계).
        subscriptions.push(cx.subscribe_in(
            &build_panel,
            window,
            |this, _, event: &BuildPanelEvent, window, cx| match event {
                BuildPanelEvent::JumpTo { path, line, col } => {
                    this.navigate_to_location(path.clone(), *line, *col, true, window, cx);
                }
                BuildPanelEvent::AcceptToolsetOverride(toolset) => {
                    this.accept_toolset_override(toolset.clone(), cx);
                }
                BuildPanelEvent::ClearToolsetOverride => {
                    this.clear_toolset_override(cx);
                }
                BuildPanelEvent::TriggerBuild => {
                    this.trigger_build(BuildAction::Build, false, cx);
                }
                BuildPanelEvent::CancelBuild => {
                    this.cancel_active_build(cx);
                }
                BuildPanelEvent::SendDiagnosticsToAgent(diags) => {
                    this.send_build_diagnostics_to_agent(diags.clone(), cx);
                }
                BuildPanelEvent::OpenBuildSettings => {
                    this.open_build_settings(window, cx);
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
            build_panel,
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
            open_request_generation: 0,
            solution: None,
            available_solutions: Vec::new(),
            selected_solution_path: None,
            solution_generation: 0,
            solution_reload_pending: false,
            recent_items: Vec::new(),
            git_branch: None,
            selected_configuration: None,
            selected_run_target: None,
            toolbar_dropdown: None,
            vs_installs: Vec::new(),
            vs_scanned: false,
            vs_scanning: false,
            build_settings: BuildSettings::default(),
            required_toolsets: Vec::new(),
            active_build: None,
            build_generation: 0,
            pending_build: None,
            build_diagnostics: Vec::new(),
            _build_task: None,
            _build_tick_task: None,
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
            active_outline: None,
            outline_dirty: false,
            goto_generation: 0,
            find_panel_generation: 0,
            usages_popup_generation: 0,
            usages_popup_exact_ready: false,
            clangd: None,
            clangd_phase: ClangdPhase::NoProject,
            clangd_settings: ClangdSettings::default(),
            clangd_binary: None,
            clangd_cdb: None,
            clangd_generation: 0,
            clangd_popover_open: false,
            clangd_restart_pending: false,
            clangd_started_for_project: false,
            solution_loaded_for_clangd: false,
            pending_clangd_sync: HashSet::new(),
            clangd_sync_pending: false,
            last_prefetched_active: None,
            clangd_missing_includes: MissingIncludesState::default(),
            _clangd_event_task: None,
            _clangd_download_task: None,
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
            confirming_close: false,
            close_confirm: None,
            allow_close_confirmed: false,
            double_shift: DoubleShiftTracker::new(),
            _subscriptions: subscriptions,
        };

        // 창 닫기(macOS 빨간 버튼, Windows 닫기/Alt+F4) 시 저장하지 않은 편집이 있으면 확인한다.
        let weak_wb = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak_wb
                .update(cx, |wb, cx| wb.handle_window_should_close(window, cx))
                .unwrap_or(true)
        });

        wb.start_vs_discovery(false, cx);
        if let Some(path) = initial_dir {
            wb.load_recent_list_on_startup(false, window, cx);
            wb.open_path_with_plan(path, window, cx);
        } else {
            wb.load_recent_list_on_startup(true, window, cx);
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

    /// 창 닫기(`on_window_should_close`) 시 저장하지 않은 편집이 있으면 확인 프롬프트를 띄운다.
    fn handle_window_should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dirty_names = self.editor.read(cx).dirty_file_names();
        match close_decision(
            self.allow_close_confirmed,
            self.confirming_close,
            dirty_names.len(),
        ) {
            CloseDecision::CloseNow => {
                if !self.allow_close_confirmed && self.clangd.is_some() {
                    self.quit_gracefully(cx);
                    false
                } else {
                    true
                }
            }
            CloseDecision::IgnoreAlreadyConfirming => false,
            CloseDecision::Prompt => {
                self.prompt_close_with_unsaved(dirty_names, window, cx);
                false
            }
        }
    }

    /// macOS `⌘Q` 및 앱 메뉴 "종료" 요청 처리. 저장하지 않은 편집이 있으면 같은 확인을 거친다.
    #[cfg(target_os = "macos")]
    fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty_names = self.editor.read(cx).dirty_file_names();
        match close_decision(
            self.allow_close_confirmed,
            self.confirming_close,
            dirty_names.len(),
        ) {
            CloseDecision::CloseNow => self.quit_gracefully(cx),
            CloseDecision::IgnoreAlreadyConfirming => {}
            CloseDecision::Prompt => {
                self.prompt_close_with_unsaved(dirty_names, window, cx);
            }
        }
    }

    /// 실행 중인 `clangd` 프로세스가 남지 않도록 백그라운드에서 정리한 뒤 앱을 종료한다.
    fn quit_gracefully(&mut self, cx: &mut Context<Self>) {
        self.close_confirm = None;
        self.allow_close_confirmed = true;
        self.confirming_close = false;
        self.clangd_generation = self.clangd_generation.wrapping_add(1);
        self._clangd_event_task = None;
        self._clangd_download_task = None;
        let clangd = self.clangd.take();
        if let Some(c) = clangd {
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .spawn(async move {
                        c.stop();
                    })
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        } else {
            cx.quit();
        }
    }

    #[cfg(target_os = "macos")]
    fn on_quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        self.request_quit(window, cx);
    }

    /// 저장하지 않은 파일 목록을 보여 주고 저장 후 종료 / 저장 없이 종료 / 취소를 묻는다.
    fn prompt_close_with_unsaved(
        &mut self,
        dirty_names: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 이미 확인 대화 상자가 떠 있거나 종료 전 저장 중이면 중복으로 띄우지 않는다.
        if self.confirming_close {
            return;
        }
        self.toolbar_dropdown = None;
        self.clangd_popover_open = false;
        self.close_quick_open(window, cx);
        self.close_symbol_popup(window, cx);
        self.confirming_close = true;
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        self.close_confirm = Some(CloseConfirmState {
            focus_handle,
            dirty_names,
            selected_button: 0,
            saving: false,
        });
        cx.notify();
    }

    /// 종료 확인 모달의 `[취소]` / `Esc` 처리.
    fn cancel_close_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_confirm.as_ref().is_some_and(|c| c.saving) {
            return;
        }
        self.close_confirm = None;
        self.confirming_close = false;
        let target = self.default_focus_handle(cx);
        window.focus(&target, cx);
        cx.notify();
    }

    /// 종료 확인 모달의 `[저장하지 않고 종료]` 처리.
    fn confirm_close_without_saving(&mut self, cx: &mut Context<Self>) {
        if self.close_confirm.as_ref().is_some_and(|c| c.saving) {
            return;
        }
        self.quit_gracefully(cx);
    }

    /// 종료 확인 모달의 `[모두 저장하고 종료]` 처리 (기존 백그라운드 저장 경로 사용).
    fn confirm_save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirm) = self.close_confirm.as_mut() else {
            return;
        };
        if confirm.saving {
            return;
        }
        confirm.saving = true;
        self.status_notice_generation = self.status_notice_generation.wrapping_add(1);
        self.status_notice = Some("저장하는 중…".into());
        let save_jobs = self
            .editor
            .update(cx, |ed, cx| ed.collect_dirty_save_jobs(cx));
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let results = if save_jobs.is_empty() {
                Vec::new()
            } else {
                cx.background_executor()
                    .spawn(async move {
                        save_jobs
                            .into_iter()
                            .map(|job| {
                                let res = text::save(&job.path, &job.content, &job.format)
                                    .map_err(|e| e.to_string());
                                (job.path, res)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
            };

            let _ = this.update_in(cx, |wb, window, cx| {
                let errs = if results.is_empty() {
                    Vec::new()
                } else {
                    wb.editor
                        .update(cx, |ed, cx| ed.finish_dirty_save_jobs(results, cx))
                };
                if !errs.is_empty() {
                    wb.close_confirm = None;
                    wb.confirming_close = false;
                    wb.status_notice_generation = wb.status_notice_generation.wrapping_add(1);
                    wb.status_notice = Some(format!(
                        "저장에 실패해 종료하지 않았어요: {}",
                        errs.join(", ")
                    ));
                    let target = wb.default_focus_handle(cx);
                    window.focus(&target, cx);
                    cx.notify();
                    return;
                }
                if !wb.editor.read(cx).dirty_file_names().is_empty() {
                    wb.close_confirm = None;
                    wb.confirming_close = false;
                    wb.status_notice_generation = wb.status_notice_generation.wrapping_add(1);
                    wb.status_notice =
                        Some("아직 저장되지 않은 편집이 남아 있어 종료하지 않았어요".into());
                    let target = wb.default_focus_handle(cx);
                    window.focus(&target, cx);
                    cx.notify();
                    return;
                }
                wb.quit_gracefully(cx);
            });
        })
        .detach();
    }

    /// 종료 확인 모달 오버레이 (`Some`이면 창 중앙에 한국어 `"종료 확인"` 카드를 띄운다).
    fn close_confirm_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.close_confirm.as_ref()?;
        let (message, detail) = format_unsaved_prompt(&confirm.dirty_names);
        let selected = confirm.selected_button;
        let saving = confirm.saving;

        Some(
            div()
                .id("close-confirm-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x00000080))
                .flex()
                .items_center()
                .justify_center()
                .track_focus(&confirm.focus_handle)
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let Some(c) = this.close_confirm.as_mut() else {
                        return;
                    };
                    if c.saving {
                        cx.stop_propagation();
                        return;
                    }
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            cx.stop_propagation();
                            this.cancel_close_confirm(window, cx);
                        }
                        "enter" => {
                            cx.stop_propagation();
                            match c.selected_button {
                                0 => this.confirm_save_and_close(window, cx),
                                1 => this.confirm_close_without_saving(cx),
                                _ => this.cancel_close_confirm(window, cx),
                            }
                        }
                        "tab" => {
                            cx.stop_propagation();
                            if event.keystroke.modifiers.shift {
                                c.selected_button = (c.selected_button + 2) % 3;
                            } else {
                                c.selected_button = (c.selected_button + 1) % 3;
                            }
                            cx.notify();
                        }
                        "right" => {
                            cx.stop_propagation();
                            c.selected_button = (c.selected_button + 1) % 3;
                            cx.notify();
                        }
                        "left" => {
                            cx.stop_propagation();
                            c.selected_button = (c.selected_button + 2) % 3;
                            cx.notify();
                        }
                        _ => {}
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.cancel_close_confirm(window, cx);
                    }),
                )
                .child(
                    div()
                        .id("close-confirm-card")
                        .w(px(440.))
                        .bg(rgb(SURFACE_BG))
                        .border_1()
                        .border_color(rgb(SELECTED_BG))
                        .rounded(px(10.))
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
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(rgb(SEAM))
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size_4()
                                        .text_color(rgb(WARNING)),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child("종료 확인"),
                                ),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child(message),
                                )
                                .child(
                                    div()
                                        .p_2p5()
                                        .rounded(px(6.))
                                        .bg(rgb(EDITOR_BG))
                                        .border_1()
                                        .border_color(rgb(SEAM))
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(MUTED))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .children(
                                            detail.lines().map(|line| {
                                                div().truncate().child(line.to_string())
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(rgb(SEAM))
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("close-confirm-cancel")
                                        .h(px(30.))
                                        .px_3()
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(rgb(if selected == 2 {
                                            ACCENT
                                        } else {
                                            SEAM
                                        }))
                                        .bg(rgb(EDITOR_BG))
                                        .flex()
                                        .items_center()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(if saving { SUBTLE } else { TEXT }))
                                        .when(!saving, |d| {
                                            d.cursor_pointer()
                                                .hover(|s| s.bg(rgb(HOVER_BG)))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.cancel_close_confirm(window, cx);
                                                }))
                                        })
                                        .child("취소"),
                                )
                                .child(
                                    div()
                                        .id("close-confirm-discard")
                                        .h(px(30.))
                                        .px_3()
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(rgb(if selected == 1 {
                                            WARNING
                                        } else {
                                            SEAM
                                        }))
                                        .bg(rgb(WARNING_BG))
                                        .flex()
                                        .items_center()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(if saving { SUBTLE } else { WARNING }))
                                        .when(!saving, |d| {
                                            d.cursor_pointer()
                                                .hover(|s| s.bg(rgb(WARNING_BG_HOVER)))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.confirm_close_without_saving(cx);
                                                }))
                                        })
                                        .child("저장하지 않고 종료"),
                                )
                                .child(
                                    div()
                                        .id("close-confirm-save")
                                        .h(px(30.))
                                        .px_3()
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(rgb(if selected == 0 {
                                            0x93c5fd
                                        } else {
                                            ACCENT
                                        }))
                                        .bg(rgb(ACCENT))
                                        .flex()
                                        .items_center()
                                        .text_size(px(FONT_SMALL))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xffffff))
                                        .when(!saving, |d| {
                                            d.cursor_pointer()
                                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.confirm_save_and_close(window, cx);
                                                }))
                                        })
                                        .child(if saving {
                                            "저장하는 중…"
                                        } else {
                                            "모두 저장하고 종료"
                                        }),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 앱 시작 시 최근 목록을 백그라운드에서 읽는다. 인자 없이 켰으면 존재하는 첫 항목을 바로 연다.
    fn load_recent_list_on_startup(
        &mut self,
        auto_open_last: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move {
                    RecentList::load()
                        .entries
                        .into_iter()
                        .map(|e| {
                            let exists = e.exists();
                            (e, exists)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |wb, window, cx| {
                wb.recent_items = items;
                if auto_open_last
                    && wb.project.is_none()
                    && wb.open_request_generation == 0
                    && let Some((entry, _)) =
                        wb.recent_items.iter().find(|(_, exists)| *exists).cloned()
                {
                    wb.open_recent_entry(entry, window, cx);
                    return;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 폴더 또는 `.sln` 경로를 백그라운드 `solution::plan_open`으로 해석해 연다.
    /// `.sln`을 직접 골랐으면(`.ide/build.json`의 `solution`) 기억하고, 최근 목록을 갱신한다.
    fn open_path_with_plan(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_request_generation = self.open_request_generation.wrapping_add(1);
        let req_gen = self.open_request_generation;
        self.toolbar_dropdown = None;
        self.status_notice = Some("여는 중…".into());
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move {
                    let plan = solution::plan_open(&path)?;
                    let project = Project::open(plan.root.clone())?;
                    if plan.chosen_by_user
                        && let Some(sln_rel) = &plan.solution
                    {
                        let mut settings = BuildSettings::load(&plan.root).unwrap_or_default();
                        if settings.solution.as_deref() != Some(sln_rel.as_path()) {
                            settings.solution = Some(sln_rel.clone());
                            if let Err(err) = settings.save(&plan.root) {
                                eprintln!("[ide] .ide/build.json 솔루션 저장 실패: {err}");
                            }
                        }
                    }
                    let mut recent = RecentList::load();
                    recent.touch(&plan.root, plan.solution.as_deref());
                    if let Err(err) = recent.save() {
                        eprintln!("[ide] recent.json 저장 실패: {err}");
                    }
                    let recent_items = recent
                        .entries
                        .into_iter()
                        .map(|e| {
                            let exists = e.exists();
                            (e, exists)
                        })
                        .collect::<Vec<_>>();
                    Ok::<_, std::io::Error>((project, plan, recent_items))
                })
                .await;

            let _ = this.update_in(cx, |wb, window, cx| {
                if wb.open_request_generation != req_gen {
                    return;
                }
                match opened {
                    Ok((project, plan, recent_items)) => {
                        wb.recent_items = recent_items;
                        wb.project_generation = wb.project_generation.wrapping_add(1);
                        let project_gen = wb.project_generation;
                        wb.install_project(project, plan, project_gen, window, cx);
                    }
                    Err(err) => {
                        wb.set_transient_notice(format_open_error(&err), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// 최근 목록 항목을 연다. 폴더가 이미 없어졌으면 안내 후 목록에서 뺀다.
    fn open_recent_entry(
        &mut self,
        entry: RecentEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_request_generation = self.open_request_generation.wrapping_add(1);
        let req_gen = self.open_request_generation;
        self.toolbar_dropdown = None;
        self.status_notice = Some("여는 중…".into());
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if !entry.root.is_dir() {
                        let mut recent = RecentList::load();
                        recent.remove(&entry.root);
                        let _ = recent.save();
                        let recent_items = recent
                            .entries
                            .into_iter()
                            .map(|e| {
                                let exists = e.exists();
                                (e, exists)
                            })
                            .collect::<Vec<_>>();
                        return RecentOpenOutcome::Missing(recent_items);
                    }
                    match plan_open_recent_entry(&entry).and_then(|plan| {
                        let project = Project::open(plan.root.clone())?;
                        let mut recent = RecentList::load();
                        recent.touch(&plan.root, plan.solution.as_deref());
                        let _ = recent.save();
                        let recent_items = recent
                            .entries
                            .into_iter()
                            .map(|e| {
                                let exists = e.exists();
                                (e, exists)
                            })
                            .collect::<Vec<_>>();
                        Ok((project, plan, recent_items))
                    }) {
                        Ok((project, plan, recent_items)) => RecentOpenOutcome::Opened {
                            project,
                            plan,
                            recent_items,
                        },
                        Err(err) => RecentOpenOutcome::Failed(err),
                    }
                })
                .await;

            let _ = this.update_in(cx, |wb, window, cx| {
                if wb.open_request_generation != req_gen {
                    return;
                }
                match outcome {
                    RecentOpenOutcome::Opened {
                        project,
                        plan,
                        recent_items,
                    } => {
                        wb.recent_items = recent_items;
                        wb.project_generation = wb.project_generation.wrapping_add(1);
                        let project_gen = wb.project_generation;
                        wb.install_project(project, plan, project_gen, window, cx);
                    }
                    RecentOpenOutcome::Missing(recent_items) => {
                        wb.recent_items = recent_items;
                        wb.set_transient_notice("폴더가 없어요", cx);
                    }
                    RecentOpenOutcome::Failed(err) => {
                        wb.set_transient_notice(format_open_error(&err), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// 최근 목록에서 항목 하나를 제거하고 저장한다.
    fn remove_recent_entry(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move {
                    let mut recent = RecentList::load();
                    recent.remove(&root);
                    let _ = recent.save();
                    recent
                        .entries
                        .into_iter()
                        .map(|e| {
                            let exists = e.exists();
                            (e, exists)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.recent_items = items;
                cx.notify();
            });
        })
        .detach();
    }

    /// 같은 루트 안의 다른 솔루션으로 바꾼다 (프로젝트·열린 탭은 유지하고 `.ide/build.json`과 솔루션만 갱신).
    fn switch_solution_in_current_project(
        &mut self,
        rel_solution: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.selected_solution_path.as_deref() == Some(rel_solution.as_path()) {
            return;
        }
        // 진행 중인 빌드가 있으면 이전 솔루션 빌드를 멈춘다.
        if let Some(handle) = self.active_build.take() {
            cx.background_executor()
                .spawn(async move { handle.cancel() })
                .detach();
        }
        self.build_generation = self.build_generation.wrapping_add(1);
        self.pending_build = None;
        self.build_diagnostics.clear();
        self._build_task = None;
        self._build_tick_task = None;
        self.selected_solution_path = Some(rel_solution.clone());
        self.build_settings.solution = Some(rel_solution.clone());
        window.set_window_title(&window_title_for(&project, Some(&rel_solution)));

        let root = project.root().to_path_buf();
        let settings = self.build_settings.clone();
        let sln_for_recent = rel_solution.clone();
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let recent_items = cx
                .background_executor()
                .spawn(async move {
                    if let Err(err) = settings.save(&root) {
                        eprintln!("[ide] .ide/build.json 솔루션 저장 실패: {err}");
                    }
                    let mut recent = RecentList::load();
                    recent.touch(&root, Some(&sln_for_recent));
                    let _ = recent.save();
                    recent
                        .entries
                        .into_iter()
                        .map(|e| {
                            let exists = e.exists();
                            (e, exists)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.recent_items = recent_items;
                cx.notify();
            });
        })
        .detach();

        self.start_solution_and_branch_load(project, project_gen, true, cx);
        cx.notify();
    }

    fn install_project(
        &mut self,
        project: Project,
        plan: OpenPlan,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.set_window_title(&window_title_for(&project, plan.solution.as_deref()));
        self.project = Some(project.clone());
        self.solution = None;
        self.available_solutions = plan.solutions;
        self.selected_solution_path = plan.solution;
        self.solution_generation = self.solution_generation.wrapping_add(1);
        self.solution_reload_pending = false;
        self.git_branch = None;
        self.selected_configuration = None;
        self.selected_run_target = None;
        self.toolbar_dropdown = None;
        // 이전 프로젝트에서 돌고 있던 빌드가 있으면 백그라운드에서 멈춘다.
        if let Some(handle) = self.active_build.take() {
            cx.background_executor()
                .spawn(async move { handle.cancel() })
                .detach();
        }
        self.build_generation = self.build_generation.wrapping_add(1);
        self.build_settings = BuildSettings::default();
        self.required_toolsets.clear();
        self.pending_build = None;
        self.build_diagnostics.clear();
        self._build_task = None;
        self._build_tick_task = None;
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
        self.active_outline = None;
        self.outline_dirty = false;
        self.goto_generation = self.goto_generation.wrapping_add(1);
        self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
        self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
        self.usages_popup_exact_ready = false;
        self.stop_clangd_process(cx);
        self.clangd_phase = ClangdPhase::Starting;
        self.clangd_binary = None;
        self.clangd_cdb = None;
        self.clangd_popover_open = false;
        self.clangd_restart_pending = false;
        self.clangd_started_for_project = false;
        self.solution_loaded_for_clangd = false;
        self.pending_clangd_sync.clear();
        self.clangd_sync_pending = false;
        self.last_prefetched_active = None;
        self.clangd_missing_includes.clear_all();
        self.nav_history.clear();
        self.review_repo = None;
        self.changeset = None;
        self.review_refresh_pending = false;
        self.review_generation = self.review_generation.wrapping_add(1);
        self.note_store = None;
        self.send_queue.clear();
        self.pending_relocate_paths.clear();
        self.relocate_pending = false;
        self.status_notice_generation = self.status_notice_generation.wrapping_add(1);
        self.status_notice = (plan.outside_files > 0).then(|| {
            format!(
                "솔루션 파일 {}개가 열린 폴더 밖에 있어 탐색·변경 보기에서 빠져요",
                plan.outside_files
            )
        });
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
        self.build_panel.update(cx, |panel, cx| {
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
        self.start_solution_and_branch_load(project.clone(), generation, true, cx);
        self.start_symbol_index(project.clone(), generation, cx);
        self.start_review_repo(project.clone(), generation, cx);
        self.start_note_store(project.clone(), generation, cx);
        self.start_watcher(project, generation, window, cx);
        cx.notify();
    }

    /// 백그라운드에서 선택된 `.sln` 솔루션·트리와 git 브랜치를 읽고,
    /// `SymbolIndex::set_solution`에 내 코드 범위를 반영한다 (docs/rider-ui-contract.md 3장 F-4, docs/sln-open-contract.md 3-4).
    fn start_solution_and_branch_load(
        &mut self,
        project: Project,
        project_gen: u64,
        initial_load: bool,
        cx: &mut Context<Self>,
    ) {
        self.solution_generation = self.solution_generation.wrapping_add(1);
        let sln_gen = self.solution_generation;
        let root = project.root().to_path_buf();
        let symbol_index = self.symbol_index.clone();
        let selected_solution = self.selected_solution_path.clone();
        let known_solutions = self.available_solutions.clone();

        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let branch = solution::current_branch(&root);
                    let settings = BuildSettings::load(&root).unwrap_or_default();
                    let (solutions, target_sln) = if initial_load && !known_solutions.is_empty() {
                        (known_solutions, selected_solution)
                    } else {
                        resolve_solution_for_reload(
                            &root,
                            selected_solution.as_deref(),
                            settings.solution.as_deref(),
                        )
                    };
                    let sln_bundle = target_sln.as_deref().and_then(|rel| {
                        let sln = solution::load(&root, rel).ok()?;
                        let nodes = sln.tree();
                        let missing = project_tree::collect_missing_solution_files(&root, &sln);
                        let req_toolsets = build::required_toolsets(&root, &sln);
                        Some((sln, nodes, missing, req_toolsets))
                    });
                    if let Some(index) = &symbol_index {
                        index.set_solution(sln_bundle.as_ref().map(|(sln, _, _, _)| sln));
                    }
                    (branch, settings, solutions, target_sln, sln_bundle)
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.solution_generation != sln_gen {
                    return;
                }
                let (branch, settings, solutions, target_sln, sln_bundle) = loaded;
                wb.git_branch = branch;
                wb.available_solutions = solutions;
                wb.selected_solution_path = target_sln;
                let saved_config = settings.configuration.clone();
                let saved_toolset = settings.toolset_override.clone();
                wb.build_settings = settings;
                wb.build_panel.update(cx, |panel, cx| {
                    panel.set_toolset_override(saved_toolset, cx);
                });
                if let Some((sln, nodes, missing, req_toolsets)) = sln_bundle {
                    wb.required_toolsets = req_toolsets;
                    if initial_load
                        && let Some(cfg) = saved_config
                        && sln.configurations.contains(&cfg)
                    {
                        wb.selected_configuration = Some(cfg);
                    }
                    // 기존 선택이 새 구성/프로젝트 목록에 없으면 기본값으로 채운다.
                    if wb
                        .selected_configuration
                        .as_ref()
                        .is_none_or(|cur| !sln.configurations.contains(cur))
                    {
                        wb.selected_configuration = sln
                            .configurations
                            .iter()
                            .find(|c| c.eq_ignore_ascii_case("Release|x64"))
                            .or_else(|| sln.configurations.first())
                            .cloned();
                    }
                    if wb
                        .selected_run_target
                        .as_ref()
                        .is_none_or(|cur| !sln.projects.iter().any(|p| &p.name == cur))
                    {
                        wb.selected_run_target = sln
                            .projects
                            .iter()
                            .find(|p| p.loaded)
                            .or_else(|| sln.projects.first())
                            .map(|p| p.name.clone());
                    }
                    wb.solution = Some(sln.clone());
                    wb.project_panel.update(cx, |panel, cx| {
                        panel.set_solution(Some(sln), nodes, missing, initial_load, cx);
                    });
                } else {
                    wb.solution = None;
                    wb.required_toolsets.clear();
                    wb.selected_configuration = None;
                    wb.selected_run_target = None;
                    wb.project_panel.update(cx, |panel, cx| {
                        panel.set_solution(None, Vec::new(), HashSet::new(), initial_load, cx);
                    });
                }
                wb.solution_loaded_for_clangd = true;
                if !wb.clangd_started_for_project {
                    wb.maybe_start_clangd_when_ready(cx);
                } else {
                    // 솔루션 전환 또는 솔루션 파일 재로드 시 컴파일 명령을 다시 만들고 clangd를 재시작한다.
                    wb.schedule_clangd_restart(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `.sln`/`.vcxproj`/`.filters` 변경 시 300ms 디바운스 후 솔루션을 다시 읽는다.
    fn schedule_solution_reload(&mut self, cx: &mut Context<Self>) {
        if self.solution_reload_pending {
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        self.solution_reload_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.solution_reload_pending = false;
                wb.start_solution_and_branch_load(project, project_gen, false, cx);
            });
        })
        .detach();
    }

    /// `.git/HEAD` 등 브랜치 변경 시 백그라운드에서 현재 git 브랜치만 가볍게 다시 읽는다.
    fn refresh_git_branch(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let root = project.root().to_path_buf();
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let branch = cx
                .background_executor()
                .spawn(async move { solution::current_branch(&root) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                if wb.git_branch != branch {
                    wb.git_branch = branch;
                    cx.notify();
                }
            });
        })
        .detach();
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
                        let friendly = agents::format_herdr_error(&e.to_string());
                        wb.revert_notes_to_draft(
                            note_ids,
                            format!("전송 실패: {friendly} (상태를 '작성 중'으로 되돌렸어요)"),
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
                wb.prefetch_counterparts_for_active_tab(cx);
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
        let mut needs_solution_reload = false;
        let mut needs_branch_refresh = false;
        let mut needs_build_settings_reload = false;
        let mut needs_compdb_restart = false;

        for event in events {
            let event_path = match &event {
                FileEvent::Changed(p) | FileEvent::Created(p) | FileEvent::Removed(p) => {
                    p.as_path()
                }
            };
            if is_solution_related_path(event_path) {
                needs_solution_reload = true;
            }
            if is_build_settings_path(&project_tree::resolve_path(root, event_path), root) {
                needs_build_settings_reload = true;
            }
            if compdb::affects_commands(event_path) {
                needs_compdb_restart = true;
            }
            if is_git_head_path(event_path) {
                needs_branch_refresh = true;
            }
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
        if needs_build_settings_reload {
            self.reload_build_settings(true, cx);
        } else if needs_solution_reload {
            self.schedule_solution_reload(cx);
        } else if needs_compdb_restart {
            self.schedule_clangd_restart(cx);
        }
        if needs_branch_refresh {
            self.refresh_git_branch(cx);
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
        if is_build_settings_path(&saved_abs_path, project.root()) {
            self.reload_build_settings(false, cx);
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

    // ───────────────────────────── 6단계 정밀 탐색 (clangd) ─────────────────────────────

    /// 현재 실행 중인 `clangd` 프로세스를 백그라운드에서 멈추고 내부 핸들을 비운다.
    fn stop_clangd_process(&mut self, cx: &mut Context<Self>) {
        self.clangd_generation = self.clangd_generation.wrapping_add(1);
        self._clangd_event_task = None;
        self._clangd_download_task = None;
        self.clangd_restart_pending = false;
        if let Some(old) = self.clangd.take() {
            cx.background_executor()
                .spawn(async move {
                    old.stop();
                })
                .detach();
        }
    }

    /// 솔루션 로드와 VS 탐색이 모두 끝난 시점에 현재 프로젝트의 정밀 탐색을 시작한다.
    fn maybe_start_clangd_when_ready(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none()
            || !self.solution_loaded_for_clangd
            || !self.vs_scanned
            || self.clangd_started_for_project
        {
            return;
        }
        self.clangd_started_for_project = true;
        self.launch_clangd(cx);
    }

    /// 현재 선택된 구성·도구 집합이 반영된 `BuildSettings` 복사본을 만든다 (`compdb::generate` 입력).
    fn effective_build_settings_for_compdb(&self) -> BuildSettings {
        let mut settings = self.build_settings.clone();
        if self.selected_configuration.is_some() {
            settings.configuration = self.selected_configuration.clone();
        }
        settings
    }

    /// 백그라운드에서 `ClangdSettings::load` → `clangd::find` → `compdb::generate` → `Clangd::start`를 실행한다.
    fn launch_clangd(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) else {
            self.clangd_phase = ClangdPhase::NoProject;
            cx.notify();
            return;
        };
        let old_clangd = self.clangd.take();
        self._clangd_event_task = None;
        self.clangd_restart_pending = false;
        self.clangd_popover_open = false;
        self.clangd_missing_includes.clear_active();
        self.sync_missing_includes_to_editor(cx);

        self.clangd_generation = self.clangd_generation.wrapping_add(1);
        let clangd_gen = self.clangd_generation;
        let project_gen = self.project_generation;
        self.clangd_phase = ClangdPhase::Starting;
        cx.notify();

        let solution = self.solution.clone();
        let vs = select_vs_for_build(
            &self.vs_installs,
            &self.required_toolsets,
            self.build_settings.toolset_override.as_deref(),
        )
        .cloned();
        let build_settings = self.effective_build_settings_for_compdb();

        enum LaunchOutcome {
            Disabled(ClangdSettings),
            MissingBinary(ClangdSettings),
            CompdbFailed {
                settings: ClangdSettings,
                binary: ClangdBinary,
                error: String,
            },
            StartFailed {
                settings: ClangdSettings,
                binary: ClangdBinary,
                cdb: CdbReport,
                error: String,
            },
            Started {
                settings: ClangdSettings,
                binary: ClangdBinary,
                cdb: CdbReport,
                clangd: Clangd,
                rx: watch_bridge::EventReceiver<ClangdEvent>,
            },
        }

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if let Some(old) = old_clangd {
                        old.stop();
                    }
                    let settings = ClangdSettings::load();
                    if settings.disabled {
                        return LaunchOutcome::Disabled(settings);
                    }
                    let Some(binary) = clangd::find(&settings) else {
                        return LaunchOutcome::MissingBinary(settings);
                    };
                    let req = CdbRequest {
                        root: &root,
                        solution: solution.as_ref(),
                        vs: vs.as_ref(),
                        settings: &build_settings,
                    };
                    let cdb = match compdb::generate(&req) {
                        Ok(report) => report,
                        Err(err) => {
                            return LaunchOutcome::CompdbFailed {
                                settings,
                                binary,
                                error: err.to_string(),
                            };
                        }
                    };
                    let (tx, rx) = watch_bridge::channel::<ClangdEvent>();
                    let cfg = ClangdConfig {
                        binary: binary.clone(),
                        root: root.clone(),
                        cdb: cdb.clone(),
                    };
                    match Clangd::start(cfg, move |ev| {
                        tx.send(ev);
                    }) {
                        Ok(clangd) => LaunchOutcome::Started {
                            settings,
                            binary,
                            cdb,
                            clangd,
                            rx,
                        },
                        Err(err) => LaunchOutcome::StartFailed {
                            settings,
                            binary,
                            cdb,
                            error: err.to_string(),
                        },
                    }
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.clangd_generation != clangd_gen {
                    if let LaunchOutcome::Started { clangd, .. } = outcome {
                        cx.background_executor()
                            .spawn(async move { clangd.stop() })
                            .detach();
                    }
                    return;
                }
                match outcome {
                    LaunchOutcome::Disabled(settings) => {
                        wb.clangd_settings = settings;
                        wb.clangd_binary = None;
                        wb.clangd_cdb = None;
                        wb.clangd_phase = ClangdPhase::Disabled;
                    }
                    LaunchOutcome::MissingBinary(settings) => {
                        wb.clangd_settings = settings;
                        wb.clangd_binary = None;
                        wb.clangd_cdb = None;
                        wb.clangd_phase = ClangdPhase::MissingBinary;
                    }
                    LaunchOutcome::CompdbFailed {
                        settings,
                        binary,
                        error,
                    } => {
                        eprintln!("[ide] compile_commands.json 생성 실패: {error}");
                        wb.clangd_settings = settings;
                        wb.clangd_binary = Some(binary);
                        wb.clangd_cdb = None;
                        let msg = format!("컴파일 명령을 만들지 못했어요: {error}");
                        wb.clangd_phase = ClangdPhase::Failed(msg.clone());
                        wb.set_transient_notice(msg, cx);
                    }
                    LaunchOutcome::StartFailed {
                        settings,
                        binary,
                        cdb,
                        error,
                    } => {
                        eprintln!("[ide] clangd 시작 실패: {error}");
                        wb.clangd_settings = settings;
                        wb.clangd_binary = Some(binary);
                        wb.clangd_cdb = Some(cdb);
                        let msg = format!("clangd를 시작하지 못했어요: {error}");
                        wb.clangd_phase = ClangdPhase::Failed(msg.clone());
                        wb.set_transient_notice(msg, cx);
                    }
                    LaunchOutcome::Started {
                        settings,
                        binary,
                        cdb,
                        clangd,
                        rx,
                    } => {
                        eprintln!(
                            "[ide] clangd 시작: {} · {} ({}개 파일)",
                            binary.version.trim(),
                            cdb.source.label(),
                            cdb.file_count
                        );
                        if let Some(notice) = format_failed_projects_notice(&cdb.failed_projects) {
                            wb.set_transient_notice(notice, cx);
                        }
                        wb.clangd_settings = settings;
                        wb.clangd_binary = Some(binary);
                        wb.clangd_cdb = Some(cdb);
                        wb.clangd = Some(clangd.clone());
                        wb.clangd_phase = ClangdPhase::Starting;
                        // 이미 열려 있는 C/C++ 탭들을 모두 clangd에 동기화한다.
                        for (path, text) in wb.editor.read(cx).open_cpp_tab_buffers(cx) {
                            clangd.did_change(&path, &text);
                        }
                        wb.last_prefetched_active = None;
                        wb.prefetch_counterparts_for_active_tab(cx);
                        wb.start_clangd_event_loop(project_gen, clangd_gen, rx, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `ClangdEvent`를 50ms 묶음으로 소비해 상태바·못 찾은 헤더 배너·크래시 알림을 갱신한다 (약속 4-11).
    fn start_clangd_event_loop(
        &mut self,
        project_gen: u64,
        clangd_gen: u64,
        rx: watch_bridge::EventReceiver<ClangdEvent>,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                let Some(first) = rx.recv().await else {
                    break;
                };
                let mut batch = vec![first];
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                batch.extend(rx.drain());

                let keep_going = this
                    .update(cx, |wb, cx| {
                        if wb.project_generation != project_gen
                            || wb.clangd_generation != clangd_gen
                        {
                            return false;
                        }
                        let mut missing_changed = false;
                        for ev in batch {
                            match ev {
                                ClangdEvent::Ready => {
                                    if matches!(
                                        wb.clangd_phase,
                                        ClangdPhase::Starting | ClangdPhase::Restarting
                                    ) {
                                        wb.clangd_phase = ClangdPhase::Starting;
                                    }
                                }
                                ClangdEvent::Indexing { done, total } => {
                                    wb.clangd_phase = ClangdPhase::Indexing { done, total };
                                }
                                ClangdEvent::Indexed => {
                                    wb.clangd_phase = ClangdPhase::Ready;
                                }
                                ClangdEvent::FileReady { .. } => {}
                                ClangdEvent::MissingIncludes { path, includes } => {
                                    wb.clangd_missing_includes.update(&path, includes);
                                    missing_changed = true;
                                }
                                ClangdEvent::Crashed {
                                    message,
                                    restarting,
                                } => {
                                    if restarting {
                                        wb.clangd_phase = ClangdPhase::Restarting;
                                    } else {
                                        wb.clangd_phase = ClangdPhase::Failed(message.clone());
                                        wb.set_transient_notice(
                                            format!("정밀 탐색이 멈췄어요: {message}"),
                                            cx,
                                        );
                                    }
                                }
                            }
                        }
                        if missing_changed {
                            wb.sync_missing_includes_to_editor(cx);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        self._clangd_event_task = Some(task);
    }

    /// `compile_commands.json`에 영향을 주는 파일 변경이나 빌드 구성 변경 시 300ms 디바운스 후 재시작한다.
    fn schedule_clangd_restart(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none()
            || !self.clangd_started_for_project
            || self.clangd_settings.disabled
            || matches!(
                self.clangd_phase,
                ClangdPhase::Disabled
                    | ClangdPhase::MissingBinary
                    | ClangdPhase::Downloading { .. }
            )
            || self.clangd_restart_pending
        {
            return;
        }
        self.clangd_restart_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.clangd_restart_pending = false;
                wb.restart_clangd_with_fresh_compdb(cx);
            });
        })
        .detach();
    }

    /// 컴파일 명령을 다시 만들고 실행 중인 `Clangd::restart(cdb)`를 백그라운드에서 부른다.
    fn restart_clangd_with_fresh_compdb(&mut self, cx: &mut Context<Self>) {
        if self.clangd_settings.disabled {
            return;
        }
        let Some(clangd) = self.clangd.clone() else {
            self.launch_clangd(cx);
            return;
        };
        let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) else {
            return;
        };
        let project_gen = self.project_generation;
        let clangd_gen = self.clangd_generation;
        let solution = self.solution.clone();
        let vs = select_vs_for_build(
            &self.vs_installs,
            &self.required_toolsets,
            self.build_settings.toolset_override.as_deref(),
        )
        .cloned();
        let build_settings = self.effective_build_settings_for_compdb();

        self.clangd_missing_includes.clear_active();
        self.sync_missing_includes_to_editor(cx);
        self.clangd_phase = ClangdPhase::Starting;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let req = CdbRequest {
                        root: &root,
                        solution: solution.as_ref(),
                        vs: vs.as_ref(),
                        settings: &build_settings,
                    };
                    let cdb = compdb::generate(&req)?;
                    clangd.restart(cdb.clone());
                    Ok::<CdbReport, std::io::Error>(cdb)
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.clangd_generation != clangd_gen {
                    return;
                }
                match result {
                    Ok(cdb) => {
                        eprintln!(
                            "[ide] clangd 재시작: {} ({}개 파일)",
                            cdb.source.label(),
                            cdb.file_count
                        );
                        if let Some(notice) = format_failed_projects_notice(&cdb.failed_projects) {
                            wb.set_transient_notice(notice, cx);
                        }
                        wb.clangd_cdb = Some(cdb);
                        wb.clangd_phase = ClangdPhase::Starting;
                    }
                    Err(err) => {
                        let msg = format!("컴파일 명령을 만들지 못했어요: {err}");
                        wb.stop_clangd_process(cx);
                        wb.clangd_phase = ClangdPhase::Failed(msg.clone());
                        wb.set_transient_notice(msg, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Windows에서 사용자가 `[clangd 받기]`를 눌렀을 때만 내려받기를 시작하고 끝나면 바로 시작한다.
    fn start_clangd_download(&mut self, cx: &mut Context<Self>) {
        if !clangd::can_download() || matches!(self.clangd_phase, ClangdPhase::Downloading { .. }) {
            return;
        }
        self.clangd_popover_open = false;
        self.clangd_phase = ClangdPhase::Downloading {
            downloaded: 0,
            total: 0,
        };
        cx.notify();

        let (tx, rx) = watch_bridge::channel::<(u64, u64)>();
        let task = cx.spawn(async move |this, cx| {
            let progress_task = cx.spawn({
                let this = this.clone();
                async move |cx| {
                    while let Some((downloaded, total)) = rx.recv().await {
                        let keep = this
                            .update(cx, |wb, cx| {
                                if !matches!(wb.clangd_phase, ClangdPhase::Downloading { .. }) {
                                    return false;
                                }
                                wb.clangd_phase = ClangdPhase::Downloading { downloaded, total };
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                }
            });

            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut last_sent = Instant::now() - Duration::from_secs(1);
                    clangd::download(move |downloaded, total| {
                        if downloaded == 0
                            || (total > 0 && downloaded >= total)
                            || last_sent.elapsed() >= Duration::from_millis(50)
                        {
                            tx.send((downloaded, total));
                            last_sent = Instant::now();
                        }
                    })
                })
                .await;
            drop(progress_task);

            let _ = this.update(cx, |wb, cx| {
                wb._clangd_download_task = None;
                match result {
                    Ok(_) => {
                        wb.clangd_settings.disabled = false;
                        wb.set_transient_notice("clangd를 받았어요. 정밀 탐색을 시작할게요", cx);
                        if wb.project.is_some() {
                            wb.launch_clangd(cx);
                        } else {
                            wb.clangd_phase = ClangdPhase::NoProject;
                        }
                    }
                    Err(err) => {
                        eprintln!("[ide] clangd 받기 실패: {err}");
                        wb.clangd_phase = ClangdPhase::MissingBinary;
                        wb.set_transient_notice(format!("clangd 받기 실패: {err}"), cx);
                    }
                }
                cx.notify();
            });
        });
        self._clangd_download_task = Some(task);
    }

    /// 명령 "정밀 탐색 켜기/끄기" — `ClangdSettings.disabled`를 토글·저장하고 멈추거나 시작한다.
    fn toggle_clangd_enabled(&mut self, cx: &mut Context<Self>) {
        self.clangd_popover_open = false;
        let next_disabled = !self.clangd_settings.disabled;
        self.clangd_settings.disabled = next_disabled;
        let settings_to_save = self.clangd_settings.clone();

        if next_disabled {
            self.stop_clangd_process(cx);
            self.clangd_missing_includes.clear_all();
            self.sync_missing_includes_to_editor(cx);
            if self.project.is_some() {
                self.clangd_phase = ClangdPhase::Disabled;
            }
            self.set_transient_notice("정밀 탐색을 껐어요", cx);
            cx.background_executor()
                .spawn(async move {
                    let _ = settings_to_save.save();
                })
                .detach();
            cx.notify();
            return;
        }

        self.set_transient_notice("정밀 탐색을 켰어요", cx);
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let _ = cx
                .background_executor()
                .spawn(async move { settings_to_save.save() })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                if wb.project.is_some() {
                    wb.clangd_started_for_project = true;
                    wb.launch_clangd(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 명령 "clangd 경로 지정…" — 실행 파일을 골라 유효성 확인 뒤 저장하고 바로 시작한다.
    fn prompt_clangd_binary_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clangd_popover_open = false;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("clangd 실행 파일 선택".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(picked) = paths.into_iter().next() else {
                return;
            };
            let checked = cx
                .background_executor()
                .spawn(async move {
                    let candidate = ClangdSettings {
                        disabled: false,
                        path: Some(picked),
                    };
                    let found = clangd::find(&candidate)?;
                    let _ = candidate.save();
                    Some((candidate, found))
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                let Some((settings, binary)) = checked else {
                    wb.set_transient_notice("선택한 파일에서 clangd를 실행하지 못했어요", cx);
                    return;
                };
                wb.clangd_settings = settings;
                wb.set_transient_notice(
                    format!("clangd 경로를 저장했어요 ({})", binary.version.trim()),
                    cx,
                );
                if wb.project.is_some() {
                    wb.clangd_started_for_project = true;
                    wb.launch_clangd(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 명령 "정밀 탐색 다시 시작" (또는 상태바 팝오버 `[다시 시작]`).
    fn restart_clangd_command(&mut self, cx: &mut Context<Self>) {
        self.clangd_popover_open = false;
        if self.project.is_none() {
            self.set_transient_notice("먼저 프로젝트 폴더를 열어 주세요", cx);
            return;
        }
        if self.clangd_settings.disabled {
            self.clangd_settings.disabled = false;
            let settings_to_save = self.clangd_settings.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = settings_to_save.save();
                })
                .detach();
        }
        self.clangd_started_for_project = true;
        self.launch_clangd(cx);
    }

    /// 편집한 C/C++ 파일들을 300ms 묶어 `Clangd::did_change`로 보낸다 (약속 4-3).
    fn schedule_clangd_file_sync(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.clangd.is_none() {
            return;
        }
        self.pending_clangd_sync.insert(path);
        if self.clangd_sync_pending {
            return;
        }
        self.clangd_sync_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.clangd_sync_pending = false;
                let paths: Vec<PathBuf> = wb.pending_clangd_sync.drain().collect();
                let Some(clangd) = wb.clangd.as_ref() else {
                    return;
                };
                let editor = wb.editor.read(cx);
                for path in paths {
                    if let Some(text) = editor.file_tab_text(&path, cx) {
                        clangd.did_change(&path, &text);
                    }
                }
            });
        })
        .detach();
    }

    /// 정의 이동·참조 찾기 직전에 해당 파일의 미전송 편집이 있으면 즉시 `Clangd::did_change`로 보낸다.
    fn flush_clangd_sync_for_path(&mut self, path: &Path, cx: &App) {
        let Some(clangd) = self.clangd.as_ref() else {
            return;
        };
        let target_key = clangd_ui::normalize_clangd_path_key(path);
        let matched: Vec<PathBuf> = self
            .pending_clangd_sync
            .iter()
            .filter(|p| clangd_ui::normalize_clangd_path_key(p) == target_key)
            .cloned()
            .collect();
        if matched.is_empty() {
            return;
        }
        for p in matched {
            self.pending_clangd_sync.remove(&p);
        }
        if let Some(text) = self.editor.read(cx).file_tab_text(path, cx) {
            clangd.did_change(path, &text);
        }
    }

    /// 활성 C/C++ 탭이 바뀔 때 짝 헤더/소스 파일을 `Clangd::prefetch`로 미리 연다 (약속 4-3).
    fn prefetch_counterparts_for_active_tab(&mut self, cx: &App) {
        let (Some(clangd), Some(files)) = (self.clangd.as_ref(), self.file_index.as_ref()) else {
            return;
        };
        let Some(rel) = self.editor.read(cx).active_relative_path() else {
            return;
        };
        if !symbols::is_cpp_file(&rel) {
            return;
        }
        if self.last_prefetched_active.as_deref() == Some(rel.as_path()) {
            return;
        }
        self.last_prefetched_active = Some(rel.clone());
        let matches = symbols::counterparts(files, &rel);
        if !matches.is_empty() {
            clangd.prefetch(&matches);
        }
    }

    fn sync_missing_includes_to_editor(&self, cx: &mut Context<Self>) {
        let visible = self.clangd_missing_includes.visible_map();
        self.editor.update(cx, |ed, cx| {
            ed.set_missing_includes(visible, cx);
        });
    }

    // ───────────────────────────── 5단계 빌드 ─────────────────────────────

    /// 백그라운드에서 Visual Studio / Build Tools 설치 목록을 찾는다 (`vswhere` 실행).
    fn start_vs_discovery(&mut self, run_pending_on_done: bool, cx: &mut Context<Self>) {
        if self.vs_scanning {
            return;
        }
        self.vs_scanning = true;
        cx.spawn(async move |this, cx| {
            let installs = cx
                .background_executor()
                .spawn(async move { build::find_visual_studio() })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.vs_installs = installs;
                wb.vs_scanned = true;
                wb.vs_scanning = false;
                wb.maybe_start_clangd_when_ready(cx);
                if run_pending_on_done && let Some(req) = wb.pending_build.take() {
                    wb.continue_build_after_vs(req, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 빌드 실행 진입점 (제목 줄 버튼, 단축키, 명령 목록, 빌드 창).
    fn trigger_build(
        &mut self,
        action: BuildAction,
        only_current_project: bool,
        cx: &mut Context<Self>,
    ) {
        self.toolbar_dropdown = None;
        self.bottom = Some(BottomTool::Build);
        if self.active_build.is_some() {
            self.build_panel.update(cx, |p, cx| {
                p.set_notice(
                    Some((
                        false,
                        "이미 빌드가 진행 중이에요. 먼저 멈춘 뒤 다시 시도해 주세요".into(),
                    )),
                    cx,
                );
            });
            cx.notify();
            return;
        }
        if self.project.is_none() {
            self.build_panel.update(cx, |p, cx| {
                p.set_notice(Some((true, "먼저 프로젝트 폴더를 열어 주세요".into())), cx);
            });
            cx.notify();
            return;
        }
        if self.solution.is_none() {
            self.build_panel.update(cx, |p, cx| {
                p.set_notice(
                    Some((
                        true,
                        "프로젝트 폴더에서 솔루션(.sln) 파일을 찾지 못했어요".into(),
                    )),
                    cx,
                );
            });
            cx.notify();
            return;
        }
        let req = PendingBuild {
            action,
            only_current_project,
        };
        // 아직 찾지 못했거나 이전에 비어 있었다면 백그라운드에서 한 번 더 확인한다.
        if !self.vs_scanned || self.vs_installs.is_empty() {
            self.pending_build = Some(req);
            self.build_panel.update(cx, |p, cx| {
                p.set_setup_banner(None, cx);
                p.set_notice(
                    Some((false, "Visual Studio 설치를 확인하는 중…".into())),
                    cx,
                );
            });
            self.start_vs_discovery(true, cx);
            cx.notify();
            return;
        }
        self.continue_build_after_vs(req, cx);
    }

    /// VS 설치 확인을 마친 뒤 도구 집합 검사 → 수정 파일 저장 → MSBuild 실행을 진행한다.
    fn continue_build_after_vs(&mut self, req: PendingBuild, cx: &mut Context<Self>) {
        let (Some(project), Some(sln)) = (self.project.clone(), self.solution.clone()) else {
            return;
        };
        let Some(vs) = select_vs_for_build(
            &self.vs_installs,
            &self.required_toolsets,
            self.build_settings.toolset_override.as_deref(),
        )
        .cloned() else {
            self.pending_build = None;
            self.build_panel.update(cx, |p, cx| {
                p.set_notice(None, cx);
                p.set_setup_banner(Some(BuildSetupBanner::NoVisualStudio), cx);
            });
            cx.notify();
            return;
        };

        // 도구 집합 지정이 아직 없을 때만 누락 여부를 확인해 안내한다.
        if self.build_settings.toolset_override.is_none() {
            let missing = build::missing_toolsets(&self.required_toolsets, &vs);
            if !missing.is_empty() {
                let available = collect_available_toolsets(&self.vs_installs);
                self.pending_build = Some(req);
                self.build_panel.update(cx, |p, cx| {
                    p.set_notice(None, cx);
                    p.set_setup_banner(
                        Some(BuildSetupBanner::MissingToolsets { missing, available }),
                        cx,
                    );
                });
                cx.notify();
                return;
            }
        }

        self.pending_build = None;
        let configuration = self
            .selected_configuration
            .clone()
            .or_else(|| self.build_settings.configuration.clone())
            .or_else(|| sln.configurations.first().cloned())
            .unwrap_or_else(|| "Debug|x64".to_string());

        let (project_target_arg, project_display) = if req.only_current_project {
            let active_rel = self.editor.read(cx).active_relative_path();
            let chosen = find_current_project_for_build(
                &sln,
                active_rel.as_deref(),
                self.selected_run_target.as_deref(),
            );
            let Some(proj) = chosen else {
                self.build_panel.update(cx, |p, cx| {
                    p.set_notice(Some((true, "빌드할 프로젝트를 찾지 못했어요".into())), cx);
                });
                cx.notify();
                return;
            };
            (Some(build::project_target(proj)), Some(proj.name.clone()))
        } else {
            (None, None)
        };

        let action_label = match req.action {
            BuildAction::Build => "빌드",
            BuildAction::Rebuild => "다시 빌드",
            BuildAction::Clean => "정리",
        };
        let target_name = project_display.as_deref().unwrap_or(&sln.name);
        let run_label = format!("{target_name} {action_label}");

        let request = BuildRequest {
            solution: sln.path.clone(),
            configuration,
            action: req.action,
            project: project_target_arg,
            toolset_override: self.build_settings.toolset_override.clone(),
            extra_args: self.build_settings.extra_args.clone(),
        };
        let root = project.root().to_path_buf();
        let command = build::msbuild_command(&vs, &root, &request);
        let command_preview = format_command_preview(&command);

        // 빌드 전 수정 파일 자동 저장 (docs/stage5-contract.md 4-7).
        let save_jobs = self
            .editor
            .update(cx, |ed, cx| ed.collect_dirty_save_jobs(cx));

        self.build_generation = self.build_generation.wrapping_add(1);
        let build_gen = self.build_generation;
        let project_gen = self.project_generation;
        self.build_diagnostics.clear();
        self.build_panel.update(cx, |p, cx| {
            p.begin_build(run_label, command_preview, cx);
        });
        self.editor.update(cx, |ed, cx| {
            ed.set_build_diagnostics(Vec::new(), cx);
        });
        cx.notify();

        let build_task = cx.spawn(async move |this, cx| {
            // 1. 수정 파일이 있으면 모두 백그라운드에서 저장한 뒤 빌드를 시작한다.
            if !save_jobs.is_empty() {
                let save_results = cx
                    .background_executor()
                    .spawn(async move {
                        save_jobs
                            .into_iter()
                            .map(|job| {
                                let res = text::save(&job.path, &job.content, &job.format)
                                    .map_err(|e| e.to_string());
                                (job.path, res)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                let aborted = this
                    .update(cx, |wb, cx| {
                        let errs = wb
                            .editor
                            .update(cx, |ed, cx| ed.finish_dirty_save_jobs(save_results, cx));
                        if wb.project_generation != project_gen || wb.build_generation != build_gen
                        {
                            return true;
                        }
                        if !errs.is_empty() {
                            wb.build_panel.update(cx, |p, cx| {
                                p.finish_build(
                                    BuildOutcome {
                                        success: false,
                                        cancelled: false,
                                        exit_code: None,
                                        errors: 0,
                                        warnings: 0,
                                        duration: Duration::ZERO,
                                    },
                                    cx,
                                );
                                p.set_notice(
                                    Some((
                                        true,
                                        format!(
                                            "빌드 전 저장에 실패해 빌드를 시작하지 않았어요: {}",
                                            errs.join(", ")
                                        ),
                                    )),
                                    cx,
                                );
                            });
                            cx.notify();
                            return true;
                        }
                        false
                    })
                    .unwrap_or(true);
                if aborted {
                    return;
                }
            }

            // 2. MSBuild 프로세스를 백그라운드 실행기에서 시작한다.
            let (tx, rx) = watch_bridge::channel::<BuildEvent>();
            let root_for_start = root.clone();
            let started = cx
                .background_executor()
                .spawn(async move {
                    build::start(&root_for_start, command, move |ev| {
                        tx.send(ev);
                    })
                })
                .await;

            let started_ok = this
                .update(cx, |wb, cx| {
                    if wb.project_generation != project_gen || wb.build_generation != build_gen {
                        if let Ok(handle) = started {
                            cx.background_executor()
                                .spawn(async move { handle.cancel() })
                                .detach();
                        }
                        return false;
                    }
                    match started {
                        Ok(handle) => {
                            wb.active_build = Some(handle);
                            wb.start_build_elapsed_ticker(project_gen, build_gen, cx);
                            cx.notify();
                            true
                        }
                        Err(err) => {
                            wb.build_panel.update(cx, |p, cx| {
                                p.finish_build(
                                    BuildOutcome {
                                        success: false,
                                        cancelled: false,
                                        exit_code: None,
                                        errors: 0,
                                        warnings: 0,
                                        duration: Duration::ZERO,
                                    },
                                    cx,
                                );
                                p.set_notice(Some((true, format!("MSBuild 실행 실패: {err}"))), cx);
                            });
                            cx.notify();
                            false
                        }
                    }
                })
                .unwrap_or(false);

            if !started_ok {
                return;
            }

            // 3. 이벤트를 50ms 묶음으로 받아 빌드 창과 편집기를 한 번에 갱신한다.
            loop {
                let Some(first) = rx.recv().await else {
                    break;
                };
                let mut batch = vec![first];
                if !matches!(batch.last(), Some(BuildEvent::Finished(_))) {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    batch.extend(rx.drain());
                }

                let mut lines = Vec::new();
                let mut diags = Vec::new();
                let mut finished = None;
                for ev in batch {
                    match ev {
                        BuildEvent::Line(line) => lines.push(line),
                        BuildEvent::Diagnostic(diag) => diags.push(diag),
                        BuildEvent::Finished(outcome) => finished = Some(outcome),
                    }
                }

                let should_stop = this
                    .update(cx, |wb, cx| {
                        if wb.project_generation != project_gen || wb.build_generation != build_gen
                        {
                            return true;
                        }
                        if !lines.is_empty() || !diags.is_empty() {
                            let had_new_diags = !diags.is_empty();
                            if had_new_diags {
                                wb.build_diagnostics.extend(diags.iter().cloned());
                            }
                            wb.build_panel
                                .update(cx, |p, cx| p.push_batch(lines, diags, cx));
                            if had_new_diags {
                                let all_diags = wb.build_diagnostics.clone();
                                wb.editor.update(cx, |ed, cx| {
                                    ed.set_build_diagnostics(all_diags, cx);
                                });
                            }
                        }
                        if let Some(outcome) = finished {
                            let build_succeeded = outcome.success;
                            wb.active_build = None;
                            wb._build_tick_task = None;
                            wb.build_panel
                                .update(cx, |p, cx| p.finish_build(outcome, cx));
                            let all_diags = wb.build_diagnostics.clone();
                            wb.editor.update(cx, |ed, cx| {
                                ed.set_build_diagnostics(all_diags, cx);
                            });
                            if build_succeeded && wb.clangd_missing_includes.has_any() {
                                // 빌드에서 생성 헤더가 만들어졌을 수 있으므로 clangd를 새로 띄워 다시 검사한다.
                                wb.schedule_clangd_restart(cx);
                            }
                            cx.notify();
                            return true;
                        }
                        cx.notify();
                        false
                    })
                    .unwrap_or(true);
                if should_stop {
                    break;
                }
            }
        });
        self._build_task = Some(build_task);
    }

    /// 빌드 진행 중 상태바·빌드 창 헤더의 경과 시간이 1초마다 갱신되도록 알린다.
    fn start_build_elapsed_ticker(
        &mut self,
        project_gen: u64,
        build_gen: u64,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = this
                    .update(cx, |wb, cx| {
                        if wb.project_generation != project_gen
                            || wb.build_generation != build_gen
                            || wb.active_build.is_none()
                        {
                            return false;
                        }
                        wb.build_panel.update(cx, |_, cx| cx.notify());
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        self._build_tick_task = Some(task);
    }

    /// 실행 중인 빌드를 백그라운드에서 멈춘다 (`taskkill`/`kill` 호출).
    fn cancel_active_build(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.active_build.clone() else {
            return;
        };
        self.build_panel.update(cx, |p, cx| {
            p.set_notice(Some((false, "빌드를 멈추는 중…".into())), cx);
        });
        cx.background_executor()
            .spawn(async move {
                handle.cancel();
            })
            .detach();
        cx.notify();
    }

    /// `[v145로 빌드]` 선택 시 `.ide/build.json`에 기억하고 보류한 빌드를 즉시 실행한다.
    fn accept_toolset_override(&mut self, toolset: String, cx: &mut Context<Self>) {
        self.build_settings.toolset_override = Some(toolset.clone());
        self.build_panel.update(cx, |p, cx| {
            p.set_toolset_override(Some(toolset), cx);
        });
        self.save_build_settings(cx);
        self.schedule_clangd_restart(cx);
        let req = self.pending_build.take().unwrap_or(PendingBuild {
            action: BuildAction::Build,
            only_current_project: false,
        });
        self.continue_build_after_vs(req, cx);
    }

    /// 저장된 도구 집합 지정을 해제하고 `.ide/build.json`을 갱신한다.
    fn clear_toolset_override(&mut self, cx: &mut Context<Self>) {
        if self.build_settings.toolset_override.is_none() {
            return;
        }
        self.build_settings.toolset_override = None;
        self.build_panel.update(cx, |p, cx| {
            p.set_toolset_override(None, cx);
        });
        self.save_build_settings(cx);
        self.schedule_clangd_restart(cx);
        self.set_transient_notice("도구 집합 지정을 해제했어요", cx);
        cx.notify();
    }

    /// 현재 `BuildSettings`를 백그라운드에서 `.ide/build.json`에 저장한다.
    fn save_build_settings(&self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) else {
            return;
        };
        let settings = self.build_settings.clone();
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { settings.save(&root) })
                .await;
            if let Err(err) = res {
                let _ = this.update(cx, |wb, cx| {
                    if wb.project_generation != project_gen {
                        return;
                    }
                    wb.build_panel.update(cx, |p, cx| {
                        p.set_notice(Some((true, format!("빌드 설정 저장 실패: {err}"))), cx);
                    });
                });
            }
        })
        .detach();
    }

    /// `.ide/build.json`이 저장·변경됐을 때 백그라운드에서 설정을 다시 읽어 반영한다.
    /// `quiet == true`(파일 감시 경로)이고 내용이 이미 같으면 알림과 중복 재시작을 건너뛴다.
    fn reload_build_settings(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) else {
            return;
        };
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { BuildSettings::load(&root) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match loaded {
                    Ok(settings) => {
                        if quiet && settings == wb.build_settings {
                            return;
                        }
                        let solution_changed = settings.solution != wb.selected_solution_path
                            && settings.solution.is_some();
                        if let Some(cfg) = &settings.configuration
                            && wb
                                .solution
                                .as_ref()
                                .is_some_and(|s| s.configurations.contains(cfg))
                        {
                            wb.selected_configuration = Some(cfg.clone());
                        }
                        let toolset = settings.toolset_override.clone();
                        if solution_changed {
                            wb.selected_solution_path = settings.solution.clone();
                        }
                        wb.build_settings = settings;
                        wb.build_panel.update(cx, |p, cx| {
                            p.set_toolset_override(toolset, cx);
                        });
                        if solution_changed && let Some(project) = wb.project.clone() {
                            wb.start_solution_and_branch_load(project, project_gen, false, cx);
                        } else {
                            wb.schedule_clangd_restart(cx);
                        }
                        if !quiet {
                            wb.set_transient_notice(
                                "빌드 설정(.ide/build.json)을 다시 읽었어요",
                                cx,
                            );
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        if !quiet {
                            wb.set_transient_notice(
                                format!(".ide/build.json 읽기 실패: {err}"),
                                cx,
                            );
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// `.ide/build.json`을 편집기로 연다 (파일이 없으면 현재 설정으로 먼저 만든다).
    fn open_build_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) else {
            self.set_transient_notice("먼저 프로젝트 폴더를 열어 주세요", cx);
            return;
        };
        let mut settings = self.build_settings.clone();
        if settings.configuration.is_none() {
            settings.configuration = self.selected_configuration.clone();
        }
        let project_gen = self.project_generation;
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let abs = root.join(build::SETTINGS_FILE);
                    if !abs.exists() {
                        settings.save(&root)?;
                    }
                    Ok::<_, std::io::Error>(abs)
                })
                .await;
            let _ = this.update_in(cx, |wb, window, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match res {
                    Ok(abs_path) => wb.open_file_in_editor(abs_path, window, cx),
                    Err(err) => {
                        wb.set_transient_notice(format!("빌드 설정 파일 열기 실패: {err}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// 빌드 창에서 고른 오류들을 3단계 지시 형식으로 `NoteStore`에 넣고,
    /// 에이전트가 선택돼 있으면 바로 전송한다 (docs/stage5-contract.md 4-6).
    fn send_build_diagnostics_to_agent(
        &mut self,
        diags: Vec<BuildDiagnostic>,
        cx: &mut Context<Self>,
    ) {
        if diags.is_empty() {
            return;
        }
        let (Some(store), Some(project)) = (self.note_store.clone(), self.project.clone()) else {
            self.build_panel.update(cx, |p, cx| {
                p.set_notice(
                    Some((true, "지시 저장소가 아직 준비되지 않았어요".into())),
                    cx,
                );
            });
            return;
        };
        let root = project.root().to_path_buf();
        let fallback_rel = self
            .solution
            .as_ref()
            .map(|s| s.path.clone())
            .unwrap_or_else(|| PathBuf::from("."));

        // 열린 편집 탭이 있으면 디스크 대신 최신 버퍼 내용으로 앵커를 잡는다.
        let mut prepared_items: Vec<(PathBuf, u32, String, Option<String>)> =
            Vec::with_capacity(diags.len());
        for diag in &diags {
            let rel_path = match &diag.path {
                Some(p) => p
                    .strip_prefix(&root)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|_| p.clone()),
                None => fallback_rel.clone(),
            };
            let line = diag.line.unwrap_or(1).max(1);
            let note_text = format_diagnostic_note_text(diag);
            let open_text = self.editor.read(cx).open_buffer_text(&rel_path, cx);
            prepared_items.push((rel_path, line, note_text, open_text));
        }

        let project_gen = self.project_generation;
        let count = prepared_items.len();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
                    let mut added_ids = Vec::with_capacity(prepared_items.len());
                    for (rel_path, line, note_text, open_text) in prepared_items {
                        let content = match open_text {
                            Some(t) => t,
                            None => text::load(&root.join(&rel_path))
                                .map(|d| d.text)
                                .unwrap_or_default(),
                        };
                        let note_id = guard.add(&rel_path, line, line, &content, &note_text);
                        added_ids.push(note_id);
                    }
                    guard.save()?;
                    Ok::<_, std::io::Error>((added_ids, guard.notes().to_vec()))
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                match outcome {
                    Ok((added_ids, notes)) => {
                        wb.sync_notes_to_views(notes, cx);
                        wb.right = Some(RightTool::Notes);
                        let selected_pane = wb
                            .notes_panel
                            .read(cx)
                            .selected_pane_id()
                            .map(str::to_string);
                        if let Some(pane_id) = selected_pane {
                            wb.send_notes(added_ids, pane_id, cx);
                            wb.build_panel.update(cx, |p, cx| {
                                p.set_notice(
                                    Some((
                                        false,
                                        format!("빌드 오류 {count}건을 에이전트 지시로 보냈어요"),
                                    )),
                                    cx,
                                );
                            });
                        } else {
                            let msg = format!(
                                "빌드 오류 {count}건을 지시 기록에 담았어요. 에이전트를 고른 뒤 보내기를 눌러 주세요"
                            );
                            wb.notes_panel.update(cx, |p, cx| {
                                p.set_notice(Some((false, msg.clone())), cx);
                            });
                            wb.build_panel.update(cx, |p, cx| {
                                p.set_notice(Some((false, msg)), cx);
                            });
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        wb.build_panel.update(cx, |p, cx| {
                            p.set_notice(Some((true, format!("지시 기록 추가 실패: {err}"))), cx);
                        });
                    }
                }
            });
        })
        .detach();
    }

    /// `⌥PageDown` / `⌥PageUp`으로 다음/이전 빌드 오류로 이동한다.
    fn step_build_error(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let next = self
            .build_panel
            .update(cx, |p, cx| p.step_error(forward, cx));
        let Some(diag) = next else {
            self.set_transient_notice("이동할 빌드 오류가 없어요", cx);
            return;
        };
        let Some(path) = diag.path else {
            self.bottom = Some(BottomTool::Build);
            cx.notify();
            return;
        };
        let line = diag.line.unwrap_or(1).max(1);
        let col = diag.col.unwrap_or(1).saturating_sub(1);
        self.navigate_to_location(path, line, col, true, window, cx);
        if self.bottom != Some(BottomTool::Build) {
            let prefix = match &diag.code {
                Some(code) => format!("[{code}] "),
                None => String::new(),
            };
            self.set_transient_notice(format!("{prefix}{}", diag.message), cx);
        }
    }

    fn on_build_solution(
        &mut self,
        _: &BuildSolution,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_build(BuildAction::Build, false, cx);
    }

    fn on_build_current_project(
        &mut self,
        _: &BuildCurrentProject,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_build(BuildAction::Build, true, cx);
    }

    fn on_rebuild_solution(
        &mut self,
        _: &RebuildSolution,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_build(BuildAction::Rebuild, false, cx);
    }

    fn on_clean_solution(
        &mut self,
        _: &CleanSolution,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_build(BuildAction::Clean, false, cx);
    }

    fn on_cancel_build(&mut self, _: &CancelBuild, _window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_active_build(cx);
    }

    fn on_toggle_build_panel(
        &mut self,
        _: &ToggleBuildPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bottom = toggle(self.bottom, BottomTool::Build);
        if self.bottom == Some(BottomTool::Build) {
            let handle = self.build_panel.read(cx).focus_handle();
            window.focus(&handle, cx);
        } else {
            let handle = self.default_focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn on_toggle_problems_panel(
        &mut self,
        _: &ToggleProblemsPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bottom = toggle(self.bottom, BottomTool::Problems);
        cx.notify();
    }

    fn on_next_build_error(
        &mut self,
        _: &NextBuildError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_build_error(true, window, cx);
    }

    fn on_prev_build_error(
        &mut self,
        _: &PrevBuildError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_build_error(false, window, cx);
    }

    /// 구조 도구 창이나 파일 멤버 팝업(`⌥\`)이 열려 있어 `outline`을 유지해야 하는지 확인한다.
    fn is_structure_visible(&self, cx: &App) -> bool {
        self.left == Some(LeftTool::Structure)
            || self
                .quick_open
                .as_ref()
                .is_some_and(|m| m.read(cx).mode() == QuickOpenMode::FileStructure)
    }

    /// 활성 탭이나 커서가 바뀔 때 구조 도구 창·함수 구분선·상태바 위치 경로(`클래스 › 함수`)를 맞춘다.
    /// 같은 파일 안에서 커서만 움직였을 때는 버퍼 본문을 복사하거나 파싱하지 않고 캐시로 즉시 갱신한다.
    fn sync_structure_for_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(meta) = self.editor.read(cx).active_file_meta(cx) {
            if !symbols::is_cpp_file(&meta.abs_path) {
                self.outline_last_file = Some(meta.abs_path);
                self.active_outline = None;
                self.outline_dirty = false;
                if self.is_structure_visible(cx) {
                    self.structure_panel
                        .update(cx, |p, cx| p.set_unsupported_file(meta.file_name, cx));
                }
                return;
            }
            if self.outline_last_file.as_ref() == Some(&meta.abs_path) && !self.outline_dirty {
                if self.is_structure_visible(cx) {
                    self.structure_panel
                        .update(cx, |p, cx| p.set_cursor_line(meta.line, cx));
                }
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
                    self.active_outline = None;
                }
                return;
            }
            if !symbols::is_cpp_file(&abs_path) {
                self.outline_last_file = Some(abs_path);
                self.active_outline = None;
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
            self.active_outline = None;
            self.outline_dirty = false;
            if self.is_structure_visible(cx) {
                self.structure_panel.update(cx, |p, cx| p.set_no_file(cx));
            }
        }
    }

    /// 편집 중 `outline` 호출을 250ms 디바운스한다. 함수 구분선과 상태바 위치 경로에도 쓰므로 C++ 파일이면 실행한다.
    fn schedule_outline_refresh(&mut self, cx: &mut Context<Self>) {
        if self.outline_refresh_pending || self.symbol_index.is_none() {
            return;
        }
        let is_cpp_active = self
            .editor
            .read(cx)
            .active_file_meta(cx)
            .is_some_and(|m| symbols::is_cpp_file(&m.abs_path));
        if !is_cpp_active && !self.is_structure_visible(cx) {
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
                wb.outline_dirty = false;
                wb.refresh_structure_outline(cx);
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
                self.active_outline = None;
                if self.is_structure_visible(cx) {
                    self.structure_panel
                        .update(cx, |p, cx| p.set_unsupported_file(ctx.file_name, cx));
                }
                return;
            }
            let file_name = ctx.file_name.clone();
            let abs_path = ctx.abs_path.clone();
            let rel_path = ctx.relative_path.clone();
            let text = ctx.text;
            let cursor_line = ctx.line;

            if self.is_structure_visible(cx) {
                self.structure_panel.update(cx, |p, cx| {
                    p.set_loading(file_name.clone(), abs_path.clone(), cursor_line, cx);
                });
            }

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
                    let separator_rows = editor::compute_function_separator_rows(&items);
                    wb.editor.update(cx, |ed, cx| {
                        ed.set_function_separator_rows(&abs_path, separator_rows, cx);
                    });
                    wb.active_outline = Some((abs_path.clone(), items.clone()));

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
                    cx.notify();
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

    /// 정의로 이동 (`F12`, `⌘/Ctrl+클릭`, 마우스 가운데 클릭, 4단계 2번 + 6단계 정밀 탐색).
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
        let query_pos = (rel_path.clone(), ctx.line, ctx.col);
        let line = ctx.line;
        let col = ctx.col;
        let text = ctx.text;

        self.flush_clangd_sync_for_path(&ctx.abs_path, cx);
        // 6단계 4-4: 이 파일이 clangd에서 이미 분석 완료(Ready)일 때만 300ms 제한으로 먼저 묻는다.
        let clangd_ready = self
            .clangd
            .as_ref()
            .filter(|c| {
                self.clangd_phase.is_active() && c.file_state(&rel_path) == FileState::Ready
            })
            .cloned();

        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let lookup = if let Some(clangd) = clangd_ready {
                        match clangd.lookup(
                            &index,
                            &rel_path,
                            &text,
                            line,
                            col,
                            Duration::from_millis(300),
                        ) {
                            Ok(Some(res)) => Some(res),
                            Ok(None) | Err(_) => index.lookup(&rel_path, &text, line, col),
                        }
                    } else {
                        index.lookup(&rel_path, &text, line, col)
                    }?;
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
                            true,
                            window,
                            cx,
                        );
                    }
                    GotoDecision::FallbackToUsages(_) => {
                        if let Some(sym) = fallback_sym {
                            wb.run_usages_for_symbol(
                                sym,
                                Some(query_pos),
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

    /// 참조 찾기 (`⇧F12`), 사용처 팝업 (`⇧⌥F`), 부르는 곳 (`⌥⌘F`), 부르는 대상 공용 진입점.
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
        let query_pos = (rel_path.clone(), ctx.line, ctx.col);
        let line = ctx.line;
        let col = ctx.col;
        let text = ctx.text;

        self.flush_clangd_sync_for_path(&ctx.abs_path, cx);
        let clangd_ready = self
            .clangd
            .as_ref()
            .filter(|c| {
                self.clangd_phase.is_active() && c.file_state(&rel_path) == FileState::Ready
            })
            .cloned();

        cx.spawn_in(window, async move |this, cx| {
            let resolved = cx
                .background_executor()
                .spawn(async move {
                    let lookup = if let Some(clangd) = clangd_ready {
                        match clangd.lookup(
                            &index,
                            &rel_path,
                            &text,
                            line,
                            col,
                            Duration::from_millis(300),
                        ) {
                            Ok(Some(res)) => Some(res),
                            Ok(None) | Err(_) => index.lookup(&rel_path, &text, line, col),
                        }
                    } else {
                        index.lookup(&rel_path, &text, line, col)
                    };

                    if let Some(lookup) = lookup {
                        let deduped = dedup_targets_preferring_definitions(&lookup.targets);
                        if lookup.ambiguous && deduped.len() > 1 {
                            return Some((lookup.name, deduped, true, query_pos));
                        }
                        if let Some(target) = lookup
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
                            })
                        {
                            return Some((lookup.name, vec![target], false, query_pos));
                        }
                    }

                    // 부르는 대상은 함수 본문 안에 커서가 있어도 감싸는 함수를 찾아 바로 질의한다.
                    if follow_up == UsageFollowUp::OutgoingCalls {
                        let outline = index.outline(&rel_path, &text);
                        if let Some(ix) = symbols_ui::active_outline_index(&outline, line) {
                            let sym = outline[ix].symbol.clone();
                            let pos = (sym.path.clone(), sym.line, sym.col);
                            return Some((sym.name.clone(), vec![sym], false, pos));
                        }
                    }
                    None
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
                let Some((name, targets, ambiguous, qpos)) = resolved else {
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
                        true,
                        window,
                        cx,
                    );
                } else if let Some(target) = targets.into_iter().next() {
                    wb.run_usages_for_symbol(target, Some(qpos), follow_up, anchor, window, cx);
                }
            });
        })
        .detach();
    }

    /// 확정된 대상 심볼에 대해 빠른 엔진(`SymbolIndex`)과 정밀 탐색(`Clangd`, 15초)을 병렬 실행한다.
    /// 기본 범위는 내 코드만(`UsageScope::Project`)이며, 찾기 창은 "라이브러리 포함" 토글 선택을 따른다.
    #[allow(clippy::too_many_arguments)]
    fn run_usages_for_symbol(
        &mut self,
        target: Symbol,
        query_pos: Option<(PathBuf, u32, u32)>,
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
        let resolved_qpos =
            query_pos.unwrap_or_else(|| (target.path.clone(), target.line, target.col));
        let scope = match follow_up {
            UsageFollowUp::FindPanelUsages
            | UsageFollowUp::IncomingCalls
            | UsageFollowUp::OutgoingCalls => self.find_panel.read(cx).usage_scope(),
            UsageFollowUp::ShowUsagesPopup => UsageScope::Project,
        };

        self.flush_clangd_sync_for_path(&resolved_qpos.0, cx);
        let active_clangd = self
            .clangd
            .as_ref()
            .filter(|_| self.clangd_phase.is_active())
            .cloned();

        // 부르는 대상은 clangd 전용 (약속 4-6: 준비 전이면 "정밀 탐색이 준비되면 보여요").
        if follow_up == UsageFollowUp::OutgoingCalls {
            self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
            let panel_gen = self.find_panel_generation;
            self.bottom = Some(BottomTool::Find);
            let Some(clangd) = active_clangd else {
                self.find_panel.update(cx, |p, cx| {
                    p.set_status_message(
                        Some(target),
                        Some(resolved_qpos),
                        FindViewMode::OutgoingCalls,
                        "정밀 탐색이 준비되면 보여요",
                        cx,
                    );
                });
                cx.notify();
                return;
            };

            self.find_panel.update(cx, |p, cx| {
                p.set_loading(
                    target.clone(),
                    Some(resolved_qpos.clone()),
                    FindViewMode::OutgoingCalls,
                    true,
                    cx,
                );
            });
            cx.notify();

            let (q_path, q_line, q_col) = resolved_qpos.clone();
            let qpos_for_ui = resolved_qpos;
            let clangd_for_bg = clangd.clone();
            let started = Instant::now();
            cx.spawn(async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        clangd_for_bg.calls(
                            &index,
                            &q_path,
                            q_line,
                            q_col,
                            CallDir::Outgoing,
                            scope,
                            Duration::from_secs(15),
                        )
                    })
                    .await;
                let _ = this.update(cx, |wb, cx| {
                    if wb.project_generation != project_gen || wb.find_panel_generation != panel_gen
                    {
                        return;
                    }
                    match res {
                        Ok(Some(calls)) => {
                            eprintln!(
                                "[ide] clangd 부르는 대상 완료: {} ({}개 함수, {}ms)",
                                calls.target.qualified_name(),
                                calls.edges.len(),
                                started.elapsed().as_millis()
                            );
                            let prefetch = top_prefetch_paths_from_calls(&calls, 4);
                            if !prefetch.is_empty() {
                                clangd.prefetch(&prefetch);
                            }
                            wb.find_panel.update(cx, |p, cx| {
                                p.set_calls_result(calls, Some(qpos_for_ui), scope, cx);
                            });
                        }
                        Ok(None) => {
                            wb.find_panel.update(cx, |p, cx| {
                                p.set_status_message(
                                    Some(target),
                                    Some(qpos_for_ui),
                                    FindViewMode::OutgoingCalls,
                                    "함수가 아니거나 부르는 대상이 없어요",
                                    cx,
                                );
                            });
                        }
                        Err(AskError::NotReady | AskError::Stopped) => {
                            wb.find_panel.update(cx, |p, cx| {
                                p.set_status_message(
                                    Some(target),
                                    Some(qpos_for_ui),
                                    FindViewMode::OutgoingCalls,
                                    "정밀 탐색이 준비되면 보여요",
                                    cx,
                                );
                            });
                        }
                        Err(AskError::Timeout | AskError::Failed(_)) => {
                            wb.find_panel.update(cx, |p, cx| {
                                p.set_status_message(
                                    Some(target),
                                    Some(qpos_for_ui),
                                    FindViewMode::OutgoingCalls,
                                    "부르는 대상을 시간 안에 가져오지 못했어요",
                                    cx,
                                );
                            });
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        let (req_gen, origin_nav, notice_gen) = match follow_up {
            UsageFollowUp::FindPanelUsages => {
                self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
                let panel_gen = self.find_panel_generation;
                self.bottom = Some(BottomTool::Find);
                self.find_panel.update(cx, |p, cx| {
                    p.set_loading(
                        target.clone(),
                        Some(resolved_qpos.clone()),
                        FindViewMode::Usages,
                        active_clangd.is_some(),
                        cx,
                    );
                });
                cx.notify();
                (panel_gen, None, None)
            }
            UsageFollowUp::IncomingCalls => {
                self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
                let panel_gen = self.find_panel_generation;
                self.bottom = Some(BottomTool::Find);
                self.find_panel.update(cx, |p, cx| {
                    p.set_loading(
                        target.clone(),
                        Some(resolved_qpos.clone()),
                        FindViewMode::IncomingCalls,
                        active_clangd.is_some(),
                        cx,
                    );
                });
                cx.notify();
                (panel_gen, None, None)
            }
            UsageFollowUp::ShowUsagesPopup => {
                self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
                self.usages_popup_exact_ready = false;
                let popup_gen = self.usages_popup_generation;
                let origin = self.editor.read(cx).active_nav_location(cx);
                let notice =
                    self.set_transient_notice(format!("'{target_name}' 사용처를 찾는 중…"), cx);
                (popup_gen, origin, Some(notice))
            }
            UsageFollowUp::OutgoingCalls => unreachable!(),
        };

        // 1) 지금 엔진(SymbolIndex)으로 즉시 답을 띄운다.
        let started = Instant::now();
        let index_fast = index.clone();
        let target_fast = target.clone();
        let qpos_fast = resolved_qpos.clone();
        let origin_nav_fast = origin_nav.clone();
        let clangd_will_check = active_clangd.is_some();
        cx.spawn_in(window, async move |this, cx| {
            let (usages, library_mentions) = cx
                .background_executor()
                .spawn(async move {
                    let usages = index_fast.usages_in(&target_fast, scope);
                    let library_mentions = if scope == UsageScope::Project {
                        index_fast.library_files_mentioning(&target_fast)
                    } else {
                        0
                    };
                    (usages, library_mentions)
                })
                .await;

            let _ = this.update_in(cx, |wb, window, cx| {
                match follow_up {
                    UsageFollowUp::FindPanelUsages | UsageFollowUp::IncomingCalls => {
                        if wb.project_generation != project_gen
                            || wb.find_panel_generation != req_gen
                            || wb.find_panel.read(cx).is_exact()
                        {
                            return;
                        }
                    }
                    UsageFollowUp::ShowUsagesPopup => {
                        if wb.usages_popup_exact_ready {
                            return;
                        }
                        let current_nav = wb.editor.read(cx).active_nav_location(cx);
                        if !should_apply_cursor_request(
                            project_gen,
                            wb.project_generation,
                            req_gen,
                            wb.usages_popup_generation,
                            origin_nav_fast.as_ref(),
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
                    UsageFollowUp::OutgoingCalls => return,
                }
                let scope_label = match scope {
                    UsageScope::Project => "내 코드",
                    UsageScope::All => "라이브러리 포함",
                };
                eprintln!(
                    "[ide] 참조 찾기 완료({scope_label}): {} ({}건, 다른 클래스 제외 {}건, 라이브러리 언급 {}파일, {}ms)",
                    usages.target.qualified_name(),
                    usages.items.len(),
                    usages.hidden_other_class,
                    library_mentions,
                    started.elapsed().as_millis()
                );
                match follow_up {
                    UsageFollowUp::FindPanelUsages => {
                        wb.bottom = Some(BottomTool::Find);
                        wb.find_panel.update(cx, |p, cx| {
                            p.set_result(
                                usages,
                                Some(qpos_fast),
                                FindViewMode::Usages,
                                scope,
                                library_mentions,
                                false,
                                cx,
                            );
                        });
                        cx.notify();
                    }
                    UsageFollowUp::IncomingCalls => {
                        wb.bottom = Some(BottomTool::Find);
                        wb.find_panel.update(cx, |p, cx| {
                            p.set_result(
                                usages,
                                Some(qpos_fast),
                                FindViewMode::IncomingCalls,
                                scope,
                                library_mentions,
                                false,
                                cx,
                            );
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
                                scope,
                                library_mentions,
                                exact: false,
                                clangd_checking: clangd_will_check,
                            },
                            anchor,
                            false,
                            window,
                            cx,
                        );
                    }
                    UsageFollowUp::OutgoingCalls => {}
                }
            });
        })
        .detach();

        // 2) 동시에 clangd 정밀 질의(15초)를 돌려 답이 오면 목록을 통째로 바꾸고 "정확" 칩을 붙인다.
        let Some(clangd) = active_clangd else {
            return;
        };
        let clangd_started = Instant::now();
        let (q_path, q_line, q_col) = resolved_qpos.clone();
        match follow_up {
            UsageFollowUp::FindPanelUsages => {
                let clangd_bg = clangd.clone();
                let qpos_exact = resolved_qpos;
                cx.spawn(async move |this, cx| {
                    let outcome = cx
                        .background_executor()
                        .spawn(async move {
                            let usages = clangd_bg.usages(
                                &index,
                                &target,
                                &q_path,
                                q_line,
                                q_col,
                                scope,
                                Duration::from_secs(15),
                            )?;
                            let library_mentions = if scope == UsageScope::Project {
                                index.library_files_mentioning(&target)
                            } else {
                                0
                            };
                            Ok::<_, AskError>((usages, library_mentions))
                        })
                        .await;
                    let _ = this.update(cx, |wb, cx| {
                        if wb.project_generation != project_gen
                            || wb.find_panel_generation != req_gen
                        {
                            return;
                        }
                        match outcome {
                            Ok((usages, library_mentions)) => {
                                eprintln!(
                                    "[ide] clangd 참조 정확 답: {} ({}건, {}ms)",
                                    usages.target.qualified_name(),
                                    usages.items.len(),
                                    clangd_started.elapsed().as_millis()
                                );
                                let prefetch = top_prefetch_paths_from_usages(&usages, 4);
                                if !prefetch.is_empty() {
                                    clangd.prefetch(&prefetch);
                                }
                                wb.find_panel.update(cx, |p, cx| {
                                    p.set_result(
                                        usages,
                                        Some(qpos_exact),
                                        FindViewMode::Usages,
                                        scope,
                                        library_mentions,
                                        true,
                                        cx,
                                    );
                                });
                            }
                            Err(_) => {
                                wb.find_panel.update(cx, |p, cx| {
                                    p.set_clangd_checking(false, cx);
                                });
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            UsageFollowUp::IncomingCalls => {
                let clangd_bg = clangd.clone();
                let qpos_exact = resolved_qpos;
                cx.spawn(async move |this, cx| {
                    let outcome = cx
                        .background_executor()
                        .spawn(async move {
                            clangd_bg.calls(
                                &index,
                                &q_path,
                                q_line,
                                q_col,
                                CallDir::Incoming,
                                scope,
                                Duration::from_secs(15),
                            )
                        })
                        .await;
                    let _ = this.update(cx, |wb, cx| {
                        if wb.project_generation != project_gen
                            || wb.find_panel_generation != req_gen
                        {
                            return;
                        }
                        match outcome {
                            Ok(Some(calls)) => {
                                eprintln!(
                                    "[ide] clangd 부르는 곳 정확 답: {} ({}개 함수, {}ms)",
                                    calls.target.qualified_name(),
                                    calls.edges.len(),
                                    clangd_started.elapsed().as_millis()
                                );
                                let prefetch = top_prefetch_paths_from_calls(&calls, 4);
                                if !prefetch.is_empty() {
                                    clangd.prefetch(&prefetch);
                                }
                                wb.find_panel.update(cx, |p, cx| {
                                    p.set_calls_result(calls, Some(qpos_exact), scope, cx);
                                });
                            }
                            Ok(None) | Err(_) => {
                                wb.find_panel.update(cx, |p, cx| {
                                    p.set_clangd_checking(false, cx);
                                });
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            UsageFollowUp::ShowUsagesPopup => {
                let clangd_bg = clangd.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let outcome = cx
                        .background_executor()
                        .spawn(async move {
                            let usages = clangd_bg.usages(
                                &index,
                                &target,
                                &q_path,
                                q_line,
                                q_col,
                                scope,
                                Duration::from_secs(15),
                            )?;
                            let library_mentions = if scope == UsageScope::Project {
                                index.library_files_mentioning(&target)
                            } else {
                                0
                            };
                            Ok::<_, AskError>((usages, library_mentions))
                        })
                        .await;
                    let _ = this.update_in(cx, |wb, window, cx| {
                        if wb.project_generation != project_gen
                            || wb.usages_popup_generation != req_gen
                        {
                            return;
                        }
                        match outcome {
                            Ok((usages, library_mentions)) => {
                                let prefetch = top_prefetch_paths_from_usages(&usages, 4);
                                if !prefetch.is_empty() {
                                    clangd.prefetch(&prefetch);
                                }
                                wb.usages_popup_exact_ready = true;
                                if let Some(popup) = &wb.symbol_popup {
                                    popup.update(cx, |p, cx| {
                                        p.upgrade_usages_exact(usages, cx);
                                    });
                                } else {
                                    let current_nav = wb.editor.read(cx).active_nav_location(cx);
                                    if should_apply_cursor_request(
                                        project_gen,
                                        wb.project_generation,
                                        req_gen,
                                        wb.usages_popup_generation,
                                        origin_nav.as_ref(),
                                        current_nav.as_ref(),
                                        wb.quick_open.is_some(),
                                    ) {
                                        if notice_gen
                                            .is_some_and(|g| wb.status_notice_generation == g)
                                        {
                                            wb.status_notice = None;
                                        }
                                        wb.open_symbol_popup(
                                            SymbolPopupKind::UsagesList {
                                                usages,
                                                show_uncertain: false,
                                                scope,
                                                library_mentions,
                                                exact: true,
                                                clangd_checking: false,
                                            },
                                            anchor,
                                            false,
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            }
                            Err(_) => {
                                if let Some(popup) = &wb.symbol_popup {
                                    popup.update(cx, |p, cx| {
                                        p.set_clangd_checking(false, cx);
                                    });
                                }
                            }
                        }
                    });
                })
                .detach();
            }
            UsageFollowUp::OutgoingCalls => {}
        }
    }

    fn open_symbol_popup(
        &mut self,
        kind: SymbolPopupKind,
        anchor: Option<Point<Pixels>>,
        reset_usages_gen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_quick_open(window, cx);
        self.clangd_popover_open = false;
        self.goto_generation = self.goto_generation.wrapping_add(1);
        if reset_usages_gen {
            self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
            self.usages_popup_exact_ready = false;
        }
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
                    this.run_usages_for_symbol(sym, None, fu, anc, window, cx);
                }
                SymbolPopupEvent::OpenInFindPanel {
                    usages,
                    scope,
                    library_mentions,
                    exact,
                } => {
                    let usages = usages.clone();
                    let scope = *scope;
                    let library_mentions = *library_mentions;
                    let exact = *exact;
                    this.close_symbol_popup(window, cx);
                    if this.find_panel.read(cx).usage_scope() != scope || !exact {
                        // 범위가 다르거나 아직 정밀 탐색 전이면 찾기 창에서 다시 묻는다.
                        this.run_usages_for_symbol(
                            usages.target,
                            None,
                            UsageFollowUp::FindPanelUsages,
                            None,
                            window,
                            cx,
                        );
                    } else {
                        this.find_panel_generation = this.find_panel_generation.wrapping_add(1);
                        this.bottom = Some(BottomTool::Find);
                        this.find_panel.update(cx, |p, cx| {
                            p.set_result(
                                usages,
                                None,
                                FindViewMode::Usages,
                                scope,
                                library_mentions,
                                true,
                                cx,
                            );
                        });
                        cx.notify();
                    }
                }
                SymbolPopupEvent::IncludeLibrariesInFindPanel(sym) => {
                    let sym = sym.clone();
                    this.close_symbol_popup(window, cx);
                    this.find_panel.update(cx, |p, cx| {
                        p.set_include_libraries(true, cx);
                    });
                    this.run_usages_for_symbol(
                        sym,
                        None,
                        UsageFollowUp::FindPanelUsages,
                        None,
                        window,
                        cx,
                    );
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
            self.usages_popup_generation = self.usages_popup_generation.wrapping_add(1);
            self.usages_popup_exact_ready = false;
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
        self.clangd_popover_open = false;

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
                        QuickCommand::OpenProject => {
                            this.on_open_project(&OpenProject, window, cx);
                        }
                        QuickCommand::OpenFolder => {
                            this.on_open_folder(&OpenFolder, window, cx);
                        }
                        QuickCommand::BuildSolution => {
                            this.trigger_build(BuildAction::Build, false, cx);
                        }
                        QuickCommand::BuildCurrentProject => {
                            this.trigger_build(BuildAction::Build, true, cx);
                        }
                        QuickCommand::RebuildSolution => {
                            this.trigger_build(BuildAction::Rebuild, false, cx);
                        }
                        QuickCommand::CleanSolution => {
                            this.trigger_build(BuildAction::Clean, false, cx);
                        }
                        QuickCommand::CancelBuild => {
                            this.cancel_active_build(cx);
                        }
                        QuickCommand::OpenBuildSettings => {
                            this.open_build_settings(window, cx);
                        }
                        QuickCommand::OpenMacroRules => this.open_macro_rules(window, cx),
                        QuickCommand::RebuildSymbols => this.reload_macro_rules_and_rebuild(cx),
                        QuickCommand::SwitchHeaderSource => {
                            this.on_switch_header_source(&SwitchHeaderSource, window, cx);
                        }
                        QuickCommand::ShowOutgoingCalls => {
                            this.on_show_outgoing_calls(&ShowOutgoingCalls, window, cx);
                        }
                        QuickCommand::ToggleClangd => {
                            this.toggle_clangd_enabled(cx);
                        }
                        QuickCommand::SetClangdPath => {
                            this.prompt_clangd_binary_path(window, cx);
                        }
                        QuickCommand::RestartClangd => {
                            this.restart_clangd_command(cx);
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

    fn default_focus_handle(&self, cx: &App) -> FocusHandle {
        if self.project.is_some() {
            self.editor
                .read(cx)
                .active_focus_handle(cx)
                .unwrap_or_else(|| self.focus_handle.clone())
        } else {
            self.focus_handle.clone()
        }
    }

    fn close_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_open.take().is_some() {
            self._quick_open_sub = None;
            let target = self.default_focus_handle(cx);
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
        self.toolbar_dropdown = None;
        let prompt = cx.prompt_for_paths(open_dialog_options_for_os(cfg!(target_os = "macos")));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(picked) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |wb, window, cx| {
                wb.open_path_with_plan(picked, window, cx);
            });
        })
        .detach();
    }

    fn on_open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.toolbar_dropdown = None;
        let prompt = cx.prompt_for_paths(folder_dialog_options());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |wb, window, cx| {
                wb.open_path_with_plan(dir, window, cx);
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
        if self.toolbar_dropdown.take().is_some() {
            cx.notify();
            return;
        }
        if self.clangd_popover_open {
            self.clangd_popover_open = false;
            cx.notify();
            return;
        }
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
        let target = self.default_focus_handle(cx);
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

    fn on_show_outgoing_calls(
        &mut self,
        _: &ShowOutgoingCalls,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_usages(UsageFollowUp::OutgoingCalls, window, cx);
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
                    true,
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
        let (badge_letters, project_label) = match &self.project {
            Some(p) => {
                let name = p.name();
                (project_initials(&name), name)
            }
            None => ("–".into(), "열린 프로젝트 없음".into()),
        };
        let git_branch = self.git_branch.clone();
        let changes_read = self.changes_panel.read(cx);
        let change_count = changes_read.change_count();
        let initializing_baseline = changes_read.is_initializing_baseline();
        let review_loading = changes_read.is_loading();
        let issue_count = self.problems_panel.read(cx).issue_count();
        let can_back = self.nav_history.can_go_back();
        let can_forward = self.nav_history.can_go_forward();

        let has_configs = self
            .solution
            .as_ref()
            .is_some_and(|s| !s.configurations.is_empty());
        let config_label = self
            .selected_configuration
            .as_deref()
            .map(format_build_config)
            .unwrap_or_else(|| "빌드 구성 없음".to_string());
        let has_targets = self
            .solution
            .as_ref()
            .is_some_and(|s| !s.projects.is_empty());
        let target_label = self.selected_run_target.clone();
        let config_open = self.toolbar_dropdown == Some(ToolbarDropdown::BuildConfig);
        let target_open = self.toolbar_dropdown == Some(ToolbarDropdown::RunTarget);
        let build_menu_open = self.toolbar_dropdown == Some(ToolbarDropdown::BuildActions);
        let project_menu_open = self.toolbar_dropdown == Some(ToolbarDropdown::ProjectMenu);
        let solution_menu_open = self.toolbar_dropdown == Some(ToolbarDropdown::SolutionPicker);
        let solution_chip = self.solution.as_ref().map(|s| {
            let rel = self
                .selected_solution_path
                .as_deref()
                .map(changes_panel::normalize_rel_path)
                .unwrap_or_else(|| changes_panel::normalize_rel_path(&s.path));
            (s.name.clone(), rel, self.available_solutions.len() >= 2)
        });
        let build_running = self.active_build.is_some() || self.build_panel.read(cx).is_running();
        let can_build = self.project.is_some() && self.solution.is_some();

        // Islands Dark 제목 줄: OS별 높이(맥 42px / Windows 34px), 프로젝트가 열려 있으면
        // 왼쪽 약 1/3 폭에 프로젝트 칩 색으로 은은한 그라데이션을 깐다.
        let title_bg = if self.project.is_some() {
            theme::title_bar_project_gradient(ACCENT)
        } else {
            rgb(CANVAS_BG).into()
        };
        TitleBar::new()
            .h(px(TITLE_BAR_H))
            .bg(title_bg)
            .border_b_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .size_full()
                    .pr_2()
                    .text_size(px(FONT))
                    // 왼쪽: 뒤로·앞으로 → 프로젝트 칩(두 글자 배지) → git 브랜치 → 검토 후 변경 요약 (Windows TitleBar 드래그 충돌 방지)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .id("toolbar-nav-back")
                                            .size(px(26.))
                                            .rounded(px(6.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(rgb(if can_back { MUTED } else { SUBTLE }))
                                            .when(can_back, |b| {
                                                b.cursor_pointer()
                                                    .hover(|s| {
                                                        s.bg(hover_overlay()).text_color(rgb(TEXT))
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
                                            .size(px(26.))
                                            .rounded(px(6.))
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
                                                        s.bg(hover_overlay()).text_color(rgb(TEXT))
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
                            .child(
                                div()
                                    .id("toolbar-project")
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(CONTROL_RADIUS))
                                    .cursor_pointer()
                                    .when(project_menu_open, |b| b.bg(rgb(SELECTED_INACTIVE_BG)))
                                    .when(!project_menu_open, |b| {
                                        b.hover(|s| s.bg(hover_overlay()))
                                    })
                                    .tooltip(|window, cx| {
                                        Tooltip::new("최근 프로젝트 및 열기 메뉴").build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toolbar_dropdown = toggle(
                                            this.toolbar_dropdown,
                                            ToolbarDropdown::ProjectMenu,
                                        );
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .size(px(22.))
                                            .rounded(px(5.))
                                            .bg(rgb(if self.project.is_some() {
                                                ACCENT
                                            } else {
                                                SELECTED_INACTIVE_BG
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(0xffffff))
                                            .child(badge_letters),
                                    )
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(TEXT))
                                            .child(project_label),
                                    )
                                    .child(
                                        Icon::new(IconName::ChevronDown)
                                            .size_3()
                                            .text_color(rgb(MUTED)),
                                    ),
                            )
                            .when_some(solution_chip, |d, (sln_name, sln_rel, multi_sln)| {
                                d.child(
                                    div()
                                        .id("toolbar-solution")
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(CONTROL_RADIUS))
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(TEXT))
                                        .when(multi_sln, |b| {
                                            b.cursor_pointer()
                                                .when(solution_menu_open, |s| {
                                                    s.bg(rgb(SELECTED_INACTIVE_BG))
                                                })
                                                .when(!solution_menu_open, |s| {
                                                    s.hover(|h| h.bg(hover_overlay()))
                                                })
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    |_, window, cx| {
                                                        window.prevent_default();
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.toolbar_dropdown = toggle(
                                                        this.toolbar_dropdown,
                                                        ToolbarDropdown::SolutionPicker,
                                                    );
                                                    cx.notify();
                                                }))
                                        })
                                        .tooltip(move |window, cx| {
                                            let tip = if multi_sln {
                                                format!("솔루션 바꾸기 ({sln_rel})")
                                            } else {
                                                format!("현재 솔루션: {sln_rel}")
                                            };
                                            Tooltip::new(tip).build(window, cx)
                                        })
                                        .child(
                                            Icon::new(IconName::Layers)
                                                .size_3p5()
                                                .text_color(rgb(ACCENT)),
                                        )
                                        .child(sln_name)
                                        .when(multi_sln, |b| {
                                            b.child(
                                                Icon::new(IconName::ChevronDown)
                                                    .size_3()
                                                    .text_color(rgb(MUTED)),
                                            )
                                        }),
                                )
                            })
                            .when_some(git_branch, |d, branch| {
                                d.child(
                                    div()
                                        .id("toolbar-git-branch")
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(CONTROL_RADIUS))
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(TEXT))
                                        .hover(|s| s.bg(hover_overlay()))
                                        .tooltip({
                                            let b = branch.clone();
                                            move |window, cx| {
                                                Tooltip::new(format!("현재 git 브랜치: {b}"))
                                                    .build(window, cx)
                                            }
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            Icon::new(IconName::GitBranch)
                                                .size_3p5()
                                                .text_color(rgb(MUTED)),
                                        )
                                        .child(branch),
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
                                        .py_0p5()
                                        .rounded(px(CONTROL_RADIUS))
                                        .cursor_pointer()
                                        .text_size(px(FONT_SMALL))
                                        .when(change_count > 0 || initializing_baseline, |b| {
                                            b.bg(rgb(TOGGLE_ACTIVE_BG))
                                                .text_color(rgb(TEXT))
                                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                        })
                                        .when(change_count == 0 && !initializing_baseline, |b| {
                                            b.text_color(rgb(MUTED))
                                                .hover(|s| s.bg(hover_overlay()))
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
                                        .child(
                                            Icon::new(icon).size_3p5().text_color(rgb(icon_color)),
                                        )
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
                                        .py_0p5()
                                        .rounded(px(CONTROL_RADIUS))
                                        .bg(rgb(WARNING_BG))
                                        .hover(|s| s.bg(rgb(WARNING_BG_HOVER)))
                                        .cursor_pointer()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(WARNING))
                                        .tooltip(|window, cx| {
                                            Tooltip::new(
                                                "문제 도구 창에서 빌드 파일 누락 경고 보기",
                                            )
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
                    // 오른쪽: 빌드 구성 고르기 + 실행 대상 고르기 + 빌드·실행(5단계 비활성) + 검색.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            // 빌드 구성 선택기 (예: Release | x64)
                            .child(
                                div()
                                    .id("toolbar-build-config")
                                    .h(px(24.))
                                    .px_2()
                                    .rounded(px(CONTROL_RADIUS))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(px(FONT_SMALL))
                                    .when(has_configs, |d| {
                                        d.cursor_pointer()
                                            .text_color(rgb(TEXT))
                                            .when(config_open, |b| b.bg(rgb(SELECTED_INACTIVE_BG)))
                                            .when(!config_open, |b| {
                                                b.hover(|s| s.bg(hover_overlay()))
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toolbar_dropdown = toggle(
                                                    this.toolbar_dropdown,
                                                    ToolbarDropdown::BuildConfig,
                                                );
                                                cx.notify();
                                            }))
                                    })
                                    .when(!has_configs, |d| d.text_color(rgb(SUBTLE)))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("빌드 구성 선택").build(window, cx)
                                    })
                                    .child(config_label)
                                    .child(
                                        Icon::new(IconName::ChevronDown).size_3().text_color(rgb(
                                            if has_configs { MUTED } else { SUBTLE },
                                        )),
                                    ),
                            )
                            // 실행·현재 프로젝트 빌드 대상 선택기
                            .when_some(target_label.filter(|_| has_targets), |d, target| {
                                d.child(
                                    div()
                                        .id("toolbar-run-target")
                                        .h(px(24.))
                                        .px_2()
                                        .rounded(px(CONTROL_RADIUS))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .cursor_pointer()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(TEXT))
                                        .when(target_open, |b| b.bg(rgb(SELECTED_INACTIVE_BG)))
                                        .when(!target_open, |b| b.hover(|s| s.bg(hover_overlay())))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("현재 프로젝트 빌드·실행 대상 선택")
                                                .build(window, cx)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toolbar_dropdown = toggle(
                                                this.toolbar_dropdown,
                                                ToolbarDropdown::RunTarget,
                                            );
                                            cx.notify();
                                        }))
                                        .child(
                                            Icon::new(IconName::Boxes)
                                                .size_3p5()
                                                .text_color(rgb(ICON_PROJECT)),
                                        )
                                        .child(target)
                                        .child(
                                            Icon::new(IconName::ChevronDown)
                                                .size_3()
                                                .text_color(rgb(MUTED)),
                                        ),
                                )
                            })
                            // 빌드 / 멈춤 버튼 + 빌드 작업 메뉴 (5단계)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .child(if build_running {
                                        div()
                                            .id("toolbar-build-stop")
                                            .size(px(26.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(CONTROL_RADIUS))
                                            .bg(rgb(BUILD_ERROR_BG))
                                            .text_color(rgb(BUILD_ERROR))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(rgb(0x4f2a30)))
                                            .tooltip(|window, cx| {
                                                Tooltip::new("빌드 멈춤").build(window, cx)
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.cancel_active_build(cx);
                                            }))
                                            .child(Icon::new(IconName::Square).size_3p5())
                                    } else {
                                        div()
                                            .id("toolbar-build")
                                            .size(px(26.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(CONTROL_RADIUS))
                                            .text_color(rgb(if can_build { TEXT } else { SUBTLE }))
                                            .when(can_build, |b| {
                                                b.cursor_pointer()
                                                    .hover(|s| s.bg(hover_overlay()))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, window, cx| {
                                                            window.prevent_default();
                                                            cx.stop_propagation();
                                                        },
                                                    )
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.trigger_build(
                                                            BuildAction::Build,
                                                            false,
                                                            cx,
                                                        );
                                                    }))
                                            })
                                            .tooltip(move |window, cx| {
                                                let tip = if can_build {
                                                    keymap::tooltip_with_shortcut(
                                                        "솔루션 빌드",
                                                        ShortcutId::BuildSolution,
                                                    )
                                                } else {
                                                    "솔루션(.sln)을 열면 빌드할 수 있어요"
                                                        .to_string()
                                                };
                                                Tooltip::new(tip).build(window, cx)
                                            })
                                            .child(Icon::new(IconName::Hammer).size_4())
                                    })
                                    .when(can_build && !build_running, |d| {
                                        d.child(
                                            div()
                                                .id("toolbar-build-menu")
                                                .w(px(16.))
                                                .h(px(26.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(CONTROL_RADIUS))
                                                .cursor_pointer()
                                                .text_color(rgb(MUTED))
                                                .when(build_menu_open, |b| {
                                                    b.bg(rgb(SELECTED_INACTIVE_BG))
                                                        .text_color(rgb(TEXT))
                                                })
                                                .when(!build_menu_open, |b| {
                                                    b.hover(|s| {
                                                        s.bg(hover_overlay()).text_color(rgb(TEXT))
                                                    })
                                                })
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("빌드 작업 더 보기")
                                                        .build(window, cx)
                                                })
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    |_, window, cx| {
                                                        window.prevent_default();
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.toolbar_dropdown = toggle(
                                                        this.toolbar_dropdown,
                                                        ToolbarDropdown::BuildActions,
                                                    );
                                                    cx.notify();
                                                }))
                                                .child(Icon::new(IconName::ChevronDown).size_3()),
                                        )
                                    }),
                            )
                            .child(disabled_toolbar_icon(
                                "toolbar-run-disabled",
                                IconName::Play,
                                "실행 (추후 예정)",
                            ))
                            .child(
                                div()
                                    .id("toolbar-search")
                                    .size(px(26.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(CONTROL_RADIUS))
                                    .cursor_pointer()
                                    .text_color(rgb(MUTED))
                                    .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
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
                                        this.toolbar_dropdown = None;
                                        this.on_search_everywhere(&SearchEverywhere, window, cx);
                                    }))
                                    .child(Icon::new(IconName::Search).size_4()),
                            ),
                    ),
            )
    }

    /// 제목 줄의 프로젝트(최근 목록)·솔루션 바꾸기·빌드 구성·실행 대상·빌드 작업 드롭다운 오버레이.
    fn toolbar_dropdown_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let kind = self.toolbar_dropdown?;
        if kind == ToolbarDropdown::ProjectMenu {
            let current_root = self.project.as_ref().map(|p| p.root().to_path_buf());
            let recent_items = self.recent_items.clone();
            let left_offset = if cfg!(target_os = "macos") {
                px(132.)
            } else {
                px(68.)
            };
            return Some(
                div()
                    .id("toolbar-dropdown-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.toolbar_dropdown = None;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .id("toolbar-project-menu")
                            .absolute()
                            .top(px(TITLE_BAR_H + 2.))
                            .left(left_offset)
                            .w(px(340.))
                            .max_h(px(440.))
                            .overflow_y_scroll()
                            .p_1p5()
                            .rounded(px(CONTROL_RADIUS))
                            .bg(rgb(SURFACE_BG))
                            .border_1()
                            .border_color(rgb(SEAM))
                            .shadow_lg()
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                div()
                                    .id("project-menu-open")
                                    .h(px(28.))
                                    .px_2()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .cursor_pointer()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(TEXT))
                                    .hover(|s| s.bg(hover_overlay()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toolbar_dropdown = None;
                                        this.on_open_project(&OpenProject, window, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Icon::new(IconName::FolderOpen)
                                                    .size_3p5()
                                                    .text_color(rgb(MUTED)),
                                            )
                                            .child("열기…"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(MUTED))
                                            .child(keymap::display(ShortcutId::OpenProject)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("project-menu-open-folder")
                                    .h(px(28.))
                                    .px_2()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(TEXT))
                                    .hover(|s| s.bg(hover_overlay()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toolbar_dropdown = None;
                                        this.on_open_folder(&OpenFolder, window, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Folder)
                                            .size_3p5()
                                            .text_color(rgb(MUTED)),
                                    )
                                    .child("폴더 열기…"),
                            )
                            .child(div().my_1().h(px(1.)).bg(rgb(SEAM)))
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .child("최근 프로젝트"),
                            )
                            .when(recent_items.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(SUBTLE))
                                        .child("최근에 연 프로젝트가 없어요"),
                                )
                            })
                            .children(recent_items.into_iter().enumerate().map(
                                |(ix, (entry, exists))| {
                                    let display_name = entry.display_name();
                                    let badge = project_initials(&display_name);
                                    let root_text = entry.root.display().to_string();
                                    let is_current = current_root
                                        .as_deref()
                                        .is_some_and(|r| paths_match(r, &entry.root));
                                    let entry_click = entry.clone();
                                    let root_remove = entry.root.clone();
                                    div()
                                        .id(("project-menu-recent", ix))
                                        .px_2()
                                        .py_1p5()
                                        .rounded(px(6.))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .cursor_pointer()
                                        .when(is_current, |d| d.bg(rgb(SELECTED_INACTIVE_BG)))
                                        .hover(|s| s.bg(hover_overlay()))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.toolbar_dropdown = None;
                                            this.open_recent_entry(entry_click.clone(), window, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .size(px(22.))
                                                .rounded(px(5.))
                                                .bg(rgb(if exists {
                                                    ACCENT
                                                } else {
                                                    SELECTED_INACTIVE_BG
                                                }))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(if exists {
                                                    0xffffff
                                                } else {
                                                    MUTED
                                                }))
                                                .child(badge),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_size(px(FONT_SMALL))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(rgb(if exists {
                                                                    TEXT
                                                                } else {
                                                                    SUBTLE
                                                                }))
                                                                .child(display_name),
                                                        )
                                                        .when(!exists, |b| {
                                                            b.child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .px_1()
                                                                    .rounded(px(3.))
                                                                    .bg(rgb(HOVER_BG))
                                                                    .text_size(px(10.))
                                                                    .text_color(rgb(SUBTLE))
                                                                    .child("없음"),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(11.))
                                                        .text_color(rgb(if exists {
                                                            MUTED
                                                        } else {
                                                            SUBTLE
                                                        }))
                                                        .child(root_text),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(("project-menu-recent-rm", ix))
                                                .flex_shrink_0()
                                                .size(px(18.))
                                                .rounded(px(4.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_color(rgb(SUBTLE))
                                                .hover(|s| {
                                                    s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT))
                                                })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.remove_recent_entry(
                                                        root_remove.clone(),
                                                        cx,
                                                    );
                                                }))
                                                .child(Icon::new(IconName::Close).size_3()),
                                        )
                                },
                            )),
                    )
                    .into_any_element(),
            );
        }

        if kind == ToolbarDropdown::SolutionPicker {
            let solutions = self.available_solutions.clone();
            let current_sln = self.selected_solution_path.clone();
            let left_offset = if cfg!(target_os = "macos") {
                px(230.)
            } else {
                px(166.)
            };
            return Some(
                div()
                    .id("toolbar-dropdown-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.toolbar_dropdown = None;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .id("toolbar-solution-menu")
                            .absolute()
                            .top(px(TITLE_BAR_H + 2.))
                            .left(left_offset)
                            .min_w(px(240.))
                            .max_w(px(360.))
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .p_1p5()
                            .rounded(px(CONTROL_RADIUS))
                            .bg(rgb(SURFACE_BG))
                            .border_1()
                            .border_color(rgb(SEAM))
                            .shadow_lg()
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .child("솔루션 바꾸기"),
                            )
                            .children(solutions.into_iter().enumerate().map(|(ix, rel)| {
                                let active = current_sln
                                    .as_deref()
                                    .is_some_and(|cur| paths_match(cur, &rel));
                                let stem = solution_stem_name(&rel);
                                let rel_text = changes_panel::normalize_rel_path(&rel);
                                let rel_click = rel.clone();
                                div()
                                    .id(("toolbar-solution-item", ix))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .when(active, |d| {
                                        d.bg(rgb(SELECTED_BG)).text_color(rgb(0xffffff))
                                    })
                                    .when(!active, |d| {
                                        d.text_color(rgb(TEXT)).hover(|s| s.bg(hover_overlay()))
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toolbar_dropdown = None;
                                        this.switch_solution_in_current_project(
                                            rel_click.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(if active {
                                        Icon::new(IconName::Check).size_3p5().into_any_element()
                                    } else {
                                        div().w(px(14.)).flex_shrink_0().into_any_element()
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(FONT_SMALL))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(stem),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(if active {
                                                        0xdce8ff
                                                    } else {
                                                        MUTED
                                                    }))
                                                    .child(rel_text),
                                            ),
                                    )
                            }))
                            .child(div().my_1().h(px(1.)).bg(rgb(SEAM)))
                            .child(
                                div()
                                    .id("toolbar-solution-open-other")
                                    .h(px(28.))
                                    .px_2()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(TEXT))
                                    .hover(|s| s.bg(hover_overlay()))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toolbar_dropdown = None;
                                        this.on_open_project(&OpenProject, window, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::FolderOpen)
                                            .size_3p5()
                                            .text_color(rgb(MUTED)),
                                    )
                                    .child("다른 솔루션 열기…"),
                            ),
                    )
                    .into_any_element(),
            );
        }

        if kind == ToolbarDropdown::BuildActions {
            let mut items: Vec<(&'static str, String, Option<&'static str>)> = vec![
                (
                    "build-solution",
                    "솔루션 빌드".into(),
                    Some(keymap::display(ShortcutId::BuildSolution)),
                ),
                (
                    "build-project",
                    "현재 프로젝트 빌드".into(),
                    Some(keymap::display(ShortcutId::BuildCurrentProject)),
                ),
                ("rebuild-solution", "솔루션 다시 빌드".into(), None),
                ("clean-solution", "솔루션 정리".into(), None),
                (
                    "open-settings",
                    "빌드 설정 열기 (.ide/build.json)".into(),
                    None,
                ),
            ];
            if let Some(ts) = &self.build_settings.toolset_override {
                items.push(("clear-toolset", format!("도구 집합 지정 해제 ({ts})"), None));
            }
            return Some(
                div()
                    .id("toolbar-dropdown-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.toolbar_dropdown = None;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .id("toolbar-build-actions-menu")
                            .absolute()
                            .top(px(TITLE_BAR_H + 2.))
                            .right(px(58.))
                            .min_w(px(230.))
                            .p_1p5()
                            .rounded(px(CONTROL_RADIUS))
                            .bg(rgb(SURFACE_BG))
                            .border_1()
                            .border_color(rgb(SEAM))
                            .shadow_lg()
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .child("빌드 작업"),
                            )
                            .children(items.into_iter().enumerate().map(
                                |(ix, (key, label, hint))| {
                                    div()
                                        .id(("toolbar-build-action-item", ix))
                                        .h(px(26.))
                                        .px_2()
                                        .rounded(px(6.))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .cursor_pointer()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(TEXT))
                                        .hover(|s| s.bg(hover_overlay()))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.toolbar_dropdown = None;
                                            match key {
                                                "build-solution" => {
                                                    this.trigger_build(
                                                        BuildAction::Build,
                                                        false,
                                                        cx,
                                                    );
                                                }
                                                "build-project" => {
                                                    this.trigger_build(
                                                        BuildAction::Build,
                                                        true,
                                                        cx,
                                                    );
                                                }
                                                "rebuild-solution" => {
                                                    this.trigger_build(
                                                        BuildAction::Rebuild,
                                                        false,
                                                        cx,
                                                    );
                                                }
                                                "clean-solution" => {
                                                    this.trigger_build(
                                                        BuildAction::Clean,
                                                        false,
                                                        cx,
                                                    );
                                                }
                                                "open-settings" => {
                                                    this.open_build_settings(window, cx);
                                                }
                                                "clear-toolset" => {
                                                    this.clear_toolset_override(cx);
                                                }
                                                _ => {}
                                            }
                                        }))
                                        .child(label)
                                        .when_some(hint, |d, k| {
                                            d.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(MUTED))
                                                    .child(k),
                                            )
                                        })
                                },
                            )),
                    )
                    .into_any_element(),
            );
        }

        let sln = self.solution.as_ref()?;
        let (title, right_offset, rows): (&'static str, Pixels, Vec<(String, String, bool)>) =
            match kind {
                ToolbarDropdown::BuildConfig => {
                    let cur = self.selected_configuration.as_deref();
                    let list = sln
                        .configurations
                        .iter()
                        .map(|c| (c.clone(), format_build_config(c), cur == Some(c.as_str())))
                        .collect();
                    ("빌드 구성", px(190.), list)
                }
                ToolbarDropdown::RunTarget => {
                    let cur = self.selected_run_target.as_deref();
                    let list = sln
                        .projects
                        .iter()
                        .map(|p| {
                            let label = if p.loaded {
                                p.name.clone()
                            } else {
                                format!("{} (읽지 못함)", p.name)
                            };
                            (p.name.clone(), label, cur == Some(p.name.as_str()))
                        })
                        .collect();
                    ("실행 대상", px(112.), list)
                }
                ToolbarDropdown::ProjectMenu
                | ToolbarDropdown::SolutionPicker
                | ToolbarDropdown::BuildActions => unreachable!(),
            };
        if rows.is_empty() {
            return None;
        }

        Some(
            div()
                .id("toolbar-dropdown-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.toolbar_dropdown = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("toolbar-dropdown-menu")
                        .absolute()
                        .top(px(TITLE_BAR_H + 2.))
                        .right(right_offset)
                        .min_w(px(190.))
                        .max_w(px(280.))
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .p_1p5()
                        .rounded(px(CONTROL_RADIUS))
                        .bg(rgb(SURFACE_BG))
                        .border_1()
                        .border_color(rgb(SEAM))
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .child(title),
                        )
                        .children(rows.into_iter().enumerate().map(
                            |(ix, (value, label, active))| {
                                div()
                                    .id(("toolbar-dropdown-item", ix))
                                    .h(px(26.))
                                    .px_2()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .text_size(px(FONT_SMALL))
                                    .when(active, |d| {
                                        d.bg(rgb(SELECTED_BG)).text_color(rgb(0xffffff))
                                    })
                                    .when(!active, |d| {
                                        d.text_color(rgb(TEXT)).hover(|s| s.bg(hover_overlay()))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        match kind {
                                            ToolbarDropdown::BuildConfig => {
                                                this.selected_configuration = Some(value.clone());
                                                this.build_settings.configuration =
                                                    Some(value.clone());
                                                this.save_build_settings(cx);
                                                this.schedule_clangd_restart(cx);
                                            }
                                            ToolbarDropdown::RunTarget => {
                                                this.selected_run_target = Some(value.clone());
                                            }
                                            ToolbarDropdown::ProjectMenu
                                            | ToolbarDropdown::SolutionPicker
                                            | ToolbarDropdown::BuildActions => {}
                                        }
                                        this.toolbar_dropdown = None;
                                        cx.notify();
                                    }))
                                    .child(if active {
                                        Icon::new(IconName::Check).size_3p5().into_any_element()
                                    } else {
                                        div().w(px(14.)).flex_shrink_0().into_any_element()
                                    })
                                    .child(div().min_w_0().truncate().child(label))
                            },
                        )),
                )
                .into_any_element(),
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
        let build_read = self.build_panel.read(cx);
        let build_running = build_read.is_running();
        let build_errors = build_read.error_count();
        let build_tip = if build_running {
            format!(
                "빌드 (진행 중) ({})",
                keymap::display(ShortcutId::ToggleBuildPanel)
            )
        } else if build_errors > 0 {
            format!(
                "빌드 (오류 {build_errors}) ({})",
                keymap::display(ShortcutId::ToggleBuildPanel)
            )
        } else {
            keymap::tooltip_with_shortcut("빌드", ShortcutId::ToggleBuildPanel)
        };
        let problems_tip = if issue_count > 0 {
            format!(
                "문제 ({issue_count}) ({})",
                keymap::display(ShortcutId::ToggleProblemsPanel)
            )
        } else {
            keymap::tooltip_with_shortcut("문제", ShortcutId::ToggleProblemsPanel)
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
                build_tip,
                build_running || build_errors > 0,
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
        stripe().children(tools.map(|(tool, icon, id, label, badge)| {
            stripe_button(id, icon, label, self.right == Some(tool), badge).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.right = toggle(this.right, tool);
                    cx.notify();
                },
            ))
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
            BottomTool::Build => self.build_panel.clone().into_any_element(),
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

    fn on_breadcrumb_click(
        &mut self,
        target: BreadcrumbTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            BreadcrumbTarget::SolutionRoot => {
                self.left = Some(LeftTool::Project);
                self.project_panel.update(cx, |panel, cx| {
                    panel.locate_solution_container(None, None, cx);
                });
                cx.notify();
            }
            BreadcrumbTarget::SolutionProject { project_name } => {
                self.left = Some(LeftTool::Project);
                self.project_panel.update(cx, |panel, cx| {
                    panel.locate_solution_container(Some(&project_name), None, cx);
                });
                cx.notify();
            }
            BreadcrumbTarget::SolutionFilter {
                project_name,
                filter_prefix,
            } => {
                self.left = Some(LeftTool::Project);
                self.project_panel.update(cx, |panel, cx| {
                    panel.locate_solution_container(Some(&project_name), Some(&filter_prefix), cx);
                });
                cx.notify();
            }
            BreadcrumbTarget::ProjectRoot => {
                if let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) {
                    self.left = Some(LeftTool::Project);
                    self.project_panel.update(cx, |panel, cx| {
                        panel.locate_directory(&root, cx);
                    });
                    cx.notify();
                }
            }
            BreadcrumbTarget::Directory(abs_dir) => {
                self.left = Some(LeftTool::Project);
                self.project_panel.update(cx, |panel, cx| {
                    panel.locate_directory(&abs_dir, cx);
                });
                cx.notify();
            }
            BreadcrumbTarget::File(abs_file) => {
                self.left = Some(LeftTool::Project);
                self.project_panel.update(cx, |panel, cx| {
                    panel.locate_file(&abs_file, cx);
                });
                cx.notify();
            }
            BreadcrumbTarget::Symbol { path, line, col } => {
                self.navigate_to_location(path, line, col, true, window, cx);
            }
        }
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (herdr_color, herdr_text) = self.agents.read(cx).status_summary();
        let tab_status = self.editor.read(cx).active_status(cx);
        let active_meta = self.editor.read(cx).active_file_meta(cx);
        let active_abs_path = self.editor.read(cx).active_path().map(Path::to_path_buf);
        let active_rel_path = self.editor.read(cx).active_relative_path();
        let symbol_progress = self.symbol_indexing.map(|(done, total)| {
            if total > 0 {
                format!("심볼 색인 중 {done}/{total}")
            } else {
                "심볼 색인 중…".to_string()
            }
        });
        let build_read = self.build_panel.read(cx);
        let build_running = build_read.is_running();
        let build_summary = build_read.status_bar_summary();
        let clangd_view = status_bar_view(
            &self.clangd_phase,
            self.clangd_binary.as_ref(),
            self.clangd_cdb.as_ref(),
            clangd::can_download(),
        );

        let outline_slice = active_meta.as_ref().and_then(|meta| {
            self.active_outline
                .as_ref()
                .filter(|(p, _)| p == &meta.abs_path)
                .map(|(_, items)| (items.as_slice(), meta.line))
        });

        let breadcrumbs = build_status_breadcrumbs(
            self.project.as_ref(),
            self.solution.as_ref(),
            active_abs_path.as_deref(),
            active_rel_path.as_deref(),
            outline_slice,
        );
        let has_breadcrumbs = !breadcrumbs.is_empty();
        let notice = self.status_notice.clone();

        div()
            .flex_shrink_0()
            .h(px(STATUS_BAR_H))
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(CANVAS_BG))
            .text_size(px(FONT_SMALL))
            .text_color(rgb(MUTED))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(has_breadcrumbs, |d| {
                        let count = breadcrumbs.len();
                        d.children(breadcrumbs.into_iter().enumerate().flat_map(|(ix, item)| {
                            let target = item.target;
                            let is_last = ix + 1 == count;
                            let mut parts: Vec<AnyElement> = Vec::with_capacity(2);
                            if ix > 0 {
                                parts.push(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(rgb(SUBTLE))
                                        .child("›")
                                        .into_any_element(),
                                );
                            }
                            parts.push(
                                div()
                                    .id(("status-crumb", ix))
                                    .flex_shrink_0()
                                    .px_1()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .when(is_last, |s| s.text_color(rgb(TEXT)))
                                    .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.on_breadcrumb_click(target.clone(), window, cx);
                                    }))
                                    .child(item.label)
                                    .into_any_element(),
                            );
                            parts
                        }))
                    })
                    .when(!has_breadcrumbs && notice.is_none(), |d| {
                        d.child(
                            div().min_w_0().truncate().child(
                                self.project
                                    .as_ref()
                                    .map(|p| p.root().display().to_string())
                                    .unwrap_or_else(|| "IDE (가칭)".into()),
                            ),
                        )
                    })
                    .when_some(notice, |d, msg| {
                        d.child(
                            div()
                                .ml_2()
                                .px_2()
                                .rounded(px(4.))
                                .bg(rgb(SURFACE_BG))
                                .text_color(rgb(TEXT))
                                .truncate()
                                .child(msg),
                        )
                    }),
            )
            .when_some(build_summary, |d, (color, text)| {
                let icon = if build_running {
                    IconName::LoaderCircle
                } else if color == SUCCESS {
                    IconName::CircleCheck
                } else if color == BUILD_ERROR {
                    IconName::CircleAlert
                } else {
                    IconName::Hammer
                };
                d.child(
                    div()
                        .id("status-build-summary")
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_color(rgb(color))
                        .hover(|s| s.bg(hover_overlay()))
                        .tooltip(|window, cx| {
                            Tooltip::new(keymap::tooltip_with_shortcut(
                                "빌드 도구 창 열기",
                                ShortcutId::ToggleBuildPanel,
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bottom = Some(BottomTool::Build);
                            cx.notify();
                        }))
                        .child(Icon::new(icon).size_3())
                        .child(text),
                )
                .child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("|"))
            })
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
            .when_some(clangd_view, |d, view| {
                let tip = view.tooltip.clone();
                let icon = if view.spinning {
                    IconName::LoaderCircle
                } else if view.color == SUCCESS {
                    IconName::CircleCheck
                } else {
                    IconName::CircleAlert
                };
                let pill = div()
                    .id("status-clangd")
                    .flex_shrink_0()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(rgb(view.color))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .when(view.clickable, |s| {
                        s.cursor_pointer()
                            .hover(|h| h.bg(hover_overlay()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toolbar_dropdown = None;
                                this.clangd_popover_open = !this.clangd_popover_open;
                                cx.notify();
                            }))
                    })
                    .child(Icon::new(icon).size_3())
                    .child(view.label);

                d.child(pill)
                    .when(view.show_download_button, |d| {
                        d.child(
                            div()
                                .id("status-clangd-download")
                                .flex_shrink_0()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(rgb(ACCENT))
                                .text_size(px(11.))
                                .text_color(rgb(0xffffff))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_clangd_download(cx);
                                }))
                                .child(format!("clangd 받기 (약 {DOWNLOAD_MB} MB)")),
                        )
                    })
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
    /// 상태 줄의 "정밀 탐색 꺼짐" 클릭 시 이유와 `[다시 시작]` / `[clangd 받기]` / `[clangd 경로 지정…]`을 보여 주는 팝오버.
    fn clangd_popover_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.clangd_popover_open || !self.clangd_phase.is_off_clickable() {
            return None;
        }
        let can_dl = clangd::can_download();
        let (title, reason, show_download, show_enable, show_restart) = match &self.clangd_phase {
            ClangdPhase::MissingBinary => {
                let reason = if can_dl {
                    format!(
                        "이 PC에서 clangd를 찾지 못했어요.\n약 {DOWNLOAD_MB} MB를 받으면 C/C++ 정밀 탐색을 바로 시작할 수 있어요."
                    )
                } else {
                    "clangd를 찾지 못했어요.\n터미널에서 Xcode 명령줄 도구를 설치한 뒤 다시 시작해 주세요:\nxcode-select --install"
                        .to_string()
                };
                ("정밀 탐색 꺼짐: clangd 없음", reason, can_dl, false, true)
            }
            ClangdPhase::Disabled => (
                "정밀 탐색 꺼짐",
                "설정에서 정밀 탐색을 꺼 두었어요. 지금은 빠른 심볼 엔진으로 탐색하고 있어요."
                    .to_string(),
                false,
                true,
                false,
            ),
            ClangdPhase::Failed(msg) => ("정밀 탐색 꺼짐", msg.clone(), false, false, true),
            _ => return None,
        };

        Some(
            div()
                .id("clangd-popover-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.clangd_popover_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("clangd-popover-card")
                        .absolute()
                        .bottom(px(STATUS_BAR_H + 6.))
                        .right(px(12.))
                        .w(px(360.))
                        .p_3()
                        .rounded(px(8.))
                        .bg(rgb(SURFACE_BG))
                        .border_1()
                        .border_color(rgb(SELECTED_BG))
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child(
                                            Icon::new(IconName::CircleAlert)
                                                .size_4()
                                                .text_color(rgb(WARNING)),
                                        )
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .id("clangd-popover-close")
                                        .size(px(22.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .text_color(rgb(MUTED))
                                        .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.clangd_popover_open = false;
                                            cx.notify();
                                        }))
                                        .child(Icon::new(IconName::Close).size_3p5()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(MUTED))
                                .child(reason),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .when(show_download, |d| {
                                    d.child(
                                        div()
                                            .id("clangd-popover-download")
                                            .h(px(28.))
                                            .px_2p5()
                                            .rounded(px(6.))
                                            .bg(rgb(ACCENT))
                                            .text_size(px(FONT_SMALL))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(0xffffff))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.start_clangd_download(cx);
                                            }))
                                            .child(Icon::new(IconName::Download).size_3p5())
                                            .child(format!("clangd 받기 (약 {DOWNLOAD_MB} MB)")),
                                    )
                                })
                                .when(show_enable, |d| {
                                    d.child(
                                        div()
                                            .id("clangd-popover-enable")
                                            .h(px(28.))
                                            .px_2p5()
                                            .rounded(px(6.))
                                            .bg(rgb(ACCENT))
                                            .text_size(px(FONT_SMALL))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(0xffffff))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_clangd_enabled(cx);
                                            }))
                                            .child("정밀 탐색 켜기"),
                                    )
                                })
                                .when(show_restart, |d| {
                                    d.child(
                                        div()
                                            .id("clangd-popover-restart")
                                            .h(px(28.))
                                            .px_2p5()
                                            .rounded(px(6.))
                                            .bg(rgb(if show_download { EDITOR_BG } else { ACCENT }))
                                            .border_1()
                                            .border_color(rgb(if show_download {
                                                SEAM
                                            } else {
                                                ACCENT
                                            }))
                                            .text_size(px(FONT_SMALL))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(if show_download {
                                                TEXT
                                            } else {
                                                0xffffff
                                            }))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.restart_clangd_command(cx);
                                            }))
                                            .child(Icon::new(IconName::RefreshCw).size_3p5())
                                            .child("다시 시작"),
                                    )
                                })
                                .child(
                                    div()
                                        .id("clangd-popover-pick-path")
                                        .h(px(28.))
                                        .px_2p5()
                                        .rounded(px(6.))
                                        .bg(rgb(EDITOR_BG))
                                        .border_1()
                                        .border_color(rgb(SEAM))
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(TEXT))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgb(HOVER_BG)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.prompt_clangd_binary_path(window, cx);
                                        }))
                                        .child(Icon::new(IconName::FolderOpen).size_3p5())
                                        .child("clangd 경로 지정…"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 열린 프로젝트가 없을 때 가운데 섬에 표시하는 빈 화면 (최근 목록 + "열기…", "폴더 열기…").
    fn welcome_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let recent_items = self.recent_items.clone();
        let open_key = keymap::display(ShortcutId::OpenProject);

        div()
            .id("welcome-screen")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(EDITOR_BG))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .w_full()
                    .max_w(px(540.))
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Icon::new(IconName::Layers)
                                            .size_5()
                                            .text_color(rgb(ACCENT)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(18.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(TEXT))
                                            .child("IDE (가칭)"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(MUTED))
                                    .child("솔루션(.sln)이나 프로젝트 폴더를 열어 시작하세요. 창에 끌어 놓아도 열려요."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("welcome-open")
                                    .px_3p5()
                                    .py_1p5()
                                    .rounded(px(CONTROL_RADIUS))
                                    .bg(rgb(ACCENT))
                                    .text_color(rgb(0xffffff))
                                    .text_size(px(FONT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_open_project(&OpenProject, window, cx);
                                    }))
                                    .child(Icon::new(IconName::FolderOpen).size_4())
                                    .child("열기…")
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(0xdce8ff))
                                            .child(open_key),
                                    ),
                            )
                            .child(
                                div()
                                    .id("welcome-open-folder")
                                    .px_3p5()
                                    .py_1p5()
                                    .rounded(px(CONTROL_RADIUS))
                                    .bg(rgb(SURFACE_BG))
                                    .border_1()
                                    .border_color(rgb(SEAM))
                                    .text_color(rgb(TEXT))
                                    .text_size(px(FONT))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(HOVER_BG)))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_open_folder(&OpenFolder, window, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Folder)
                                            .size_4()
                                            .text_color(rgb(MUTED)),
                                    )
                                    .child("폴더 열기…"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_size(px(FONT_SMALL))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(MUTED))
                                    .child("최근 프로젝트"),
                            )
                            .when(recent_items.is_empty(), |d| {
                                d.child(
                                    div()
                                        .p_4()
                                        .rounded(px(CONTROL_RADIUS))
                                        .bg(rgb(ISLAND_BG))
                                        .border_1()
                                        .border_color(rgb(SEAM))
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(SUBTLE))
                                        .child("최근에 연 프로젝트가 없어요."),
                                )
                            })
                            .when(!recent_items.is_empty(), |d| {
                                d.child(
                                    div()
                                        .rounded(px(CONTROL_RADIUS))
                                        .bg(rgb(ISLAND_BG))
                                        .border_1()
                                        .border_color(rgb(SEAM))
                                        .p_1p5()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .children(recent_items.into_iter().enumerate().map(
                                            |(ix, (entry, exists))| {
                                                let display_name = entry.display_name();
                                                let badge = project_initials(&display_name);
                                                let root_text = entry.root.display().to_string();
                                                let sln_badge = entry
                                                    .solution
                                                    .as_deref()
                                                    .map(changes_panel::normalize_rel_path);
                                                let entry_click = entry.clone();
                                                let root_remove = entry.root.clone();
                                                div()
                                                    .id(("welcome-recent", ix))
                                                    .px_2p5()
                                                    .py_2()
                                                    .rounded(px(6.))
                                                    .flex()
                                                    .items_center()
                                                    .gap_2p5()
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(hover_overlay()))
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_recent_entry(
                                                                entry_click.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .size(px(28.))
                                                            .rounded(px(6.))
                                                            .bg(rgb(if exists {
                                                                ACCENT
                                                            } else {
                                                                SELECTED_INACTIVE_BG
                                                            }))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_size(px(12.))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(rgb(if exists {
                                                                0xffffff
                                                            } else {
                                                                MUTED
                                                            }))
                                                            .child(badge),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .gap_0p5()
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_1p5()
                                                                    .child(
                                                                        div()
                                                                            .min_w_0()
                                                                            .truncate()
                                                                            .text_size(px(FONT))
                                                                            .font_weight(
                                                                                FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(rgb(
                                                                                if exists {
                                                                                    TEXT
                                                                                } else {
                                                                                    SUBTLE
                                                                                },
                                                                            ))
                                                                            .child(display_name),
                                                                    )
                                                                    .when_some(
                                                                        sln_badge,
                                                                        |b, sln| {
                                                                            b.child(
                                                                                div()
                                                                                    .flex_shrink_0()
                                                                                    .px_1p5()
                                                                                    .rounded(px(4.))
                                                                                    .bg(rgb(
                                                                                        SURFACE_BG,
                                                                                    ))
                                                                                    .text_size(px(
                                                                                        10.,
                                                                                    ))
                                                                                    .text_color(rgb(
                                                                                        if exists {
                                                                                            MUTED
                                                                                        } else {
                                                                                            SUBTLE
                                                                                        },
                                                                                    ))
                                                                                    .child(sln),
                                                                            )
                                                                        },
                                                                    )
                                                                    .when(!exists, |b| {
                                                                        b.child(
                                                                            div()
                                                                                .flex_shrink_0()
                                                                                .px_1p5()
                                                                                .rounded(px(4.))
                                                                                .bg(rgb(HOVER_BG))
                                                                                .text_size(px(10.))
                                                                                .text_color(rgb(
                                                                                    SUBTLE,
                                                                                ))
                                                                                .child("없음"),
                                                                        )
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .truncate()
                                                                    .text_size(px(11.))
                                                                    .text_color(rgb(if exists {
                                                                        MUTED
                                                                    } else {
                                                                        SUBTLE
                                                                    }))
                                                                    .child(root_text),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("welcome-recent-rm", ix))
                                                            .flex_shrink_0()
                                                            .size(px(22.))
                                                            .rounded(px(4.))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_color(rgb(SUBTLE))
                                                            .hover(|s| {
                                                                s.bg(rgb(HOVER_BG))
                                                                    .text_color(rgb(TEXT))
                                                            })
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                |_, _, cx| {
                                                                    cx.stop_propagation();
                                                                },
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    this.remove_recent_entry(
                                                                        root_remove.clone(),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .tooltip(|window, cx| {
                                                                Tooltip::new("최근 목록에서 빼기")
                                                                    .build(window, cx)
                                                            })
                                                            .child(Icon::new(IconName::Close).size_3()),
                                                    )
                                            },
                                        )),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Workbench {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let left_visible = self.left.is_some();
        let right_visible = self.right.is_some();
        let bottom_visible = self.bottom.is_some();
        // 정수 픽셀 틈을 한쪽 패널에만 두어 Taffy 반픽셀 버림 없이 OS별 실측 틈(맥 5px / Windows 3px)을 정확히 맞춘다.
        let gap = px(ISLAND_GAP);
        let handle_renderer = island_resize_handle();

        // Islands Dark: 위쪽 행(왼쪽 프로젝트·변경·구조 | 가운데 편집기 | 오른쪽 에이전트) 아래에
        // 아래쪽 도구 창(찾기·문제·지시·빌드)이 왼쪽 막대 옆부터 오른쪽 막대 앞까지 전체 폭으로 깔린다.
        let top_split = h_resizable("workbench-h-split")
            .with_state(&self.h_split)
            .with_handle_appearance(handle_renderer.clone())
            .child(
                resizable_panel()
                    .visible(left_visible)
                    .fixed()
                    .size(px(260.))
                    .size_range(px(180.)..px(520.))
                    .child(
                        div()
                            .size_full()
                            .pr(gap)
                            .child(island_panel(ISLAND_BG, self.left_panel())),
                    ),
            )
            .child(
                resizable_panel()
                    .size_range(px(320.)..Pixels::MAX)
                    .child(island_panel(
                        EDITOR_BG,
                        if self.project.is_some() {
                            self.editor.clone().into_any_element()
                        } else {
                            self.welcome_view(cx)
                        },
                    )),
            )
            .child(
                resizable_panel()
                    .visible(right_visible)
                    .fixed()
                    .size(px(340.))
                    .size_range(px(220.)..px(560.))
                    .child(
                        div()
                            .size_full()
                            .pl(gap)
                            .child(island_panel(ISLAND_BG, self.right_panel())),
                    ),
            );

        let main_split = v_resizable("workbench-v-split")
            .with_state(&self.v_split)
            .with_handle_appearance(handle_renderer)
            .child(
                resizable_panel()
                    .size_range(px(160.)..Pixels::MAX)
                    .child(top_split),
            )
            .child(
                resizable_panel()
                    .visible(bottom_visible)
                    .fixed()
                    .size(px(200.))
                    .size_range(px(120.)..px(480.))
                    .child(
                        div()
                            .size_full()
                            .pt(gap)
                            .child(island_panel(ISLAND_BG, self.bottom_panel())),
                    ),
            );

        let macro_banner = self.macro_warnings_banner(cx);
        let toolbar_dropdown = self.toolbar_dropdown_overlay(cx);
        let clangd_popover = self.clangd_popover_overlay(cx);
        let close_confirm = self.close_confirm_overlay(cx);

        let root = div()
            .id("workbench-root")
            .relative()
            .key_context(keymap::WORKBENCH_CONTEXT)
            .track_focus(&self.focus_handle)
            .drag_over::<ExternalPaths>(|style, _, _, _| style.border_2().border_color(rgb(ACCENT)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(first) = paths.paths().first().cloned() {
                    this.open_path_with_plan(first, window, cx);
                }
            }))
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
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(Self::on_locate_current_file))
            .on_action(cx.listener(Self::on_save_file))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_add_note))
            .on_action(cx.listener(Self::on_focus_editor))
            .on_action(cx.listener(Self::on_go_to_definition))
            .on_action(cx.listener(Self::on_find_usages))
            .on_action(cx.listener(Self::on_show_usages))
            .on_action(cx.listener(Self::on_show_incoming_calls))
            .on_action(cx.listener(Self::on_show_outgoing_calls))
            .on_action(cx.listener(Self::on_file_structure_popup))
            .on_action(cx.listener(Self::on_toggle_structure_panel))
            .on_action(cx.listener(Self::on_go_to_symbol))
            .on_action(cx.listener(Self::on_go_to_class))
            .on_action(cx.listener(Self::on_switch_header_source))
            .on_action(cx.listener(Self::on_navigate_back))
            .on_action(cx.listener(Self::on_navigate_forward))
            .on_action(cx.listener(Self::on_toggle_find_panel))
            .on_action(cx.listener(Self::on_open_macro_rules))
            .on_action(cx.listener(Self::on_build_solution))
            .on_action(cx.listener(Self::on_build_current_project))
            .on_action(cx.listener(Self::on_rebuild_solution))
            .on_action(cx.listener(Self::on_clean_solution))
            .on_action(cx.listener(Self::on_cancel_build))
            .on_action(cx.listener(Self::on_toggle_build_panel))
            .on_action(cx.listener(Self::on_toggle_problems_panel))
            .on_action(cx.listener(Self::on_next_build_error))
            .on_action(cx.listener(Self::on_prev_build_error));
        #[cfg(target_os = "macos")]
        let root = root.on_action(cx.listener(Self::on_quit));

        root.size_full()
            .flex()
            .flex_col()
            .bg(rgb(CANVAS_BG))
            .text_color(rgb(TEXT))
            .text_size(px(FONT))
            .child(self.toolbar(cx))
            .when_some(macro_banner, |d, banner| d.child(banner))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.left_stripe(cx))
                    .child(div().flex_1().min_w_0().h_full().child(main_split))
                    .child(self.right_stripe(cx)),
            )
            .child(self.status_bar(cx))
            .when_some(toolbar_dropdown, |d, menu| d.child(menu))
            .when_some(clangd_popover, |d, pop| d.child(pop))
            .when_some(self.quick_open.clone(), |d, modal| d.child(modal))
            .when_some(self.symbol_popup.clone(), |d, popup| d.child(popup))
            .when_some(close_confirm, |d, modal| d.child(modal))
    }
}

/// 찾기 도구 창 모드(`FindViewMode`)를 `run_usages_for_symbol`의 `UsageFollowUp`으로 바꾼다.
fn follow_up_for_find_mode(mode: FindViewMode) -> UsageFollowUp {
    match mode {
        FindViewMode::Usages => UsageFollowUp::FindPanelUsages,
        FindViewMode::IncomingCalls => UsageFollowUp::IncomingCalls,
        FindViewMode::OutgoingCalls => UsageFollowUp::OutgoingCalls,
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

/// 도구 창 아이콘 막대 (Rider Islands Dark 왼쪽·오른쪽 세로 막대, 폭 35px, 바탕 `#26282C`).
fn stripe() -> Div {
    div()
        .flex_shrink_0()
        .w(px(STRIPE_W))
        .py_1p5()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .bg(rgb(CANVAS_BG))
}

/// 막대 버튼. 선택된 버튼은 회색 둥근 사각(`#3F4144`)에 밝은 아이콘, `badge`면 주황 점 표시.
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
        .size(px(STRIPE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .when(active, |d| {
            d.bg(rgb(STRIPE_ACTIVE_BG)).text_color(rgb(0xffffff))
        })
        .when(!active, |d| {
            d.text_color(rgb(MUTED))
                .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
        })
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(Icon::new(icon).size_4())
        .when(badge, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(3.))
                    .right(px(3.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(WARNING)),
            )
        })
}

/// 5단계 빌드·실행 전 비활성 상태로 자리만 표시하는 제목 줄 아이콘 버튼.
fn disabled_toolbar_icon(id: &'static str, icon: IconName, tip: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(CONTROL_RADIUS))
        .text_color(rgb(SUBTLE))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .child(Icon::new(icon).size_3p5())
}

/// Islands Dark 둥근 섬 컨테이너 (OS별 반지름 8/7px).
///
/// GPUI의 `overflow_hidden`은 직사각형 마스크만 자르므로, 자식 패널·편집기·탭 줄의 사각 배경이
/// 모서리를 덮지 않도록 위에 GPU SDF 모서리 마스크(`island_corner_mask`)를 겹쳐 4개 모서리를 깔끔히 둥글린다.
fn island_panel(bg_hex: u32, child: impl IntoElement) -> Div {
    div()
        .relative()
        .size_full()
        .rounded(px(ISLAND_RADIUS))
        .overflow_hidden()
        .bg(rgb(bg_hex))
        .child(child)
        .child(island_corner_mask())
}

/// 섬 경계 위에 포인터를 통과시키며 4개 모서리 바깥쪽을 바깥 바탕(`CANVAS_BG`)으로 부드럽게 깎아 내는 오버레이.
///
/// 바깥으로 `B = R + 2` 확장한 투명 사각에 `border_widths = B`, `corner_radii = R + B`를 그리면
/// GPU SDF 셰이더의 안쪽 곡선 반지름이 정확히 `R = ISLAND_RADIUS`가 되고,
/// 섬 경계(`ContentMask`)로 바깥 확장부를 잘라내어 4개 오목 모서리만 남는다.
fn island_corner_mask() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _cx| {
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                return;
            }
            let r = ISLAND_RADIUS;
            let b = r + 2.0;
            let expanded = Bounds::new(
                point(bounds.origin.x - px(b), bounds.origin.y - px(b)),
                size(
                    bounds.size.width + px(b * 2.0),
                    bounds.size.height + px(b * 2.0),
                ),
            );
            let clip = bounds.intersect(&window.content_mask().bounds);
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                window.paint_quad(PaintQuad {
                    bounds: expanded,
                    corner_radii: Corners::all(px(r + b)),
                    background: Hsla::transparent_black().into(),
                    border_widths: Edges::all(px(b)),
                    border_color: rgb(CANVAS_BG).into(),
                    border_style: BorderStyle::Solid,
                });
            });
        },
    )
    .absolute()
    .inset_0()
}

/// 섬과 섬 사이 크기 조절 핸들: 평소에는 투명(바탕 `#26282C` 틈 유지), 마우스를 올리거나 끌 때만 파란 선 표시.
fn island_resize_handle() -> ResizeHandleRenderer {
    Rc::new(|ctx: &ResizeHandleContext, _window, _cx| {
        if ctx.state() == ResizeHandleState::Idle {
            return Some(div().into_any_element());
        }
        let bar = match ctx.axis() {
            Axis::Horizontal => div().w(px(2.)).h_full().rounded_full().bg(rgb(ACCENT)),
            Axis::Vertical => div().h(px(2.)).w_full().rounded_full().bg(rgb(ACCENT)),
        };
        Some(bar.into_any_element())
    })
}

/// 프로젝트 이름에서 Rider 제목 줄 배지용 두 글자 약자를 뽑는다.
/// - 단어 경계(구분자 `-`/`_`/공백/`.` 또는 CamelCase)가 2개 이상이면 앞 두 단어의 첫 글자 (`LanServer` → `LS`, `game-server` → `GS`).
/// - 한 단어면 앞 두 글자 (`ide` → `ID`, `Server` → `SE`).
fn project_initials(name: &str) -> String {
    let mut words: Vec<char> = Vec::new();
    let mut prev_sep = true;
    let mut prev_lower = false;

    for ch in name.chars() {
        if matches!(ch, '-' | '_' | ' ' | '.' | '/' | '\\') {
            prev_sep = true;
            prev_lower = false;
            continue;
        }
        let is_upper = ch.is_uppercase();
        if prev_sep || (prev_lower && is_upper) {
            words.push(ch);
        }
        prev_sep = false;
        prev_lower = ch.is_lowercase();
    }

    if words.len() >= 2 {
        return words
            .into_iter()
            .take(2)
            .flat_map(char::to_uppercase)
            .collect();
    }

    let letters: String = name
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | ' ' | '.' | '/' | '\\'))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "P".into()
    } else {
        letters
    }
}

/// `"Release|x64"` 같은 빌드 구성 문자열을 Rider 제목 줄 표시(`"Release | x64"`)로 다듬는다.
fn format_build_config(raw: &str) -> String {
    if let Some((cfg, plat)) = raw.split_once('|') {
        format!("{} | {}", cfg.trim(), plat.trim())
    } else {
        raw.to_string()
    }
}

/// 파일 감시 이벤트가 솔루션 구조(`.sln`, `.vcxproj`, `.filters`)에 영향을 주는지 판정한다.
fn is_solution_related_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.ends_with(".sln") || lower.ends_with(".vcxproj") || lower.ends_with(".vcxproj.filters")
}

/// 파일 감시 이벤트가 git 브랜치 변경(`.git/HEAD` 등)에 해당하는지 판정한다.
fn is_git_head_path(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/");
    norm.ends_with("/.git/HEAD") || norm == ".git/HEAD"
}

/// 상태바 왼쪽 위치 경로 조각들을 구성한다.
/// - 솔루션이 있고 파일이 솔루션에 속하면: `솔루션 › 프로젝트 › 필터… › 파일 › 클래스 › 함수`
/// - 그 외에는: `프로젝트 › 폴더… › 파일 › 클래스 › 함수`
fn build_status_breadcrumbs(
    project: Option<&Project>,
    solution: Option<&Solution>,
    active_abs_path: Option<&Path>,
    active_rel_path: Option<&Path>,
    active_outline: Option<(&[OutlineItem], u32)>,
) -> Vec<BreadcrumbItem> {
    let mut items = Vec::new();
    let Some(project) = project else {
        return items;
    };
    let Some(abs_path) = active_abs_path else {
        // 열린 탭이 없으면 솔루션 또는 프로젝트 이름만 표시한다.
        if let Some(sln) = solution {
            items.push(BreadcrumbItem {
                label: sln.name.clone(),
                target: BreadcrumbTarget::SolutionRoot,
            });
        } else {
            items.push(BreadcrumbItem {
                label: project.name(),
                target: BreadcrumbTarget::ProjectRoot,
            });
        }
        return items;
    };

    let rel_path = active_rel_path.map(Path::to_path_buf).or_else(|| {
        abs_path
            .strip_prefix(project.root())
            .ok()
            .map(Path::to_path_buf)
    });
    let solution_rel = project_tree::relative_norm_for_solution(project.root(), abs_path);

    let located_in_solution = solution.and_then(|sln| {
        sln.locate(Path::new(&solution_rel))
            .or_else(|| rel_path.as_deref().and_then(|rel| sln.locate(rel)))
            .map(|(proj, filter)| (sln, proj.name.clone(), filter.map(str::to_string)))
    });

    if let Some((sln, proj_name, filter)) = located_in_solution {
        items.push(BreadcrumbItem {
            label: sln.name.clone(),
            target: BreadcrumbTarget::SolutionRoot,
        });
        items.push(BreadcrumbItem {
            label: proj_name.clone(),
            target: BreadcrumbTarget::SolutionProject {
                project_name: proj_name.clone(),
            },
        });
        if let Some(filter_str) = filter {
            let mut prefix = String::new();
            for part in filter_str.split(['\\', '/']).filter(|s| !s.is_empty()) {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                items.push(BreadcrumbItem {
                    label: part.to_string(),
                    target: BreadcrumbTarget::SolutionFilter {
                        project_name: proj_name.clone(),
                        filter_prefix: prefix.clone(),
                    },
                });
            }
        }
    } else {
        items.push(BreadcrumbItem {
            label: project.name(),
            target: BreadcrumbTarget::ProjectRoot,
        });
        if let Some(rel) = &rel_path
            && let Some(parent) = rel.parent()
        {
            let mut cur_abs = project.root().to_path_buf();
            for comp in parent.components() {
                let seg = comp.as_os_str().to_string_lossy();
                if seg.is_empty() || seg == "." {
                    continue;
                }
                cur_abs.push(comp);
                items.push(BreadcrumbItem {
                    label: seg.into_owned(),
                    target: BreadcrumbTarget::Directory(cur_abs.clone()),
                });
            }
        }
    }

    let file_name = abs_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| abs_path.display().to_string());
    items.push(BreadcrumbItem {
        label: file_name,
        target: BreadcrumbTarget::File(abs_path.to_path_buf()),
    });

    // 활성 C++ 파일의 `outline`에서 현재 커서를 감싸는 클래스·함수를 이어 붙인다.
    if let Some((outline, cursor_line)) = active_outline {
        for (label, line, col) in find_enclosing_breadcrumbs(outline, cursor_line) {
            items.push(BreadcrumbItem {
                label,
                target: BreadcrumbTarget::Symbol {
                    path: abs_path.to_path_buf(),
                    line,
                    col,
                },
            });
        }
    }

    items
}

/// `outline`에서 `cursor_line`(1-based)을 감싸는 `(이름, 줄, 열)` 계층(클래스 › 함수)을 찾는다.
fn find_enclosing_breadcrumbs(
    outline: &[OutlineItem],
    cursor_line: u32,
) -> Vec<(String, u32, u32)> {
    let enclosing_container = outline
        .iter()
        .map(|item| &item.symbol)
        .filter(|s| {
            matches!(
                s.kind,
                SymbolKind::Class | SymbolKind::Struct | SymbolKind::Union | SymbolKind::Enum
            ) && s.line <= cursor_line
                && cursor_line <= s.end_line.max(s.line)
        })
        .min_by_key(|s| (s.end_line.saturating_sub(s.line), std::cmp::Reverse(s.line)));

    let enclosing_func = outline
        .iter()
        .map(|item| &item.symbol)
        .filter(|s| {
            matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                && s.line <= cursor_line
                && cursor_line <= s.end_line.max(s.line)
        })
        .min_by_key(|s| (s.end_line.saturating_sub(s.line), std::cmp::Reverse(s.line)));

    let mut out = Vec::new();
    if let Some(cls) = enclosing_container {
        out.push((cls.name.clone(), cls.line, cls.col));
    } else if let Some(func) = enclosing_func
        && let Some(scope) = &func.scope
        && !scope.is_empty()
    {
        // `.cpp`의 클래스 밖 메서드 정의(`PacketHandler::OnLogin`)도 클래스 › 함수로 보여 준다.
        out.push((scope.clone(), func.line, func.col));
    }
    if let Some(func) = enclosing_func {
        out.push((func.name.clone(), func.line, func.col));
    }
    out
}

/// OS별 기본 "열기…" 대화 상자 옵션 (`docs/sln-open-contract.md` 1-1, 3-1).
/// macOS는 한 창에서 폴더와 `.sln`을 모두 고르고, Windows는 파일 창으로 `.sln`을 고른다.
fn open_dialog_options_for_os(is_macos: bool) -> PathPromptOptions {
    if is_macos {
        PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("솔루션(.sln) 또는 폴더 열기".into()),
        }
    } else {
        PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("솔루션(.sln) 열기".into()),
        }
    }
}

/// "폴더 열기…" 대화 상자 옵션 (macOS·Windows 공통, 단축키 없음).
fn folder_dialog_options() -> PathPromptOptions {
    PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("폴더 열기".into()),
    }
}

/// 솔루션 상대 경로에서 확장자를 뺀 표시 이름을 뽑는다.
fn solution_stem_name(rel_path: &Path) -> String {
    rel_path
        .file_stem()
        .or_else(|| rel_path.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel_path.display().to_string())
}

/// 프로젝트와 선택 솔루션에 맞는 창 제목을 만든다.
fn window_title_for(project: &Project, solution_path: Option<&Path>) -> String {
    let title = solution_path
        .map(solution_stem_name)
        .unwrap_or_else(|| project.name());
    format!("{title} — IDE (가칭)")
}

/// `plan_open` / `Project::open` 실패를 상태 줄에 보여 줄 한국어 안내로 바꾼다.
fn format_open_error(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::InvalidInput => "폴더나 솔루션(.sln)을 골라 주세요".to_string(),
        std::io::ErrorKind::NotFound => "폴더나 파일을 찾지 못했어요".to_string(),
        _ => format!("열기 실패: {err}"),
    }
}

/// 상대 솔루션 경로가 프로젝트 루트 안의 실제 `.sln` 파일인지 검사한다.
fn valid_relative_solution(root: &Path, rel: &Path) -> Option<PathBuf> {
    let normalized = PathBuf::from(changes_panel::normalize_rel_path(rel));
    if normalized
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
        && solution::is_solution_file(&normalized)
        && root.join(&normalized).is_file()
    {
        Some(normalized)
    } else {
        None
    }
}

/// 파일 감시·수동 새로고침으로 솔루션을 다시 읽을 때, 이전에 고른 솔루션을 유지한 채
/// 루트 아래 솔루션 목록을 갱신한다 (`docs/sln-open-contract.md` 3-4).
fn resolve_solution_for_reload(
    root: &Path,
    selected: Option<&Path>,
    saved: Option<&Path>,
) -> (Vec<PathBuf>, Option<PathBuf>) {
    let mut solutions = solution::find_solutions_deep(root);
    let valid_selected = selected.and_then(|s| valid_relative_solution(root, s));
    let valid_saved = saved.and_then(|s| valid_relative_solution(root, s));
    let preferred = valid_selected.or(valid_saved);
    if let Some(ref pref) = preferred
        && !solutions.iter().any(|s| paths_match(s, pref))
    {
        solutions.insert(0, pref.clone());
    }
    let chosen = solution::pick_solution(&solutions, preferred.as_deref());
    (solutions, chosen)
}

/// 최근 목록 항목을 열 때 루트를 유지한 채 `plan_open`을 실행하고,
/// 기억한 솔루션이 아직 있으면 그 솔루션을 우선 선택한다.
fn plan_open_recent_entry(entry: &RecentEntry) -> std::io::Result<OpenPlan> {
    let mut plan = solution::plan_open(&entry.root)?;
    if let Some(saved) = entry
        .solution
        .as_deref()
        .and_then(|s| valid_relative_solution(&plan.root, s))
    {
        if !plan.solutions.iter().any(|s| paths_match(s, &saved)) {
            plan.solutions.insert(0, saved.clone());
        }
        plan.solution = Some(saved);
    }
    Ok(plan)
}

/// 빌드 설정 파일(`.ide/build.json`) 경로인지 판정한다.
fn is_build_settings_path(saved: &Path, project_root: &Path) -> bool {
    let expected = project_root.join(build::SETTINGS_FILE);
    paths_match(saved, &expected)
}

/// 빌드에 쓸 Visual Studio 설치를 고른다.
/// 도구 집합 지정이 있으면 그 도구 집합을 가진 설치를, 없으면 요구 도구 집합을 모두 갖춘 설치를 우선하고,
/// 둘 다 없으면 최신 설치(`installs[0]`)를 돌려준다.
fn select_vs_for_build<'a>(
    installs: &'a [VsInstall],
    required_toolsets: &[String],
    toolset_override: Option<&str>,
) -> Option<&'a VsInstall> {
    if let Some(ts) = toolset_override
        && let Some(found) = installs
            .iter()
            .find(|v| v.toolsets.iter().any(|t| t.eq_ignore_ascii_case(ts)))
    {
        return Some(found);
    }
    if toolset_override.is_none()
        && !required_toolsets.is_empty()
        && let Some(found) = installs
            .iter()
            .find(|v| build::missing_toolsets(required_toolsets, v).is_empty())
    {
        return Some(found);
    }
    installs.first()
}

/// 설치된 모든 Visual Studio에서 사용 가능한 플랫폼 도구 집합 목록을 최신순·중복 제거해 모은다.
fn collect_available_toolsets(installs: &[VsInstall]) -> Vec<String> {
    let mut out = Vec::new();
    for vs in installs {
        for ts in &vs.toolsets {
            if !out.iter().any(|e: &String| e.eq_ignore_ascii_case(ts)) {
                out.push(ts.clone());
            }
        }
    }
    // 숫자 버전(예: v145 > v143 > v142)이 높은 도구 집합이 먼저 오게 정렬한다.
    out.sort_by(|a, b| {
        let ver = |s: &str| s.trim_start_matches(['v', 'V']).parse::<u32>().unwrap_or(0);
        ver(b).cmp(&ver(a)).then_with(|| a.cmp(b))
    });
    out
}

/// `"현재 프로젝트 빌드"`(`⌘B`/`Ctrl+B`) 대상 프로젝트를 고른다.
/// 1) 현재 편집 중인 파일이 속한 프로젝트, 2) 제목 줄에서 고른 대상 프로젝트, 3) 첫 번째 로드된 프로젝트.
fn find_current_project_for_build<'a>(
    solution: &'a Solution,
    active_rel_path: Option<&Path>,
    selected_target: Option<&str>,
) -> Option<&'a SolutionProject> {
    if let Some(active_rel) = active_rel_path {
        let active_key = changes_panel::normalize_rel_path(active_rel);
        if let Some(proj) = solution.projects.iter().find(|p| {
            p.items.iter().any(|item| {
                let item_key = changes_panel::normalize_rel_path(&item.path);
                if cfg!(windows) {
                    item_key.eq_ignore_ascii_case(&active_key)
                } else {
                    item_key == active_key
                }
            })
        }) {
            return Some(proj);
        }
    }
    if let Some(name) = selected_target
        && let Some(proj) = solution.projects.iter().find(|p| p.name == name)
    {
        return Some(proj);
    }
    solution
        .projects
        .iter()
        .find(|p| p.loaded)
        .or_else(|| solution.projects.first())
}

/// 빌드 출력 첫 줄에 보여 줄 MSBuild 명령 문자열을 보기 좋게 합친다.
fn format_command_preview(command: &[std::ffi::OsString]) -> String {
    command
        .iter()
        .map(|arg| {
            let s = arg.to_string_lossy();
            if s.contains(' ') {
                format!("\"{s}\"")
            } else {
                s.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 창 닫기·종료 요청 시 즉시 닫을지, 확인 프롬프트를 띄울지, 이미 확인 중이라 무시할지 판정한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseDecision {
    CloseNow,
    Prompt,
    IgnoreAlreadyConfirming,
}

fn close_decision(
    allow_close_confirmed: bool,
    confirming_close: bool,
    dirty_count: usize,
) -> CloseDecision {
    if allow_close_confirmed {
        CloseDecision::CloseNow
    } else if confirming_close {
        CloseDecision::IgnoreAlreadyConfirming
    } else if dirty_count == 0 {
        CloseDecision::CloseNow
    } else {
        CloseDecision::Prompt
    }
}

/// 저장하지 않은 편집 종료 확인 대화 상자의 제목과 본문(파일 이름 최대 5개)을 만든다.
fn format_unsaved_prompt(dirty_names: &[String]) -> (String, String) {
    const MAX_SHOWN: usize = 5;
    let total = dirty_names.len();
    let message = format!("저장하지 않은 편집이 {total}개 있어요");
    let mut lines: Vec<String> = dirty_names
        .iter()
        .take(MAX_SHOWN)
        .map(|name| format!("• {name}"))
        .collect();
    if total > MAX_SHOWN {
        lines.push(format!("외 {}개", total - MAX_SHOWN));
    }
    (message, lines.join("\n"))
}

// macOS 앱 메뉴 종료 액션 (`⌘Q`). Windows는 메뉴 막대가 없어 macOS 전용으로 둔다.
#[cfg(target_os = "macos")]
actions!(ide_app_menu, [Quit]);

/// macOS 앱 메뉴("IDE (가칭)")와 "편집" 메뉴를 구성한다.
///
/// Cocoa는 기본 입력란(열기 창의 "폴더로 이동" 경로 칸 등)의 ⌘C/⌘V/⌘X/⌘A를
/// 메뉴 막대의 `OsAction` 항목으로 전달하므로, Zed와 같은 방식으로 `MenuItem::os_action`을 등록한다.
#[cfg(target_os = "macos")]
fn build_macos_menus() -> Vec<Menu> {
    use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};

    vec![
        Menu::new("IDE (가칭)").items(vec![MenuItem::action("종료", Quit)]),
        Menu::new("편집").items(vec![
            MenuItem::os_action("실행 취소", Undo, OsAction::Undo),
            MenuItem::os_action("다시 실행", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("잘라내기", Cut, OsAction::Cut),
            MenuItem::os_action("복사", Copy, OsAction::Copy),
            MenuItem::os_action("붙여넣기", Paste, OsAction::Paste),
            MenuItem::os_action("모두 선택", SelectAll, OsAction::SelectAll),
        ]),
    ]
}

/// macOS 앱 메뉴와 전역 `⌘Q` 종료 단축키를 등록한다 (`gpui_kit::init`·`keymap::init` 호출 뒤에 실행).
///
/// 창 안에 포커스가 있을 때는 `Workbench::on_quit`이 먼저 받아 확인하고,
/// 포커스가 창 밖이거나 창이 이미 빌려진 상태로 전역 처리기까지 넘어온 경우에도
/// `cx.defer`로 창 빌림이 끝난 뒤 `window_handle.update`를 호출해 확인을 거친다.
#[cfg(target_os = "macos")]
fn install_macos_menus(window_handle: AnyWindowHandle, workbench: Entity<Workbench>, cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    let weak_wb = workbench.downgrade();
    cx.on_action(move |_: &Quit, cx| {
        let weak_wb = weak_wb.clone();
        cx.defer(move |cx| {
            let handled = window_handle
                .update(cx, |_, window, cx| {
                    weak_wb
                        .update(cx, |wb, cx| wb.request_quit(window, cx))
                        .is_ok()
                })
                .unwrap_or(false);
            if !handled {
                cx.quit();
            }
        });
    });
    cx.set_menus(build_macos_menus());
}

fn main() {
    let launched = Instant::now();
    let initial_dir = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            keymap::init(cx);
            theme::load_embedded_fonts(cx);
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
            #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
            let mut options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // 양쪽 도구 창과 막대를 열어도 가운데 에디터 영역이 남는 최소 크기.
                window_min_size: Some(size(px(900.), px(520.))),
                // 툴바를 제목 표시줄 자리에 그린다 (Rider New UI처럼). Windows 창 버튼도 TitleBar가 그린다.
                ..TitleBar::window_options()
            };
            // macOS 42px 제목 줄 중앙에 신호등 버튼을 맞춘다 (Windows 창 옵션은 그대로 유지).
            #[cfg(target_os = "macos")]
            if let Some(titlebar) = options.titlebar.as_mut() {
                titlebar.traffic_light_position = Some(point(px(14.), px(15.)));
            }
            let (window_handle, workbench) = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("IDE (가칭)");
                cx.new(|cx| Workbench::new(launched, initial_dir, window, cx))
            })
            .expect("창을 열지 못함");
            #[cfg(target_os = "macos")]
            install_macos_menus(window_handle, workbench, cx);
            #[cfg(not(target_os = "macos"))]
            let _ = (window_handle, workbench);
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use gpui_kit::AssetSource;
    use gpui_kit::assets::IconName;
    use ide_core::symbols::{OutlineItem, Symbol, SymbolKind};

    use super::{
        AppAssets, NavLocation, find_enclosing_breadcrumbs, format_build_config, is_git_head_path,
        is_macro_rules_path, is_solution_related_path, project_initials,
        should_apply_cursor_request,
    };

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
            IconName::Download,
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
            IconName::PhoneOutgoing,
            IconName::Play,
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
    fn formats_build_config_and_detects_solution_or_git_paths() {
        assert_eq!(format_build_config("Release|x64"), "Release | x64");
        assert_eq!(format_build_config("Debug | Win32"), "Debug | Win32");
        assert_eq!(project_initials("LanServer"), "LS");
        assert_eq!(project_initials("GameServer"), "GS");
        assert_eq!(project_initials("game-server"), "GS");
        assert_eq!(project_initials("solution-multi"), "SM");
        assert_eq!(project_initials("ide"), "ID");
        assert_eq!(project_initials("Server"), "SE");
        assert_eq!(project_initials(""), "P");
        assert_eq!(format_build_config("Custom"), "Custom");

        assert!(is_solution_related_path(Path::new("GameServer.sln")));
        assert!(is_solution_related_path(Path::new("src/Core.vcxproj")));
        assert!(is_solution_related_path(Path::new(
            "src/Core.vcxproj.filters"
        )));
        assert!(!is_solution_related_path(Path::new("src/Session.cpp")));

        assert!(is_git_head_path(Path::new("/proj/.git/HEAD")));
        assert!(is_git_head_path(Path::new(".git/HEAD")));
        assert!(!is_git_head_path(Path::new("src/HEAD.h")));
    }

    #[test]
    fn resolves_enclosing_class_and_function_for_status_breadcrumbs() {
        let header_syms = vec![
            OutlineItem {
                symbol: Symbol {
                    name: "Session".into(),
                    scope: None,
                    kind: SymbolKind::Class,
                    path: PathBuf::from("net/Session.h"),
                    line: 5,
                    col: 6,
                    end_line: 30,
                    is_definition: true,
                    from_macro: false,
                },
                depth: 0,
            },
            OutlineItem {
                symbol: Symbol {
                    name: "Send".into(),
                    scope: Some("Session".into()),
                    kind: SymbolKind::Method,
                    path: PathBuf::from("net/Session.h"),
                    line: 12,
                    col: 10,
                    end_line: 20,
                    is_definition: true,
                    from_macro: false,
                },
                depth: 1,
            },
        ];
        assert_eq!(
            find_enclosing_breadcrumbs(&header_syms, 15),
            vec![("Session".into(), 5, 6), ("Send".into(), 12, 10)]
        );
        assert_eq!(
            find_enclosing_breadcrumbs(&header_syms, 25),
            vec![("Session".into(), 5, 6)]
        );

        // `.cpp`의 클래스 밖 메서드 정의는 scope + 함수 이름으로 표시
        let cpp_syms = vec![OutlineItem {
            symbol: Symbol {
                name: "OnLogin".into(),
                scope: Some("PacketHandler".into()),
                kind: SymbolKind::Method,
                path: PathBuf::from("game/PacketHandler.cpp"),
                line: 10,
                col: 5,
                end_line: 40,
                is_definition: true,
                from_macro: false,
            },
            depth: 0,
        }];
        assert_eq!(
            find_enclosing_breadcrumbs(&cpp_syms, 22),
            vec![("PacketHandler".into(), 10, 5), ("OnLogin".into(), 10, 5)]
        );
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

    #[test]
    fn builds_solution_breadcrumbs_and_filters_library_usages_by_scope() {
        use std::time::{SystemTime, UNIX_EPOCH};

        use ide_core::project::Project;
        use ide_core::solution;
        use ide_core::symbols::{MacroRules, SymbolIndex, UsageScope};

        use super::build_status_breadcrumbs;

        // 1. fixtures/solution-multi 실제 솔루션으로 상태바 위치 경로 검증
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("저장소 루트")
            .to_path_buf();
        let multi_root = repo_root.join("fixtures/solution-multi");
        let multi_proj = Project::open(&multi_root).expect("fixture 프로젝트 열기");
        let multi_sln = solution::load(&multi_root, Path::new("Multi.sln")).expect("Multi.sln");
        let session_abs = multi_root.join("Server/src/net/Session.cpp");
        let crumbs = build_status_breadcrumbs(
            Some(&multi_proj),
            Some(&multi_sln),
            Some(&session_abs),
            Some(Path::new("Server/src/net/Session.cpp")),
            None,
        );
        let labels: Vec<&str> = crumbs.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, vec!["Multi", "Server", "Network", "Session.cpp"]);

        // 2. 임시 프로젝트(내 코드 + ThirdParty 라이브러리)에서 UsageScope::Project vs All + library_files_mentioning 검증
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("ide_scope_test_{nonce}"));
        std::fs::create_dir_all(tmp.join("App")).unwrap();
        std::fs::create_dir_all(tmp.join("ThirdParty/boost")).unwrap();
        std::fs::write(
            tmp.join("App/Main.cpp"),
            "void Dispatch() {}\nvoid Run() { Dispatch(); }\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("ThirdParty/boost/Helper.hpp"),
            "void LibCall() { Dispatch(); }\n",
        )
        .unwrap();

        let proj = Project::open(&tmp).expect("임시 프로젝트 열기");
        let index = SymbolIndex::new(&proj, MacroRules::default());
        index.set_solution(None);
        index.build(|_, _| {});

        let main_text = std::fs::read_to_string(tmp.join("App/Main.cpp")).unwrap();
        let lookup = index
            .lookup(Path::new("App/Main.cpp"), &main_text, 1, 6)
            .expect("Dispatch 심볼 찾기");
        let target = lookup
            .here
            .or_else(|| lookup.targets.into_iter().next())
            .expect("Dispatch 대상");

        // 기본(Project): ThirdParty 제외, library_files_mentioning == 1
        let project_usages = index.usages_in(&target, UsageScope::Project);
        assert!(
            project_usages
                .items
                .iter()
                .all(|u| !u.path.to_string_lossy().contains("ThirdParty"))
        );
        assert_eq!(index.library_files_mentioning(&target), 1);

        // 라이브러리 포함(All): ThirdParty/boost/Helper.hpp 포함
        let all_usages = index.usages_in(&target, UsageScope::All);
        assert!(
            all_usages
                .items
                .iter()
                .any(|u| u.path.to_string_lossy().contains("ThirdParty"))
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn selects_vs_toolset_and_current_project_for_stage5_build() {
        use ide_core::build::{self, VsInstall};
        use ide_core::solution;

        use super::{
            collect_available_toolsets, find_current_project_for_build, format_command_preview,
            is_build_settings_path, select_vs_for_build,
        };

        let vs2026 = VsInstall {
            name: "Visual Studio Community 2026".into(),
            version: "18.0".into(),
            path: PathBuf::from(r"C:\VS2026"),
            msbuild: PathBuf::from(r"C:\VS2026\MSBuild.exe"),
            toolsets: vec!["v145".into()],
            prerelease: true,
        };
        let vs2022 = VsInstall {
            name: "Visual Studio Community 2022".into(),
            version: "17.12".into(),
            path: PathBuf::from(r"C:\VS2022"),
            msbuild: PathBuf::from(r"C:\VS2022\MSBuild.exe"),
            toolsets: vec!["v143".into(), "v142".into()],
            prerelease: false,
        };
        let installs = vec![vs2026.clone(), vs2022.clone()];

        // 도구 집합 지정 없으면 요구 도구 집합(v143)을 갖춘 VS 2022를 우선 선택
        let chosen = select_vs_for_build(&installs, &["v143".into()], None).unwrap();
        assert_eq!(chosen.name, vs2022.name);

        // v145를 지정하면 v145를 가진 VS 2026을 선택
        let chosen_override =
            select_vs_for_build(&installs, &["v143".into()], Some("v145")).unwrap();
        assert_eq!(chosen_override.name, vs2026.name);

        // 사용 가능한 도구 집합은 최신 버전 순(v145 → v143 → v142)으로 정렬
        assert_eq!(
            collect_available_toolsets(&installs),
            vec!["v145", "v143", "v142"]
        );

        // fixtures/solution-multi에서 활성 파일 기준으로 현재 프로젝트 결정
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("저장소 루트")
            .to_path_buf();
        let multi_root = repo_root.join("fixtures/solution-multi");
        let multi_sln = solution::load(&multi_root, Path::new("Multi.sln")).expect("Multi.sln");
        let from_file = find_current_project_for_build(
            &multi_sln,
            Some(Path::new("Server/src/net/Session.cpp")),
            Some("Core"),
        )
        .expect("Server 프로젝트");
        assert_eq!(from_file.name, "Server");
        assert_eq!(build::project_target(from_file), "Server");

        // 활성 파일이 솔루션 밖이면 제목 줄 선택 대상(Core)을 fallback으로 쓰고 솔루션 폴더 포함 대상명을 만든다
        let from_dropdown =
            find_current_project_for_build(&multi_sln, Some(Path::new("README.md")), Some("Core"))
                .expect("Core 프로젝트");
        assert_eq!(from_dropdown.name, "Core");
        assert_eq!(build::project_target(from_dropdown), r"Libs\Engine\Core");

        assert!(is_build_settings_path(
            Path::new("/proj/.ide/build.json"),
            Path::new("/proj")
        ));
        assert!(!is_build_settings_path(
            Path::new("/proj/build.json"),
            Path::new("/proj")
        ));

        let preview = format_command_preview(&[
            std::ffi::OsString::from(r"C:\Program Files\MSBuild.exe"),
            std::ffi::OsString::from("GameServer.sln"),
            std::ffi::OsString::from("/p:PlatformToolset=v145"),
        ]);
        assert_eq!(
            preview,
            "\"C:\\Program Files\\MSBuild.exe\" GameServer.sln /p:PlatformToolset=v145"
        );
    }

    #[test]
    fn plans_solution_open_dialogs_reload_and_recent_preservation() {
        use ide_core::recent::RecentEntry;
        use ide_core::solution;

        use super::{
            folder_dialog_options, format_open_error, open_dialog_options_for_os,
            plan_open_recent_entry, resolve_solution_for_reload, solution_stem_name,
        };

        // 1. OS별 열기 대화 상자 규칙
        let mac = open_dialog_options_for_os(true);
        assert!(mac.files && mac.directories && !mac.multiple);
        let win = open_dialog_options_for_os(false);
        assert!(win.files && !win.directories && !win.multiple);
        let folder = folder_dialog_options();
        assert!(!folder.files && folder.directories && !folder.multiple);

        // 2. 오류 문구 규칙
        assert_eq!(
            format_open_error(&std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a sln"
            )),
            "폴더나 솔루션(.sln)을 골라 주세요"
        );
        assert_eq!(solution_stem_name(Path::new("Server/Game.sln")), "Game");

        // 3. fixtures/solution-nested에서 plan_open, 재로드 시 선택 유지, 최근 항목 루트 유지
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("저장소 루트")
            .to_path_buf();
        let nested_root = repo_root.join("fixtures/solution-nested");

        let plan_game = solution::plan_open(&nested_root.join("Server/Game.sln"))
            .expect("Server/Game.sln plan_open");
        assert!(plan_game.chosen_by_user);
        assert_eq!(
            plan_game.solution.as_deref(),
            Some(Path::new("Server/Game.sln"))
        );
        assert_eq!(plan_game.solutions.len(), 2);

        // Tools/Tools.sln을 고른 뒤 재로드해도 Server/Game.sln으로 돌아가지 않고 유지한다
        let (reloaded_list, reloaded_chosen) =
            resolve_solution_for_reload(&plan_game.root, Some(Path::new("Tools/Tools.sln")), None);
        assert_eq!(reloaded_list.len(), 2);
        assert_eq!(
            reloaded_chosen.as_deref(),
            Some(Path::new("Tools/Tools.sln"))
        );

        // 최근 항목에 (solution-nested, Tools/Tools.sln)이 저장돼 있으면
        // 다시 열 때 루트를 Tools로 줄이지 않고 solution-nested + Tools/Tools.sln을 유지한다
        let recent_entry = RecentEntry {
            root: plan_game.root.clone(),
            solution: Some(PathBuf::from("Tools/Tools.sln")),
            opened_at: 1,
        };
        let recent_plan = plan_open_recent_entry(&recent_entry).expect("최근 항목 plan");
        assert_eq!(recent_plan.root, plan_game.root);
        assert_eq!(
            recent_plan.solution.as_deref(),
            Some(Path::new("Tools/Tools.sln"))
        );
        assert_eq!(recent_plan.solutions.len(), 2);
    }

    #[test]
    fn formats_unsaved_close_prompt_with_max_five_filenames() {
        use super::format_unsaved_prompt;

        let one = vec!["Session.cpp".to_string()];
        let (msg1, detail1) = format_unsaved_prompt(&one);
        assert_eq!(msg1, "저장하지 않은 편집이 1개 있어요");
        assert_eq!(detail1, "• Session.cpp");

        let seven: Vec<String> = (1..=7).map(|i| format!("File{i}.cpp")).collect();
        let (msg7, detail7) = format_unsaved_prompt(&seven);
        assert_eq!(msg7, "저장하지 않은 편집이 7개 있어요");
        assert_eq!(
            detail7,
            "• File1.cpp\n• File2.cpp\n• File3.cpp\n• File4.cpp\n• File5.cpp\n외 2개"
        );
    }

    #[test]
    fn close_decision_guards_dirty_and_reentrant_confirmations() {
        use super::{CloseDecision, close_decision};

        // 미저장 편집이 없으면 즉시 종료
        assert_eq!(close_decision(false, false, 0), CloseDecision::CloseNow);
        // 미저장 편집이 있으면 확인 프롬프트
        assert_eq!(close_decision(false, false, 2), CloseDecision::Prompt);
        // 이미 확인 대화 상자가 열려 있거나 저장 중이면 중복 프롬프트·즉시 종료 모두 차단
        assert_eq!(
            close_decision(false, true, 2),
            CloseDecision::IgnoreAlreadyConfirming
        );
        assert_eq!(
            close_decision(false, true, 0),
            CloseDecision::IgnoreAlreadyConfirming
        );
        // 사용자가 종료를 확정했으면 즉시 종료
        assert_eq!(close_decision(true, false, 2), CloseDecision::CloseNow);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn builds_macos_app_and_edit_menus_with_os_actions() {
        use gpui_kit::{Keystroke, MenuItem, OsAction};

        use super::build_macos_menus;

        assert!(Keystroke::parse("cmd-q").is_ok());

        let menus = build_macos_menus();
        assert_eq!(menus.len(), 2);
        assert_eq!(menus[0].name.as_ref(), "IDE (가칭)");
        assert_eq!(menus[0].items.len(), 1);
        match &menus[0].items[0] {
            MenuItem::Action {
                name, os_action, ..
            } => {
                assert_eq!(name.as_ref(), "종료");
                assert!(os_action.is_none());
            }
            _ => panic!("앱 메뉴 첫 항목은 종료 액션이어야 함"),
        }

        assert_eq!(menus[1].name.as_ref(), "편집");
        let edit_items: Vec<Option<(&str, Option<OsAction>)>> = menus[1]
            .items
            .iter()
            .map(|item| match item {
                MenuItem::Separator => None,
                MenuItem::Action {
                    name, os_action, ..
                } => Some((name.as_ref(), *os_action)),
                _ => panic!("편집 메뉴에 예상치 못한 항목이 있음"),
            })
            .collect();
        assert!(
            edit_items
                == vec![
                    Some(("실행 취소", Some(OsAction::Undo))),
                    Some(("다시 실행", Some(OsAction::Redo))),
                    None,
                    Some(("잘라내기", Some(OsAction::Cut))),
                    Some(("복사", Some(OsAction::Copy))),
                    Some(("붙여넣기", Some(OsAction::Paste))),
                    Some(("모두 선택", Some(OsAction::SelectAll))),
                ]
        );
    }
}
