//! 왼쪽 "구조" 도구 창 (`Entity<StructurePanel>`, `⌥⌘T` / `Ctrl+Alt+T`).
//!
//! 현재 열린 C/C++ 파일의 심볼 계층(`SymbolIndex::outline`)을 들여쓰기 목록으로 보여 주고,
//! 현재 커서가 속한 가장 안쪽 심볼을 강조한다 (docs/stage4-contract.md 4장 4번).

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::symbols::{OutlineItem, Symbol};

use crate::keymap::{self, ShortcutId};
use crate::symbols_ui::{active_outline_index, symbol_kind_visual};
use crate::theme::*;

/// 구조 도구 창에서 워크벤치로 알리는 이벤트.
pub enum StructurePanelEvent {
    /// 심볼 항목을 눌러 해당 파일·줄·열로 이동.
    JumpTo { path: PathBuf, line: u32, col: u32 },
    /// 심볼의 참조 찾기 실행 (우클릭 또는 참조 버튼).
    FindUsages(Symbol),
    /// 매크로 무시 목록(`.ide/macros.txt`) 열기.
    OpenMacroRules,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StructureState {
    NoProject,
    NoFile,
    UnsupportedFile {
        file_name: String,
    },
    Ready {
        file_name: String,
        file_path: PathBuf,
    },
}

/// 왼쪽 "구조" 도구 창 독립 엔티티.
pub struct StructurePanel {
    state: StructureState,
    items: Vec<OutlineItem>,
    cursor_line: u32,
    loading: bool,
}

impl EventEmitter<StructurePanelEvent> for StructurePanel {}

impl StructurePanel {
    pub fn new() -> Self {
        Self {
            state: StructureState::NoProject,
            items: Vec::new(),
            cursor_line: 1,
            loading: false,
        }
    }

    pub fn reset_for_project(&mut self, project_opened: bool, cx: &mut Context<Self>) {
        self.state = if project_opened {
            StructureState::NoFile
        } else {
            StructureState::NoProject
        };
        self.items.clear();
        self.cursor_line = 1;
        self.loading = false;
        cx.notify();
    }

    pub fn set_no_file(&mut self, cx: &mut Context<Self>) {
        if self.state != StructureState::NoFile || !self.items.is_empty() || self.loading {
            self.state = StructureState::NoFile;
            self.items.clear();
            self.loading = false;
            cx.notify();
        }
    }

    pub fn set_unsupported_file(&mut self, file_name: String, cx: &mut Context<Self>) {
        let next = StructureState::UnsupportedFile { file_name };
        if self.state != next || !self.items.is_empty() || self.loading {
            self.state = next;
            self.items.clear();
            self.loading = false;
            cx.notify();
        }
    }

    pub fn set_loading(
        &mut self,
        file_name: String,
        file_path: PathBuf,
        cursor_line: u32,
        cx: &mut Context<Self>,
    ) {
        let same_file =
            matches!(&self.state, StructureState::Ready { file_path: p, .. } if p == &file_path);
        self.state = StructureState::Ready {
            file_name,
            file_path,
        };
        self.cursor_line = cursor_line;
        if !same_file {
            self.items.clear();
        }
        self.loading = true;
        cx.notify();
    }

    pub fn set_outline(
        &mut self,
        file_name: String,
        file_path: PathBuf,
        items: Vec<OutlineItem>,
        cursor_line: u32,
        cx: &mut Context<Self>,
    ) {
        self.state = StructureState::Ready {
            file_name,
            file_path,
        };
        self.items = items;
        self.cursor_line = cursor_line;
        self.loading = false;
        cx.notify();
    }

    /// 커서만 움직였을 때는 파싱 없이 강조 항목만 즉시 갱신한다.
    pub fn set_cursor_line(&mut self, line: u32, cx: &mut Context<Self>) {
        if self.cursor_line != line {
            self.cursor_line = line;
            cx.notify();
        }
    }

    /// 현재 표시 중인 파일의 구조 항목 목록 (파일 멤버 팝업 재사용용).
    pub fn current_items_for(&self, file_path: &std::path::Path) -> Option<&[OutlineItem]> {
        match &self.state {
            StructureState::Ready { file_path: p, .. } if p == file_path && !self.loading => {
                Some(&self.items)
            }
            _ => None,
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let count = self.items.len();
        let subtitle = match &self.state {
            StructureState::Ready { file_name, .. }
            | StructureState::UnsupportedFile { file_name } => Some(file_name.clone()),
            _ => None,
        };
        let has_project = self.state != StructureState::NoProject;

        div()
            .flex_shrink_0()
            .h(px(PANEL_HEADER_H))
            .px_3()
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_1p5()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("구조"))
            .when_some(subtitle, |d, name| {
                d.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(MUTED))
                        .child(name),
                )
            })
            .when(count > 0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .px_1p5()
                        .rounded(px(10.))
                        .bg(rgb(HOVER_BG))
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(count.to_string()),
                )
            })
            .child(div().flex_1())
            .when(has_project, |d| {
                d.child(
                    div()
                        .id("structure-open-macros")
                        .flex_shrink_0()
                        .size(px(24.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                        .tooltip(|window, cx| {
                            Tooltip::new("매크로 목록 열기 (.ide/macros.txt)").build(window, cx)
                        })
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(StructurePanelEvent::OpenMacroRules);
                        }))
                        .child(Icon::new(IconName::SlidersHorizontal).size_3p5()),
                )
            })
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        match &self.state {
            StructureState::NoProject => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(rgb(MUTED)).child("열린 프로젝트가 없어요"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child("프로젝트를 열고 C/C++ 파일을 선택하면 구조가 표시돼요"),
                ),
            StructureState::NoFile => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(rgb(MUTED)).child("열린 파일이 없어요"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child(format!(
                            "파일 멤버 팝업은 {} 로 바로 열 수 있어요",
                            keymap::display(ShortcutId::FileStructurePopup)
                        )),
                ),
            StructureState::UnsupportedFile { .. } => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_color(rgb(MUTED))
                        .child("C/C++ 파일이 아니어서 구조를 표시할 수 없어요"),
                )
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child(".h / .hpp / .cpp / .inl 등의 소스 파일에서 동작해요"),
                ),
            StructureState::Ready { file_path, .. } => {
                if self.loading && self.items.is_empty() {
                    return div()
                        .p_3()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(MUTED))
                        .child("파일 구조를 분석하는 중…");
                }
                if self.items.is_empty() {
                    return div()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_color(rgb(MUTED))
                                .child("이 파일에서 찾은 심볼이 없어요"),
                        )
                        .child(
                            div()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(SUBTLE))
                                .child(
                                    "파싱을 깨는 매크로가 있다면 오른쪽 위 버튼에서 .ide/macros.txt에 등록해 주세요",
                                ),
                        );
                }

                let active_ix = active_outline_index(&self.items, self.cursor_line);
                div()
                    .py_1()
                    .flex()
                    .flex_col()
                    .children(self.items.iter().enumerate().map(|(ix, item)| {
                        let is_active = active_ix == Some(ix);
                        let (icon, icon_color) = symbol_kind_visual(item.symbol.kind);
                        let indent = px(10. + (item.depth.min(8) as f32) * 14.);
                        let path = if item.symbol.path.as_os_str().is_empty() {
                            file_path.clone()
                        } else {
                            item.symbol.path.clone()
                        };
                        let line = item.symbol.line;
                        let col = item.symbol.col;
                        let sym_for_usages = item.symbol.clone();
                        let sym_for_right = item.symbol.clone();
                        let tip = format!(
                            "{} ({}) · L{} — 클릭: 이동, 우클릭: 참조 찾기",
                            item.symbol.qualified_name(),
                            item.symbol.kind.label(),
                            item.symbol.line
                        );
                        let display_name = if item.depth == 0 {
                            item.symbol.qualified_name()
                        } else {
                            item.symbol.name.clone()
                        };

                        div()
                            .id(("structure-row", ix))
                            .h(px(24.))
                            .mx_1()
                            .pl(indent)
                            .pr_2()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .when(is_active, |d| {
                                d.bg(rgb(TOGGLE_ACTIVE_BG))
                                    .border_l_2()
                                    .border_color(rgb(ACCENT))
                            })
                            .when(!is_active, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(StructurePanelEvent::JumpTo {
                                    path: path.clone(),
                                    line,
                                    col,
                                });
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.emit(StructurePanelEvent::FindUsages(sym_for_right.clone()));
                                }),
                            )
                            .child(
                                Icon::new(icon)
                                    .size_3p5()
                                    .flex_shrink_0()
                                    .text_color(rgb(icon_color)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(if is_active { TEXT } else { 0xcfd2d8 }))
                                    .when(is_active, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .child(display_name),
                            )
                            .when(item.symbol.from_macro, |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1()
                                        .rounded(px(3.))
                                        .bg(rgb(HOVER_BG))
                                        .text_size(px(10.))
                                        .text_color(rgb(0xbd63c5))
                                        .child("매크로"),
                                )
                            })
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(SUBTLE))
                                    .child(format!("L{line}")),
                            )
                            .child(
                                div()
                                    .id(("structure-usages-btn", ix))
                                    .flex_shrink_0()
                                    .size(px(18.))
                                    .rounded(px(3.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(rgb(SUBTLE))
                                    .hover(|s| s.bg(rgb(SELECTED_BG)).text_color(rgb(TEXT)))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("참조 찾기").build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(StructurePanelEvent::FindUsages(
                                            sym_for_usages.clone(),
                                        ));
                                    }))
                                    .child(Icon::new(IconName::Search).size_3()),
                            )
                    }))
            }
        }
    }
}

impl Render for StructurePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .child(self.header(cx))
            .child(
                div()
                    .id("structure-panel-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
    }
}
