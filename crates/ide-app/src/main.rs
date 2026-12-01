// Windows 배포 빌드에서는 콘솔 창 없이 GUI 앱으로 실행한다. (디버그 빌드는 로그를 보려고 콘솔 유지)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! IDE 작업 창. 배치는 Rider New UI를 따른다 (docs/plan.md 3-8):
//! 위 툴바 / 왼쪽·오른쪽 도구 창 막대 / 크기 조절 가능한 도구 창 / 가운데 에디터 / 아래 도구 창 / 상태바.

mod agents;
mod changes_panel;
mod editor;
mod keymap;
mod note_decorations;
mod notes_panel;
mod problems_panel;
mod project_tree;
mod quick_open;
mod syntax;
mod theme;
mod watch_bridge;

use std::collections::HashSet;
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
use ide_core::text;
use ide_core::watch::{FileEvent, ProjectWatcher};

use agents::{AgentsPanel, AgentsPanelEvent};
use changes_panel::{ChangesPanel, ChangesPanelEvent, default_diff_options};
use editor::{ActiveTabStatus, EditorWorkspace, EditorWorkspaceEvent};
use keymap::{
    AddNote, CloseTab, DoubleShiftTracker, FocusEditor, GoToFile, LocateCurrentFile, OpenProject,
    RecentFiles, SaveFile, SearchEverywhere, ShortcutId, ToggleProjectPanel,
};
use notes_panel::{NotesPanel, NotesPanelEvent};
use problems_panel::{ProblemsPanel, ProblemsPanelEvent};
use project_tree::{ProjectPanel, ProjectPanelEvent};
use quick_open::{QuickOpenEvent, QuickOpenModal, QuickOpenMode};
use theme::*;

// 기본 아이콘 묶음에 없는 Lucide 아이콘만 골라서 넣는다 (gpui-kit-assets 안내 방식).
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        CheckCheck,
        Clock,
        Columns2,
        Crosshair,
        FileCode,
        FileDiff,
        FileMinus,
        FilePen,
        FilePlus,
        GitBranch,
        Hammer,
        ListTree,
        Lock,
        MessageSquare,
        MessageSquarePlus,
        Pencil,
        Rows2,
        Save,
        Send,
        SquareCheck,
        Trash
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
    problems_panel: Entity<ProblemsPanel>,
    notes_panel: Entity<NotesPanel>,
    editor: Entity<EditorWorkspace>,
    agents: Entity<AgentsPanel>,
    quick_open: Option<Entity<QuickOpenModal>>,
    _quick_open_sub: Option<Subscription>,
    project: Option<Project>,
    project_generation: u64,
    file_index: Option<Arc<FileIndex>>,
    indexing: bool,
    rescan_pending: bool,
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
    /// 프로젝트 열기·감시 시작 실패 등 짧은 상태 안내.
    status_notice: Option<String>,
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
                    cx.notify();
                }
                EditorWorkspaceEvent::DiffOptionsChanged(options) => {
                    this.apply_diff_options(*options, cx);
                }
                EditorWorkspaceEvent::OpenFileFromDiff {
                    relative_path,
                    line,
                } => {
                    this.open_file_at_line_in_editor(relative_path.clone(), *line, window, cx);
                }
                EditorWorkspaceEvent::RequestReloadDiff(relative_path) => {
                    this.reload_single_diff(relative_path.clone(), cx);
                }
                EditorWorkspaceEvent::FileSaved => {
                    this.schedule_review_refresh(cx);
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
        // 지시 기록 도구 창 이벤트 처리.
        subscriptions.push(cx.subscribe_in(
            &notes_panel,
            window,
            |this, _, event: &NotesPanelEvent, window, cx| match event {
                NotesPanelEvent::JumpToNote { path, line } => {
                    this.open_file_at_line_in_editor(
                        path.clone(),
                        Some(*line as usize),
                        window,
                        cx,
                    );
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
            problems_panel,
            notes_panel,
            editor,
            agents,
            quick_open: None,
            _quick_open_sub: None,
            project: None,
            project_generation: 0,
            file_index: None,
            indexing: false,
            rescan_pending: false,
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
        self.left = Some(LeftTool::Project);

        self.project_panel.update(cx, |panel, cx| {
            panel.set_project(project.clone(), cx);
        });
        self.changes_panel.update(cx, |panel, cx| {
            panel.reset_for_project(true, cx);
            panel.set_diff_options(self.diff_options, cx);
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
        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let is_binary = change.binary;
        let rel_path = change.path.clone();
        let tab_gen = self.editor.update(cx, |ed, cx| {
            ed.open_diff_tab(change, root.as_deref(), window, cx)
        });
        if !is_binary {
            self.fetch_diff_patch(rel_path, tab_gen, cx);
        }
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
                    if let Ok(rel) = abs.strip_prefix(root) {
                        self.pending_relocate_paths.insert(rel.to_path_buf());
                    }
                    self.editor.update(cx, |ed, cx| {
                        ed.handle_external_change(&abs, window, cx);
                    });
                }
                FileEvent::Created(p) => {
                    let abs = project_tree::resolve_path(root, p);
                    if let Ok(rel) = abs.strip_prefix(root) {
                        self.pending_relocate_paths.insert(rel.to_path_buf());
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
                FileEvent::Removed(_) => {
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
    }

    fn open_file_in_editor(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file_at_line_in_editor(path, None, window, cx);
    }

    fn open_file_at_line_in_editor(
        &mut self,
        path: PathBuf,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let resolved = match &root {
            Some(r) => project_tree::resolve_path(r, &path),
            None => path,
        };
        self.editor.update(cx, |ed, cx| {
            ed.open_file_at_line(resolved, root, line, window, cx);
        });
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
        let root = self.project.as_ref().map(|p| p.root().to_path_buf());
        let index = self.file_index.clone();
        let indexing = self.indexing;
        let recent = self.editor.read(cx).recent_files().to_vec();

        let modal =
            cx.new(|cx| QuickOpenModal::new(mode, root, index, indexing, recent, window, cx));
        let sub = cx.subscribe_in(
            &modal,
            window,
            |this, _, event: &QuickOpenEvent, window, cx| match event {
                QuickOpenEvent::SelectFile(path) => {
                    let path = path.clone();
                    this.close_quick_open(window, cx);
                    this.open_file_in_editor(path, window, cx);
                }
                QuickOpenEvent::Close => {
                    this.close_quick_open(window, cx);
                }
            },
        );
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

        // 라이브러리 기본은 위아래 그라데이션이라, Rider처럼 단색으로 덮는다.
        TitleBar::new().bg(rgb(PANEL_BG)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .size_full()
                .pr_2()
                .text_size(px(FONT))
                // 왼쪽: 프로젝트 위젯 + 검토 후 변경 요약 (Windows TitleBar 드래그 충돌 방지)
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
        let changes_read = self.changes_panel.read(cx);
        let change_count = changes_read.change_count();
        let initializing_baseline = changes_read.is_initializing_baseline();
        let issue_count = self.problems_panel.read(cx).issue_count();
        let changes_tip = if initializing_baseline {
            "변경 (처음 기준점을 찍는 중…)".to_string()
        } else if change_count > 0 {
            format!("변경 ({change_count})")
        } else {
            "변경".to_string()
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
                "구조".to_string(),
                false,
            ),
        ];
        let bottom = [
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
            Some(LeftTool::Structure) => tool_window(
                "구조",
                None,
                placeholder("열린 파일의 클래스·함수 목록", "4단계에서 만들어요"),
            )
            .into_any_element(),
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

    fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let (herdr_color, herdr_text) = self.agents.read(cx).status_summary();
        let tab_status = self.editor.read(cx).active_status(cx);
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

        div()
            .id("workbench-root")
            .relative()
            .key_context(keymap::WORKBENCH_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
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
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(EDITOR_BG))
            .text_color(rgb(TEXT))
            .text_size(px(FONT))
            .child(self.toolbar(cx))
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
    use gpui_kit::AssetSource;
    use gpui_kit::assets::IconName;

    use super::AppAssets;

    /// 화면에서 쓰는 모든 Lucide 아이콘 SVG가 `AppAssets`에 등록되어 있는지 확인한다.
    #[test]
    fn all_used_icons_load_from_app_assets() {
        let used = [
            IconName::ArrowDown,
            IconName::ArrowUp,
            IconName::Bot,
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
            IconName::ListTree,
            IconName::LoaderCircle,
            IconName::Lock,
            IconName::MessageSquare,
            IconName::MessageSquarePlus,
            IconName::Pencil,
            IconName::RefreshCw,
            IconName::Rows2,
            IconName::Save,
            IconName::Search,
            IconName::Send,
            IconName::Square,
            IconName::SquareCheck,
            IconName::Trash,
            IconName::TriangleAlert,
            IconName::Undo2,
        ];
        for icon in used {
            let path = icon.path();
            let loaded = AppAssets
                .load(path.as_ref())
                .unwrap_or_else(|e| panic!("아이콘 로드 오류 ({path}): {e}"));
            assert!(loaded.is_some(), "아이콘 SVG 누락: {path}");
        }
    }
}
