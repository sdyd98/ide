//! 중앙 멀티 탭 코드 에디터 (`Entity<EditorWorkspace>`).
//!
//! - `gpui-component`의 `Editor` + `syntax::register_cpp()`(Visual Assist 색)를 쓴다.
//! - 파일 읽기·저장은 `ide_core::text::{load, save}`를 백그라운드 실행기에서 호출한다.
//! - `is_lossy()` 파일은 원본 보호를 위해 읽기 전용으로 열고 상단에 알림 막대를 띄운다.
//! - 1MB 이상 큰 파일은 첫 화면 지연을 막으려고 구문 강조·접기를 끈 채로 열고,
//!   원할 때 버튼으로 켤 수 있게 한다(docs/stage1-contract.md 3-9).
//! - LLM이 파일을 고치면(`FileEvent::Changed`) 저장 안 한 편집이 없을 때 조용히 다시 읽는다.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::text::{self, TextFormat};

use crate::keymap;
use crate::theme::*;

/// 이 크기 이상이면 첫 화면 지연을 줄이기 위해 구문 강조·접기를 끄고 연다 (1MB).
pub const LARGE_FILE_BYTES: usize = 1024 * 1024;
/// 내가 저장한 직후 감시 이벤트가 돌아와 불필요하게 다시 읽는 것을 막는 유예 시간.
const SELF_SAVE_GRACE: Duration = Duration::from_secs(1);
/// 최근 파일 목록 최대 보관 수.
const MAX_RECENT_FILES: usize = 50;

/// 에디터에서 워크벤치로 알리는 이벤트.
pub enum EditorWorkspaceEvent {
    /// 상태바 정보(경로, 줄:열, 인코딩, 줄바꿈)가 바뀜.
    StatusChanged,
}

/// 상태바에 표시할 현재 파일 정보 스냅샷.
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

struct OpenTab {
    path: PathBuf,
    name: String,
    relative_path: String,
    editor: Entity<EditorState>,
    format: TextFormat,
    byte_len: usize,
    dirty: bool,
    externally_changed: bool,
    large_file_degraded: bool,
    saving: bool,
    notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// 중앙 멀티 탭 에디터 독립 엔티티.
pub struct EditorWorkspace {
    tabs: Vec<OpenTab>,
    active: Option<usize>,
    /// 최근 연 파일 목록(최신이 앞).
    recent_files: Vec<PathBuf>,
    /// 중복 백그라운드 열기를 막기 위한 집합.
    loading: HashSet<PathBuf>,
    /// 방금 저장한 파일의 시각(자기 저장으로 인한 감시 이벤트 무시).
    recently_saved: HashMap<PathBuf, Instant>,
    /// 직전에 워크벤치로 알린 상태바 스냅샷(변화 없으면 notify 생략).
    last_status: Option<ActiveFileStatus>,
    /// 파일 열기 실패 등 탭 밖에서 띄울 안내.
    banner_error: Option<String>,
}

impl EventEmitter<EditorWorkspaceEvent> for EditorWorkspace {}

impl EditorWorkspace {
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
            recent_files: Vec::new(),
            loading: HashSet::new(),
            recently_saved: HashMap::new(),
            last_status: None,
            banner_error: None,
        }
    }

    /// 현재 활성 탭의 파일 경로.
    pub fn active_path(&self) -> Option<&Path> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| t.path.as_path())
    }

    /// 최근 연 파일 목록(최신순).
    pub fn recent_files(&self) -> &[PathBuf] {
        &self.recent_files
    }

    /// 현재 열린 에디터가 한글 등 IME 조합 중인지 확인한다 (단독 Shift 두 번 오작동 방지).
    pub fn is_composing(&self, cx: &App) -> bool {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .is_some_and(|t| t.editor.read(cx).is_composing())
    }

    /// 현재 활성 에디터의 포커스 핸들을 돌려준다 (`Esc`로 에디터 복귀 시 사용).
    pub fn active_focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| t.editor.focus_handle(cx))
    }

    /// 상태바에 표시할 현재 파일 상태를 계산한다.
    pub fn active_status(&self, cx: &App) -> Option<ActiveFileStatus> {
        let tab = self.active.and_then(|ix| self.tabs.get(ix))?;
        let pos = tab.editor.read(cx).cursor_position();
        Some(ActiveFileStatus {
            relative_path: tab.relative_path.clone(),
            line: (pos.line as usize) + 1,
            column: (pos.character as usize) + 1,
            encoding_label: tab.format.encoding().label(),
            line_ending_label: tab.format.line_ending().label(),
            is_lossy: tab.format.is_lossy(),
            dirty: tab.dirty,
            large_file_degraded: tab.large_file_degraded,
        })
    }

    /// 프로젝트를 새로 열었을 때 기존 탭과 최근 기록을 비운다.
    pub fn reset_for_project(&mut self, cx: &mut Context<Self>) {
        self.tabs.clear();
        self.active = None;
        self.recent_files.clear();
        self.loading.clear();
        self.recently_saved.clear();
        self.banner_error = None;
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    /// 파일을 연다. 이미 탭에 있으면 활성화하고, 없으면 백그라운드에서 읽는다.
    pub fn open_file(
        &mut self,
        path: PathBuf,
        project_root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.banner_error = None;
        if let Some(ix) = self.tabs.iter().position(|t| t.path == path) {
            self.activate_tab(ix, window, cx);
            return;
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
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        workspace.banner_error =
                            Some(format!("{} 열기 실패: {e}", file_display_name(&path)));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.tabs.iter().position(|t| t.path == path) {
            self.activate_tab(ix, window, cx);
            return;
        }

        let built = Instant::now();
        let is_large = byte_len >= LARGE_FILE_BYTES;
        let lang = if is_large {
            "text"
        } else {
            language_for_path(&path)
        };
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .soft_wrap(false)
                .folding(!is_large)
                .default_value(content)
        });
        let state_took = built.elapsed();

        let rel = relative_display(&path, project_root);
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

        let subscriptions = self.bind_editor_subscriptions(&path, &editor, cx);
        let tab = OpenTab {
            name: file_display_name(&path),
            relative_path: rel,
            path: path.clone(),
            editor,
            format,
            byte_len,
            dirty: false,
            externally_changed: false,
            large_file_degraded: is_large,
            saving: false,
            notice: None,
            _subscriptions: subscriptions,
        };

        self.tabs.push(tab);
        let ix = self.tabs.len() - 1;
        self.record_recent(path);
        self.activate_tab(ix, window, cx);
    }

    fn bind_editor_subscriptions(
        &self,
        path: &Path,
        editor: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let path_for_change = path.to_path_buf();
        let sub_change = cx.subscribe(editor, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path_for_change)
                && !tab.format.is_lossy()
                && !tab.dirty
            {
                tab.dirty = true;
                this.emit_status_if_changed(cx);
                cx.notify();
            }
        });
        let sub_observe = cx.observe(editor, |this, _, cx| {
            this.emit_status_if_changed(cx);
        });
        vec![sub_change, sub_observe]
    }

    fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.active = Some(ix);
        let path = self.tabs[ix].path.clone();
        self.record_recent(path);
        let handle = self.tabs[ix].editor.focus_handle(cx);
        window.focus(&handle, cx);
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    /// 활성 탭을 닫는다 (`⌘W` / `Ctrl+F4`). `EditorState`를 즉시 drop해 메모리를 회수한다.
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close_tab(ix, window, cx);
        }
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.tabs.remove(ix);
        if self.tabs.is_empty() {
            self.active = None;
        } else {
            let next = match self.active {
                Some(cur) if cur == ix => ix.min(self.tabs.len() - 1),
                Some(cur) if cur > ix => cur - 1,
                Some(cur) => cur.min(self.tabs.len() - 1),
                None => 0,
            };
            self.active = Some(next);
            let handle = self.tabs[next].editor.focus_handle(cx);
            window.focus(&handle, cx);
        }
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    /// 현재 활성 탭을 원래 인코딩과 줄바꿈으로 백그라운드 저장한다 (`⌘S` / `Ctrl+S`).
    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(ix) else {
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
                if let Some(tab) = workspace.tabs.iter_mut().find(|t| t.path == path) {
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
            });
        })
        .detach();
    }

    /// 외부(LLM 등)에서 파일이 변경됐을 때 처리한다.
    /// 저장 안 한 편집이 없으면 스크롤·커서를 유지한 채 조용히 다시 읽고, 편집 중이면 알림만 띄운다.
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
        let Some(ix) = self.tabs.iter().position(|t| t.path == changed_path) else {
            return;
        };
        if self.tabs[ix].dirty {
            if !self.tabs[ix].externally_changed {
                self.tabs[ix].externally_changed = true;
                cx.notify();
            }
            return;
        }
        self.reload_tab(changed_path.to_path_buf(), false, window, cx);
    }

    /// 열린 탭을 디스크에서 다시 읽는다. `force == false`면 읽는 동안 편집이 생겼을 때 덮어쓰지 않는다.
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
                let Some(tab) = workspace.tabs.iter_mut().find(|t| t.path == path) else {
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
                        eprintln!(
                            "[ide] 자동 리로드: {} ({:.1}ms)",
                            tab.relative_path,
                            started.elapsed().as_secs_f64() * 1000.0
                        );
                        workspace.emit_status_if_changed(cx);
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

    /// 큰 파일에서 사용자가 직접 구문 강조·접기를 켤 때 호출.
    fn enable_highlighting_on_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get(ix) else {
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
        let new_editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .soft_wrap(false)
                .folding(true)
                .default_value(text)
        });
        new_editor.update(cx, |state, cx| {
            state.set_cursor_position(prev_pos, window, cx);
            state.set_scroll_offset(prev_scroll, cx);
        });
        let subscriptions = self.bind_editor_subscriptions(&path, &new_editor, cx);
        if let Some(tab) = self.tabs.get_mut(ix) {
            tab.editor = new_editor;
            tab.large_file_degraded = false;
            tab._subscriptions = subscriptions;
        }
        self.emit_status_if_changed(cx);
        cx.notify();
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

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("editor-tab-bar")
            .flex_shrink_0()
            .h(px(34.))
            .bg(rgb(PANEL_BG))
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_stretch()
            .overflow_x_scroll()
            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                let is_active = self.active == Some(ix);
                let rel_tip = tab.relative_path.clone();
                div()
                    .id(("editor-tab", ix))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .border_r_1()
                    .border_color(rgb(SEAM))
                    .when(is_active, |d| {
                        d.bg(rgb(EDITOR_BG))
                            .border_b_2()
                            .border_color(rgb(ACCENT))
                            .text_color(rgb(TEXT))
                    })
                    .when(!is_active, |d| {
                        d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(HOVER_BG)))
                    })
                    .tooltip(move |window, cx| Tooltip::new(rel_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_tab(ix, window, cx);
                    }))
                    .when(tab.format.is_lossy(), |d| {
                        d.child(Icon::new(IconName::Lock).size_3().text_color(rgb(WARNING)))
                    })
                    .child(div().text_size(px(FONT)).child(tab.name.clone()))
                    .when(tab.dirty, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(rgb(INFO)))
                    })
                    .when(tab.externally_changed, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(rgb(WARNING)))
                    })
                    .child(
                        div()
                            .id(("editor-tab-close", ix))
                            .ml_1()
                            .size(px(18.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(SUBTLE))
                            .hover(|s| s.bg(rgb(SELECTED_BG)).text_color(rgb(TEXT)))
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
                                if let Some(tab) = this.active.and_then(|ix| this.tabs.get_mut(ix))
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
                            .w(px(120.))
                            .flex()
                            .justify_end()
                            .text_color(rgb(MUTED))
                            .child(s.label),
                    )
                    .child(div().w(px(120.)).text_color(rgb(LINK)).child(s.display()))
            }))
    }
}

impl Render for EditorWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(active_tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(EDITOR_BG))
                .child(self.empty_state());
        };

        let readonly = active_tab.format.is_lossy();
        let editor_entity = active_tab.editor.clone();
        let banners = self.tab_banners(active_tab, cx);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(EDITOR_BG))
            .child(self.tab_bar(cx))
            .when_some(banners, |d, b| d.child(b))
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&editor_entity)
                        .h_full()
                        .bordered(false)
                        .readonly(readonly),
                ),
            )
    }
}

/// 확장자에서 에디터 강조 언어 이름을 결정한다.
/// 게임 서버 C++ 헤더(`.h`, `.inl`, `.ipp`)도 모두 `"cpp"`로 연다.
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
    use std::path::Path;

    use ide_core::project::Project;
    use ide_core::text::{self, Encoding, LineEnding};

    use super::{language_for_path, relative_display};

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
}
