//! herdr 에이전트 도구 창 (`Entity<AgentsPanel>`).
//!
//! 백그라운드 폴링과 목록 렌더링을 `Workbench`에서 분리해, 에이전트 목록이 갱신돼도
//! 에디터나 파일 트리가 불필요하게 다시 그려지지 않게 한다.
//! 지금은 2초마다 새로 읽고, 3단계에서 `events.subscribe`로 바꾼다.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};
use herdr_client::{AgentInfo, AgentStatus, Client};

use crate::theme::*;

pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// 이보다 오래 걸린 herdr 요청은 로그에 남긴다 (docs/plan.md 7장: 지시 전송 → 수락 < 1초).
const SLOW_REQUEST: Duration = Duration::from_millis(200);

/// 상태바 문구 또는 확인 필요(blocked) 배지가 바뀌었을 때만 `Workbench`에 알린다.
pub struct AgentsSummaryChanged;

#[derive(PartialEq)]
enum Load {
    Connecting,
    Ready(Vec<AgentInfo>),
    Failed(String),
}

struct Fetched {
    /// 다음 요청에 재사용할 클라이언트. 연결 문제로 실패하면 비워서 다음 번에 다시 찾는다.
    client: Option<Client>,
    agents: Result<Vec<AgentInfo>, String>,
    took: Duration,
}

/// 백그라운드 스레드에서 실행한다. 블로킹 I/O(소켓, `herdr status` 실행)는 UI 스레드에서 하지 않는다.
fn fetch(client: Option<Client>) -> Fetched {
    let started = Instant::now();
    let client = match client {
        Some(c) => c,
        None => match Client::discover() {
            Ok(c) => c,
            Err(e) => {
                return Fetched {
                    client: None,
                    agents: Err(e.to_string()),
                    took: started.elapsed(),
                };
            }
        },
    };
    let result = client.list_agents();
    let took = started.elapsed();
    match result {
        Ok(agents) => Fetched {
            client: Some(client),
            agents: Ok(agents),
            took,
        },
        Err(e) => {
            // 연결 문제면 herdr가 재시작해 위치가 바뀌었을 수 있으니 다음에 다시 찾는다.
            let connection_problem =
                matches!(e, herdr_client::Error::Io(_) | herdr_client::Error::NoReply);
            Fetched {
                client: (!connection_problem).then_some(client),
                agents: Err(e.to_string()),
                took,
            }
        }
    }
}

/// 오른쪽 "에이전트" 도구 창의 독립 엔티티.
pub struct AgentsPanel {
    load: Load,
    endpoint: Option<String>,
    /// 앱 시작 시각. 첫 응답까지 걸린 시간을 재는 데 쓴다.
    launched: Instant,
    logged_first_load: bool,
    _poll: Task<()>,
}

impl EventEmitter<AgentsSummaryChanged> for AgentsPanel {}

impl AgentsPanel {
    pub fn new(launched: Instant, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            let mut client: Option<Client> = None;
            loop {
                let fetched = cx
                    .background_executor()
                    .spawn(async move { fetch(client) })
                    .await;
                client = fetched.client.clone();
                let alive = this.update(cx, |panel, cx| {
                    panel.apply(fetched, cx);
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        });
        Self {
            load: Load::Connecting,
            endpoint: None,
            launched,
            logged_first_load: false,
            _poll: poll,
        }
    }

    /// 새 결과를 반영한다. 패널 내용이 바뀌면 자기 자신만 다시 그리고,
    /// 상태바/배지가 바뀐 경우에만 `Workbench`로 이벤트를 보낸다.
    fn apply(&mut self, fetched: Fetched, cx: &mut Context<Self>) {
        let took_ms = fetched.took.as_millis();
        if !self.logged_first_load {
            self.logged_first_load = true;
            let since_launch = self.launched.elapsed().as_millis();
            match &fetched.agents {
                Ok(a) => eprintln!(
                    "[ide] herdr 연결됨: 에이전트 {}개 (시작부터 {since_launch}ms, 요청 {took_ms}ms)",
                    a.len()
                ),
                Err(e) => eprintln!("[ide] herdr 연결 실패 (요청 {took_ms}ms): {e}"),
            }
        } else if fetched.took > SLOW_REQUEST {
            eprintln!("[ide] herdr 요청이 느림: {took_ms}ms");
        }

        let prev_summary = self.status_summary();
        let prev_blocked = self.blocked_count() > 0;

        let endpoint = fetched.client.as_ref().map(|c| c.endpoint().to_string());
        let load = match fetched.agents {
            Ok(mut agents) => {
                // 사용자를 기다리는 에이전트를 맨 위로. 같은 상태끼리는 패인 ID 순서로 고정.
                agents.sort_by(|a, b| {
                    status_rank(a.agent_status)
                        .cmp(&status_rank(b.agent_status))
                        .then_with(|| a.pane_id.cmp(&b.pane_id))
                });
                Load::Ready(agents)
            }
            Err(e) => Load::Failed(e),
        };

        let changed = load != self.load || endpoint != self.endpoint;
        self.load = load;
        self.endpoint = endpoint;

        if changed {
            cx.notify();
            if self.status_summary() != prev_summary || (self.blocked_count() > 0) != prev_blocked {
                cx.emit(AgentsSummaryChanged);
            }
        }
    }

    /// 사용자 확인을 기다리는 에이전트 수.
    pub fn blocked_count(&self) -> usize {
        match &self.load {
            Load::Ready(agents) => agents
                .iter()
                .filter(|a| a.agent_status == AgentStatus::Blocked)
                .count(),
            _ => 0,
        }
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

    fn body(&self) -> Div {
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
                .gap_0p5()
                .py_1()
                .children(list.iter().map(agent_row)),
        }
    }
}

impl Render for AgentsPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("에이전트"))
                    .when_some(self.count_badge(), |d, b| {
                        d.child(div().text_color(rgb(MUTED)).child(b))
                    }),
            )
            .child(
                div()
                    .id("agents-panel-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body()),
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

fn status_label(s: AgentStatus) -> &'static str {
    match s {
        AgentStatus::Blocked => "확인 필요",
        AgentStatus::Working => "작업 중",
        AgentStatus::Done => "완료",
        AgentStatus::Idle => "대기",
        AgentStatus::Unknown => "알 수 없음",
    }
}

fn status_color(s: AgentStatus) -> u32 {
    match s {
        AgentStatus::Blocked => WARNING,
        AgentStatus::Working => INFO,
        AgentStatus::Done => SUCCESS,
        AgentStatus::Idle => MUTED,
        AgentStatus::Unknown => SUBTLE,
    }
}

/// 경로의 마지막 폴더 이름. 끝의 `/`·`\\`는 무시하고, 루트(`/`, `C:\\`)면 그대로 둔다.
fn last_folder(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() && !name.ends_with(':') => name.to_string(),
        _ => path.to_string(),
    }
}

/// 에이전트 한 줄: 위는 상태 점 + 제목 + 상태, 아래는 종류 · 폴더 · 패인.
fn agent_row(a: &AgentInfo) -> Div {
    let color = status_color(a.agent_status);
    let kind = a.agent.clone().unwrap_or_else(|| "?".into());
    let title = a
        .terminal_title_stripped
        .clone()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| kind.clone());
    let folder = a.cwd.as_deref().map(last_folder).unwrap_or_default();
    let blocked = a.agent_status == AgentStatus::Blocked;

    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .mx_1()
        .px_2()
        .py_1p5()
        .rounded(px(4.))
        // 확인 필요 행은 마우스를 올려도 경고 색이 유지되게 한다.
        .when(blocked, |d| {
            d.bg(rgb(WARNING_BG)).hover(|s| s.bg(rgb(WARNING_BG_HOVER)))
        })
        .when(!blocked, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_shrink_0().size_2().rounded_full().bg(rgb(color)))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(color))
                        .child(status_label(a.agent_status)),
                ),
        )
        .child(
            div()
                .pl_4()
                .flex()
                .gap_1()
                .text_size(px(FONT_SMALL))
                .text_color(rgb(MUTED))
                .child(div().flex_shrink_0().child(kind))
                .child(div().flex_shrink_0().child("·"))
                .child(div().min_w_0().truncate().child(folder))
                .child(div().flex_1())
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(SUBTLE))
                        .child(a.pane_id.clone()),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::last_folder;

    #[test]
    fn last_folder_names() {
        assert_eq!(last_folder("/home/dev/game-server"), "game-server");
        assert_eq!(last_folder("/home/dev/game-server/"), "game-server");
        assert_eq!(last_folder(r"C:\work\GameServer\"), "GameServer");
        assert_eq!(last_folder("/"), "/");
        assert_eq!(last_folder(r"C:\"), r"C:\");
        assert_eq!(last_folder("C:"), "C:");
    }
}
