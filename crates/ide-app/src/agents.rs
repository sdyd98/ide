//! herdr 에이전트 도구 창 (`Entity<AgentsPanel>`).
//!
//! - 3단계부터 2초 폴링 대신 `herdr_client::AgentWatcher` 이벤트 감시를 쓴다 (docs/stage3-contract.md 4-6).
//! - `blocked`(확인 필요) 에이전트를 맨 위에 가장 눈에 띄게 표시하고, 행을 누르면 `Client::focus`로
//!   herdr의 해당 패인으로 바로 이동한다.
//! - 에이전트 목록이 바뀔 때마다 `AgentsPanelEvent::Updated`를 알려 `NotesPanel`과 전송 대기열을 갱신한다.

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use herdr_client::{AgentInfo, AgentStatus, AgentWatcher, Client};

use crate::theme::*;
use crate::watch_bridge;

/// 에이전트 패널에서 워크벤치로 알리는 이벤트.
pub enum AgentsPanelEvent {
    /// 에이전트 목록·상태 요약·확인 필요 배지가 바뀜 (대기열 전송 및 지시 창 동기화에 사용).
    Updated,
}

#[derive(PartialEq)]
enum Load {
    Connecting,
    Ready(Vec<AgentInfo>),
    Failed(String),
}

/// 오른쪽 "에이전트" 도구 창의 독립 엔티티.
pub struct AgentsPanel {
    load: Load,
    /// 앱 시작 시각. 첫 응답까지 걸린 시간을 재는 데 쓴다.
    launched: Instant,
    logged_first_load: bool,
    /// 패인 이동 실패 등 짧은 안내.
    focus_notice: Option<String>,
    /// 감시 핸들. 패널이 drop되면 함께 drop되어 감시가 멈춘다.
    _watcher: Option<AgentWatcher>,
    _watch_task: Task<()>,
}

impl EventEmitter<AgentsPanelEvent> for AgentsPanel {}

impl AgentsPanel {
    pub fn new(launched: Instant, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = watch_bridge::channel();
        let watch_task = cx.spawn(async move |this, cx| {
            // `AgentWatcher::start`가 내부적으로 초기 연결이나 스레드 시작을 수행하므로 백그라운드에서 연다.
            let watcher = cx
                .background_executor()
                .spawn(async move {
                    AgentWatcher::start(move |result| {
                        tx.send(result);
                    })
                })
                .await;

            let alive = this.update(cx, |panel, _| {
                panel._watcher = Some(watcher);
            });
            if alive.is_err() {
                return;
            }

            while let Some(result) = rx.recv().await {
                let alive = this.update(cx, |panel, cx| {
                    panel.apply(result, cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        Self {
            load: Load::Connecting,
            launched,
            logged_first_load: false,
            focus_notice: None,
            _watcher: None,
            _watch_task: watch_task,
        }
    }

    /// 현재 알려진 에이전트 목록(우선순위 정렬됨).
    pub fn agents(&self) -> &[AgentInfo] {
        match &self.load {
            Load::Ready(agents) => agents.as_slice(),
            _ => &[],
        }
    }

    /// 새 감시 결과를 반영한다.
    fn apply(
        &mut self,
        result: std::result::Result<Vec<AgentInfo>, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.logged_first_load {
            self.logged_first_load = true;
            let since_launch = self.launched.elapsed().as_millis();
            match &result {
                Ok(a) => eprintln!(
                    "[ide] herdr 감시 연결됨: 에이전트 {}개 (시작부터 {since_launch}ms)",
                    a.len()
                ),
                Err(e) => eprintln!("[ide] herdr 연결 실패: {e}"),
            }
        }

        let load = match result {
            Ok(mut agents) => {
                // 사용자를 기다리는 에이전트를 맨 위로. 같은 상태끼리는 패인 ID 순서로 고정.
                agents.sort_by(|a, b| {
                    status_rank(a.agent_status)
                        .cmp(&status_rank(b.agent_status))
                        .then_with(|| a.pane_id.cmp(&b.pane_id))
                });
                Load::Ready(agents)
            }
            Err(e) => Load::Failed(format_herdr_error(&e)),
        };

        if load != self.load {
            self.load = load;
            cx.notify();
            cx.emit(AgentsPanelEvent::Updated);
        }
    }

    /// herdr 화면에서 해당 에이전트 패인으로 이동한다 (`agent.focus`, 백그라운드 실행).
    fn focus_agent(&mut self, pane_id: String, cx: &mut Context<Self>) {
        self.focus_notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let pane_for_bg = pane_id.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let client = Client::discover()?;
                    client.focus(&pane_for_bg)
                })
                .await;
            let _ = this.update(cx, |panel, cx| {
                if let Err(err) = outcome {
                    let msg = format_herdr_error(&err.to_string());
                    panel.focus_notice = Some(format!("패인({pane_id}) 이동 실패: {msg}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 사용자 확인을 기다리는 에이전트 수.
    pub fn blocked_count(&self) -> usize {
        self.agents()
            .iter()
            .filter(|a| a.agent_status == AgentStatus::Blocked)
            .count()
    }

    /// 상태바에 보여 줄 (색, 글자).
    pub fn status_summary(&self) -> (u32, String) {
        match &self.load {
            Load::Connecting => (SUBTLE, "herdr 연결 중".into()),
            Load::Failed(_) => (WARNING, "herdr 연결 안 됨".into()),
            Load::Ready(agents) => {
                let blocked = self.blocked_count();
                if blocked > 0 {
                    (WARNING, format!("herdr · 확인 필요 {blocked}"))
                } else {
                    (SUCCESS, format!("herdr · 에이전트 {}", agents.len()))
                }
            }
        }
    }

    fn count_badge(&self) -> Option<String> {
        match &self.load {
            Load::Ready(list) => Some(list.len().to_string()),
            _ => None,
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        match &self.load {
            Load::Connecting => div()
                .p_3()
                .text_color(rgb(MUTED))
                .child("herdr에 연결하는 중…"),
            Load::Failed(e) => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_color(rgb(WARNING))
                        .child("herdr에 연결하지 못했어요"),
                )
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(MUTED))
                        .child(e.clone()),
                ),
            Load::Ready(list) if list.is_empty() => div()
                .p_3()
                .text_color(rgb(MUTED))
                .child("실행 중인 에이전트가 없어요"),
            Load::Ready(list) => div()
                .flex()
                .flex_col()
                .gap_1()
                .py_1()
                .when_some(self.focus_notice.clone(), |d, err| {
                    d.child(
                        div()
                            .mx_2()
                            .mb_1()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .bg(rgb(WARNING_BG))
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(WARNING))
                            .child(err),
                    )
                })
                .children(
                    list.iter()
                        .enumerate()
                        .map(|(ix, a)| self.agent_row(ix, a, cx)),
                ),
        }
    }

    /// 에이전트 한 줄: 위는 상태 점 + 제목 + 상태(확인 필요 강조), 아래는 종류 · 폴더 · 패인.
    /// 누르면 herdr에서 해당 패인으로 이동한다.
    fn agent_row(&self, ix: usize, a: &AgentInfo, cx: &mut Context<Self>) -> Stateful<Div> {
        let color = status_color(a.agent_status);
        let kind = a.agent.clone().unwrap_or_else(|| "?".into());
        let title = a
            .terminal_title_stripped
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| kind.clone());
        let folder = a.cwd.as_deref().map(last_folder).unwrap_or_default();
        let blocked = a.agent_status == AgentStatus::Blocked;
        let pane_for_click = a.pane_id.clone();
        let tip = if blocked {
            format!("herdr에서 {} 패인으로 이동해 확인하기", a.pane_id)
        } else {
            format!("herdr에서 {} 패인으로 이동", a.pane_id)
        };

        div()
            .id(("agent-row", ix))
            .flex()
            .flex_col()
            .gap_0p5()
            .mx_1()
            .px_2()
            .py_1p5()
            .rounded(px(4.))
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            // 확인 필요 행은 주황 테두리와 배경으로 가장 눈에 띄게 표시한다.
            .when(blocked, |d| {
                d.bg(rgb(WARNING_BG))
                    .border_1()
                    .border_color(rgb(WARNING))
                    .hover(|s| s.bg(rgb(WARNING_BG_HOVER)))
            })
            .when(!blocked, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.focus_agent(pane_for_click.clone(), cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_shrink_0().size_2().rounded_full().bg(rgb(color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(blocked, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(color))
                            .when(blocked, |d| {
                                d.px_1p5()
                                    .rounded(px(4.))
                                    .bg(rgb(WARNING))
                                    .text_color(rgb(0x1e1e1e))
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(status_label(a.agent_status)),
                    ),
            )
            .child(
                div()
                    .pl_4()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(MUTED))
                    .child(div().flex_shrink_0().child(kind))
                    .when(!folder.is_empty(), |d| {
                        d.child(div().flex_shrink_0().child("·"))
                            .child(div().min_w_0().truncate().child(folder))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(SUBTLE))
                            .child(a.pane_id.clone()),
                    )
                    .child(
                        Icon::new(IconName::ExternalLink)
                            .size_3()
                            .flex_shrink_0()
                            .text_color(rgb(if blocked { WARNING } else { SUBTLE })),
                    ),
            )
    }
}

impl Render for AgentsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let blocked = self.blocked_count();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(PANEL_HEADER_H))
                    .px_3()
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("에이전트"))
                    .when_some(self.count_badge(), |d, b| {
                        d.child(div().text_color(rgb(MUTED)).child(b))
                    })
                    .when(blocked > 0, |d| {
                        d.child(
                            div()
                                .px_1p5()
                                .rounded(px(10.))
                                .bg(rgb(WARNING_BG))
                                .text_size(px(11.))
                                .text_color(rgb(WARNING))
                                .child(format!("확인 필요 {blocked}")),
                        )
                    }),
            )
            .child(
                div()
                    .id("agents-panel-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
    }
}

fn status_rank(s: AgentStatus) -> u8 {
    match s {
        AgentStatus::Blocked => 0,
        AgentStatus::Working => 1,
        AgentStatus::Done => 2,
        AgentStatus::Idle => 3,
        AgentStatus::Unknown => 4,
    }
}

pub fn status_label(s: AgentStatus) -> &'static str {
    match s {
        AgentStatus::Blocked => "확인 필요",
        AgentStatus::Working => "작업 중",
        AgentStatus::Done => "완료",
        AgentStatus::Idle => "대기",
        AgentStatus::Unknown => "알 수 없음",
    }
}

pub fn status_color(s: AgentStatus) -> u32 {
    match s {
        AgentStatus::Blocked => WARNING,
        AgentStatus::Working => INFO,
        AgentStatus::Done => SUCCESS,
        AgentStatus::Idle => MUTED,
        AgentStatus::Unknown => SUBTLE,
    }
}

/// herdr 연결·요청 오류 원문을 사용자가 이해하기 쉬운 한국어 안내로 정리한다.
/// 특히 Windows에서 관리자 권한으로 뜬 herdr 파이프에 일반 권한으로 붙을 때 나오는
/// `PermissionDenied` / `"For an elevated server"` 원문을 읽기 좋게 바꾼다.
pub fn format_herdr_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("elevated") {
        return "관리자 권한으로 뜬 herdr라 연결하지 못했어요. 같은 권한으로 IDE를 실행하거나 일반 권한 herdr를 써 주세요."
            .to_string();
    }
    if lower.contains("permissiondenied")
        || lower.contains("permission denied")
        || lower.contains("access is denied")
        || lower.contains("os error 5")
        || raw.contains("액세스가 거부")
    {
        return "herdr에 연결할 권한이 없어요 (관리자 권한으로 뜬 herdr일 수 있어요).".to_string();
    }
    raw.to_string()
}

/// 경로의 마지막 폴더 이름. 끝의 `/`·`\\`는 무시하고, 루트(`/`, `C:\\`)면 그대로 둔다.
pub fn last_folder(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() && !name.ends_with(':') => name.to_string(),
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{format_herdr_error, last_folder};

    #[test]
    fn last_folder_names() {
        assert_eq!(last_folder("/home/dev/game-server"), "game-server");
        assert_eq!(last_folder("/home/dev/game-server/"), "game-server");
        assert_eq!(last_folder(r"C:\work\GameServer\"), "GameServer");
        assert_eq!(last_folder("/"), "/");
        assert_eq!(last_folder(r"C:\"), r"C:\");
        assert_eq!(last_folder("C:"), "C:");
    }

    #[test]
    fn formats_elevated_and_permission_herdr_errors() {
        let win_elevated = r#"herdr 연결 실패: Error: Custom { kind: PermissionDenied, error: "For an elevated server, client must also be elevated" }"#;
        let msg = format_herdr_error(win_elevated);
        assert!(msg.contains("관리자 권한으로 뜬 herdr"));
        assert!(!msg.contains("PermissionDenied"));

        let access_denied = "herdr 연결 실패: Access is denied. (os error 5)";
        assert!(format_herdr_error(access_denied).contains("권한이 없어요"));

        let plain = "herdr를 찾지 못함: 실행 중이 아님";
        assert_eq!(format_herdr_error(plain), plain);
    }
}
