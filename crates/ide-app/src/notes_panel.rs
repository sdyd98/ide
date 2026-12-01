//! 오른쪽 막대 "지시 기록" 도구 창 (`Entity<NotesPanel>`).
//!
//! - 상태별(바뀜 · 다시 볼 것 / 작성 중 / 전송됨 / 확인 완료)로 지시 목록을 보여 준다.
//! - 작성 중 지시를 체크해서 고르고, 보낼 에이전트(기본값: 작업 폴더가 프로젝트 폴더인 에이전트)를 골라
//!   "보내기" 버튼으로 전송하거나, 에이전트가 바쁘면 대기열에 넣어 자동 전송한다.
//! - 항목을 누르면 해당 파일과 줄로 이동하며, 확인 완료 / 고치기 / 지우기를 지원한다.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use herdr_client::AgentInfo;
use ide_core::notes::{Note, NoteStatus};

use crate::agents::{
    last_folder, status_color as agent_status_color, status_label as agent_status_label,
};
use crate::changes_panel::{normalize_rel_path, split_name_and_dir};
use crate::theme::*;

/// 지시 상태별 강조 색 (지시 창·비교 탭 메모·에디터 거터에서 공용).
pub fn note_status_color(status: NoteStatus) -> u32 {
    match status {
        NoteStatus::Draft => INFO,
        NoteStatus::Sent => RENAMED,
        NoteStatus::Changed => WARNING,
        NoteStatus::Resolved => SUCCESS,
    }
}

/// 줄 범위 표시 문자열 (`L12` 또는 `L12–L18`).
pub fn format_line_range(start_line: u32, end_line: u32) -> String {
    if start_line == end_line {
        format!("L{start_line}")
    } else {
        format!("L{start_line}–L{end_line}")
    }
}

/// 지시 기록 도구 창에서 워크벤치로 알리는 이벤트.
pub enum NotesPanelEvent {
    /// 지시 항목을 눌러 해당 파일·줄로 이동 요청.
    JumpToNote { path: PathBuf, line: u32 },
    /// 체크한 작성 중 지시들을 선택한 에이전트에게 전송 요청.
    SendNotes { note_ids: Vec<u64>, pane_id: String },
    /// 전송 대기열 취소 요청.
    CancelQueuedSends,
    /// 지시 내용 수정.
    EditNote { id: u64, text: String },
    /// 지시 상태 변경 (확인 완료 / 다시 열기 등).
    SetStatus { id: u64, status: NoteStatus },
    /// 지시 삭제.
    DeleteNote(u64),
}

struct InlineEdit {
    note_id: u64,
    input: Entity<TextareaState>,
}

/// 오른쪽 "지시 기록" 도구 창 독립 엔티티.
pub struct NotesPanel {
    project_opened: bool,
    project_root: Option<PathBuf>,
    notes: Vec<Note>,
    /// 보낼 대상으로 체크한 `Draft` 지시 ID 집합.
    selected_ids: HashSet<u64>,
    /// 이미 한 번 목록에 등장한 지시 ID (새 `Draft`를 자동으로 체크하기 위해 기억).
    known_ids: HashSet<u64>,
    agents: Vec<AgentInfo>,
    /// 사용자가 직접 고른 에이전트 패인 ID. 없으면 프로젝트 폴더 일치 기본값 사용.
    selected_pane_id: Option<String>,
    /// 현재 IDE 대기열에서 전송 대기 중인 지시 ID 집합.
    queued_note_ids: HashSet<u64>,
    sending: bool,
    /// `(오류 여부, 안내 문구)`.
    notice: Option<(bool, String)>,
    inline_edit: Option<InlineEdit>,
}

impl EventEmitter<NotesPanelEvent> for NotesPanel {}

impl NotesPanel {
    pub fn new() -> Self {
        Self {
            project_opened: false,
            project_root: None,
            notes: Vec::new(),
            selected_ids: HashSet::new(),
            known_ids: HashSet::new(),
            agents: Vec::new(),
            selected_pane_id: None,
            queued_note_ids: HashSet::new(),
            sending: false,
            notice: None,
            inline_edit: None,
        }
    }

    /// LLM이 수정해 다시 확인해야 하는(`Changed`) 지시 수.
    pub fn changed_count(&self) -> usize {
        self.notes
            .iter()
            .filter(|n| n.status == NoteStatus::Changed)
            .count()
    }

    /// 아직 확인 완료되지 않은 지시 수.
    pub fn active_count(&self) -> usize {
        self.notes
            .iter()
            .filter(|n| n.status != NoteStatus::Resolved)
            .count()
    }

    /// 인라인 수정 입력창이 한글 등 IME 조합 중인지 확인한다.
    pub fn is_composing(&self, cx: &App) -> bool {
        self.inline_edit
            .as_ref()
            .is_some_and(|e| e.input.read(cx).is_composing())
    }

    pub fn reset_for_project(&mut self, project_root: Option<PathBuf>, cx: &mut Context<Self>) {
        self.project_opened = project_root.is_some();
        self.project_root = project_root;
        self.notes.clear();
        self.selected_ids.clear();
        self.known_ids.clear();
        self.selected_pane_id = pick_default_agent(&self.agents, self.project_root.as_deref());
        self.queued_note_ids.clear();
        self.sending = false;
        self.notice = None;
        self.inline_edit = None;
        cx.notify();
    }

    pub fn set_notes(&mut self, notes: Vec<Note>, cx: &mut Context<Self>) {
        let valid_drafts: HashSet<u64> = notes
            .iter()
            .filter(|n| n.status == NoteStatus::Draft)
            .map(|n| n.id)
            .collect();
        // 새로 생긴 작성 중 지시는 바로 보낼 수 있게 자동으로 체크한다.
        for note in &notes {
            if self.known_ids.insert(note.id) && note.status == NoteStatus::Draft {
                self.selected_ids.insert(note.id);
            }
        }
        self.selected_ids.retain(|id| valid_drafts.contains(id));
        if let Some(edit) = &self.inline_edit
            && !notes.iter().any(|n| n.id == edit.note_id)
        {
            self.inline_edit = None;
        }
        self.notes = notes;
        cx.notify();
    }

    pub fn set_agents(&mut self, agents: Vec<AgentInfo>, cx: &mut Context<Self>) {
        self.agents = agents;
        let still_exists = self
            .selected_pane_id
            .as_ref()
            .is_some_and(|id| self.agents.iter().any(|a| &a.pane_id == id));
        if !still_exists {
            self.selected_pane_id = pick_default_agent(&self.agents, self.project_root.as_deref());
        }
        cx.notify();
    }

    pub fn set_queued_note_ids(&mut self, ids: HashSet<u64>, cx: &mut Context<Self>) {
        if self.queued_note_ids != ids {
            self.queued_note_ids = ids;
            cx.notify();
        }
    }

    pub fn set_sending(&mut self, sending: bool, cx: &mut Context<Self>) {
        if self.sending != sending {
            self.sending = sending;
            cx.notify();
        }
    }

    pub fn set_notice(&mut self, notice: Option<(bool, String)>, cx: &mut Context<Self>) {
        if self.notice != notice {
            self.notice = notice;
            cx.notify();
        }
    }

    fn effective_target_agent(&self) -> Option<&AgentInfo> {
        if let Some(id) = &self.selected_pane_id
            && let Some(agent) = self.agents.iter().find(|a| &a.pane_id == id)
        {
            return Some(agent);
        }
        let default_id = pick_default_agent(&self.agents, self.project_root.as_deref())?;
        self.agents.iter().find(|a| a.pane_id == default_id)
    }

    fn selected_draft_ids(&self) -> Vec<u64> {
        self.notes
            .iter()
            .filter(|n| n.status == NoteStatus::Draft && self.selected_ids.contains(&n.id))
            .map(|n| n.id)
            .collect()
    }

    fn start_inline_edit(
        &mut self,
        note_id: u64,
        current_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = current_text.to_string();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("지시 내용을 입력하세요…")
                .soft_wrap(true)
                .default_value(initial)
        });
        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);
        self.inline_edit = Some(InlineEdit { note_id, input });
        cx.notify();
    }

    fn commit_inline_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.inline_edit.take() else {
            return;
        };
        let text = edit.input.read(cx).value().trim().to_string();
        if !text.is_empty() {
            cx.emit(NotesPanelEvent::EditNote {
                id: edit.note_id,
                text,
            });
        }
        cx.notify();
    }

    fn cancel_inline_edit(&mut self, cx: &mut Context<Self>) {
        if self.inline_edit.take().is_some() {
            cx.notify();
        }
    }

    fn header(&self) -> Div {
        let active = self.active_count();
        let changed = self.changed_count();
        div()
            .flex_shrink_0()
            .h(px(36.))
            .px_3()
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_1p5()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("지시 기록"))
            .when(active > 0, |d| {
                d.child(
                    div()
                        .px_1p5()
                        .rounded(px(10.))
                        .bg(rgb(SELECTED_BG))
                        .text_size(px(11.))
                        .text_color(rgb(TEXT))
                        .child(active.to_string()),
                )
            })
            .when(changed > 0, |d| {
                d.child(
                    div()
                        .px_1p5()
                        .rounded(px(10.))
                        .bg(rgb(WARNING_BG))
                        .text_size(px(11.))
                        .text_color(rgb(WARNING))
                        .child(format!("다시 볼 것 {changed}")),
                )
            })
    }

    fn send_bar(&self, cx: &mut Context<Self>) -> Div {
        let target = self.effective_target_agent();
        let target_pane = target.map(|a| a.pane_id.clone());
        let target_ready = target.is_some_and(|a| a.agent_status.is_ready());
        let draft_total = self
            .notes
            .iter()
            .filter(|n| n.status == NoteStatus::Draft)
            .count();
        let selected_ids = self.selected_draft_ids();
        let selected_count = selected_ids.len();
        let all_selected = draft_total > 0 && selected_count == draft_total;
        let can_send = selected_count > 0 && target_pane.is_some() && !self.sending;

        let send_label = if self.sending {
            "보내는 중…".to_string()
        } else if !target_ready && target_pane.is_some() {
            format!("대기열에 넣기 ({selected_count})")
        } else {
            format!("보내기 ({selected_count})")
        };
        let send_tip = if target_pane.is_none() {
            "실행 중인 herdr 에이전트가 없어요"
        } else if !target_ready {
            "대상 에이전트가 작업 중이에요. 대기열에 두었다가 준비되면 자동으로 보내요"
        } else {
            "선택한 지시를 검토 파일로 저장하고 에이전트에 한 줄 지시를 보내요"
        };

        div()
            .flex_shrink_0()
            .px_2p5()
            .py_2()
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .flex_col()
            .gap_1p5()
            // 보낼 에이전트 선택 영역
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child("보낼 에이전트"),
                    )
                    .child(if self.agents.is_empty() {
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .bg(rgb(EDITOR_BG))
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(SUBTLE))
                            .child("실행 중인 에이전트가 없어요")
                    } else {
                        let active_pane = target_pane.clone();
                        div().flex().flex_wrap().gap_1().children(
                            self.agents.iter().enumerate().map(|(ix, agent)| {
                                let is_picked =
                                    active_pane.as_deref() == Some(agent.pane_id.as_str());
                                let dot = agent_status_color(agent.agent_status);
                                let kind = agent.agent.as_deref().unwrap_or("agent");
                                let folder = agent
                                    .cwd
                                    .as_deref()
                                    .map(last_folder)
                                    .unwrap_or_else(|| agent.pane_id.clone());
                                let label = format!("{kind} · {folder}");
                                let tip = format!(
                                    "{} ({}) · {}",
                                    agent.pane_id,
                                    agent_status_label(agent.agent_status),
                                    agent.cwd.as_deref().unwrap_or("폴더 정보 없음")
                                );
                                let pane_id = agent.pane_id.clone();
                                div()
                                    .id(("notes-agent-chip", ix))
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(px(11.))
                                    .when(is_picked, |d| {
                                        d.bg(rgb(TOGGLE_ACTIVE_BG))
                                            .border_1()
                                            .border_color(rgb(ACCENT))
                                            .text_color(rgb(TEXT))
                                    })
                                    .when(!is_picked, |d| {
                                        d.bg(rgb(EDITOR_BG))
                                            .border_1()
                                            .border_color(rgb(SEAM))
                                            .text_color(rgb(MUTED))
                                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                                    })
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected_pane_id = Some(pane_id.clone());
                                        cx.notify();
                                    }))
                                    .child(div().size(px(6.)).rounded_full().bg(rgb(dot)))
                                    .child(label)
                            }),
                        )
                    }),
            )
            // 전체 선택 + 보내기 버튼 줄
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(if draft_total > 0 {
                        div()
                            .id("notes-toggle-select-all")
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if all_selected {
                                    this.selected_ids.clear();
                                } else {
                                    for n in &this.notes {
                                        if n.status == NoteStatus::Draft {
                                            this.selected_ids.insert(n.id);
                                        }
                                    }
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(if all_selected {
                                    IconName::SquareCheck
                                } else {
                                    IconName::Square
                                })
                                .size_3(),
                            )
                            .child(if all_selected {
                                "선택 해제"
                            } else {
                                "작성 중 전체 선택"
                            })
                            .into_any_element()
                    } else {
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child("보낼 작성 중 지시 없음")
                            .into_any_element()
                    })
                    .child(
                        div()
                            .id("notes-send-btn")
                            .h(px(26.))
                            .px_2p5()
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(FONT_SMALL))
                            .tooltip(move |window, cx| Tooltip::new(send_tip).build(window, cx))
                            .when(can_send, |b| {
                                let pane_id = target_pane.clone().unwrap_or_default();
                                let ids = selected_ids.clone();
                                b.cursor_pointer()
                                    .bg(rgb(if target_ready { ACCENT } else { WARNING }))
                                    .text_color(rgb(if target_ready { 0xffffff } else { 0x1e1e1e }))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .hover(|s| s.bg(rgb(if target_ready { LINK } else { WARNING })))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(NotesPanelEvent::SendNotes {
                                            note_ids: ids.clone(),
                                            pane_id: pane_id.clone(),
                                        });
                                    }))
                            })
                            .when(!can_send, |b| b.bg(rgb(HOVER_BG)).text_color(rgb(SUBTLE)))
                            .child(
                                Icon::new(if !target_ready && can_send {
                                    IconName::Clock
                                } else {
                                    IconName::Send
                                })
                                .size_3p5(),
                            )
                            .child(send_label),
                    ),
            )
    }

    fn queue_and_notice_banners(&self, cx: &mut Context<Self>) -> Option<Div> {
        let mut items = Vec::new();

        if !self.queued_note_ids.is_empty() {
            let count = self.queued_note_ids.len();
            items.push(
                div()
                    .px_2p5()
                    .py_1p5()
                    .bg(rgb(TOGGLE_ACTIVE_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(11.))
                    .text_color(rgb(TEXT))
                    .child(Icon::new(IconName::Clock).size_3p5().text_color(rgb(INFO)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(format!("대기 중 {count}건 · 에이전트가 준비되면 자동 전송")),
                    )
                    .child(
                        div()
                            .id("notes-cancel-queue")
                            .flex_shrink_0()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .cursor_pointer()
                            .text_color(rgb(TEXT))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(NotesPanelEvent::CancelQueuedSends);
                            }))
                            .child("취소"),
                    ),
            );
        }

        if let Some((is_err, msg)) = &self.notice {
            items.push(
                div()
                    .px_2p5()
                    .py_1p5()
                    .bg(rgb(if *is_err { WARNING_BG } else { HOVER_BG }))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(11.))
                    .text_color(rgb(if *is_err { WARNING } else { TEXT }))
                    .child(div().flex_1().min_w_0().child(msg.clone()))
                    .child(
                        div()
                            .id("notes-dismiss-notice")
                            .flex_shrink_0()
                            .size(px(18.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::Close).size_3()),
                    ),
            );
        }

        if items.is_empty() {
            None
        } else {
            Some(div().flex_shrink_0().flex().flex_col().children(items))
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        if !self.project_opened {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(rgb(MUTED)).child("열린 프로젝트가 없어요"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child("프로젝트를 열면 저장된 지시 기록이 여기에 표시돼요"),
                );
        }

        if self.notes.is_empty() {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(div().text_color(rgb(MUTED)).child("아직 작성한 지시가 없어요"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child("비교 탭에서 줄 옆 + 버튼을 누르거나, 편집 탭에서 오른쪽 클릭 · 단축키로 줄에 지시를 달아 보세요."),
                );
        }

        let groups = [
            NoteStatus::Changed,
            NoteStatus::Draft,
            NoteStatus::Sent,
            NoteStatus::Resolved,
        ];
        let mut container = div().py_1().flex().flex_col().gap_2();
        for status in groups {
            let group_notes: Vec<&Note> =
                self.notes.iter().filter(|n| n.status == status).collect();
            if group_notes.is_empty() {
                continue;
            }
            let color = note_status_color(status);
            container = container.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .px_3()
                            .pt_1()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(color))
                            .child(div().size(px(6.)).rounded_full().bg(rgb(color)))
                            .child(status.label())
                            .child(
                                div()
                                    .text_color(rgb(SUBTLE))
                                    .child(group_notes.len().to_string()),
                            ),
                    )
                    .children(group_notes.into_iter().map(|note| self.note_card(note, cx))),
            );
        }
        container
    }

    fn note_card(&self, note: &Note, cx: &mut Context<Self>) -> Div {
        let id = note.id;
        let color = note_status_color(note.status);
        let (file_name, parent_dir) = split_name_and_dir(&note.path);
        let line_label = format_line_range(note.start_line, note.end_line);
        let is_draft = note.status == NoteStatus::Draft;
        let is_checked = is_draft && self.selected_ids.contains(&id);
        let is_queued = self.queued_note_ids.contains(&id);
        let is_resolved = note.status == NoteStatus::Resolved;
        let is_changed = note.status == NoteStatus::Changed;
        let editing_input = self
            .inline_edit
            .as_ref()
            .filter(|e| e.note_id == id)
            .map(|e| e.input.clone());

        let jump_path = note.path.clone();
        let jump_line = note.start_line;
        let edit_text = note.text.clone();
        let path_tip = format!(
            "{}:{} 열기",
            normalize_rel_path(&note.path),
            note.start_line
        );

        div()
            .mx_2()
            .rounded(px(6.))
            .bg(rgb(if is_changed { WARNING_BG } else { EDITOR_BG }))
            .border_1()
            .border_color(rgb(if is_changed { WARNING } else { SEAM }))
            .border_l_2()
            .border_color(rgb(color))
            .p_2()
            .flex()
            .flex_col()
            .gap_1p5()
            // 상단: 체크박스(작성 중) + 파일:줄 + 소속 심볼 + 대기 배지
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(is_draft, |d| {
                        d.child(
                            div()
                                .id(("note-check", id as usize))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .text_color(rgb(if is_checked { LINK } else { MUTED }))
                                .hover(|s| s.text_color(rgb(TEXT)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.selected_ids.remove(&id) {
                                        this.selected_ids.insert(id);
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(if is_checked {
                                        IconName::SquareCheck
                                    } else {
                                        IconName::Square
                                    })
                                    .size_3p5(),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id(("note-jump", id as usize))
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .tooltip(move |window, cx| {
                                Tooltip::new(path_tip.clone()).build(window, cx)
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(NotesPanelEvent::JumpToNote {
                                    path: jump_path.clone(),
                                    line: jump_line,
                                });
                            }))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(if is_resolved { MUTED } else { TEXT }))
                                    .child(file_name),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(LINK))
                                    .child(line_label),
                            ),
                    )
                    .when(is_queued, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(rgb(TOGGLE_ACTIVE_BG))
                                .text_size(px(10.))
                                .text_color(rgb(INFO))
                                .child("대기 중"),
                        )
                    }),
            )
            // 보조 정보: 폴더 · 소속 함수/클래스
            .when(parent_dir.is_some() || note.anchor.symbol.is_some(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(11.))
                        .text_color(rgb(SUBTLE))
                        .when_some(note.anchor.symbol.clone(), |d, sym| {
                            d.child(div().truncate().text_color(rgb(MUTED)).child(sym))
                        })
                        .when(parent_dir.is_some() && note.anchor.symbol.is_some(), |d| {
                            d.child("·")
                        })
                        .when_some(parent_dir, |d, dir| d.child(div().truncate().child(dir))),
                )
            })
            // 본문 또는 인라인 편집기
            .child(if let Some(input) = editing_input {
                let input_for_keys = input.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if input_for_keys.read(cx).is_composing() {
                            return;
                        }
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.cancel_inline_edit(cx);
                        } else if event.keystroke.key == "enter"
                            && (event.keystroke.modifiers.platform
                                || event.keystroke.modifiers.control)
                        {
                            cx.stop_propagation();
                            this.commit_inline_edit(cx);
                        }
                    }))
                    .child(Textarea::new(&input).h(px(68.)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_1()
                            .child(
                                div()
                                    .id(("note-edit-cancel", id as usize))
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(rgb(HOVER_BG))
                                    .hover(|s| s.bg(rgb(SELECTED_BG)))
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(rgb(TEXT))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_inline_edit(cx);
                                    }))
                                    .child("취소"),
                            )
                            .child(
                                div()
                                    .id(("note-edit-save", id as usize))
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(rgb(ACCENT))
                                    .hover(|s| s.bg(rgb(LINK)))
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(rgb(0xffffff))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.commit_inline_edit(cx);
                                    }))
                                    .child("저장"),
                            ),
                    )
                    .into_any_element()
            } else {
                let jump_path2 = note.path.clone();
                div()
                    .id(("note-body", id as usize))
                    .cursor_pointer()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(if is_resolved { MUTED } else { TEXT }))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(NotesPanelEvent::JumpToNote {
                            path: jump_path2.clone(),
                            line: jump_line,
                        });
                    }))
                    .child(note.text.clone())
                    .into_any_element()
            })
            // 하단 액션 줄
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .text_size(px(11.))
                    .when(!is_resolved, |d| {
                        d.child(
                            div()
                                .id(("note-edit-btn", id as usize))
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_color(rgb(MUTED))
                                .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.start_inline_edit(id, &edit_text, window, cx);
                                }))
                                .child(Icon::new(IconName::Pencil).size_3())
                                .child("고치기"),
                        )
                    })
                    .when(
                        matches!(note.status, NoteStatus::Sent | NoteStatus::Changed),
                        |d| {
                            d.child(
                                div()
                                    .id(("note-resolve-btn", id as usize))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .bg(rgb(if is_changed { SUCCESS } else { HOVER_BG }))
                                    .text_color(rgb(if is_changed { 0x1e1e1e } else { SUCCESS }))
                                    .when(is_changed, |b| b.font_weight(FontWeight::SEMIBOLD))
                                    .hover(|s| s.bg(rgb(SELECTED_BG)).text_color(rgb(TEXT)))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(NotesPanelEvent::SetStatus {
                                            id,
                                            status: NoteStatus::Resolved,
                                        });
                                    }))
                                    .child(Icon::new(IconName::Check).size_3())
                                    .child("확인 완료"),
                            )
                        },
                    )
                    .when(is_resolved, |d| {
                        d.child(
                            div()
                                .id(("note-reopen-btn", id as usize))
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_color(rgb(MUTED))
                                .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(NotesPanelEvent::SetStatus {
                                        id,
                                        status: NoteStatus::Draft,
                                    });
                                }))
                                .child(Icon::new(IconName::Undo2).size_3())
                                .child("다시 열기"),
                        )
                    })
                    .child(
                        div()
                            .id(("note-delete-btn", id as usize))
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(rgb(SUBTLE))
                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(DELETED)))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(NotesPanelEvent::DeleteNote(id));
                            }))
                            .child(Icon::new(IconName::Trash).size_3())
                            .child("지우기"),
                    ),
            )
    }
}

impl Render for NotesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banners = self.queue_and_notice_banners(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .child(self.header())
            .when(self.project_opened, |d| d.child(self.send_bar(cx)))
            .when_some(banners, |d, b| d.child(b))
            .child(
                div()
                    .id("notes-panel-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
    }
}

/// 기본 대상 에이전트 선택 (docs/stage3-contract.md 4-3):
/// 1) 작업 폴더(`cwd`)가 프로젝트 폴더와 같은 에이전트 (준비된 에이전트 우선)
/// 2) 작업 폴더가 프로젝트 하위/상위 폴더인 에이전트
/// 3) 준비된 첫 에이전트 → 그 외 첫 에이전트.
pub fn pick_default_agent(agents: &[AgentInfo], project_root: Option<&Path>) -> Option<String> {
    if agents.is_empty() {
        return None;
    }
    if let Some(root) = project_root {
        let root_norm = normalize_dir_for_compare(root);
        let exact = agents
            .iter()
            .filter(|a| {
                a.cwd
                    .as_deref()
                    .is_some_and(|c| normalize_dir_for_compare(Path::new(c)) == root_norm)
            })
            .max_by_key(|a| a.agent_status.is_ready());
        if let Some(a) = exact {
            return Some(a.pane_id.clone());
        }
        let nested = agents
            .iter()
            .filter(|a| {
                a.cwd.as_deref().is_some_and(|c| {
                    let cwd_norm = normalize_dir_for_compare(Path::new(c));
                    cwd_norm.starts_with(&format!("{root_norm}/"))
                })
            })
            .max_by_key(|a| a.agent_status.is_ready());
        if let Some(a) = nested {
            return Some(a.pane_id.clone());
        }
    }
    agents
        .iter()
        .find(|a| a.agent_status.is_ready())
        .or_else(|| agents.first())
        .map(|a| a.pane_id.clone())
}

fn normalize_dir_for_compare(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    // macOS `/private/var`·`/private/tmp`와 `/var`·`/tmp` 차이를 완화한다.
    if let Some(rest) = s.strip_prefix("/private/") {
        s = format!("/{rest}");
    }
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    s
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use herdr_client::{AgentInfo, AgentStatus};

    use super::{format_line_range, pick_default_agent};

    fn fake_agent(pane_id: &str, status: AgentStatus, cwd: Option<&str>) -> AgentInfo {
        AgentInfo {
            pane_id: pane_id.into(),
            agent: Some("claude".into()),
            agent_status: status,
            cwd: cwd.map(str::to_string),
            terminal_title_stripped: None,
            workspace_id: None,
            tab_id: None,
            focused: false,
        }
    }

    #[test]
    fn picks_agent_matching_project_cwd_first() {
        let agents = vec![
            fake_agent("w1:p1", AgentStatus::Idle, Some("/work/other")),
            fake_agent("w1:p2", AgentStatus::Working, Some("/work/game-server")),
            fake_agent("w1:p3", AgentStatus::Idle, Some("/work/game-server/")),
        ];
        assert_eq!(
            pick_default_agent(&agents, Some(Path::new("/work/game-server"))).as_deref(),
            Some("w1:p3")
        );
        // 일치하는 에이전트가 없으면 준비된(Idle/Done) 첫 에이전트
        assert_eq!(
            pick_default_agent(&agents, Some(Path::new("/work/unknown"))).as_deref(),
            Some("w1:p1")
        );
    }

    #[test]
    fn formats_single_and_multi_line_ranges() {
        assert_eq!(format_line_range(12, 12), "L12");
        assert_eq!(format_line_range(12, 18), "L12–L18");
    }
}
