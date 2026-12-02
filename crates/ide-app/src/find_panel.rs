//! 하단 "찾기" 도구 창 (`Entity<FindPanel>`, `⌥3` / `Alt+3`).
//!
//! - 참조 찾기(`⇧F12`): 호출 / 정의·선언 / 그 밖의 사용 / 확실하지 않음(기본 접힘) 4묶음으로 보여 준다.
//! - 부르는 곳(`⌥⌘F`): 먼저 `SymbolIndex`의 `UsageKind::Call`을 `container`별로 즉시 보여 주고,
//!   `clangd` 답(`Calls(Incoming)`)이 도착하면 통째로 바꿔 머리에 `"정확"` 칩을 붙인다.
//! - 부르는 대상: `clangd`의 `Calls(Outgoing)` 전용. 항목 = 불리는 함수, 펼치면 호출 줄들, 누르면 이동.
//! - 맨 위에 `"다른 클래스의 같은 이름 N건은 뺐어요"` 안내를 표시한다 (`clangd` 정확 답에는 숨김).

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::clangd::{CallDir, CallEdge, Calls};
use ide_core::symbols::{Symbol, Usage, UsageKind, UsageScope, Usages};

use crate::keymap::{self, ShortcutId};
use crate::symbols_ui::{format_symbol_location, symbol_kind_visual, usage_kind_visual};
use crate::theme::*;

/// 찾기 도구 창 표시 모드.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindViewMode {
    /// 참조 전체 (호출 / 정의·선언 / 그 밖의 사용 / 확실하지 않음).
    Usages,
    /// 부르는 곳 (이 함수를 부르는 함수들).
    IncomingCalls,
    /// 부르는 대상 (이 함수가 부르는 함수들, clangd 전용).
    OutgoingCalls,
}

/// 찾기 도구 창에서 워크벤치로 알리는 이벤트.
pub enum FindPanelEvent {
    /// 결과 항목을 눌러 해당 파일·줄·열로 이동.
    JumpTo { path: PathBuf, line: u32, col: u32 },
    /// 현재 대상 심볼·모드를 다시 검색.
    Refresh {
        target: Symbol,
        mode: FindViewMode,
        query_pos: Option<(PathBuf, u32, u32)>,
    },
    /// "라이브러리 포함" 토글 또는 `[포함해서 찾기]` 클릭으로 검색 범위가 바뀜.
    ScopeChanged {
        target: Option<Symbol>,
        mode: FindViewMode,
        query_pos: Option<(PathBuf, u32, u32)>,
    },
    /// 머리글 모드 전환("참조 전체" / "부르는 곳" / "부르는 대상") 클릭.
    ModeChanged {
        target: Option<Symbol>,
        mode: FindViewMode,
        query_pos: Option<(PathBuf, u32, u32)>,
    },
}

/// 참조 전체 모드에서 나눈 4개 묶음.
#[derive(Debug, Default)]
pub struct UsageGroups<'a> {
    pub calls: Vec<&'a Usage>,
    pub defs_decls: Vec<&'a Usage>,
    pub others: Vec<&'a Usage>,
    pub uncertain: Vec<&'a Usage>,
}

impl<'a> UsageGroups<'a> {
    pub fn sure_count(&self) -> usize {
        self.calls.len() + self.defs_decls.len() + self.others.len()
    }
}

/// 호출하는 곳 모드에서 `container`(부른 함수)별로 묶은 결과.
#[derive(Debug, Default)]
pub struct IncomingCallGroups<'a> {
    /// `(부른 함수 이름, 호출 목록)` 정렬 목록.
    pub callers: Vec<(String, Vec<&'a Usage>)>,
    /// 확실하지 않은 호출(`!sure && Call`).
    pub uncertain_calls: Vec<&'a Usage>,
}

impl<'a> IncomingCallGroups<'a> {
    pub fn sure_call_count(&self) -> usize {
        self.callers.iter().map(|(_, list)| list.len()).sum()
    }
}

/// 참조 목록을 계약서 4-3 순서(호출 / 정의·선언 / 그 밖의 사용 / 확실하지 않음)로 묶는다.
pub fn group_usages(items: &[Usage]) -> UsageGroups<'_> {
    let mut groups = UsageGroups::default();
    for item in items {
        if !item.sure {
            groups.uncertain.push(item);
            continue;
        }
        match item.kind {
            UsageKind::Call => groups.calls.push(item),
            UsageKind::Definition | UsageKind::Declaration => groups.defs_decls.push(item),
            UsageKind::Other => groups.others.push(item),
        }
    }
    groups
}

/// 참조 목록에서 호출(`UsageKind::Call`)만 골라 `container`(부른 함수)별로 묶는다.
pub fn group_incoming_calls(items: &[Usage]) -> IncomingCallGroups<'_> {
    let mut by_caller: BTreeMap<String, Vec<&Usage>> = BTreeMap::new();
    let mut uncertain_calls = Vec::new();
    for item in items {
        if item.kind != UsageKind::Call {
            continue;
        }
        if !item.sure {
            uncertain_calls.push(item);
            continue;
        }
        let key = item
            .container
            .clone()
            .unwrap_or_else(|| "(전역 / 최상위)".to_string());
        by_caller.entry(key).or_default().push(item);
    }
    IncomingCallGroups {
        callers: by_caller.into_iter().collect(),
        uncertain_calls,
    }
}

/// `Calls` 결과의 표시 건수 (호출 위치 총합, 호출 위치가 비어 있는 간선만 있으면 간선 수).
pub fn calls_result_count(calls: &Calls) -> usize {
    let sites: usize = calls.edges.iter().map(|e| e.sites.len()).sum();
    if sites > 0 { sites } else { calls.edges.len() }
}

const GROUP_UNCERTAIN: &str = "group:uncertain";
const GROUP_UNCERTAIN_CALLS: &str = "group:uncertain-calls";

/// 하단 "찾기" 도구 창 독립 엔티티.
pub struct FindPanel {
    project_opened: bool,
    mode: FindViewMode,
    /// "라이브러리 포함" 토글 상태 (기본 false = 내 코드만). 창을 닫아도 마지막 선택을 기억한다.
    include_libraries: bool,
    /// 현재 로딩 중이거나 표시 중인 대상 심볼 (로딩 중 토글·모드 변경 시에도 재검색 가능).
    current_target: Option<Symbol>,
    /// clangd 질의에 재사용할 원래 커서 또는 심볼 이름 자리 `(경로, 1-based 줄, 0-based 바이트 열)`.
    current_query_pos: Option<(PathBuf, u32, u32)>,
    loading_name: Option<String>,
    /// 6단계: `clangd` 정밀 질의가 백그라운드에서 진행 중인지 여부 (`"clangd 확인 중…"` 표시).
    clangd_checking: bool,
    /// 6단계: 현재 표시 중인 결과가 `clangd` 정밀 답인지 여부 (`"정확"` 칩 표시).
    is_exact: bool,
    usages: Option<Usages>,
    /// 6단계: `clangd::calls`로 받은 부르는 곳 / 부르는 대상 결과.
    calls: Option<Calls>,
    /// 준비 전 안내 등 빈 결과 메시지 (예: `"정밀 탐색이 준비되면 보여요"`).
    status_message: Option<String>,
    /// 현재 결과를 검색할 때 적용한 범위.
    result_scope: UsageScope,
    /// `UsageScope::Project`로 찾았을 때 같은 이름이 언급된 라이브러리 파일 수.
    library_mentions: usize,
    /// 접혀 있는 그룹 키 집합. 확실하지 않은 묶음은 기본으로 접어 둔다.
    collapsed_groups: HashSet<String>,
    /// 마지막으로 클릭한 항목 식별자(강조 표시용).
    selected_key: Option<(PathBuf, u32, u32)>,
}

impl EventEmitter<FindPanelEvent> for FindPanel {}

impl FindPanel {
    pub fn new() -> Self {
        Self {
            project_opened: false,
            mode: FindViewMode::Usages,
            include_libraries: false,
            current_target: None,
            current_query_pos: None,
            loading_name: None,
            clangd_checking: false,
            is_exact: false,
            usages: None,
            calls: None,
            status_message: None,
            result_scope: UsageScope::Project,
            library_mentions: 0,
            collapsed_groups: default_collapsed_groups(),
            selected_key: None,
        }
    }

    pub fn is_exact(&self) -> bool {
        self.is_exact
    }

    /// 현재 "라이브러리 포함" 토글에 대응하는 `UsageScope` (기본 `UsageScope::Project`).
    pub fn usage_scope(&self) -> UsageScope {
        if self.include_libraries {
            UsageScope::All
        } else {
            UsageScope::Project
        }
    }

    /// 외부(예: 사용처 팝업의 `[포함해서 찾기]`)에서 "라이브러리 포함" 토글 상태를 바꾼다.
    pub fn set_include_libraries(&mut self, include: bool, cx: &mut Context<Self>) {
        if self.include_libraries != include {
            self.include_libraries = include;
            cx.notify();
        }
    }

    pub fn result_count(&self) -> usize {
        if let Some(calls) = &self.calls {
            return calls_result_count(calls);
        }
        let Some(usages) = &self.usages else {
            return 0;
        };
        match self.mode {
            FindViewMode::Usages => usages.items.iter().filter(|u| u.sure).count(),
            FindViewMode::IncomingCalls => usages
                .items
                .iter()
                .filter(|u| u.sure && u.kind == UsageKind::Call)
                .count(),
            FindViewMode::OutgoingCalls => 0,
        }
    }

    pub fn reset_for_project(&mut self, project_opened: bool, cx: &mut Context<Self>) {
        self.project_opened = project_opened;
        self.current_target = None;
        self.current_query_pos = None;
        self.loading_name = None;
        self.clangd_checking = false;
        self.is_exact = false;
        self.usages = None;
        self.calls = None;
        self.status_message = None;
        self.result_scope = UsageScope::Project;
        self.library_mentions = 0;
        self.collapsed_groups = default_collapsed_groups();
        self.selected_key = None;
        cx.notify();
    }

    pub fn set_loading(
        &mut self,
        target: Symbol,
        query_pos: Option<(PathBuf, u32, u32)>,
        mode: FindViewMode,
        clangd_checking: bool,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        self.loading_name = Some(target.qualified_name());
        self.current_target = Some(target);
        self.current_query_pos = query_pos;
        self.clangd_checking = clangd_checking;
        self.is_exact = false;
        self.calls = None;
        if mode == FindViewMode::OutgoingCalls {
            self.usages = None;
        }
        self.status_message = None;
        cx.notify();
    }

    /// 참조 목록(`SymbolIndex` 빠른 답 또는 `clangd::usages` 정확 답)을 반영한다.
    #[allow(clippy::too_many_arguments)]
    pub fn set_result(
        &mut self,
        usages: Usages,
        query_pos: Option<(PathBuf, u32, u32)>,
        mode: FindViewMode,
        scope: UsageScope,
        library_mentions: usize,
        exact: bool,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        self.loading_name = None;
        self.status_message = None;
        self.current_target = Some(usages.target.clone());
        if query_pos.is_some() {
            self.current_query_pos = query_pos;
        }
        self.usages = Some(usages);
        self.calls = None;
        self.is_exact = exact;
        if exact {
            self.clangd_checking = false;
        }
        self.result_scope = scope;
        self.library_mentions = library_mentions;
        self.collapsed_groups = default_collapsed_groups();
        self.selected_key = None;
        cx.notify();
    }

    /// `clangd::calls` 정밀 호출 관계(부르는 곳 / 부르는 대상) 결과를 반영한다.
    pub fn set_calls_result(
        &mut self,
        calls: Calls,
        query_pos: Option<(PathBuf, u32, u32)>,
        scope: UsageScope,
        cx: &mut Context<Self>,
    ) {
        self.mode = match calls.dir {
            CallDir::Incoming => FindViewMode::IncomingCalls,
            CallDir::Outgoing => FindViewMode::OutgoingCalls,
        };
        self.loading_name = None;
        self.status_message = None;
        self.clangd_checking = false;
        self.is_exact = true;
        self.current_target = Some(calls.target.clone());
        if query_pos.is_some() {
            self.current_query_pos = query_pos;
        }
        self.usages = None;
        self.calls = Some(calls);
        self.result_scope = scope;
        self.library_mentions = 0;
        self.collapsed_groups = default_collapsed_groups();
        self.selected_key = None;
        cx.notify();
    }

    /// `clangd` 확인 중 표시만 바꾼다 (실패·시간 초과 시 지금 엔진 답을 유지하면서 표시만 제거).
    pub fn set_clangd_checking(&mut self, checking: bool, cx: &mut Context<Self>) {
        if self.clangd_checking != checking {
            self.clangd_checking = checking;
            cx.notify();
        }
    }

    /// 준비 전("정밀 탐색이 준비되면 보여요")이나 빈 결과 안내를 표시한다.
    pub fn set_status_message(
        &mut self,
        target: Option<Symbol>,
        query_pos: Option<(PathBuf, u32, u32)>,
        mode: FindViewMode,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        self.loading_name = None;
        self.clangd_checking = false;
        self.is_exact = false;
        if target.is_some() {
            self.current_target = target;
        }
        if query_pos.is_some() {
            self.current_query_pos = query_pos;
        }
        self.usages = None;
        self.calls = None;
        self.status_message = Some(message.into());
        self.selected_key = None;
        cx.notify();
    }

    fn toggle_group(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.collapsed_groups.remove(key) {
            self.collapsed_groups.insert(key.to_string());
        }
        cx.notify();
    }

    fn switch_mode(&mut self, mode: FindViewMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        let target = self.current_target.clone();
        let query_pos = self.current_query_pos.clone();
        cx.emit(FindPanelEvent::ModeChanged {
            target,
            mode,
            query_pos,
        });
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let mode = self.mode;
        let target_info = if let Some(calls) = &self.calls {
            let (icon, color) = symbol_kind_visual(calls.target.kind);
            let count = calls_result_count(calls);
            Some((
                icon,
                color,
                calls.target.qualified_name(),
                count,
                0usize,
                calls.target.clone(),
            ))
        } else if let Some(u) = &self.usages {
            let (icon, color) = symbol_kind_visual(u.target.kind);
            let sure = match self.mode {
                FindViewMode::Usages => u.items.iter().filter(|i| i.sure).count(),
                FindViewMode::IncomingCalls => u
                    .items
                    .iter()
                    .filter(|i| i.sure && i.kind == UsageKind::Call)
                    .count(),
                FindViewMode::OutgoingCalls => 0,
            };
            let uncertain = if self.is_exact {
                0
            } else {
                match self.mode {
                    FindViewMode::Usages => u.items.iter().filter(|i| !i.sure).count(),
                    FindViewMode::IncomingCalls => u
                        .items
                        .iter()
                        .filter(|i| !i.sure && i.kind == UsageKind::Call)
                        .count(),
                    FindViewMode::OutgoingCalls => 0,
                }
            };
            Some((
                icon,
                color,
                u.target.qualified_name(),
                sure,
                uncertain,
                u.target.clone(),
            ))
        } else {
            self.current_target.as_ref().map(|sym| {
                let (icon, color) = symbol_kind_visual(sym.kind);
                (icon, color, sym.qualified_name(), 0, 0, sym.clone())
            })
        };

        let has_result_counts = self.calls.is_some() || self.usages.is_some();
        let is_exact = self.is_exact;
        let clangd_checking = self.clangd_checking;
        let query_pos_for_refresh = self.current_query_pos.clone();

        div()
            .flex_shrink_0()
            .h(px(PANEL_HEADER_H))
            .px_3()
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("찾기"))
            .when_some(self.loading_name.clone(), |d, name| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(INFO))
                        .child(Icon::new(IconName::LoaderCircle).size_3p5())
                        .child(format!("'{name}' 검색 중…")),
                )
            })
            .when(self.loading_name.is_none(), |d| {
                d.when_some(
                    target_info.clone(),
                    |d, (icon, color, name, sure, uncertain, _)| {
                        d.child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    Icon::new(icon)
                                        .size_3p5()
                                        .flex_shrink_0()
                                        .text_color(rgb(color)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(FONT_SMALL))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child(name),
                                )
                                .when(has_result_counts, |row| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .px_1p5()
                                            .rounded(px(10.))
                                            .bg(rgb(TOGGLE_ACTIVE_BG))
                                            .text_size(px(11.))
                                            .text_color(rgb(TEXT))
                                            .child(if uncertain > 0 {
                                                format!("{sure}건 (+불확실 {uncertain})")
                                            } else {
                                                format!("{sure}건")
                                            }),
                                    )
                                })
                                .when(is_exact, |row| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .px_1p5()
                                            .rounded(px(10.))
                                            .bg(rgb(0x1f3a29))
                                            .border_1()
                                            .border_color(rgb(SUCCESS))
                                            .text_size(px(10.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(SUCCESS))
                                            .child("정확"),
                                    )
                                })
                                .when(clangd_checking, |row| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_size(px(11.))
                                            .text_color(rgb(INFO))
                                            .child(Icon::new(IconName::LoaderCircle).size_3())
                                            .child("clangd 확인 중…"),
                                    )
                                }),
                        )
                    },
                )
            })
            .child(div().flex_1())
            .child({
                let include_libs = self.include_libraries;
                div()
                    .id("find-toggle-libraries")
                    .flex_shrink_0()
                    .px_2()
                    .py_0p5()
                    .rounded(px(4.))
                    .border_1()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(11.))
                    .when(include_libs, |d| {
                        d.bg(rgb(TOGGLE_ACTIVE_BG))
                            .border_color(rgb(TAB_ACTIVE_BORDER))
                            .text_color(rgb(TEXT))
                    })
                    .when(!include_libs, |d| {
                        d.bg(rgb(EDITOR_BG))
                            .border_color(rgb(SEAM))
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                    })
                    .tooltip(|window, cx| {
                        Tooltip::new(
                            "기본은 내 코드만 찾습니다. 켜면 ThirdParty 등 라이브러리 파일까지 함께 찾습니다.",
                        )
                        .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.include_libraries = !this.include_libraries;
                        let target = this.current_target.clone();
                        let mode = this.mode;
                        let query_pos = this.current_query_pos.clone();
                        cx.emit(FindPanelEvent::ScopeChanged {
                            target,
                            mode,
                            query_pos,
                        });
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if include_libs {
                            IconName::SquareCheck
                        } else {
                            IconName::Square
                        })
                        .size_3()
                        .text_color(rgb(if include_libs { LINK } else { MUTED })),
                    )
                    .child("라이브러리 포함")
            })
            .when(self.current_target.is_some(), |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            mode_pill("find-mode-usages", "참조 전체", mode == FindViewMode::Usages)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.switch_mode(FindViewMode::Usages, cx);
                                })),
                        )
                        .child(
                            mode_pill(
                                "find-mode-calls",
                                "부르는 곳",
                                mode == FindViewMode::IncomingCalls,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_mode(FindViewMode::IncomingCalls, cx);
                            })),
                        )
                        .child(
                            mode_pill(
                                "find-mode-outgoing",
                                "부르는 대상",
                                mode == FindViewMode::OutgoingCalls,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_mode(FindViewMode::OutgoingCalls, cx);
                            })),
                        ),
                )
            })
            .when_some(target_info, |d, (_, _, _, _, _, target)| {
                d.child(
                    div()
                        .id("find-panel-refresh")
                        .flex_shrink_0()
                        .size(px(24.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                        .tooltip(|window, cx| Tooltip::new("다시 찾기").build(window, cx))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(FindPanelEvent::Refresh {
                                target: target.clone(),
                                mode,
                                query_pos: query_pos_for_refresh.clone(),
                            });
                        }))
                        .child(Icon::new(IconName::RefreshCw).size_3p5()),
                )
            })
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
                        .child("프로젝트를 연 뒤 심볼 위에서 참조 찾기를 실행해 주세요"),
                );
        }

        if let Some(msg) = &self.status_message {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(rgb(MUTED)).child(msg.clone()));
        }

        // clangd 정밀 호출 관계 (`Calls`: Incoming / Outgoing)
        if let Some(calls) = &self.calls {
            return self.render_calls_body(calls, cx);
        }

        let Some(usages) = &self.usages else {
            if self.loading_name.is_some() {
                return div()
                    .p_3()
                    .text_color(rgb(MUTED))
                    .child("결과를 불러오는 중…");
            }
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(rgb(MUTED)).child("찾은 참조 결과가 없어요"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child(format!(
                            "에디터에서 심볼 위에 커서를 두고 {} (참조 찾기) 또는 {} (부르는 곳)을 눌러 보세요",
                            keymap::display(ShortcutId::FindUsages),
                            keymap::display(ShortcutId::ShowIncomingCalls),
                        )),
                );
        };

        let mut container = div().py_1().flex().flex_col().gap_1();

        if self.result_scope == UsageScope::Project && self.library_mentions > 0 {
            let target_for_all = usages.target.clone();
            let mode = self.mode;
            let query_pos = self.current_query_pos.clone();
            container = container.child(
                div()
                    .mx_2()
                    .mb_1()
                    .px_2p5()
                    .py_1()
                    .rounded(px(4.))
                    .bg(rgb(EDITOR_BG))
                    .border_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(MUTED))
                    .child(Icon::new(IconName::Info).size_3p5().text_color(rgb(INFO)))
                    .child(format!(
                        "라이브러리 파일 {}개에도 같은 이름이 있어요",
                        self.library_mentions
                    ))
                    .child(
                        div()
                            .id("find-include-libraries-now")
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(TOGGLE_ACTIVE_BG))
                            .border_1()
                            .border_color(rgb(TAB_ACTIVE_BORDER))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.include_libraries = true;
                                cx.emit(FindPanelEvent::ScopeChanged {
                                    target: Some(target_for_all.clone()),
                                    mode,
                                    query_pos: query_pos.clone(),
                                });
                                cx.notify();
                            }))
                            .child("포함해서 찾기"),
                    ),
            );
        }

        if !self.is_exact && usages.hidden_other_class > 0 {
            container = container.child(
                div()
                    .mx_2()
                    .mb_1()
                    .px_2p5()
                    .py_1()
                    .rounded(px(4.))
                    .bg(rgb(EDITOR_BG))
                    .border_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(MUTED))
                    .child(Icon::new(IconName::Info).size_3p5().text_color(rgb(INFO)))
                    .child(format!(
                        "다른 클래스의 같은 이름 {}건은 뺐어요",
                        usages.hidden_other_class
                    )),
            );
        }

        match self.mode {
            FindViewMode::Usages => {
                let groups = group_usages(&usages.items);
                if groups.sure_count() == 0 && (self.is_exact || groups.uncertain.is_empty()) {
                    return container.child(
                        div()
                            .px_3()
                            .py_3()
                            .text_color(rgb(MUTED))
                            .child("일치하는 참조를 찾지 못했어요"),
                    );
                }
                if !groups.calls.is_empty() {
                    container = container.child(self.render_group(
                        "group:calls",
                        "호출",
                        &groups.calls,
                        true,
                        cx,
                    ));
                }
                if !groups.defs_decls.is_empty() {
                    container = container.child(self.render_group(
                        "group:defs",
                        "정의·선언",
                        &groups.defs_decls,
                        true,
                        cx,
                    ));
                }
                if !groups.others.is_empty() {
                    container = container.child(self.render_group(
                        "group:others",
                        "그 밖의 사용",
                        &groups.others,
                        true,
                        cx,
                    ));
                }
                if !self.is_exact && !groups.uncertain.is_empty() {
                    container = container.child(self.render_group(
                        GROUP_UNCERTAIN,
                        "확실하지 않음",
                        &groups.uncertain,
                        true,
                        cx,
                    ));
                }
            }
            FindViewMode::IncomingCalls => {
                let groups = group_incoming_calls(&usages.items);
                if groups.sure_call_count() == 0
                    && (self.is_exact || groups.uncertain_calls.is_empty())
                {
                    return container.child(
                        div()
                            .px_3()
                            .py_3()
                            .text_color(rgb(MUTED))
                            .child("이 심볼을 부르는 곳을 찾지 못했어요"),
                    );
                }
                for (ix, (caller, list)) in groups.callers.iter().enumerate() {
                    let group_key = format!("caller:{ix}:{caller}");
                    container =
                        container.child(self.render_group(&group_key, caller, list, false, cx));
                }
                if !self.is_exact && !groups.uncertain_calls.is_empty() {
                    container = container.child(self.render_group(
                        GROUP_UNCERTAIN_CALLS,
                        "확실하지 않은 호출",
                        &groups.uncertain_calls,
                        true,
                        cx,
                    ));
                }
            }
            FindViewMode::OutgoingCalls => {
                return container.child(
                    div()
                        .px_3()
                        .py_3()
                        .text_color(rgb(MUTED))
                        .child("정밀 탐색이 준비되면 보여요"),
                );
            }
        }

        container
    }

    fn render_calls_body(&self, calls: &Calls, cx: &mut Context<Self>) -> Div {
        let mut container = div().py_1().flex().flex_col().gap_1();
        if calls.edges.is_empty() {
            let empty_text = match calls.dir {
                CallDir::Incoming => "이 함수를 부르는 곳을 찾지 못했어요",
                CallDir::Outgoing => "이 함수가 부르는 대상을 찾지 못했어요",
            };
            return container.child(div().px_3().py_3().text_color(rgb(MUTED)).child(empty_text));
        }

        for (ix, edge) in calls.edges.iter().enumerate() {
            container = container.child(self.render_call_edge(calls.dir, ix, edge, cx));
        }
        container
    }

    fn render_call_edge(
        &self,
        dir: CallDir,
        ix: usize,
        edge: &CallEdge,
        cx: &mut Context<Self>,
    ) -> Div {
        let group_key = format!("call-edge:{ix}:{}", edge.other.qualified_name());
        let collapsed = self.collapsed_groups.contains(&group_key);
        let key_owned = group_key.clone();
        let chevron = if collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        let icon = match dir {
            CallDir::Incoming => IconName::PhoneIncoming,
            CallDir::Outgoing => IconName::PhoneOutgoing,
        };
        let title = edge.other.qualified_name();
        let other_loc = format_symbol_location(&edge.other.path, edge.other.line);
        let other_path = edge.other.path.clone();
        let other_line = edge.other.line;
        let other_col = edge.other.col;
        let has_sites = !edge.sites.is_empty();
        let other_path_for_hdr = other_path.clone();

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("find-edge-hdr-{ix}")))
                    .mx_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER_BG)))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if has_sites {
                            this.toggle_group(&key_owned, cx);
                        } else {
                            this.selected_key =
                                Some((other_path_for_hdr.clone(), other_line, other_col));
                            cx.emit(FindPanelEvent::JumpTo {
                                path: other_path_for_hdr.clone(),
                                line: other_line,
                                col: other_col,
                            });
                            cx.notify();
                        }
                    }))
                    .child(if has_sites {
                        Icon::new(chevron)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(MUTED))
                            .into_any_element()
                    } else {
                        div().w(px(14.)).flex_shrink_0().into_any_element()
                    })
                    .child(
                        Icon::new(icon)
                            .size_3()
                            .flex_shrink_0()
                            .text_color(rgb(0xff8000)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(FONT_SMALL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(title),
                    )
                    .when(has_sites, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded(px(10.))
                                .bg(rgb(HOVER_BG))
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .child(edge.sites.len().to_string()),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id(SharedString::from(format!("find-edge-def-{ix}")))
                            .flex_shrink_0()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .hover(|s| s.bg(rgb(SELECTED_BG)).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| {
                                Tooltip::new("이 함수 위치로 이동").build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.selected_key =
                                    Some((other_path.clone(), other_line, other_col));
                                cx.emit(FindPanelEvent::JumpTo {
                                    path: other_path.clone(),
                                    line: other_line,
                                    col: other_col,
                                });
                                cx.notify();
                            }))
                            .child(other_loc),
                    ),
            )
            .when(has_sites && !collapsed, |d| {
                d.children(edge.sites.iter().enumerate().map(|(site_ix, site)| {
                    let path = site.path.clone();
                    let line = site.line;
                    let col = site.col;
                    let row_key = (path.clone(), line, col);
                    let is_selected = self.selected_key.as_ref() == Some(&row_key);
                    let loc = format_symbol_location(&site.path, site.line);
                    let (kind_label, kind_color) = usage_kind_visual(site.kind);
                    let preview = site.line_text.clone();

                    div()
                        .id(SharedString::from(format!("find-edge-site-{ix}-{site_ix}")))
                        .mx_2()
                        .pl(px(22.))
                        .pr_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(FONT_SMALL))
                        .when(is_selected, |r| r.bg(rgb(SELECTED_BG)))
                        .when(!is_selected, |r| r.hover(|s| s.bg(rgb(HOVER_BG))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_key = Some(row_key.clone());
                            cx.emit(FindPanelEvent::JumpTo {
                                path: path.clone(),
                                line,
                                col,
                            });
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .rounded(px(3.))
                                .bg(rgb(EDITOR_BG))
                                .text_size(px(10.))
                                .text_color(rgb(kind_color))
                                .child(kind_label),
                        )
                        .child(div().flex_shrink_0().text_color(rgb(LINK)).child(loc))
                        .child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("·"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(TEXT))
                                .child(preview),
                        )
                }))
            })
    }

    fn render_group(
        &self,
        group_key: &str,
        title: &str,
        items: &[&Usage],
        show_container: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let collapsed = self.collapsed_groups.contains(group_key);
        let key_owned = group_key.to_string();
        let chevron = if collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        let is_uncertain = group_key == GROUP_UNCERTAIN || group_key == GROUP_UNCERTAIN_CALLS;

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("find-hdr-{group_key}")))
                    .mx_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER_BG)))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_group(&key_owned, cx);
                    }))
                    .child(Icon::new(chevron).size_3p5().text_color(rgb(MUTED)))
                    .when(!show_container, |d| {
                        d.child(
                            Icon::new(IconName::PhoneIncoming)
                                .size_3()
                                .text_color(rgb(0xff8000)),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(FONT_SMALL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if is_uncertain { MUTED } else { TEXT }))
                            .child(title.to_string()),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .rounded(px(10.))
                            .bg(rgb(HOVER_BG))
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(items.len().to_string()),
                    )
                    .when(is_uncertain && collapsed, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(SUBTLE))
                                .child("눌러서 펼치기"),
                        )
                    }),
            )
            .when(!collapsed, |d| {
                d.children(items.iter().enumerate().map(|(ix, usage)| {
                    let path = usage.path.clone();
                    let line = usage.line;
                    let col = usage.col;
                    let row_key = (path.clone(), line, col);
                    let is_selected = self.selected_key.as_ref() == Some(&row_key);
                    let loc = format_symbol_location(&usage.path, usage.line);
                    let (kind_label, kind_color) = usage_kind_visual(usage.kind);
                    let container_label = if show_container {
                        usage.container.clone()
                    } else {
                        None
                    };
                    let preview = usage.line_text.clone();

                    div()
                        .id(SharedString::from(format!("find-row-{group_key}-{ix}")))
                        .mx_2()
                        .pl(px(22.))
                        .pr_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(FONT_SMALL))
                        .when(is_selected, |r| r.bg(rgb(SELECTED_BG)))
                        .when(!is_selected, |r| r.hover(|s| s.bg(rgb(HOVER_BG))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_key = Some(row_key.clone());
                            cx.emit(FindPanelEvent::JumpTo {
                                path: path.clone(),
                                line,
                                col,
                            });
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .rounded(px(3.))
                                .bg(rgb(EDITOR_BG))
                                .text_size(px(10.))
                                .text_color(rgb(kind_color))
                                .child(kind_label),
                        )
                        .child(div().flex_shrink_0().text_color(rgb(LINK)).child(loc))
                        .when_some(container_label, |r, func| {
                            r.child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("·"))
                                .child(div().flex_shrink_0().text_color(rgb(0xff8000)).child(func))
                        })
                        .child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("·"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(if usage.sure { TEXT } else { MUTED }))
                                .child(preview),
                        )
                }))
            })
    }
}

impl Render for FindPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .child(self.header(cx))
            .child(
                div()
                    .id("find-panel-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
    }
}

fn default_collapsed_groups() -> HashSet<String> {
    let mut set = HashSet::new();
    set.insert(GROUP_UNCERTAIN.to_string());
    set.insert(GROUP_UNCERTAIN_CALLS.to_string());
    set
}

fn mode_pill(id: &'static str, label: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px_2p5()
        .rounded(px(6.))
        .border_1()
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(FONT_SMALL))
        .when(active, |d| {
            d.bg(rgb(TAB_ACTIVE_BG))
                .border_color(rgb(TAB_ACTIVE_BORDER))
                .text_color(rgb(TEXT))
        })
        .when(!active, |d| {
            d.border_color(transparent_black())
                .text_color(rgb(MUTED))
                .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ide_core::clangd::{CallDir, CallEdge, Calls};
    use ide_core::symbols::{Symbol, SymbolKind, Usage, UsageKind};

    use super::{calls_result_count, group_incoming_calls, group_usages};

    fn mk_usage(
        path: &str,
        line: u32,
        kind: UsageKind,
        sure: bool,
        container: Option<&str>,
    ) -> Usage {
        Usage {
            path: PathBuf::from(path),
            line,
            col: 4,
            len: 4,
            kind,
            sure,
            line_text: format!("Send(x); // line {line}"),
            container: container.map(str::to_string),
        }
    }

    #[test]
    fn groups_usages_into_four_contract_buckets() {
        let items = vec![
            mk_usage(
                "src/net/PacketHandler.cpp",
                10,
                UsageKind::Call,
                true,
                Some("PacketHandler::OnLogin"),
            ),
            mk_usage(
                "src/net/PacketHandler.cpp",
                42,
                UsageKind::Definition,
                true,
                None,
            ),
            mk_usage(
                "src/net/PacketHandler.h",
                14,
                UsageKind::Declaration,
                true,
                Some("PacketHandler"),
            ),
            mk_usage("src/main.cpp", 8, UsageKind::Other, true, Some("main")),
            mk_usage(
                "src/game/Player.cpp",
                30,
                UsageKind::Call,
                false,
                Some("Player::Tick"),
            ),
        ];

        let g = group_usages(&items);
        assert_eq!(g.calls.len(), 1);
        assert_eq!(g.defs_decls.len(), 2);
        assert_eq!(g.others.len(), 1);
        assert_eq!(g.uncertain.len(), 1);
        assert_eq!(g.sure_count(), 4);
    }

    #[test]
    fn groups_incoming_calls_by_container_and_separates_uncertain() {
        let items = vec![
            mk_usage(
                "src/net/PacketHandler.cpp",
                20,
                UsageKind::Call,
                true,
                Some("PacketHandler::OnLogin"),
            ),
            mk_usage(
                "src/net/PacketHandler.cpp",
                28,
                UsageKind::Call,
                true,
                Some("PacketHandler::OnLogin"),
            ),
            mk_usage(
                "src/net/PacketHandler.cpp",
                55,
                UsageKind::Call,
                true,
                Some("PacketHandler::OnChat"),
            ),
            mk_usage(
                "src/net/PacketHandler.cpp",
                42,
                UsageKind::Definition,
                true,
                None,
            ),
            mk_usage(
                "src/game/Player.cpp",
                30,
                UsageKind::Call,
                false,
                Some("Player::Tick"),
            ),
            mk_usage("src/main.cpp", 5, UsageKind::Call, true, None),
        ];

        let g = group_incoming_calls(&items);
        assert_eq!(g.sure_call_count(), 4);
        assert_eq!(g.uncertain_calls.len(), 1);
        assert_eq!(g.callers.len(), 3);
        assert_eq!(g.callers[0].0, "(전역 / 최상위)");
        assert_eq!(g.callers[1].0, "PacketHandler::OnChat");
        assert_eq!(g.callers[1].1.len(), 1);
        assert_eq!(g.callers[2].0, "PacketHandler::OnLogin");
        assert_eq!(g.callers[2].1.len(), 2);
    }

    #[test]
    fn counts_call_sites_for_clangd_calls_result() {
        let sym = Symbol {
            name: "Update".into(),
            scope: Some("Player".into()),
            kind: SymbolKind::Method,
            path: PathBuf::from("src/Player.cpp"),
            line: 10,
            col: 4,
            end_line: 20,
            is_definition: true,
            from_macro: false,
        };
        let calls = Calls {
            target: sym.clone(),
            dir: CallDir::Outgoing,
            edges: vec![
                CallEdge {
                    other: sym.clone(),
                    sites: vec![
                        mk_usage("src/Handler.cpp", 12, UsageKind::Call, true, None),
                        mk_usage("src/Handler.cpp", 18, UsageKind::Call, true, None),
                    ],
                },
                CallEdge {
                    other: sym,
                    sites: vec![mk_usage("src/Handler.cpp", 22, UsageKind::Call, true, None)],
                },
            ],
        };
        assert_eq!(calls_result_count(&calls), 3);
    }
}
