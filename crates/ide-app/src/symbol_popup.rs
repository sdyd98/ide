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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageFollowUp {
    FindPanelUsages,
    ShowUsagesPopup,
    IncomingCalls,
    OutgoingCalls,
}

#[derive(Debug, Clone)]
pub enum SymbolPopupKind {
    DefinitionCandidates {
        name: String,
        symbols: Vec<Symbol>,
    },
    AmbiguousTarget {
        name: String,
        symbols: Vec<Symbol>,
        follow_up: UsageFollowUp,
    },
    UsagesList {
        usages: Usages,
        show_uncertain: bool,
        scope: UsageScope,
        library_mentions: usize,
        exact: bool,
        clangd_checking: bool,
    },
    Counterparts {
        current_name: String,
        files: Vec<PathBuf>,
    },
}

pub enum SymbolPopupEvent {
    JumpTo {
        path: PathBuf,
        line: u32,
        col: u32,
    },
    PickedTarget {
        symbol: Symbol,
        follow_up: UsageFollowUp,
        anchor: Option<Point<Pixels>>,
    },
    OpenInFindPanel {
        usages: Usages,
        scope: UsageScope,
        library_mentions: usize,
        exact: bool,
    },
    IncludeLibrariesInFindPanel(Symbol),
    SelectFile(PathBuf),
    Close,
}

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

        let p1 = compute_popup_position(Some(point(px(200.), px(150.))), viewport, w, h);
        assert_eq!(p1.x, px(200.));
        assert_eq!(p1.y, px(172.));

        let p2 = compute_popup_position(Some(point(px(1100.), px(150.))), viewport, w, h);
        assert_eq!(p2.x, px(768.));

        let p3 = compute_popup_position(Some(point(px(200.), px(700.))), viewport, w, h);
        assert!(p3.y < px(700.));
        assert!(p3.y >= px(44.));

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
