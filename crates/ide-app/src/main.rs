// Windows 배포 빌드에서는 콘솔 창 없이 GUI 앱으로 실행한다. (디버그 빌드는 로그를 보려고 콘솔 유지)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! IDE 작업 창. 배치는 Rider New UI를 따른다 (docs/plan.md 3-8):
//! 위 툴바 / 왼쪽·오른쪽 도구 창 막대 / 크기 조절 가능한 도구 창 / 가운데 에디터 / 아래 도구 창 / 상태바.

mod agents;
mod keymap;
mod syntax;
mod theme;

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, TitleBar};
use gpui_kit::{prelude::*, *};

use agents::{AgentsPanel, AgentsSummaryChanged};
use keymap::{
    DoubleShiftTracker, FocusEditor, GoToFile, LocateCurrentFile, OpenProject, RecentFiles,
    SearchEverywhere, ShortcutId, ToggleProjectPanel,
};
use theme::*;

// 기본 아이콘 묶음에 없는 Lucide 아이콘만 골라서 넣는다 (gpui-kit-assets 안내 방식).
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Crosshair,
        FileCode,
        FileDiff,
        GitBranch,
        Hammer,
        ListTree,
        Lock,
        MessageSquare,
        Save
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

struct Workbench {
    focus_handle: FocusHandle,
    left: Option<LeftTool>,
    bottom: Option<BottomTool>,
    right: Option<RightTool>,
    h_split: Entity<ResizableState>,
    v_split: Entity<ResizableState>,
    agents: Entity<AgentsPanel>,
    double_shift: DoubleShiftTracker,
    _subscriptions: Vec<Subscription>,
}

impl Workbench {
    fn new(launched: Instant, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let h_split = cx.new(|_| ResizableState::default());
        let v_split = cx.new(|_| ResizableState::default());
        let agents = cx.new(|cx| AgentsPanel::new(launched, cx));

        let mut subscriptions = Vec::new();
        // 에이전트 목록의 상태 요약/확인 필요 배지가 바뀔 때만 워크벤치를 갱신한다.
        subscriptions.push(
            cx.subscribe(&agents, |_this, _, _: &AgentsSummaryChanged, cx| {
                cx.notify();
            }),
        );

        // 일반 키가 입력되면 단독 Shift 두 번 시퀀스를 즉시 취소한다.
        let this_weak = cx.weak_entity();
        let window_handle = window.window_handle();
        subscriptions.push(cx.observe_keystrokes(move |_, _, win, cx| {
            if win.window_handle() != window_handle {
                return;
            }
            let _ = this_weak.update(cx, |this, _| {
                this.double_shift.on_keystroke();
            });
        }));

        window.focus(&focus_handle, cx);

        Self {
            focus_handle,
            left: Some(LeftTool::Project),
            bottom: None,
            right: Some(RightTool::Agents),
            h_split,
            v_split,
            agents,
            double_shift: DoubleShiftTracker::new(),
            _subscriptions: subscriptions,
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
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        // 다음 단계(빠른 파일 열기)에서 검색 팝업을 띄운다.
    }

    fn on_go_to_file(&mut self, _: &GoToFile, _window: &mut Window, _cx: &mut Context<Self>) {
        // 다음 단계(빠른 파일 열기)에서 파일 검색 팝업을 띄운다.
    }

    fn on_recent_files(&mut self, _: &RecentFiles, _window: &mut Window, _cx: &mut Context<Self>) {
        // 다음 단계(빠른 파일 열기)에서 최근 파일 팝업을 띄운다.
    }

    fn on_open_project(&mut self, _: &OpenProject, _window: &mut Window, _cx: &mut Context<Self>) {
        // 다음 단계(프로젝트 열기)에서 폴더 선택기를 연다.
    }

    fn on_locate_current_file(
        &mut self,
        _: &LocateCurrentFile,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        // 다음 단계(프로젝트 트리)에서 현재 파일 위치로 이동한다.
    }

    fn on_focus_editor(&mut self, _: &FocusEditor, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .double_shift
            .on_modifiers_changed(event.modifiers, false, Instant::now())
        {
            self.on_search_everywhere(&SearchEverywhere, window, cx);
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // 라이브러리 기본은 위아래 그라데이션이라, Rider처럼 단색으로 덮는다.
        TitleBar::new().bg(rgb(PANEL_BG)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .size_full()
                .pr_2()
                .text_size(px(FONT))
                // 왼쪽: 프로젝트 위젯 (Windows TitleBar 드래그와 충돌하지 않게 MouseDown에서 prevent_default)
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
        let top = [
            (
                LeftTool::Project,
                IconName::Folder,
                "left-project",
                project_tip,
            ),
            (
                LeftTool::Changes,
                IconName::FileDiff,
                "left-changes",
                "변경".to_string(),
            ),
            (
                LeftTool::Structure,
                IconName::ListTree,
                "left-structure",
                "구조".to_string(),
            ),
        ];
        let bottom = [
            (
                BottomTool::Build,
                IconName::Hammer,
                "bottom-build",
                "빌드".to_string(),
            ),
            (
                BottomTool::Problems,
                IconName::CircleAlert,
                "bottom-problems",
                "문제".to_string(),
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
            (
                RightTool::Agents,
                IconName::Bot,
                "right-agents",
                "에이전트".to_string(),
            ),
            (
                RightTool::Notes,
                IconName::MessageSquare,
                "right-notes",
                "지시 기록".to_string(),
            ),
        ];
        // 에이전트 창을 닫아 둬도 확인이 필요한 에이전트가 있으면 막대 아이콘에 주황 점을 띄운다.
        let blocked = self.agents.read(cx).blocked_count() > 0;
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

    fn left_panel(&self) -> AnyElement {
        let Some(tool) = self.left else {
            return div().into_any_element();
        };
        let (title, body) = match tool {
            LeftTool::Project => (
                "프로젝트",
                placeholder(
                    "열린 프로젝트가 없어요",
                    "상단 프로젝트 위젯이나 단축키로 폴더를 열어 주세요",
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
        tool_window(title, None, body).into_any_element()
    }

    fn right_panel(&self) -> AnyElement {
        match self.right {
            Some(RightTool::Agents) => self.agents.clone().into_any_element(),
            Some(RightTool::Notes) => tool_window(
                "지시 기록",
                None,
                placeholder("LLM에게 보낸 지시와 반영 상태", "3단계에서 만들어요"),
            )
            .into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn bottom_panel(&self) -> AnyElement {
        let Some(tool) = self.bottom else {
            return div().into_any_element();
        };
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
        tool_window(title, None, body).into_any_element()
    }

    fn editor_area(&self) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(EDITOR_BG))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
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

    fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let (color, text) = self.agents.read(cx).status_summary();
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
        let center_split = v_resizable("workbench-v-split")
            .with_state(&self.v_split)
            .child(
                resizable_panel()
                    .size_range(px(160.)..Pixels::MAX)
                    .child(self.editor_area()),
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
            .key_context(keymap::WORKBENCH_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_action(cx.listener(Self::on_toggle_project_panel))
            .on_action(cx.listener(Self::on_search_everywhere))
            .on_action(cx.listener(Self::on_go_to_file))
            .on_action(cx.listener(Self::on_recent_files))
            .on_action(cx.listener(Self::on_open_project))
            .on_action(cx.listener(Self::on_locate_current_file))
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
                cx.new(|cx| Workbench::new(launched, window, cx))
            })
            .expect("창을 열지 못함");
            cx.activate(true);
        });
}
