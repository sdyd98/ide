//! 커서 옆 심볼 선택·사용처 팝업 (`Entity<SymbolPopup>`).
//!
//! 4단계 탐색 중 후보 선택이나 짧은 결과 목록이 필요할 때 커서 근처에 띄운다:
//! - 정의 후보 선택 (`F12`, `⌘/Ctrl+클릭`, 마우스 가운데 클릭 결과가 여럿일 때)
//! - 참조 대상 고르기 (`lookup.ambiguous == true`일 때 `usages_in` 호출 전)
//! - 사용처 팝업 (`⇧⌥F` / `Shift+Alt+F` — 위아래 + Enter 이동, "찾기 창으로 열기" 지원)
//! - 헤더↔소스 후보 선택 (`⌥O` 결과가 여럿일 때)

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::symbols::{Symbol, Usage, UsageScope, Usages};

use crate::changes_panel::normalize_rel_path;
use crate::keymap::{self, ShortcutId};
use crate::symbols_ui::{
    format_short_location, format_symbol_location, symbol_kind_visual, usage_kind_visual,
};
use crate::theme::*;

/// 모호한 대상(`ambiguous`)을 고른 뒤 이어서 실행할 작업.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageFollowUp {
    /// 하단 찾기 도구 창 (참조 전체).
    FindPanelUsages,
    /// 커서 옆 사용처 팝업 (`⇧⌥F`).
    ShowUsagesPopup,
    /// 하단 찾기 도구 창 (부르는 곳).
    IncomingCalls,
    /// 하단 찾기 도구 창 (부르는 대상, clangd 전용).
    OutgoingCalls,
}

/// 팝업에 담길 내용 종류.
#[derive(Debug, Clone)]
pub enum SymbolPopupKind {
    /// 정의/선언 후보 여럿 중 선택.
    DefinitionCandidates { name: String, symbols: Vec<Symbol> },
    /// 같은 이름의 심볼이 여러 클래스에 있어 참조 찾기 전에 대상 선택.
    AmbiguousTarget {
        name: String,
        symbols: Vec<Symbol>,
        follow_up: UsageFollowUp,
    },
    /// 사용처 팝업 (`⇧⌥F`).
    UsagesList {
        usages: Usages,
        /// 불확실한 항목(`!sure`) 펼침 여부. 기본 false.
        show_uncertain: bool,
        /// 이번 조회에 사용한 범위 (`UsageScope::Project` 기본).
        scope: UsageScope,
        /// 내 코드만 찾았을 때 같은 이름이 나오는 라이브러리 파일 수.
        library_mentions: usize,
        /// 6단계: `clangd` 정확 답으로 갱신되었는지 여부 (`"정확"` 칩 표시).
        exact: bool,
        /// 6단계: `clangd` 정밀 질의가 백그라운드에서 진행 중인지 여부.
        clangd_checking: bool,
    },
    /// 헤더↔소스 짝 후보 여럿 중 선택 (`⌥O`).
    Counterparts {
        current_name: String,
        files: Vec<PathBuf>,
    },
}

/// 팝업에서 워크벤치로 알리는 이벤트.
pub enum SymbolPopupEvent {
    /// 파일의 특정 줄·열로 이동.
    JumpTo { path: PathBuf, line: u32, col: u32 },
    /// 모호한 대상 선택 완료 → 선택한 심볼로 참조/호출 검색 실행.
    PickedTarget {
        symbol: Symbol,
        follow_up: UsageFollowUp,
        anchor: Option<Point<Pixels>>,
    },
    /// 사용처 팝업 결과를 아래쪽 찾기 도구 창으로 옮겨 열기.
    OpenInFindPanel {
        usages: Usages,
        scope: UsageScope,
        library_mentions: usize,
        exact: bool,
    },
    /// 사용처 팝업에서 `[포함해서 찾기]` 클릭 → 찾기 도구 창에서 라이브러리 포함(`UsageScope::All`) 재검색.
    IncludeLibrariesInFindPanel(Symbol),
    /// 헤더↔소스 파일 선택.
    SelectFile(PathBuf),
    /// 팝업 닫기.
    Close,
}

/// 커서 근처에 뜨는 탐색 팝업.
pub struct SymbolPopup {
    focus_handle: FocusHandle,
    kind: SymbolPopupKind,
    anchor: Option<Point<Pixels>>,
    selected: usize,
    scroll_handle: ScrollHandle,
}

impl EventEmitter<SymbolPopupEvent> for SymbolPopup {}

impl SymbolPopup {
    pub fn new(
        kind: SymbolPopupKind,
        anchor: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            focus_handle,
            kind,
            anchor,
            selected: 0,
            scroll_handle: ScrollHandle::new(),
        }
    }

    /// 6단계: 사용처 팝업 결과를 `clangd` 정밀 답으로 통째로 바꾸고 `"정확"` 칩을 붙인다.
    pub fn upgrade_usages_exact(&mut self, new_usages: Usages, cx: &mut Context<Self>) {
        if let SymbolPopupKind::UsagesList {
            usages,
            exact,
            clangd_checking,
            ..
        } = &mut self.kind
        {
            *usages = new_usages;
            *exact = true;
            *clangd_checking = false;
            let max_ix = self.item_count().saturating_sub(1);
            self.selected = self.selected.min(max_ix);
            cx.notify();
        }
    }

    /// 6단계: 사용처 팝업의 `"clangd 확인 중…"` 표시를 끈다.
    pub fn set_clangd_checking(&mut self, checking: bool, cx: &mut Context<Self>) {
        if let SymbolPopupKind::UsagesList {
            clangd_checking, ..
        } = &mut self.kind
            && *clangd_checking != checking
        {
            *clangd_checking = checking;
            cx.notify();
        }
    }

    /// 사용처 팝업에서 현재 화면에 보이는 `Usage` 목록을 반환한다 (확실 항목 먼저, 펼쳤으면 불확실 항목 뒤).
    fn visible_usages<'a>(usages: &'a Usages, show_uncertain: bool) -> Vec<&'a Usage> {
        let mut list: Vec<&'a Usage> = usages.items.iter().filter(|u| u.sure).collect();
        if show_uncertain || list.is_empty() {
            list.extend(usages.items.iter().filter(|u| !u.sure));
        }
        list
    }

    fn item_count(&self) -> usize {
        match &self.kind {
            SymbolPopupKind::DefinitionCandidates { symbols, .. }
            | SymbolPopupKind::AmbiguousTarget { symbols, .. } => symbols.len(),
            SymbolPopupKind::UsagesList {
                usages,
                show_uncertain,
                ..
            } => Self::visible_usages(usages, *show_uncertain).len(),
            SymbolPopupKind::Counterparts { files, .. } => files.len(),
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.item_count();
        if len == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
        self.scroll_selected_into_view();
        cx.notify();
    }

    fn scroll_selected_into_view(&self) {
        if let Some(child_ix) = selected_scroll_child_index(&self.kind, self.selected) {
            self.scroll_handle.scroll_to_item(child_ix);
        }
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        match &self.kind {
            SymbolPopupKind::DefinitionCandidates { symbols, .. } => {
                if let Some(sym) = symbols.get(self.selected) {
                    cx.emit(SymbolPopupEvent::JumpTo {
                        path: sym.path.clone(),
                        line: sym.line,
                        col: sym.col,
                    });
                }
            }
            SymbolPopupKind::AmbiguousTarget {
                symbols, follow_up, ..
            } => {
                if let Some(sym) = symbols.get(self.selected) {
                    cx.emit(SymbolPopupEvent::PickedTarget {
                        symbol: sym.clone(),
                        follow_up: *follow_up,
                        anchor: self.anchor,
                    });
                }
            }
            SymbolPopupKind::UsagesList {
                usages,
                show_uncertain,
                ..
            } => {
                let items = Self::visible_usages(usages, *show_uncertain);
                if let Some(usage) = items.get(self.selected) {
                    cx.emit(SymbolPopupEvent::JumpTo {
                        path: usage.path.clone(),
                        line: usage.line,
                        col: usage.col,
                    });
                }
            }
            SymbolPopupKind::Counterparts { files, .. } => {
                if let Some(path) = files.get(self.selected) {
                    cx.emit(SymbolPopupEvent::SelectFile(path.clone()));
                }
            }
        }
    }

    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "up" => {
                self.move_selection(-1, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.move_selection(1, cx);
                cx.stop_propagation();
            }
            "enter" => {
                self.confirm_selected(cx);
                cx.stop_propagation();
            }
            "escape" => {
                cx.emit(SymbolPopupEvent::Close);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn card_dimensions(&self) -> (Pixels, Pixels) {
        match &self.kind {
            SymbolPopupKind::UsagesList { .. } => (px(600.), px(360.)),
            SymbolPopupKind::DefinitionCandidates { .. }
            | SymbolPopupKind::AmbiguousTarget { .. } => (px(480.), px(300.)),
            SymbolPopupKind::Counterparts { .. } => (px(440.), px(260.)),
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        match &self.kind {
            SymbolPopupKind::DefinitionCandidates { name, symbols } => div()
                .flex_shrink_0()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(SEAM))
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(format!("정의 선택 · {name}")),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(format!("{}개", symbols.len())),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(SUBTLE))
                        .child(keymap::display(ShortcutId::GoToDefinition)),
                ),
            SymbolPopupKind::AmbiguousTarget {
                name,
                symbols,
                follow_up,
            } => {
                let action_label = match follow_up {
                    UsageFollowUp::FindPanelUsages => "참조 찾을 대상 선택",
                    UsageFollowUp::ShowUsagesPopup => "사용처 볼 대상 선택",
                    UsageFollowUp::IncomingCalls => "부르는 곳 볼 대상 선택",
                    UsageFollowUp::OutgoingCalls => "부르는 대상 볼 함수 선택",
                };
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(format!("{action_label} · {name}")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(format!("{}개", symbols.len())),
                    )
            }
            SymbolPopupKind::UsagesList {
                usages,
                scope,
                library_mentions,
                exact,
                clangd_checking,
                ..
            } => {
                let (icon, color) = symbol_kind_visual(usages.target.kind);
                let sure_count = usages.items.iter().filter(|u| u.sure).count();
                let uncertain_count = if *exact {
                    0
                } else {
                    usages.items.len().saturating_sub(sure_count)
                };
                let usages_for_open = usages.clone();
                let scope_for_open = *scope;
                let library_mentions_for_open = *library_mentions;
                let exact_flag = *exact;
                let checking_flag = *clangd_checking;

                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(SEAM))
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(format!("사용처 · {}", usages.target.qualified_name())),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded(px(10.))
                            .bg(rgb(TOGGLE_ACTIVE_BG))
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .child(if uncertain_count > 0 {
                                format!("{sure_count}건 (+불확실 {uncertain_count})")
                            } else {
                                format!("{sure_count}건")
                            }),
                    )
                    .when(exact_flag, |d| {
                        d.child(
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
                    .when(checking_flag, |d| {
                        d.child(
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
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("symbol-popup-open-find")
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .tooltip(|window, cx| {
                                Tooltip::new("아래쪽 찾기 도구 창에서 자세히 보기")
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SymbolPopupEvent::OpenInFindPanel {
                                    usages: usages_for_open.clone(),
                                    scope: scope_for_open,
                                    library_mentions: library_mentions_for_open,
                                    exact: exact_flag,
                                });
                            }))
                            .child(Icon::new(IconName::PanelBottomOpen).size_3())
                            .child("찾기 창으로 열기"),
                    )
            }
            SymbolPopupKind::Counterparts {
                current_name,
                files,
            } => div()
                .flex_shrink_0()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(SEAM))
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::ArrowLeftRight)
                        .size_3p5()
                        .text_color(rgb(INFO)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(format!("헤더↔소스 선택 · {current_name}")),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(format!("{}개", files.len())),
                ),
        }
    }

    fn body_children(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match &self.kind {
            SymbolPopupKind::DefinitionCandidates { symbols, .. } => {
                self.render_symbol_rows(symbols, None, cx)
            }
            SymbolPopupKind::AmbiguousTarget {
                symbols, follow_up, ..
            } => self.render_symbol_rows(symbols, Some(*follow_up), cx),
            SymbolPopupKind::UsagesList {
                usages,
                show_uncertain,
                scope,
                library_mentions,
                exact,
                ..
            } => {
                let visible = Self::visible_usages(usages, *show_uncertain);
                let sure_count = usages.items.iter().filter(|u| u.sure).count();
                let uncertain_count = if *exact {
                    0
                } else {
                    usages.items.len().saturating_sub(sure_count)
                };
                let can_toggle_uncertain = sure_count > 0 && uncertain_count > 0;

                let mut children: Vec<AnyElement> = Vec::new();

                if *scope == UsageScope::Project && *library_mentions > 0 {
                    let target_for_all = usages.target.clone();
                    children.push(
                        div()
                            .flex_shrink_0()
                            .mx_2()
                            .mb_1()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .bg(rgb(EDITOR_BG))
                            .border_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(div().flex_1().min_w_0().truncate().child(format!(
                                "라이브러리 파일 {library_mentions}개에도 같은 이름이 있어요"
                            )))
                            .child(
                                div()
                                    .id("usage-popup-include-libraries")
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(3.))
                                    .bg(rgb(TOGGLE_ACTIVE_BG))
                                    .border_1()
                                    .border_color(rgb(TAB_ACTIVE_BORDER))
                                    .text_color(rgb(TEXT))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(rgb(SELECTED_BG)))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SymbolPopupEvent::IncludeLibrariesInFindPanel(
                                            target_for_all.clone(),
                                        ));
                                    }))
                                    .child("포함해서 찾기"),
                            )
                            .into_any_element(),
                    );
                }

                if !*exact && usages.hidden_other_class > 0 {
                    children.push(
                        div()
                            .flex_shrink_0()
                            .mx_2()
                            .mb_1()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .bg(rgb(EDITOR_BG))
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(format!(
                                "다른 클래스의 같은 이름 {}건은 뺐어요",
                                usages.hidden_other_class
                            ))
                            .into_any_element(),
                    );
                }

                if visible.is_empty() {
                    children.push(
                        div()
                            .flex_shrink_0()
                            .px_4()
                            .py_5()
                            .flex()
                            .justify_center()
                            .text_color(rgb(MUTED))
                            .child("사용처를 찾지 못했어요")
                            .into_any_element(),
                    );
                    return children;
                }

                children.extend(visible.into_iter().enumerate().map(|(ix, usage)| {
                    let is_selected = ix == self.selected;
                    let path = usage.path.clone();
                    let line = usage.line;
                    let col = usage.col;
                    let (kind_label, kind_color) = usage_kind_visual(usage.kind);
                    let loc = format_short_location(&usage.path, usage.line);
                    let full_loc = format_symbol_location(&usage.path, usage.line);

                    div()
                        .id(("usage-popup-row", ix))
                        .flex_shrink_0()
                        .h(px(28.))
                        .mx_1()
                        .px_2()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(FONT_SMALL))
                        .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                        .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                        .tooltip(move |window, cx| Tooltip::new(full_loc.clone()).build(window, cx))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SymbolPopupEvent::JumpTo {
                                path: path.clone(),
                                line,
                                col,
                            });
                        }))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .rounded(px(3.))
                                .bg(rgb(EDITOR_BG))
                                .text_size(px(10.))
                                .text_color(rgb(if usage.sure { kind_color } else { MUTED }))
                                .child(if usage.sure { kind_label } else { "불확실" }),
                        )
                        .child(div().flex_shrink_0().text_color(rgb(LINK)).child(loc))
                        .when_some(usage.container.clone(), |d, func| {
                            d.child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("·"))
                                .child(div().flex_shrink_0().text_color(rgb(0xff8000)).child(func))
                        })
                        .child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child("·"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(if usage.sure { TEXT } else { MUTED }))
                                .child(usage.line_text.clone()),
                        )
                        .into_any_element()
                }));

                if can_toggle_uncertain {
                    children.push(
                        div()
                            .id("usage-popup-toggle-uncertain")
                            .flex_shrink_0()
                            .mx_2()
                            .mt_1()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let SymbolPopupKind::UsagesList { show_uncertain, .. } =
                                    &mut this.kind
                                {
                                    *show_uncertain = !*show_uncertain;
                                    let max_ix = this.item_count().saturating_sub(1);
                                    this.selected = this.selected.min(max_ix);
                                    this.scroll_selected_into_view();
                                    cx.notify();
                                }
                            }))
                            .child(if *show_uncertain {
                                format!("확실하지 않은 항목 {uncertain_count}건 접기")
                            } else {
                                format!("확실하지 않은 항목 {uncertain_count}건 함께 보기")
                            })
                            .into_any_element(),
                    );
                }

                children
            }
            SymbolPopupKind::Counterparts { files, .. } => files
                .iter()
                .enumerate()
                .map(|(ix, path)| {
                    let is_selected = ix == self.selected;
                    let display = normalize_rel_path(path);
                    let p = path.clone();
                    div()
                        .id(("counterpart-row", ix))
                        .flex_shrink_0()
                        .h(px(28.))
                        .mx_1()
                        .px_2p5()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                        .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SymbolPopupEvent::SelectFile(p.clone()));
                        }))
                        .child(
                            Icon::new(IconName::FileCode)
                                .size_3p5()
                                .text_color(rgb(MUTED)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(TEXT))
                                .child(display),
                        )
                        .into_any_element()
                })
                .collect(),
        }
    }

    fn render_symbol_rows(
        &self,
        symbols: &[Symbol],
        follow_up: Option<UsageFollowUp>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let anchor = self.anchor;
        symbols
            .iter()
            .enumerate()
            .map(|(ix, sym)| {
                let is_selected = ix == self.selected;
                let (icon, color) = symbol_kind_visual(sym.kind);
                let loc = format_symbol_location(&sym.path, sym.line);
                let sym_clone = sym.clone();

                div()
                    .id(("symbol-picker-row", ix))
                    .flex_shrink_0()
                    .h(px(30.))
                    .mx_1()
                    .px_2p5()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                    .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(fu) = follow_up {
                            cx.emit(SymbolPopupEvent::PickedTarget {
                                symbol: sym_clone.clone(),
                                follow_up: fu,
                                anchor,
                            });
                        } else {
                            cx.emit(SymbolPopupEvent::JumpTo {
                                path: sym_clone.path.clone(),
                                line: sym_clone.line,
                                col: sym_clone.col,
                            });
                        }
                    }))
                    .child(
                        Icon::new(icon)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(color)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(TEXT))
                            .child(sym.qualified_name()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded(px(3.))
                            .bg(rgb(EDITOR_BG))
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child(if sym.is_definition {
                                format!("{} · 정의", sym.kind.label())
                            } else {
                                sym.kind.label().to_string()
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child(loc),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for SymbolPopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (card_w, card_h) = self.card_dimensions();
        let viewport = window.viewport_size();
        let pos = compute_popup_position(self.anchor, viewport, card_w, card_h);

        div()
            .id("symbol-popup-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.emit(SymbolPopupEvent::Close);
                }),
            )
            .child(
                div()
                    .id("symbol-popup-card")
                    .absolute()
                    .left(pos.x)
                    .top(pos.y)
                    .w(card_w)
                    .max_h(card_h)
                    .bg(rgb(PANEL_BG))
                    .border_1()
                    .border_color(rgb(SELECTED_BG))
                    .rounded(px(8.))
                    .shadow_lg()
                    .occlude()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(self.header(cx))
                    .child(
                        div()
                            .id("symbol-popup-list")
                            .flex_1()
                            .min_h_0()
                            .py_1()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .children(self.body_children(cx)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_3()
                            .py_1()
                            .border_t_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child("↑↓ 이동")
                            .child("Enter 선택")
                            .child("Esc 닫기"),
                    ),
            )
    }
}

/// `ScrollHandle::scroll_to_item`에 넘길 `#symbol-popup-list`의 직계 자식 인덱스를 계산한다.
fn selected_scroll_child_index(kind: &SymbolPopupKind, selected: usize) -> Option<usize> {
    match kind {
        SymbolPopupKind::DefinitionCandidates { symbols, .. }
        | SymbolPopupKind::AmbiguousTarget { symbols, .. } => {
            (selected < symbols.len()).then_some(selected)
        }
        SymbolPopupKind::UsagesList {
            usages,
            show_uncertain,
            scope,
            library_mentions,
            exact,
            ..
        } => {
            let len = SymbolPopup::visible_usages(usages, *show_uncertain).len();
            if selected >= len {
                return None;
            }
            let banner_offset = usize::from(*scope == UsageScope::Project && *library_mentions > 0)
                + usize::from(!*exact && usages.hidden_other_class > 0);
            Some(banner_offset + selected)
        }
        SymbolPopupKind::Counterparts { files, .. } => (selected < files.len()).then_some(selected),
    }
}

/// 커서 좌표(`anchor`)를 기준으로 팝업이 창 영역 밖으로 나가지 않게 좌상단 위치를 계산한다.
pub fn compute_popup_position(
    anchor: Option<Point<Pixels>>,
    viewport: Size<Pixels>,
    popup_w: Pixels,
    popup_h: Pixels,
) -> Point<Pixels> {
    let margin = px(12.);
    let top_margin = px(44.);
    let bottom_margin = px(30.);

    let max_x = (viewport.width - popup_w - margin).max(margin);
    let max_y = (viewport.height - popup_h - bottom_margin).max(top_margin);

    let Some(pt) = anchor else {
        let centered_x = ((viewport.width - popup_w) / 2.).clamp(margin, max_x);
        return point(centered_x, px(84.).min(max_y));
    };

    let x = pt.x.clamp(margin, max_x);
    let below_y = pt.y + px(22.);
    let y = if below_y + popup_h <= viewport.height - bottom_margin {
        below_y.max(top_margin)
    } else {
        (pt.y - popup_h - px(6.)).clamp(top_margin, max_y)
    };
    point(x, y)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::{point, px, size};
    use ide_core::symbols::{Symbol, SymbolKind, Usage, UsageKind, UsageScope, Usages};

    use super::{SymbolPopupKind, compute_popup_position, selected_scroll_child_index};

    #[test]
    fn clamps_popup_position_inside_viewport() {
        let viewport = size(px(1280.), px(800.));
        let w = px(500.);
        let h = px(320.);

        // 여유가 있으면 커서 바로 아래 배치
        let p1 = compute_popup_position(Some(point(px(200.), px(150.))), viewport, w, h);
        assert_eq!(p1.x, px(200.));
        assert_eq!(p1.y, px(172.));

        // 오른쪽 끝 근처면 창 안쪽으로 당긴다
        let p2 = compute_popup_position(Some(point(px(1100.), px(150.))), viewport, w, h);
        assert_eq!(p2.x, px(768.));

        // 아래쪽 끝 근처면 커서 위쪽으로 올린다
        let p3 = compute_popup_position(Some(point(px(200.), px(700.))), viewport, w, h);
        assert!(p3.y < px(700.));
        assert!(p3.y >= px(44.));

        // 앵커가 없으면 가로 중앙 상단
        let p4 = compute_popup_position(None, viewport, w, h);
        assert_eq!(p4.x, px(390.));
        assert_eq!(p4.y, px(84.));
    }

    #[test]
    fn maps_popup_selected_index_accounting_for_hidden_other_class_banner() {
        let target = Symbol {
            name: "Send".into(),
            scope: Some("PacketHandler".into()),
            kind: SymbolKind::Method,
            path: PathBuf::from("src/net/PacketHandler.cpp"),
            line: 10,
            col: 0,
            end_line: 20,
            is_definition: true,
            from_macro: false,
        };
        let make_usage = |line| Usage {
            path: PathBuf::from("src/net/PacketHandler.cpp"),
            line,
            col: 4,
            len: 4,
            kind: UsageKind::Call,
            line_text: "Send();".into(),
            container: Some("PacketHandler::OnLogin".into()),
            sure: true,
        };
        let usages_with_banner = Usages {
            target: target.clone(),
            items: vec![make_usage(30), make_usage(40)],
            hidden_other_class: 2,
        };
        let kind_banner = SymbolPopupKind::UsagesList {
            usages: usages_with_banner.clone(),
            show_uncertain: false,
            scope: UsageScope::Project,
            library_mentions: 0,
            exact: false,
            clangd_checking: false,
        };
        assert_eq!(selected_scroll_child_index(&kind_banner, 0), Some(1));
        assert_eq!(selected_scroll_child_index(&kind_banner, 1), Some(2));
        assert_eq!(selected_scroll_child_index(&kind_banner, 2), None);

        // 라이브러리 안내 배너와 다른 클래스 배너가 둘 다 있으면 오프셋 2
        let kind_two_banners = SymbolPopupKind::UsagesList {
            usages: usages_with_banner,
            show_uncertain: false,
            scope: UsageScope::Project,
            library_mentions: 5,
            exact: false,
            clangd_checking: false,
        };
        assert_eq!(selected_scroll_child_index(&kind_two_banners, 0), Some(2));
        assert_eq!(selected_scroll_child_index(&kind_two_banners, 1), Some(3));

        let usages_plain = Usages {
            target,
            items: vec![make_usage(30)],
            hidden_other_class: 0,
        };
        let kind_plain = SymbolPopupKind::UsagesList {
            usages: usages_plain,
            show_uncertain: false,
            scope: UsageScope::All,
            library_mentions: 5,
            exact: true,
            clangd_checking: false,
        };
        assert_eq!(selected_scroll_child_index(&kind_plain, 0), Some(0));
    }
}
