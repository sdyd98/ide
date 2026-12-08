use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::clangd::{CallDir, CallEdge, Calls};
use ide_core::symbols::{Symbol, Usage, UsageKind, UsageScope, Usages};

use crate::keymap::{self, ShortcutId};
use crate::list_nav::{self, ListFocus, ListKey};
use crate::symbols_ui::{format_symbol_location, symbol_kind_visual, usage_kind_visual};
use crate::theme::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindViewMode {
    Usages,
    IncomingCalls,
    OutgoingCalls,
}

pub enum FindPanelEvent {
    JumpTo {
        path: PathBuf,
        line: u32,
        col: u32,
    },
    Refresh {
        target: Symbol,
        mode: FindViewMode,
        query_pos: Option<(PathBuf, u32, u32)>,
    },
    ScopeChanged {
        target: Option<Symbol>,
        mode: FindViewMode,
        query_pos: Option<(PathBuf, u32, u32)>,
    },
    ModeChanged {
        target: Option<Symbol>,
        mode: FindViewMode,
        query_pos: Option<(PathBuf, u32, u32)>,
    },
}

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

#[derive(Debug, Default)]
pub struct IncomingCallGroups<'a> {
    pub callers: Vec<(String, Vec<&'a Usage>)>,
    pub uncertain_calls: Vec<&'a Usage>,
}

impl<'a> IncomingCallGroups<'a> {
    pub fn sure_call_count(&self) -> usize {
        self.callers.iter().map(|(_, list)| list.len()).sum()
    }
}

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

pub fn calls_result_count(calls: &Calls) -> usize {
    let sites: usize = calls.edges.iter().map(|e| e.sites.len()).sum();
    if sites > 0 { sites } else { calls.edges.len() }
}

const GROUP_UNCERTAIN: &str = "group:uncertain";
const GROUP_UNCERTAIN_CALLS: &str = "group:uncertain-calls";

pub struct FindPanel {
    project_opened: bool,
    mode: FindViewMode,
    include_libraries: bool,
    current_target: Option<Symbol>,
    current_query_pos: Option<(PathBuf, u32, u32)>,
    loading_name: Option<String>,
    clangd_checking: bool,
    is_exact: bool,
    usages: Option<Usages>,
    calls: Option<Calls>,
    status_message: Option<String>,
    waiting_for_clangd: bool,
    result_scope: UsageScope,
    library_mentions: usize,
    collapsed_groups: HashSet<String>,
    selected_key: Option<(PathBuf, u32, u32)>,
    list: Option<ListFocus>,
}

type RowKey = (PathBuf, u32, u32);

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
            waiting_for_clangd: false,
            result_scope: UsageScope::Project,
            library_mentions: 0,
            collapsed_groups: default_collapsed_groups(),
            selected_key: None,
            list: None,
        }
    }

    pub fn with_list(mut self, list: ListFocus) -> Self {
        self.list = Some(list);
        self
    }

    pub fn focus_handle(&self) -> Option<FocusHandle> {
        self.list.as_ref().map(|l| l.focus_handle().clone())
    }

    fn marker(&self) -> Option<AnyElement> {
        self.list.as_ref().map(|l| l.marker().into_any_element())
    }

    fn push_group_rows(&self, key: &str, items: &[&Usage], rows: &mut Vec<RowKey>) {
        if self.collapsed_groups.contains(key) {
            return;
        }
        rows.extend(items.iter().map(|u| (u.path.clone(), u.line, u.col)));
    }

    fn result_rows(&self) -> Vec<RowKey> {
        let mut rows = Vec::new();
        if !self.project_opened || self.status_message.is_some() {
            return rows;
        }
        if let Some(calls) = &self.calls {
            for (ix, edge) in calls.edges.iter().enumerate() {
                let group_key = format!("call-edge:{ix}:{}", edge.other.qualified_name());
                if edge.sites.is_empty() {
                    rows.push((edge.other.path.clone(), edge.other.line, edge.other.col));
                } else if !self.collapsed_groups.contains(&group_key) {
                    rows.extend(
                        edge.sites
                            .iter()
                            .map(|site| (site.path.clone(), site.line, site.col)),
                    );
                }
            }
        } else if let Some(usages) = &self.usages {
            match self.mode {
                FindViewMode::Usages => {
                    let groups = group_usages(&usages.items);
                    self.push_group_rows("group:calls", &groups.calls, &mut rows);
                    self.push_group_rows("group:defs", &groups.defs_decls, &mut rows);
                    self.push_group_rows("group:others", &groups.others, &mut rows);
                    if !self.is_exact {
                        self.push_group_rows(GROUP_UNCERTAIN, &groups.uncertain, &mut rows);
                    }
                }
                FindViewMode::IncomingCalls => {
                    let groups = group_incoming_calls(&usages.items);
                    for (ix, (caller, list)) in groups.callers.iter().enumerate() {
                        self.push_group_rows(&format!("caller:{ix}:{caller}"), list, &mut rows);
                    }
                    if !self.is_exact {
                        self.push_group_rows(
                            GROUP_UNCERTAIN_CALLS,
                            &groups.uncertain_calls,
                            &mut rows,
                        );
                    }
                }
                FindViewMode::OutgoingCalls => {}
            }
        }
        let mut seen = HashSet::new();
        rows.retain(|row| seen.insert(row.clone()));
        rows
    }

    fn on_list_key(&mut self, key: ListKey, cx: &mut Context<Self>) -> bool {
        match key {
            ListKey::Open => {
                let Some((path, line, col)) = self.selected_key.clone() else {
                    return false;
                };
                cx.emit(FindPanelEvent::JumpTo { path, line, col });
                true
            }
            ListKey::Expand | ListKey::Collapse => false,
            _ => {
                let rows = self.result_rows();
                let Some(next) = list_nav::step(&rows, self.selected_key.as_ref(), key) else {
                    return false;
                };
                self.selected_key = Some(next);
                if let Some(list) = &self.list {
                    list.request_reveal();
                }
                cx.notify();
                true
            }
        }
    }

    pub fn is_exact(&self) -> bool {
        self.is_exact
    }

    pub fn usage_scope(&self) -> UsageScope {
        if self.include_libraries {
            UsageScope::All
        } else {
            UsageScope::Project
        }
    }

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
        self.waiting_for_clangd = false;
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
        self.waiting_for_clangd = false;
        cx.notify();
    }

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
        self.waiting_for_clangd = false;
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
        self.waiting_for_clangd = false;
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

    pub fn set_clangd_checking(&mut self, checking: bool, cx: &mut Context<Self>) {
        if self.clangd_checking != checking {
            self.clangd_checking = checking;
            cx.notify();
        }
    }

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
        self.waiting_for_clangd = false;
        self.selected_key = None;
        cx.notify();
    }

    pub fn set_waiting_for_clangd(
        &mut self,
        target: Symbol,
        query_pos: (PathBuf, u32, u32),
        mode: FindViewMode,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.set_status_message(Some(target), Some(query_pos), mode, message, cx);
        self.waiting_for_clangd = true;
    }

    pub fn take_clangd_retry(&mut self) -> Option<(Symbol, (PathBuf, u32, u32))> {
        if !std::mem::take(&mut self.waiting_for_clangd) {
            return None;
        }
        let target = self.current_target.clone()?;
        let query_pos = self
            .current_query_pos
            .clone()
            .unwrap_or_else(|| (target.path.clone(), target.line, target.col));
        Some((target, query_pos))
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
        self.waiting_for_clangd = false;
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
        let header_selected = !has_sites
            && self.selected_key.as_ref() == Some(&(other_path.clone(), other_line, other_col));

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("find-edge-hdr-{ix}")))
                    .relative()
                    .mx_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(header_selected, |d| {
                        d.bg(rgb(SELECTED_BG)).children(self.marker())
                    })
                    .when(!header_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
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
                        .relative()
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
                        .when(is_selected, |r| {
                            r.bg(rgb(SELECTED_BG)).children(self.marker())
                        })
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
                        .relative()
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
                        .when(is_selected, |r| {
                            r.bg(rgb(SELECTED_BG)).children(self.marker())
                        })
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
        let focus = self.focus_handle();
        let scroll = self.list.as_ref().map(|l| l.scroll().clone());
        div()
            .when_some(focus, |d, focus| d.track_focus(&focus))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if let Some(key) = this.list.as_ref().and_then(|l| l.key(event, window, cx))
                    && this.on_list_key(key, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .child(self.header(cx))
            .child(
                div()
                    .id("find-panel-body")
                    .when_some(scroll, |d, scroll| d.track_scroll(&scroll))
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

    use super::{FindPanel, calls_result_count, group_incoming_calls, group_usages};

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
    fn retries_waiting_search_once_with_its_target() {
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
        let mut panel = FindPanel::new();
        panel.current_target = Some(sym.clone());
        assert!(panel.take_clangd_retry().is_none());

        panel.waiting_for_clangd = true;
        let (target, pos) = panel.take_clangd_retry().expect("기다리던 찾기");
        assert_eq!(target, sym);
        assert_eq!(pos, (PathBuf::from("src/Player.cpp"), 10, 4));
        assert!(panel.take_clangd_retry().is_none());

        panel.waiting_for_clangd = true;
        panel.current_query_pos = Some((PathBuf::from("src/Main.cpp"), 3, 7));
        let (_, pos) = panel.take_clangd_retry().expect("기다리던 찾기");
        assert_eq!(pos, (PathBuf::from("src/Main.cpp"), 3, 7));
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
