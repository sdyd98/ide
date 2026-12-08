#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod build_diagnostics;
mod build_panel;
mod changes_panel;
mod clangd_ui;
mod editor;
mod editor_folding;
mod find_panel;
mod keymap;
mod list_nav;
mod nav_history;
mod perf;
mod problems_panel;
mod project_tree;
mod quick_open;
mod structure_panel;
mod symbol_popup;
mod symbols_ui;
mod syntax;
mod theme;
mod vim_ui;
mod watch_bridge;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::{ResizeHandleContext, ResizeHandleRenderer, ResizeHandleState};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, TitleBar};
use gpui_kit::{prelude::*, *};
use ide_core::build::{
    self, BuildAction, BuildEvent, BuildHandle, BuildOutcome, BuildRequest, BuildSettings,
    Diagnostic as BuildDiagnostic, ToolsetNeeds, VsInstall,
};
use ide_core::buildfiles::{self, BuildFileIssue};
use ide_core::clangd::{
    self, AskError, CallDir, Clangd, ClangdBinary, ClangdConfig, ClangdEvent, ClangdSettings,
    DOWNLOAD_MB, FileState,
};
use ide_core::compdb::{self, CdbReport, CdbRequest, CdbSource};
use ide_core::project::{FileIndex, Project};
use ide_core::recent::{RecentEntry, RecentList};
use ide_core::review::{ChangeSet, DiffOptions, FileChange, PendingScan, ReviewRepo, ScanScope};
use ide_core::solution::{self, OpenPlan, Solution, SolutionProject};
use ide_core::symbols::{
    self, MacroRules, OutlineItem, Symbol, SymbolIndex, SymbolKind, UsageScope,
};
use ide_core::text;
use ide_core::vim::{IdeCommand, Mode as VimMode, VimSettings};
use ide_core::watch::{FileEvent, ProjectWatcher};

use build_panel::{BuildPanel, BuildPanelEvent, BuildSetupBanner};
use changes_panel::{ChangesPanel, ChangesPanelEvent, default_diff_options};
use clangd_ui::{
    ClangdPhase, MissingIncludesState, format_failed_projects_notice, status_bar_view,
    top_prefetch_paths_from_calls, top_prefetch_paths_from_usages,
};
use editor::{ActiveTabStatus, EditorWorkspace, EditorWorkspaceEvent, VimStatus};
use find_panel::{FindPanel, FindPanelEvent, FindViewMode};
use keymap::{
    BuildCurrentProject, BuildSolution, CancelBuild, CleanSolution, CloseTab, DoubleShiftTracker,
    FileStructurePopup, FindUsages, FocusEditor, GoToClass, GoToDefinition, GoToFile, GoToSymbol,
    LocateCurrentFile, NavigateBack, NavigateForward, NextBuildError, OpenFolder, OpenMacroRules,
    OpenProject, PrevBuildError, RebuildSolution, RecentFiles, SaveFile, SearchEverywhere,
    ShortcutId, ShowIncomingCalls, ShowOutgoingCalls, ShowUsages, SwitchHeaderSource,
    ToggleBuildPanel, ToggleFindPanel, ToggleProblemsPanel, ToggleProjectPanel,
    ToggleStructurePanel, ToggleVimMode,
};
use nav_history::{NavHistory, NavLocation};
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

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        ArrowLeftRight,
        Box,
        Boxes,
        Braces,
        CheckCheck,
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
        Package,
        PhoneIncoming,
        PhoneOutgoing,
        Play,
        Rows2,
        SearchCode,
        SlidersHorizontal,
        SquareCheck,
        SquareFunction,
        Tag,
        Trash,
        Type,
        Variable
    ]
);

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

#[derive(Clone, Copy, PartialEq)]
enum LeftTool {
    Project,
    Changes,
    Structure,
}

#[derive(Clone, Copy, PartialEq)]
enum BottomTool {
    Find,
    Build,
    Problems,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolbarDropdown {
    ProjectMenu,
    SolutionPicker,
    BuildConfig,
    RunTarget,
    BuildActions,
}

enum RecentOpenOutcome {
    Opened {
        project: Project,
        plan: OpenPlan,
        recent_items: Vec<(RecentEntry, bool)>,
    },
    Missing(Vec<(RecentEntry, bool)>),
    Failed(std::io::Error),
}

#[derive(Clone, Copy, Debug)]
struct PendingBuild {
    action: BuildAction,
    only_current_project: bool,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
struct BreadcrumbItem {
    label: String,
    target: BreadcrumbTarget,
}

struct CloseConfirmState {
    focus_handle: FocusHandle,
    dirty_names: Vec<String>,
    selected_button: usize,
    saving: bool,
}

struct Workbench {
    focus_handle: FocusHandle,
    left: Option<LeftTool>,
    bottom: Option<BottomTool>,
    h_split: Entity<ResizableState>,
    v_split: Entity<ResizableState>,
    project_panel: Entity<ProjectPanel>,
    changes_panel: Entity<ChangesPanel>,
    structure_panel: Entity<StructurePanel>,
    find_panel: Entity<FindPanel>,
    build_panel: Entity<BuildPanel>,
    problems_panel: Entity<ProblemsPanel>,
    editor: Entity<EditorWorkspace>,
    quick_open: Option<Entity<QuickOpenModal>>,
    _quick_open_sub: Option<Subscription>,
    symbol_popup: Option<Entity<SymbolPopup>>,
    _symbol_popup_sub: Option<Subscription>,
    project: Option<Project>,
    project_generation: u64,
    open_request_generation: u64,
    solution: Option<Solution>,
    available_solutions: Vec<PathBuf>,
    selected_solution_path: Option<PathBuf>,
    solution_generation: u64,
    solution_reload_pending: bool,
    recent_items: Vec<(RecentEntry, bool)>,
    git_branch: Option<String>,
    selected_configuration: Option<String>,
    selected_run_target: Option<String>,
    toolbar_dropdown: Option<ToolbarDropdown>,
    vs_installs: Vec<VsInstall>,
    vs_scanned: bool,
    vs_scanning: bool,
    build_settings: BuildSettings,
    toolset_needs: ToolsetNeeds,
    active_build: Option<BuildHandle>,
    build_generation: u64,
    pending_build: Option<PendingBuild>,
    build_diagnostics: Vec<BuildDiagnostic>,
    _build_task: Option<Task<()>>,
    _build_tick_task: Option<Task<()>>,
    file_index: Option<Arc<FileIndex>>,
    indexing: bool,
    rescan_pending: bool,
    symbol_index: Option<SymbolIndex>,
    symbol_indexing: Option<(usize, usize)>,
    symbol_generation: u64,
    pending_symbol_updates: HashMap<PathBuf, bool>,
    symbol_update_pending: bool,
    macro_rules_path: Option<PathBuf>,
    macro_warnings: Vec<String>,
    outline_generation: u64,
    outline_last_file: Option<PathBuf>,
    outline_refresh_pending: bool,
    active_outline: Option<(PathBuf, Vec<OutlineItem>)>,
    outline_dirty: bool,
    goto_generation: u64,
    find_panel_generation: u64,
    usages_popup_generation: u64,
    usages_popup_exact_ready: bool,
    clangd: Option<Clangd>,
    clangd_phase: ClangdPhase,
    clangd_settings: ClangdSettings,
    clangd_binary: Option<ClangdBinary>,
    clangd_cdb: Option<CdbReport>,
    clangd_generation: u64,
    compdb_generation: u64,
    pch_refresh_running: bool,
    pch_refresh_queue: Vec<PathBuf>,
    perf: Option<perf::PerfRun>,
    project_installed_at: Option<Instant>,
    clangd_popover_open: bool,
    clangd_restart_pending: bool,
    clangd_started_for_project: bool,
    solution_loaded_for_clangd: bool,
    pending_clangd_sync: HashSet<PathBuf>,
    clangd_sync_pending: bool,
    last_prefetched_active: Option<PathBuf>,
    clangd_missing_includes: MissingIncludesState,
    _clangd_event_task: Option<Task<()>>,
    _clangd_download_task: Option<Task<()>>,
    nav_history: NavHistory,
    review_repo: Option<ReviewRepo>,
    changeset: Option<Arc<ChangeSet>>,
    diff_options: DiffOptions,
    review_refresh_pending: bool,
    last_review_refresh: Option<Instant>,
    review_pending: PendingScan,
    review_jobs: ReviewJobs,
    review_generation: u64,
    _watcher: Option<ProjectWatcher>,
    _watch_task: Option<Task<()>>,
    status_notice: Option<String>,
    status_notice_generation: u64,
    confirming_close: bool,
    close_confirm: Option<CloseConfirmState>,
    allow_close_confirmed: bool,
    double_shift: DoubleShiftTracker,
    vim_settings: VimSettings,
    vim_close_after_save: Option<PathBuf>,
    _subscriptions: Vec<Subscription>,
}

impl Workbench {
    fn new(initial_dir: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let h_split = cx.new(|_| ResizableState::default());
        let v_split = cx.new(|_| ResizableState::default());
        let project_panel = cx.new(ProjectPanel::new);
        let changes_panel = cx.new(ChangesPanel::new);
        let structure_panel = cx.new(StructurePanel::new);
        let find_panel = cx.new(|cx| FindPanel::new().with_list(list_nav::ListFocus::new(cx)));
        let build_panel = cx.new(BuildPanel::new);
        let problems_panel = cx.new(ProblemsPanel::new);
        let editor = cx.new(EditorWorkspace::new);

        let mut subscriptions = Vec::new();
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
                    if this.vim_close_after_save.as_ref() == Some(saved_path) {
                        this.vim_close_after_save = None;
                        this.editor
                            .update(cx, |ed, cx| ed.close_file_tab(saved_path, window, cx));
                    }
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
                    this.request_review_refresh(true, cx);
                }
                ChangesPanelEvent::DiffOptionsChanged(options) => {
                    this.apply_diff_options(*options, cx);
                }
            },
        ));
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
                BuildPanelEvent::OpenBuildSettings => {
                    this.open_build_settings(window, cx);
                }
            },
        ));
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

        let window_handle = window.window_handle();
        subscriptions.push(cx.observe_keystrokes(move |this, _, win, _| {
            if win.window_handle() != window_handle {
                return;
            }
            this.double_shift.on_keystroke();
        }));
        let weak_for_vim = cx.weak_entity();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != window_handle {
                return;
            }
            let _ = weak_for_vim.update(cx, |wb, cx| wb.on_vim_keystroke(event, window, cx));
        }));

        window.focus(&focus_handle, cx);

        let mut wb = Self {
            focus_handle,
            left: Some(LeftTool::Project),
            bottom: None,
            h_split,
            v_split,
            project_panel,
            changes_panel,
            structure_panel,
            find_panel,
            build_panel,
            problems_panel,
            editor,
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
            toolset_needs: ToolsetNeeds::default(),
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
            compdb_generation: 0,
            pch_refresh_running: false,
            pch_refresh_queue: Vec::new(),
            perf: perf::PerfRun::from_env(),
            project_installed_at: None,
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
            last_review_refresh: None,
            review_pending: PendingScan::default(),
            review_jobs: ReviewJobs::default(),
            review_generation: 0,
            _watcher: None,
            _watch_task: None,
            status_notice: None,
            status_notice_generation: 0,
            confirming_close: false,
            close_confirm: None,
            allow_close_confirmed: false,
            double_shift: DoubleShiftTracker::new(),
            vim_settings: VimSettings::default(),
            vim_close_after_save: None,
            _subscriptions: subscriptions,
        };

        let weak_wb = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak_wb
                .update(cx, |wb, cx| wb.handle_window_should_close(window, cx))
                .unwrap_or(true)
        });

        wb.start_vs_discovery(false, cx);
        wb.load_vim_settings(cx);
        if wb.perf.is_some() {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(8))
                        .await;
                    let keep_going = this
                        .update_in(cx, |wb, window, cx| wb.perf_tick(window, cx))
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }
            })
            .detach();
        }
        if let Some(path) = initial_dir {
            wb.load_recent_list_on_startup(false, window, cx);
            wb.open_path_with_plan(path, window, cx);
        } else {
            wb.load_recent_list_on_startup(true, window, cx);
        }

        wb
    }

    fn load_vim_settings(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let settings = cx
                .background_executor()
                .spawn(async move { VimSettings::load() })
                .await;
            let _ = this.update(cx, |wb, cx| {
                let enabled = settings.enabled;
                wb.vim_settings = settings;
                cx.set_global(list_nav::VimKeys(enabled));
                wb.editor
                    .update(cx, |ed, cx| ed.set_vim_enabled(enabled, cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn vim_enabled(&self) -> bool {
        self.vim_settings.enabled
    }

    fn on_toggle_vim_mode(&mut self, _: &ToggleVimMode, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_vim_mode(cx);
    }

    fn toggle_vim_mode(&mut self, cx: &mut Context<Self>) {
        self.toolbar_dropdown = None;
        let enabled = !self.vim_settings.enabled;
        self.vim_settings.enabled = enabled;
        cx.set_global(list_nav::VimKeys(enabled));
        self.editor
            .update(cx, |ed, cx| ed.set_vim_enabled(enabled, cx));
        self.set_transient_notice(
            if enabled {
                "Vim 모드를 켰어요"
            } else {
                "Vim 모드를 껐어요"
            },
            cx,
        );
        let settings = self.vim_settings.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = settings.save();
            })
            .detach();
        cx.notify();
    }

    fn on_vim_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.vim_settings.enabled || self.close_confirm.is_some() {
            return;
        }
        if !self.editor.read(cx).vim_editor_focused(window, cx) {
            return;
        }
        let Some(key) = vim_ui::vim_key(&event.keystroke) else {
            return;
        };
        let result = self
            .editor
            .update(cx, |ed, cx| ed.handle_vim_key(key, window, cx));
        if result.handled {
            cx.stop_propagation();
        }
        for message in result.messages {
            self.set_transient_notice(message, cx);
        }
        for command in result.commands {
            self.run_vim_command(command, window, cx);
        }
        cx.notify();
    }

    fn run_vim_command(
        &mut self,
        command: IdeCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            IdeCommand::Save => self.on_save_file(&SaveFile, window, cx),
            IdeCommand::Close => {
                if self.editor.read(cx).active_tab_dirty() {
                    self.set_transient_notice(
                        "저장하지 않은 변경이 있어요. :wq 로 저장하고 닫거나 :q! 로 버리고 닫으세요",
                        cx,
                    );
                } else {
                    self.on_close_tab(&CloseTab, window, cx);
                }
            }
            IdeCommand::ForceClose => self.on_close_tab(&CloseTab, window, cx),
            IdeCommand::SaveAndClose => {
                let editor = self.editor.read(cx);
                let dirty_path = editor
                    .active_tab_dirty()
                    .then(|| editor.active_path().map(Path::to_path_buf))
                    .flatten();
                match dirty_path {
                    Some(path) => {
                        self.vim_close_after_save = Some(path);
                        self.on_save_file(&SaveFile, window, cx);
                    }
                    None => self.on_close_tab(&CloseTab, window, cx),
                }
            }
            IdeCommand::GoToDefinition => self.trigger_go_to_definition(None, window, cx),
            IdeCommand::NavigateBack => self.on_navigate_back(&NavigateBack, window, cx),
            IdeCommand::NavigateForward => {
                self.on_navigate_forward(&NavigateForward, window, cx);
            }
            IdeCommand::NextTab | IdeCommand::PrevTab => {}
        }
    }

    fn is_ime_composing(&self, cx: &App) -> bool {
        self.quick_open
            .as_ref()
            .is_some_and(|m| m.read(cx).is_composing(cx))
            || self.editor.read(cx).is_composing(cx)
    }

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

    fn prompt_close_with_unsaved(
        &mut self,
        dirty_names: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    fn confirm_close_without_saving(&mut self, cx: &mut Context<Self>) {
        if self.close_confirm.as_ref().is_some_and(|c| c.saving) {
            return;
        }
        self.quit_gracefully(cx);
    }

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
        self.project_installed_at = Some(Instant::now());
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
        if let Some(handle) = self.active_build.take() {
            cx.background_executor()
                .spawn(async move { handle.cancel() })
                .detach();
        }
        self.build_generation = self.build_generation.wrapping_add(1);
        self.build_settings = BuildSettings::default();
        self.toolset_needs = ToolsetNeeds::default();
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
        self.review_pending = PendingScan::default();
        self.review_jobs = ReviewJobs::default();
        self.review_generation = self.review_generation.wrapping_add(1);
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
        self.editor.update(cx, |ed, cx| {
            ed.reset_for_project(cx);
            ed.set_diff_options(self.diff_options, cx);
        });

        self.start_file_scan(project.clone(), generation, cx);
        self.start_solution_and_branch_load(project.clone(), generation, true, cx);
        self.start_symbol_index(project.clone(), generation, true, cx);
        self.request_review_refresh(true, cx);
        self.start_watcher(project, generation, window, cx);
        cx.notify();
    }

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
                        let toolset_needs = ToolsetNeeds::read(&root, &sln);
                        let vs_config = solution::last_vs_configuration(&root, &sln);
                        Some((sln, nodes, missing, toolset_needs, vs_config))
                    });
                    if let Some(index) = &symbol_index {
                        index.set_solution(sln_bundle.as_ref().map(|(sln, _, _, _, _)| sln));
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
                if let Some((sln, nodes, missing, toolset_needs, vs_config)) = sln_bundle {
                    wb.toolset_needs = toolset_needs;
                    if initial_load
                        && let Some(cfg) = saved_config
                        && sln.configurations.contains(&cfg)
                    {
                        wb.selected_configuration = Some(cfg);
                    }
                    if wb
                        .selected_configuration
                        .as_ref()
                        .is_none_or(|cur| !sln.configurations.contains(cur))
                    {
                        wb.selected_configuration = vs_config
                            .filter(|c| sln.configurations.contains(c))
                            .or_else(|| {
                                sln.configurations
                                    .iter()
                                    .find(|c| c.eq_ignore_ascii_case("Release|x64"))
                                    .or_else(|| sln.configurations.first())
                                    .cloned()
                            });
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
                    wb.toolset_needs = ToolsetNeeds::default();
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
                    wb.schedule_clangd_restart(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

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

    fn start_review_repo(&mut self, project: Project, project_gen: u64, cx: &mut Context<Self>) {
        self.review_pending.take_everything(Instant::now());
        self.review_generation = self.review_generation.wrapping_add(1);
        let review_gen = self.review_generation;
        self.changes_panel
            .update(cx, |p, cx| p.set_loading(true, cx));

        cx.spawn(async move |this, cx| {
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
                if wb.project_generation != project_gen {
                    return;
                }
                let ok = outcome.is_ok();
                if wb.review_generation != review_gen {
                    wb.finish_review_job(ok, cx);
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
                        eprintln!(
                            "[ide] 변경 기준점 초기화 실패 (다시 시도를 누를 때까지 멈춤): {e}"
                        );
                        wb.changes_panel
                            .update(cx, |p, cx| p.set_error(e.to_string(), cx));
                        cx.notify();
                    }
                }
                wb.finish_review_job(ok, cx);
            });
        })
        .detach();
    }

    fn schedule_review_refresh(&mut self, cx: &mut Context<Self>) {
        if self.review_refresh_pending || self.project.is_none() {
            return;
        }
        let wait = review_refresh_wait(self.last_review_refresh, Instant::now());
        if wait.is_zero() {
            self.last_review_refresh = Some(Instant::now());
            self.request_review_refresh(false, cx);
            return;
        }
        self.review_refresh_pending = true;
        let project_gen = self.project_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                wb.review_refresh_pending = false;
                wb.last_review_refresh = Some(Instant::now());
                wb.request_review_refresh(false, cx);
            });
        })
        .detach();
    }

    fn note_review_path(&mut self, root: &std::path::Path, path: &std::path::Path) {
        let abs = project_tree::resolve_path(root, path);
        match abs.strip_prefix(root) {
            Ok(rel) => self.review_pending.note(rel),
            Err(_) => self.review_pending.note_everything(),
        }
    }

    fn request_review_refresh(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.project.is_none() {
            return;
        }
        if manual {
            self.review_pending.note_everything();
        }
        if self.review_jobs.request(manual) {
            self.run_review_job(cx);
        }
    }

    fn finish_review_job(&mut self, ok: bool, cx: &mut Context<Self>) {
        if !ok {
            self.review_pending.note_everything();
        }
        if self.review_jobs.finish(ok) {
            self.run_review_job(cx);
        }
    }

    fn run_review_job(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            self.review_jobs = ReviewJobs::default();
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
        let scope = self.review_pending.take(started);
        let scope_label = match &scope {
            ScanScope::Everything => "전체".to_string(),
            ScanScope::Paths(paths) => format!("바뀐 곳 {}개", paths.len()),
        };
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let changeset = repo.changes_in(&scope)?;
                    let issues = buildfiles::check(&project, &changeset);
                    Ok::<_, ide_core::review::ReviewError>((changeset, issues))
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen {
                    return;
                }
                let ok = outcome.is_ok();
                if wb.review_generation != review_gen {
                    wb.finish_review_job(ok, cx);
                    return;
                }
                match outcome {
                    Ok((changeset, issues)) => {
                        eprintln!(
                            "[ide] 변경 목록 갱신: 파일 {}개 · 빌드 경고 {}개 ({}ms · {scope_label})",
                            changeset.files.len(),
                            issues.len(),
                            started.elapsed().as_millis()
                        );
                        wb.apply_review_result(changeset, issues, cx);
                    }
                    Err(e) => {
                        eprintln!("[ide] 변경 목록 갱신 실패 (다시 시도를 누를 때까지 멈춤): {e}");
                        wb.changes_panel
                            .update(cx, |p, cx| p.set_error(e.to_string(), cx));
                        cx.notify();
                    }
                }
                wb.finish_review_job(ok, cx);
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
        self.perf_note_changes(&changeset, cx);
        let arc = Arc::new(changeset.clone());
        self.changeset = Some(arc);
        self.changes_panel.update(cx, |panel, cx| {
            panel.set_result(changeset.clone(), issues.clone(), cx);
        });
        self.problems_panel.update(cx, |panel, cx| {
            panel.set_issues(issues, cx);
        });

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
            self.request_review_refresh(false, cx);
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
                        wb.review_jobs.failed = false;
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
            let event_path = event.path().as_path();
            self.note_review_path(root, event_path);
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
                        if symbols::is_cpp_file(&rel_buf) {
                            self.pending_symbol_updates.insert(rel_buf, true);
                        }
                    }
                    self.editor.update(cx, |ed, cx| {
                        ed.handle_external_change(&abs, window, cx);
                    });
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
                FileEvent::Rescan(_) => {
                    needs_rescan = true;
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

    fn start_symbol_index(
        &mut self,
        project: Project,
        project_gen: u64,
        reuse_cache: bool,
        cx: &mut Context<Self>,
    ) {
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
                    let report = |done: usize, total: usize| {
                        if done == 0
                            || done >= total
                            || last_sent.elapsed() >= Duration::from_millis(50)
                        {
                            progress_tx.send((done, total));
                            last_sent = Instant::now();
                        }
                    };
                    let reused = if reuse_cache {
                        index_for_bg.build_reusing_cache(report)
                    } else {
                        index_for_bg.build(report);
                        0
                    };
                    drop(progress_tx);
                    (
                        warnings,
                        index_for_bg.file_count(),
                        index_for_bg.symbol_count(),
                        reused,
                        started.elapsed().as_millis(),
                    )
                })
                .await;

            let current = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen || wb.symbol_generation != sym_gen {
                    return false;
                }
                let (warnings, files, syms, reused, took_ms) = outcome;
                eprintln!(
                    "[ide] 심볼 색인 완료: 파일 {files}개 · 심볼 {syms}개 ({took_ms}ms · 저장해 둔 것 {reused}개 재사용)"
                );
                wb.symbol_indexing = None;
                if let Some(run) = &mut wb.perf {
                    run.index_ready = true;
                }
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
                true
            });
            if !matches!(current, Ok(true)) {
                return;
            }
            let saved = cx
                .background_executor()
                .spawn(async move {
                    let started = Instant::now();
                    (index.save_cache(), started.elapsed().as_millis())
                })
                .await;
            match saved {
                (Ok(true), took_ms) => eprintln!("[ide] 심볼 색인 저장 ({took_ms}ms)"),
                (Ok(false), _) => {}
                (Err(e), _) => eprintln!("[ide] 심볼 색인 저장 실패: {e}"),
            }
        })
        .detach();
    }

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
        let Some(project) = self.project.clone() else {
            return;
        };
        self.note_review_path(project.root(), &saved_abs_path);
        self.schedule_review_refresh(cx);
        if symbols::is_cpp_file(&saved_abs_path) {
            self.schedule_pch_refresh(saved_abs_path.clone(), cx);
        }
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

    fn schedule_pch_refresh(&mut self, saved: PathBuf, cx: &mut Context<Self>) {
        let uses_pch = self.clangd_binary.as_ref().is_some_and(|b| b.pch)
            && self.clangd_cdb.as_ref().is_some_and(|c| c.pch_count > 0);
        if !uses_pch {
            return;
        }
        if !self.pch_refresh_queue.contains(&saved) {
            self.pch_refresh_queue.push(saved);
        }
        if !self.pch_refresh_running {
            self.run_pch_refresh(cx);
        }
    }

    fn run_pch_refresh(&mut self, cx: &mut Context<Self>) {
        let saved = std::mem::take(&mut self.pch_refresh_queue);
        let target = self
            .clangd_binary
            .as_ref()
            .filter(|b| b.pch)
            .map(|b| b.path.clone())
            .zip(self.clangd_cdb.as_ref().map(|c| c.dir.clone()));
        let Some((clangd_path, cdb_dir)) = target.filter(|_| !saved.is_empty()) else {
            return;
        };
        self.pch_refresh_running = true;
        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { compdb::refresh_pch_after_save(&cdb_dir, &clangd_path, &saved) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.pch_refresh_running = false;
                if result.rebuilt + result.failed > 0 {
                    eprintln!(
                        "[ide] 저장한 헤더로 미리 컴파일된 헤더 다시 만들기: {}개, 실패 {}개 ({}ms)",
                        result.rebuilt,
                        result.failed,
                        started.elapsed().as_millis()
                    );
                }
                if !wb.pch_refresh_queue.is_empty() {
                    wb.run_pch_refresh(cx);
                }
            });
        })
        .detach();
    }

    fn perf_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(run) = self.perf.as_ref() else {
            return false;
        };
        let clock = run.clock.clone();
        let edit = run.edit;
        let recorded = run.recorded_frames();
        let next = match run.step.clone() {
            perf::Step::WaitIndex => match (run.index_ready, &self.project, &self.file_index) {
                (true, Some(project), Some(files)) => {
                    let root = project.root().to_path_buf();
                    let files = files.paths().to_vec();
                    cx.spawn(async move |this, cx| {
                        let found = cx
                            .background_executor()
                            .spawn(async move { perf::largest_cpp_file(&root, &files) })
                            .await;
                        let _ = this.update(cx, |wb, _| {
                            let Some(run) = wb.perf.as_mut() else {
                                return;
                            };
                            run.step = match found {
                                Some((path, len)) => {
                                    eprintln!(
                                        "[ide] 측정: 가장 큰 C/C++ 파일 {} ({} KB)",
                                        path.display(),
                                        len / 1024
                                    );
                                    perf::Step::Opening { path, ticks: 0 }
                                }
                                None => perf::Step::Finishing { ticks: 0 },
                            };
                        });
                    })
                    .detach();
                    perf::Step::FindingFile
                }
                _ => perf::Step::WaitIndex,
            },
            perf::Step::FindingFile => return true,
            perf::Step::Opening { path, ticks } => {
                if ticks == 0 {
                    let root = self.project.as_ref().map(|p| p.root().to_path_buf());
                    let open_path = path.clone();
                    self.editor.update(cx, |e, cx| {
                        e.open_file_at_line(open_path, root, None, window, cx);
                    });
                }
                let opened = self.editor.read(cx).active_file_path() == Some(path.as_path());
                if opened && ticks >= perf::SETTLE_TICKS {
                    clock.borrow_mut().start_recording();
                    perf::Step::Scrolling { ticks: 0 }
                } else {
                    perf::Step::Opening {
                        path,
                        ticks: ticks + 1,
                    }
                }
            }
            perf::Step::Scrolling { ticks } => {
                self.editor.update(cx, |e, cx| {
                    e.scroll_active_file_down(perf::SCROLL_STEP_PX, cx)
                });
                if recorded >= perf::SCROLL_FRAMES || ticks >= perf::SCROLL_FRAMES as u32 * 3 {
                    let samples = clock.borrow_mut().stop_recording();
                    match perf::frame_stats(&samples) {
                        Some(s) => eprintln!(
                            "[ide] 측정: 스크롤 프레임 {}개 · 평균 {:.2}ms · 중간 {:.2}ms · p99 {:.2}ms · 최대 {:.2}ms",
                            s.count, s.mean, s.p50, s.p99, s.max
                        ),
                        None => eprintln!("[ide] 측정: 스크롤 프레임을 재지 못했어요"),
                    }
                    clock.borrow_mut().start_recording();
                    perf::Step::Typing {
                        typed: 0,
                        took_ms: Vec::new(),
                    }
                } else {
                    perf::Step::Scrolling { ticks: ticks + 1 }
                }
            }
            perf::Step::Typing { typed, mut took_ms } => {
                if typed < perf::TYPED_CHARS {
                    let started = Instant::now();
                    self.editor
                        .update(cx, |e, cx| e.type_into_active_file("x", window, cx));
                    took_ms.push(started.elapsed().as_secs_f64() * 1000.0);
                    perf::Step::Typing {
                        typed: typed + 1,
                        took_ms,
                    }
                } else {
                    let frames = clock.borrow_mut().stop_recording();
                    if let (Some(e), Some(f)) =
                        (perf::frame_stats(&took_ms), perf::frame_stats(&frames))
                    {
                        eprintln!(
                            "[ide] 측정: 글자 입력 {}번 · 입력 처리 중간 {:.2}ms · p99 {:.2}ms · 최대 {:.2}ms · 프레임 p99 {:.2}ms · 최대 {:.2}ms",
                            e.count, e.p50, e.p99, e.max, f.p99, f.max
                        );
                    }
                    if edit {
                        self.perf_write_probe(cx);
                        perf::Step::Editing {
                            written: None,
                            ticks: 0,
                        }
                    } else {
                        perf::Step::Finishing { ticks: 0 }
                    }
                }
            }
            perf::Step::Editing { written, ticks } => {
                if ticks > 1250 {
                    eprintln!("[ide] 측정: 10초 안에 변경 목록에 반영되지 않았어요");
                    self.perf_remove_probe(cx);
                    perf::Step::Finishing { ticks: 0 }
                } else {
                    perf::Step::Editing {
                        written,
                        ticks: ticks + 1,
                    }
                }
            }
            perf::Step::Finishing { ticks } => {
                if ticks >= perf::SETTLE_TICKS * 2 {
                    self.perf = None;
                    self.quit_gracefully(cx);
                    return false;
                }
                perf::Step::Finishing { ticks: ticks + 1 }
            }
        };
        if let Some(run) = self.perf.as_mut() {
            run.step = next;
        }
        true
    }

    fn perf_write_probe(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let path = project.root().join(perf::PROBE_FILE);
        cx.spawn(async move |this, cx| {
            let written = cx
                .background_executor()
                .spawn(async move {
                    let at = Instant::now();
                    std::fs::write(
                        &path,
                        "int IdePerfProbe(int value) {\n    return value + 1;\n}\n",
                    )
                    .ok()
                    .map(|_| at)
                })
                .await;
            let _ = this.update(cx, |wb, _| {
                if let Some(run) = wb.perf.as_mut()
                    && let perf::Step::Editing { ticks, .. } = run.step
                {
                    run.step = perf::Step::Editing { written, ticks };
                }
            });
        })
        .detach();
    }

    fn perf_remove_probe(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let path = project.root().join(perf::PROBE_FILE);
        cx.background_executor()
            .spawn(async move {
                let _ = std::fs::remove_file(path);
            })
            .detach();
    }

    fn perf_note_changes(&mut self, changeset: &ChangeSet, cx: &mut Context<Self>) {
        let Some(run) = self.perf.as_mut() else {
            return;
        };
        let perf::Step::Editing {
            written: Some(at), ..
        } = run.step
        else {
            return;
        };
        if !changeset
            .files
            .iter()
            .any(|f| f.path == Path::new(perf::PROBE_FILE))
        {
            return;
        }
        eprintln!(
            "[ide] 측정: 파일 저장 → 변경 목록 반영 {}ms",
            at.elapsed().as_millis()
        );
        run.step = perf::Step::Finishing { ticks: 0 };
        self.perf_remove_probe(cx);
    }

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

    fn reload_macro_rules_and_rebuild(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        self.set_transient_notice("매크로 규칙을 반영해 심볼을 다시 색인해요…", cx);
        self.start_symbol_index(project, project_gen, false, cx);
    }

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

    fn maybe_start_clangd_when_ready(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none()
            || !self.solution_loaded_for_clangd
            || !self.vs_scanned
            || self.clangd_started_for_project
        {
            return;
        }
        self.clangd_started_for_project = true;
        self.launch_clangd_reusing(true, cx);
    }

    fn active_configuration(&self) -> Option<&str> {
        self.selected_configuration
            .as_deref()
            .or(self.build_settings.configuration.as_deref())
            .or_else(|| {
                self.solution
                    .as_ref()?
                    .configurations
                    .first()
                    .map(String::as_str)
            })
    }

    fn required_toolsets(&self) -> &[String] {
        self.active_configuration()
            .map(|c| self.toolset_needs.for_configuration(c))
            .unwrap_or_default()
    }

    fn effective_build_settings_for_compdb(&self) -> BuildSettings {
        let mut settings = self.build_settings.clone();
        if self.selected_configuration.is_some() {
            settings.configuration = self.selected_configuration.clone();
        }
        settings
    }

    fn launch_clangd(&mut self, cx: &mut Context<Self>) {
        self.launch_clangd_reusing(false, cx);
    }

    fn launch_clangd_reusing(&mut self, reuse_previous_commands: bool, cx: &mut Context<Self>) {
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

        self.compdb_generation = self.compdb_generation.wrapping_add(1);
        let reuse_previous_commands = reuse_previous_commands && self.solution.is_some();
        let solution = self.solution.clone();
        let vs = select_vs_for_build(
            &self.vs_installs,
            self.required_toolsets(),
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
                    let pch_clangd = binary.pch.then_some(binary.path.as_path());
                    let previous = reuse_previous_commands
                        .then(|| compdb::previous(&root, pch_clangd))
                        .flatten();
                    let cdb = match previous {
                        Some(report) => report,
                        None => {
                            let req = CdbRequest {
                                root: &root,
                                solution: solution.as_ref(),
                                vs: vs.as_ref(),
                                settings: &build_settings,
                                pch_clangd,
                            };
                            match compdb::generate(&req) {
                                Ok(report) => report,
                                Err(err) => {
                                    return LaunchOutcome::CompdbFailed {
                                        settings,
                                        binary,
                                        error: err.to_string(),
                                    };
                                }
                            }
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
                        let reused = matches!(cdb.source, CdbSource::Previous);
                        wb.clangd_settings = settings;
                        wb.clangd_binary = Some(binary);
                        wb.clangd_cdb = Some(cdb);
                        wb.clangd = Some(clangd.clone());
                        wb.clangd_phase = ClangdPhase::Starting;
                        for (path, text) in wb.editor.read(cx).open_cpp_tab_buffers(cx) {
                            clangd.did_change(&path, &text);
                        }
                        wb.last_prefetched_active = None;
                        wb.prefetch_counterparts_for_active_tab(cx);
                        wb.start_clangd_event_loop(project_gen, clangd_gen, rx, cx);
                        if reused {
                            wb.refresh_commands_after_reuse(cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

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
                        let mut can_answer = false;
                        for ev in batch {
                            match ev {
                                ClangdEvent::Ready => {
                                    can_answer = true;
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
                                    can_answer = true;
                                    wb.clangd_phase = ClangdPhase::Ready;
                                    if let Some(at) = wb.project_installed_at.take() {
                                        eprintln!(
                                            "[ide] 정밀 탐색 준비: 프로젝트를 연 뒤 {}ms",
                                            at.elapsed().as_millis()
                                        );
                                    }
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
                        if can_answer && wb.clangd_phase.is_active() {
                            wb.retry_find_waiting_for_clangd(cx);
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

    fn refresh_commands_after_reuse(&mut self, cx: &mut Context<Self>) {
        let Some(binary) = self.clangd.as_ref().map(|c| c.binary().clone()) else {
            return;
        };
        let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) else {
            return;
        };
        let project_gen = self.project_generation;
        let clangd_gen = self.clangd_generation;
        self.compdb_generation = self.compdb_generation.wrapping_add(1);
        let compdb_gen = self.compdb_generation;
        let solution = self.solution.clone();
        let vs = select_vs_for_build(
            &self.vs_installs,
            self.required_toolsets(),
            self.build_settings.toolset_override.as_deref(),
        )
        .cloned();
        let build_settings = self.effective_build_settings_for_compdb();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let req = CdbRequest {
                        root: &root,
                        solution: solution.as_ref(),
                        vs: vs.as_ref(),
                        settings: &build_settings,
                        pch_clangd: binary.pch.then_some(binary.path.as_path()),
                    };
                    compdb::generate(&req)
                })
                .await;

            let _ = this.update(cx, |wb, cx| {
                if wb.project_generation != project_gen
                    || wb.clangd_generation != clangd_gen
                    || wb.compdb_generation != compdb_gen
                {
                    return;
                }
                match result {
                    Ok(cdb) => {
                        eprintln!(
                            "[ide] 컴파일 명령 새로 만듦: {} ({}개 파일, {})",
                            cdb.source.label(),
                            cdb.file_count,
                            if cdb.unchanged {
                                "지난번과 같음"
                            } else {
                                "바뀌어 clangd 다시 시작"
                            }
                        );
                        if let Some(notice) = format_failed_projects_notice(&cdb.failed_projects) {
                            wb.set_transient_notice(notice, cx);
                        }
                        if !cdb.unchanged
                            && let Some(clangd) = wb.clangd.clone()
                        {
                            let next = cdb.clone();
                            cx.background_executor()
                                .spawn(async move { clangd.restart(next) })
                                .detach();
                            wb.clangd_missing_includes.clear_active();
                            wb.sync_missing_includes_to_editor(cx);
                            wb.clangd_phase = ClangdPhase::Starting;
                        }
                        wb.clangd_cdb = Some(cdb);
                    }
                    Err(err) => {
                        eprintln!("[ide] 컴파일 명령 새로 만들기 실패: {err}");
                        wb.set_transient_notice(
                            format!("컴파일 명령을 새로 만들지 못해 지난번 것으로 탐색해요: {err}"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn restart_clangd_with_fresh_compdb(&mut self, cx: &mut Context<Self>) {
        if self.clangd_settings.disabled {
            return;
        }
        self.compdb_generation = self.compdb_generation.wrapping_add(1);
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
            self.required_toolsets(),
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
                    let binary = clangd.binary();
                    let req = CdbRequest {
                        root: &root,
                        solution: solution.as_ref(),
                        vs: vs.as_ref(),
                        settings: &build_settings,
                        pch_clangd: binary.pch.then_some(binary.path.as_path()),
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

    fn continue_build_after_vs(&mut self, req: PendingBuild, cx: &mut Context<Self>) {
        let (Some(project), Some(sln)) = (self.project.clone(), self.solution.clone()) else {
            return;
        };
        let Some(vs) = select_vs_for_build(
            &self.vs_installs,
            self.required_toolsets(),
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

        if self.build_settings.toolset_override.is_none() {
            let missing = build::missing_toolsets(self.required_toolsets(), &vs);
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
            .active_configuration()
            .unwrap_or("Debug|x64")
            .to_string();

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
        self.toggle_bottom_tool(BottomTool::Build, window, cx);
    }

    fn on_toggle_problems_panel(
        &mut self,
        _: &ToggleProblemsPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_bottom_tool(BottomTool::Problems, window, cx);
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

    fn is_structure_visible(&self, cx: &App) -> bool {
        self.left == Some(LeftTool::Structure)
            || self
                .quick_open
                .as_ref()
                .is_some_and(|m| m.read(cx).mode() == QuickOpenMode::FileStructure)
    }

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

    fn run_outgoing_calls(
        &mut self,
        target: Symbol,
        resolved_qpos: (PathBuf, u32, u32),
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.symbol_index.clone() else {
            return;
        };
        let project_gen = self.project_generation;
        let scope = self.find_panel.read(cx).usage_scope();
        self.flush_clangd_sync_for_path(&resolved_qpos.0, cx);
        let active_clangd = self
            .clangd
            .as_ref()
            .filter(|_| self.clangd_phase.is_active())
            .cloned();
        self.find_panel_generation = self.find_panel_generation.wrapping_add(1);
        let panel_gen = self.find_panel_generation;
        let Some(clangd) = active_clangd else {
            let message = self.clangd_phase.unavailable_message();
            self.find_panel.update(cx, |p, cx| {
                p.set_waiting_for_clangd(
                    target,
                    resolved_qpos,
                    FindViewMode::OutgoingCalls,
                    message,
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
                if wb.project_generation != project_gen || wb.find_panel_generation != panel_gen {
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
                        let message = wb.clangd_phase.unavailable_message();
                        wb.find_panel.update(cx, |p, cx| {
                            p.set_waiting_for_clangd(
                                target,
                                qpos_for_ui,
                                FindViewMode::OutgoingCalls,
                                message,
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
    }

    fn retry_find_waiting_for_clangd(&mut self, cx: &mut Context<Self>) {
        let Some((target, query_pos)) = self.find_panel.update(cx, |p, _| p.take_clangd_retry())
        else {
            return;
        };
        self.run_outgoing_calls(target, query_pos, cx);
    }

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
        if follow_up == UsageFollowUp::OutgoingCalls {
            self.bottom = Some(BottomTool::Find);
            self.run_outgoing_calls(target, resolved_qpos, cx);
            return;
        }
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
                        QuickCommand::ToggleVimMode => {
                            this.toggle_vim_mode(cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_left_tool(LeftTool::Project, window, cx);
    }

    fn left_tool_focus(&self, tool: LeftTool, cx: &App) -> FocusHandle {
        match tool {
            LeftTool::Project => self.project_panel.read(cx).focus_handle(),
            LeftTool::Changes => self.changes_panel.read(cx).focus_handle(),
            LeftTool::Structure => self.structure_panel.read(cx).focus_handle(),
        }
    }

    fn bottom_tool_focus(&self, tool: BottomTool, cx: &App) -> Option<FocusHandle> {
        match tool {
            BottomTool::Find => self.find_panel.read(cx).focus_handle(),
            BottomTool::Build => Some(self.build_panel.read(cx).focus_handle()),
            BottomTool::Problems => Some(self.problems_panel.read(cx).focus_handle()),
        }
    }

    fn toggle_left_tool(&mut self, tool: LeftTool, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.left_tool_focus(tool, cx);
        if self.left == Some(tool) && !handle.contains_focused(window, cx) {
            window.focus(&handle, cx);
        } else {
            self.left = toggle(self.left, tool);
            if self.left == Some(tool) {
                if tool == LeftTool::Structure {
                    self.sync_structure_for_active_tab(cx);
                }
                window.focus(&handle, cx);
            } else {
                let editor = self.default_focus_handle(cx);
                window.focus(&editor, cx);
            }
        }
        cx.notify();
    }

    fn toggle_bottom_tool(
        &mut self,
        tool: BottomTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self.bottom_tool_focus(tool, cx);
        let focused = handle
            .as_ref()
            .is_some_and(|h| h.contains_focused(window, cx));
        if self.bottom == Some(tool) && !focused {
            if let Some(handle) = &handle {
                window.focus(handle, cx);
            }
        } else {
            self.bottom = toggle(self.bottom, tool);
            if self.bottom == Some(tool) {
                if let Some(handle) = &handle {
                    window.focus(handle, cx);
                }
            } else {
                let editor = self.default_focus_handle(cx);
                window.focus(&editor, cx);
            }
        }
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_left_tool(LeftTool::Structure, window, cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_bottom_tool(BottomTool::Find, window, cx);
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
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

    fn toolbar_dropdown_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let kind = self.toolbar_dropdown?;
        if kind == ToolbarDropdown::ProjectMenu {
            let vim_on = self.vim_enabled();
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
                            .child(
                                div()
                                    .id("project-menu-vim")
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
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_vim_mode(cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Icon::new(IconName::SquareTerminal)
                                                    .size_3p5()
                                                    .text_color(rgb(MUTED)),
                                            )
                                            .child("Vim 모드"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(if vim_on { SUCCESS } else { MUTED }))
                                            .child(if vim_on { "켜짐" } else { "꺼짐" }),
                                    ),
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
                    cx.listener(move |this, _, window, cx| {
                        this.left = toggle(this.left, tool);
                        if this.left == Some(LeftTool::Structure) {
                            this.sync_structure_for_active_tab(cx);
                        }
                        if this.left == Some(tool) {
                            let handle = this.left_tool_focus(tool, cx);
                            window.focus(&handle, cx);
                        }
                        cx.notify();
                    }),
                )
            }))
            .child(div().flex_1())
            .children(bottom.map(|(tool, icon, id, label, badge)| {
                stripe_button(id, icon, label, self.bottom == Some(tool), badge).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.bottom = toggle(this.bottom, tool);
                        if this.bottom == Some(tool)
                            && let Some(handle) = this.bottom_tool_focus(tool, cx)
                        {
                            window.focus(&handle, cx);
                        }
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
        let has_symbol = symbol_progress.is_some();
        let has_clangd = clangd_view.is_some();
        let has_tab = tab_status.is_some();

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
        let vim_status = self.editor.read(cx).vim_status();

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
            .when_some(vim_status, |d, status| d.child(vim_status_segment(status)))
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
                .when(has_symbol || has_clangd || has_tab, |d| {
                    d.child(status_separator())
                })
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
                .when(has_clangd || has_tab, |d| d.child(status_separator()))
            })
            .when_some(clangd_view, |d, view| {
                let tip = view.tooltip.clone();
                let popover_open = self.clangd_popover_open;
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
                    .when(!popover_open, |s| {
                        s.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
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
                    .when(has_tab, |d| d.child(status_separator()))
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
                    ),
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
                    }),
            })
    }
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
        let frame_clock = self.perf.as_ref().map(|run| {
            run.clock.borrow_mut().frame_started();
            run.clock.clone()
        });
        let left_visible = self.left.is_some();
        let bottom_visible = self.bottom.is_some();
        let gap = px(ISLAND_GAP);
        let handle_renderer = island_resize_handle();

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
            .on_action(cx.listener(Self::on_toggle_vim_mode))
            .on_action(cx.listener(Self::on_close_tab))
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
                    .child(div().flex_1().min_w_0().h_full().child(main_split)),
            )
            .child(self.status_bar(cx))
            .when_some(toolbar_dropdown, |d, menu| d.child(menu))
            .when_some(clangd_popover, |d, pop| d.child(pop))
            .when_some(self.quick_open.clone(), |d, modal| d.child(modal))
            .when_some(self.symbol_popup.clone(), |d, popup| d.child(popup))
            .when_some(close_confirm, |d, modal| d.child(modal))
            .when_some(frame_clock, |d, clock| {
                d.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, _, _| clock.borrow_mut().frame_painted(),
                    )
                    .absolute()
                    .size_0(),
                )
            })
    }
}

fn status_separator() -> Div {
    div().flex_shrink_0().text_color(rgb(SUBTLE)).child("|")
}

fn follow_up_for_find_mode(mode: FindViewMode) -> UsageFollowUp {
    match mode {
        FindViewMode::Usages => UsageFollowUp::FindPanelUsages,
        FindViewMode::IncomingCalls => UsageFollowUp::IncomingCalls,
        FindViewMode::OutgoingCalls => UsageFollowUp::OutgoingCalls,
    }
}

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

fn toggle<T: PartialEq>(current: Option<T>, clicked: T) -> Option<T> {
    if current.as_ref() == Some(&clicked) {
        None
    } else {
        Some(clicked)
    }
}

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

fn format_build_config(raw: &str) -> String {
    if let Some((cfg, plat)) = raw.split_once('|') {
        format!("{} | {}", cfg.trim(), plat.trim())
    } else {
        raw.to_string()
    }
}

fn is_solution_related_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.ends_with(".sln") || lower.ends_with(".vcxproj") || lower.ends_with(".vcxproj.filters")
}

const REVIEW_REFRESH_GAP: Duration = Duration::from_millis(300);

fn review_refresh_wait(last: Option<Instant>, now: Instant) -> Duration {
    last.map(|t| REVIEW_REFRESH_GAP.saturating_sub(now.saturating_duration_since(t)))
        .unwrap_or_default()
}

#[derive(Debug, Default)]
struct ReviewJobs {
    running: bool,
    again: bool,
    failed: bool,
}

impl ReviewJobs {
    fn request(&mut self, manual: bool) -> bool {
        if manual {
            self.failed = false;
        }
        if self.failed {
            return false;
        }
        if self.running {
            self.again = true;
            return false;
        }
        self.running = true;
        true
    }

    fn finish(&mut self, ok: bool) -> bool {
        self.failed = !ok;
        let again = std::mem::take(&mut self.again) && ok;
        self.running = again;
        again
    }
}

fn is_git_head_path(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/");
    norm.ends_with("/.git/HEAD") || norm == ".git/HEAD"
}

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
        out.push((scope.clone(), func.line, func.col));
    }
    if let Some(func) = enclosing_func {
        out.push((func.name.clone(), func.line, func.col));
    }
    out
}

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

fn folder_dialog_options() -> PathPromptOptions {
    PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("폴더 열기".into()),
    }
}

fn solution_stem_name(rel_path: &Path) -> String {
    rel_path
        .file_stem()
        .or_else(|| rel_path.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel_path.display().to_string())
}

fn window_title_for(project: &Project, solution_path: Option<&Path>) -> String {
    let title = solution_path
        .map(solution_stem_name)
        .unwrap_or_else(|| project.name());
    format!("{title} — IDE (가칭)")
}

fn format_open_error(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::InvalidInput => "폴더나 솔루션(.sln)을 골라 주세요".to_string(),
        std::io::ErrorKind::NotFound => "폴더나 파일을 찾지 못했어요".to_string(),
        _ => format!("열기 실패: {err}"),
    }
}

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

fn is_build_settings_path(saved: &Path, project_root: &Path) -> bool {
    let expected = project_root.join(build::SETTINGS_FILE);
    paths_match(saved, &expected)
}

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

fn collect_available_toolsets(installs: &[VsInstall]) -> Vec<String> {
    let mut out = Vec::new();
    for vs in installs {
        for ts in &vs.toolsets {
            if !out.iter().any(|e: &String| e.eq_ignore_ascii_case(ts)) {
                out.push(ts.clone());
            }
        }
    }
    out.sort_by(|a, b| {
        let ver = |s: &str| s.trim_start_matches(['v', 'V']).parse::<u32>().unwrap_or(0);
        ver(b).cmp(&ver(a)).then_with(|| a.cmp(b))
    });
    out
}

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

fn vim_status_segment(status: VimStatus) -> impl IntoElement {
    let (fg, bg) = match status.mode {
        VimMode::Normal => (TEXT, SELECTED_INACTIVE_BG),
        VimMode::Insert => (TEXT, ACCENT),
        VimMode::Visual | VimMode::VisualLine => (EDITOR_BG, BUILD_WARNING),
    };
    let typed = status
        .command_line
        .or_else(|| (!status.pending.is_empty()).then_some(status.pending));
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .px_1p5()
                .rounded(px(4.))
                .bg(rgb(bg))
                .text_color(rgb(fg))
                .child(format!("VIM · {}", status.mode.label())),
        )
        .when_some(typed, |d, typed| {
            d.child(
                div()
                    .font_family(EDITOR_FONT_FAMILY)
                    .text_color(rgb(TEXT))
                    .child(typed),
            )
        })
}

#[cfg(target_os = "macos")]
actions!(ide_app_menu, [Quit]);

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
            MenuItem::separator(),
            MenuItem::action("Vim 모드 켜기/끄기", ToggleVimMode),
        ]),
    ]
}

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
    let initial_dir = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            keymap::init(cx);
            theme::load_embedded_fonts(cx);
            theme::apply(cx);
            syntax::register_cpp();
            editor_folding::prepare_highlighter("cpp");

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
                window_min_size: Some(size(px(900.), px(520.))),
                ..TitleBar::window_options()
            };
            #[cfg(target_os = "macos")]
            if let Some(titlebar) = options.titlebar.as_mut() {
                titlebar.traffic_light_position = Some(point(px(14.), px(15.)));
            }
            let (window_handle, workbench) = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("IDE (가칭)");
                cx.new(|cx| Workbench::new(initial_dir, window, cx))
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
        AppAssets, NavLocation, REVIEW_REFRESH_GAP, ReviewJobs, find_enclosing_breadcrumbs,
        format_build_config, is_git_head_path, is_macro_rules_path, is_solution_related_path,
        project_initials, review_refresh_wait, should_apply_cursor_request,
    };

    #[test]
    fn review_jobs_run_one_at_a_time_and_stop_after_failure() {
        let mut jobs = ReviewJobs::default();
        assert!(jobs.request(false));
        assert!(!jobs.request(false));
        assert!(!jobs.request(true));
        assert!(jobs.finish(true));
        assert!(!jobs.finish(true));

        assert!(jobs.request(false));
        assert!(!jobs.request(false));
        assert!(!jobs.finish(false));
        assert!(!jobs.request(false));
        assert!(!jobs.request(false));
        assert!(jobs.request(true));
        assert!(!jobs.finish(true));
        assert!(jobs.request(false));
    }

    #[test]
    fn review_refresh_runs_at_once_after_quiet_and_waits_out_the_gap_otherwise() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        assert_eq!(review_refresh_wait(None, now), Duration::ZERO);
        assert_eq!(
            review_refresh_wait(Some(now - REVIEW_REFRESH_GAP * 2), now),
            Duration::ZERO
        );
        assert_eq!(
            review_refresh_wait(Some(now - Duration::from_millis(100)), now),
            REVIEW_REFRESH_GAP - Duration::from_millis(100)
        );
        assert_eq!(review_refresh_wait(Some(now), now), REVIEW_REFRESH_GAP);
    }

    #[test]
    fn all_used_icons_load_from_app_assets() {
        let used = [
            IconName::ArrowDown,
            IconName::ArrowLeft,
            IconName::ArrowLeftRight,
            IconName::ArrowRight,
            IconName::ArrowUp,
            IconName::Box,
            IconName::Boxes,
            IconName::Braces,
            IconName::Check,
            IconName::CheckCheck,
            IconName::ChevronDown,
            IconName::ChevronRight,
            IconName::CircleAlert,
            IconName::CircleCheck,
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
            IconName::Package,
            IconName::PanelBottomOpen,
            IconName::PhoneIncoming,
            IconName::PhoneOutgoing,
            IconName::Play,
            IconName::RefreshCw,
            IconName::Rows2,
            IconName::Search,
            IconName::SearchCode,
            IconName::SlidersHorizontal,
            IconName::Square,
            IconName::SquareCheck,
            IconName::SquareFunction,
            IconName::Tag,
            IconName::Trash,
            IconName::TriangleAlert,
            IconName::Type,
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
        assert!(!should_apply_cursor_request(
            1,
            1,
            5,
            6,
            Some(&origin),
            Some(&origin),
            false
        ));
        assert!(!should_apply_cursor_request(
            1,
            1,
            5,
            5,
            Some(&origin),
            Some(&moved),
            false
        ));
        assert!(!should_apply_cursor_request(
            1,
            1,
            5,
            5,
            Some(&origin),
            Some(&diff),
            false
        ));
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

        let project_usages = index.usages_in(&target, UsageScope::Project);
        assert!(
            project_usages
                .items
                .iter()
                .all(|u| !u.path.to_string_lossy().contains("ThirdParty"))
        );
        assert_eq!(index.library_files_mentioning(&target), 1);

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

        let chosen = select_vs_for_build(&installs, &["v143".into()], None).unwrap();
        assert_eq!(chosen.name, vs2022.name);

        let chosen_override =
            select_vs_for_build(&installs, &["v143".into()], Some("v145")).unwrap();
        assert_eq!(chosen_override.name, vs2026.name);

        assert_eq!(
            collect_available_toolsets(&installs),
            vec!["v145", "v143", "v142"]
        );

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

        let mac = open_dialog_options_for_os(true);
        assert!(mac.files && mac.directories && !mac.multiple);
        let win = open_dialog_options_for_os(false);
        assert!(win.files && !win.directories && !win.multiple);
        let folder = folder_dialog_options();
        assert!(!folder.files && folder.directories && !folder.multiple);

        assert_eq!(
            format_open_error(&std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a sln"
            )),
            "폴더나 솔루션(.sln)을 골라 주세요"
        );
        assert_eq!(solution_stem_name(Path::new("Server/Game.sln")), "Game");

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

        let (reloaded_list, reloaded_chosen) =
            resolve_solution_for_reload(&plan_game.root, Some(Path::new("Tools/Tools.sln")), None);
        assert_eq!(reloaded_list.len(), 2);
        assert_eq!(
            reloaded_chosen.as_deref(),
            Some(Path::new("Tools/Tools.sln"))
        );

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

        assert_eq!(close_decision(false, false, 0), CloseDecision::CloseNow);
        assert_eq!(close_decision(false, false, 2), CloseDecision::Prompt);
        assert_eq!(
            close_decision(false, true, 2),
            CloseDecision::IgnoreAlreadyConfirming
        );
        assert_eq!(
            close_decision(false, true, 0),
            CloseDecision::IgnoreAlreadyConfirming
        );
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
                    None,
                    Some(("Vim 모드 켜기/끄기", None)),
                ]
        );
    }
}
