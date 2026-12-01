// Windows 배포 빌드에서는 콘솔 창 없이 GUI 앱으로 실행한다. (디버그 빌드는 로그를 보려고 콘솔 유지)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! IDE 작업 창. 배치는 Rider New UI를 따른다 (docs/plan.md 3-8):
//! 위 툴바 / 왼쪽·오른쪽 도구 창 막대 / 가운데 에디터 / 아래 도구 창 / 상태바.
//!
//! 0단계에서 실제로 동작하는 것은 오른쪽 "에이전트" 도구 창(herdr 연결)과 도구 창 열고 닫기뿐이다.
//! 나머지 도구 창은 어느 단계에서 채워지는지 안내만 한다.

mod agents;
mod syntax;
mod theme;

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, TitleBar};
use gpui_kit::{prelude::*, *};
use herdr_client::Client;

use agents::Agents;
use theme::*;

// 기본 아이콘 묶음에 없는 Lucide 아이콘만 골라서 넣는다 (gpui-kit-assets 안내 방식).
gpui_kit::assets::icon_assets!(ExtraIcons, [FileDiff, ListTree, Hammer, MessageSquare]);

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

struct Workbench {
    left: Option<LeftTool>,
    bottom: Option<BottomTool>,
    right: Option<RightTool>,
    agents: Agents,
    _poll: Task<()>,
}

impl Workbench {
    fn new(launched: Instant, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            let mut client: Option<Client> = None;
            loop {
                let fetched = cx
                    .background_executor()
                    .spawn(async move { agents::fetch(client) })
                    .await;
                client = fetched.client.clone();
                let alive = this.update(cx, |view, cx| {
                    if view.agents.apply(fetched) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(agents::POLL_INTERVAL).await;
            }
        });
        Self {
            left: Some(LeftTool::Project),
            bottom: None,
            right: Some(RightTool::Agents),
            agents: Agents::new(launched),
            _poll: poll,
        }
    }

    fn toolbar(&self) -> impl IntoElement {
        // 라이브러리 기본은 위아래 그라데이션이라, Rider처럼 단색으로 덮는다.
        TitleBar::new().bg(rgb(PANEL_BG)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .size_full()
                .pr_2()
                .text_size(px(FONT))
                // 왼쪽: 프로젝트 위젯 (Rider의 프로젝트 이름 + 드롭다운 자리)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .child(
                            div()
                                .size_5()
                                .rounded(px(4.))
                                .bg(rgb(SELECTED_BG))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(FONT_SMALL))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("–"),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("열린 프로젝트 없음"),
                        )
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size_3()
                                .text_color(rgb(MUTED)),
                        ),
                )
                // 오른쪽: 빌드 대상 + 빌드 버튼(5단계), 검색(1단계). 아직 동작하지 않아 흐리게 둔다.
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
                        .child(toolbar_icon(IconName::Search)),
                ),
        )
    }

    fn left_stripe(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let top = [
            (
                LeftTool::Project,
                IconName::Folder,
                "left-project",
                "프로젝트",
            ),
            (
                LeftTool::Changes,
                IconName::FileDiff,
                "left-changes",
                "변경",
            ),
            (
                LeftTool::Structure,
                IconName::ListTree,
                "left-structure",
                "구조",
            ),
        ];
        let bottom = [
            (BottomTool::Build, IconName::Hammer, "bottom-build", "빌드"),
            (
                BottomTool::Problems,
                IconName::CircleAlert,
                "bottom-problems",
                "문제",
            ),
        ];
        stripe()
            .border_r_1()
            .children(top.map(|(tool, icon, id, label)| {
                stripe_button(id, icon, label, self.left == Some(tool), false).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.left = toggle(this.left, tool);
                        cx.notify();
                    }),
                )
            }))
            .child(div().flex_1())
            .children(bottom.map(|(tool, icon, id, label)| {
                stripe_button(id, icon, label, self.bottom == Some(tool), false).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.bottom = toggle(this.bottom, tool);
                        cx.notify();
                    }),
                )
            }))
    }

    fn right_stripe(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tools = [
            (RightTool::Agents, IconName::Bot, "right-agents", "에이전트"),
            (
                RightTool::Notes,
                IconName::MessageSquare,
                "right-notes",
                "지시 기록",
            ),
        ];
        // 에이전트 창을 닫아 둬도 확인이 필요한 에이전트가 있으면 막대 아이콘에 주황 점을 띄운다.
        let blocked = self.agents.blocked_count() > 0;
        stripe()
            .border_l_1()
            .children(tools.map(|(tool, icon, id, label)| {
                let badge = blocked && tool == RightTool::Agents;
                stripe_button(id, icon, label, self.right == Some(tool), badge).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.right = toggle(this.right, tool);
                        cx.notify();
                    }),
                )
            }))
    }

    fn left_panel(&self, tool: LeftTool) -> impl IntoElement {
        let (title, body) = match tool {
            LeftTool::Project => (
                "프로젝트",
                placeholder(
                    "열린 프로젝트가 없어요",
                    "폴더 열기와 파일 트리는 1단계에서 만들어요",
                ),
            ),
            LeftTool::Changes => (
                "변경",
                placeholder(
                    "LLM이 바꾼 파일이 여기에 보여요",
                    "변경 목록과 비교 화면은 2단계에서 만들어요",
                ),
            ),
            LeftTool::Structure => (
                "구조",
                placeholder("열린 파일의 클래스·함수 목록", "4단계에서 만들어요"),
            ),
        };
        tool_window(title, None, body).w(px(260.)).border_r_1()
    }

    fn right_panel(&self, tool: RightTool) -> impl IntoElement {
        let window = match tool {
            RightTool::Agents => {
                let count = match &self.agents.load {
                    agents::Load::Ready(list) => Some(list.len().to_string()),
                    _ => None,
                };
                tool_window("에이전트", count, agents::panel_body(&self.agents))
            }
            RightTool::Notes => tool_window(
                "지시 기록",
                None,
                placeholder("LLM에게 보낸 지시와 반영 상태", "3단계에서 만들어요"),
            ),
        };
        window.w(px(340.)).border_l_1()
    }

    fn bottom_panel(&self, tool: BottomTool) -> impl IntoElement {
        let (title, body) = match tool {
            BottomTool::Build => (
                "빌드",
                placeholder(
                    "빌드 출력과 오류",
                    "5단계에서 만들어요 (Windows: Visual Studio, macOS: Linux 서버 원격 빌드)",
                ),
            ),
            BottomTool::Problems => (
                "문제",
                placeholder("빌드 오류와 경고 목록", "5단계에서 만들어요"),
            ),
        };
        tool_window(title, None, body).h(px(200.)).border_t_1()
    }

    fn editor_area(&self) -> impl IntoElement {
        // Rider의 Visual Studio 키맵 기준 (docs/plan.md 3-8). macOS 값은 아직 확인 전이라 비워 둔다.
        // 1단계에서 keymap.rs 한 곳으로 옮겨 안내 문구와 실제 단축키를 같이 만든다.
        let mac = cfg!(target_os = "macos");
        let hints = [
            ("어디서나 검색", if mac { "⇧ 두 번" } else { "Shift 두 번" }),
            ("파일로 이동", if mac { "확인 중" } else { "Ctrl+Shift+T" }),
            ("최근 파일", if mac { "확인 중" } else { "Ctrl+," }),
            ("탐색기 창", if mac { "확인 중" } else { "Ctrl+Alt+L" }),
        ];
        div()
            .flex_1()
            .min_h_0()
            .bg(rgb(EDITOR_BG))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .children(hints.map(|(label, key)| {
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(120.))
                            .flex()
                            .justify_end()
                            .text_color(rgb(MUTED))
                            .child(label),
                    )
                    .child(div().w(px(120.)).text_color(rgb(LINK)).child(key))
            }))
            .child(
                div()
                    .pt_3()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(SUBTLE))
                    .child("단축키는 1단계부터 동작해요"),
            )
    }

    fn status_bar(&self) -> impl IntoElement {
        let (color, text) = self.agents.status_summary();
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
            .child("IDE (가칭)")
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().size_1p5().rounded_full().bg(rgb(color)))
                    .child(text),
            )
    }
}

impl Render for Workbench {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let center = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.editor_area())
            .when_some(self.bottom, |d, tool| d.child(self.bottom_panel(tool)));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(EDITOR_BG))
            .text_color(rgb(TEXT))
            .text_size(px(FONT))
            .child(self.toolbar())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    // 툴바 아래 경계선은 TitleBar가 그린다 (title_bar_border).
                    .child(self.left_stripe(cx))
                    .when_some(self.left, |d, tool| d.child(self.left_panel(tool)))
                    .child(center)
                    .when_some(self.right, |d, tool| d.child(self.right_panel(tool)))
                    .child(self.right_stripe(cx)),
            )
            .child(self.status_bar())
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
    label: &'static str,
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
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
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

/// Rider 도구 창: 위에 제목 줄, 아래 내용.
fn tool_window(title: &'static str, badge: Option<String>, body: Div) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(rgb(PANEL_BG))
        .border_color(rgb(SEAM))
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
                .id(title)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        )
}

/// 아직 만들지 않은 도구 창의 안내.
fn placeholder(what: &'static str, when: &'static str) -> Div {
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
    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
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
                // 양쪽 도구 창(260 + 340)과 막대(40 × 2)를 열어도 가운데가 남는 크기.
                window_min_size: Some(size(px(900.), px(520.))),
                // 툴바를 제목 표시줄 자리에 그린다 (Rider New UI처럼). Windows 창 버튼도 TitleBar가 그린다.
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("IDE (가칭)");
                cx.new(|cx| Workbench::new(launched, cx))
            })
            .expect("창을 열지 못함");
            cx.activate(true);
        });
}
