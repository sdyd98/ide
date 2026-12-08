use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::buildfiles::{BuildFileIssue, IssueKind};

use crate::changes_panel::normalize_rel_path;
use crate::list_nav::{self, ListFocus, ListKey};
use crate::theme::*;

pub enum ProblemsPanelEvent {
    OpenBuildFile(PathBuf),
    OpenSourceFile(PathBuf),
}

pub struct ProblemsPanel {
    project_opened: bool,
    issues: Vec<BuildFileIssue>,
    list: ListFocus,
    selected: Option<usize>,
}

impl EventEmitter<ProblemsPanelEvent> for ProblemsPanel {}

impl ProblemsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            project_opened: false,
            issues: Vec::new(),
            list: ListFocus::new(cx),
            selected: None,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.list.focus_handle().clone()
    }

    fn on_list_key(&mut self, key: ListKey, cx: &mut Context<Self>) -> bool {
        if key == ListKey::Open {
            let Some(issue) = self.selected.and_then(|ix| self.issues.get(ix)) else {
                return false;
            };
            cx.emit(ProblemsPanelEvent::OpenBuildFile(issue.build_file.clone()));
            return true;
        }
        if matches!(key, ListKey::Expand | ListKey::Collapse) {
            return false;
        }
        let indices: Vec<usize> = (0..self.issues.len()).collect();
        let Some(next) = list_nav::step(&indices, self.selected.as_ref(), key) else {
            return false;
        };
        self.selected = Some(next);
        self.list.request_reveal();
        cx.notify();
        true
    }

    pub fn issue_count(&self) -> usize {
        self.issues.len()
    }

    pub fn reset_for_project(&mut self, project_opened: bool, cx: &mut Context<Self>) {
        self.project_opened = project_opened;
        self.issues.clear();
        self.selected = None;
        cx.notify();
    }

    pub fn set_issues(&mut self, issues: Vec<BuildFileIssue>, cx: &mut Context<Self>) {
        if self.issues != issues {
            self.issues = issues;
            self.selected = self.selected.filter(|ix| *ix < self.issues.len());
            cx.notify();
        }
    }

    fn header(&self) -> impl IntoElement {
        let count = self.issues.len();

        div()
            .flex_shrink_0()
            .h(px(PANEL_HEADER_H))
            .px_3()
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("문제"))
            .when(count > 0, |d| {
                d.child(
                    div()
                        .px_1p5()
                        .rounded(px(10.))
                        .bg(rgb(WARNING_BG))
                        .text_size(px(11.))
                        .text_color(rgb(WARNING))
                        .child(count.to_string()),
                )
            })
            .child(
                div()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(SUBTLE))
                    .child("빌드 파일 짝 검사"),
            )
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
                        .child("프로젝트를 열면 빌드 파일 누락 경고가 여기에 표시돼요"),
                );
        }

        if self.issues.is_empty() {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_color(rgb(SUCCESS))
                        .child(Icon::new(IconName::CircleCheck).size_3p5())
                        .child(
                            div()
                                .text_color(rgb(TEXT))
                                .child("빌드 파일 누락 문제가 없어요"),
                        ),
                )
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child(
                            "추가·삭제·이름 바뀐 C++ 파일이 .vcxproj(.filters)와 CMakeLists.txt 양쪽에 반영됐는지 확인해요",
                        ),
                );
        }

        div()
            .py_1()
            .flex()
            .flex_col()
            .children(self.issues.iter().enumerate().map(|(ix, issue)| {
                let build_file = issue.build_file.clone();
                let source_file = issue.source.clone();
                let build_display = normalize_rel_path(&issue.build_file);
                let source_display = normalize_rel_path(&issue.source);
                let (kind_tag, kind_color) = issue_kind_label(issue.kind);
                let can_open_source = issue.kind == IssueKind::Missing;
                let row_tip = format!("{build_display} 열기");
                let is_selected = self.selected == Some(ix);

                div()
                    .id(("problem-row", ix))
                    .relative()
                    .mx_2()
                    .px_2()
                    .py_1p5()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_selected, |d| {
                        d.bg(rgb(SELECTED_BG)).child(self.list.marker())
                    })
                    .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                    .tooltip(move |window, cx| Tooltip::new(row_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(ix);
                        cx.emit(ProblemsPanelEvent::OpenBuildFile(build_file.clone()));
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(WARNING)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded(px(4.))
                            .bg(rgb(WARNING_BG))
                            .text_size(px(11.))
                            .text_color(rgb(kind_color))
                            .child(kind_tag),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(TEXT))
                            .child(issue.message()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(LINK))
                            .child(build_display),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(SUBTLE))
                            .child("←"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(MUTED))
                            .child(source_display),
                    )
                    .when(can_open_source, |d| {
                        d.child(
                            div()
                                .id(("problem-open-source", ix))
                                .flex_shrink_0()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .hover(|s| s.bg(rgb(SELECTED_BG)).text_color(rgb(TEXT)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.emit(ProblemsPanelEvent::OpenSourceFile(
                                        source_file.clone(),
                                    ));
                                }))
                                .child("소스 열기"),
                        )
                    })
            }))
    }
}

impl Render for ProblemsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(self.list.focus_handle())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if let Some(key) = this.list.key(event, window, cx)
                    && this.on_list_key(key, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .child(self.header())
            .child(
                div()
                    .id("problems-panel-body")
                    .track_scroll(self.list.scroll())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
    }
}

pub fn issue_kind_label(kind: IssueKind) -> (&'static str, u32) {
    match kind {
        IssueKind::Missing => ("누락", WARNING),
        IssueKind::StillListed => ("잔존", DELETED),
    }
}

#[cfg(test)]
mod tests {
    use ide_core::buildfiles::IssueKind;

    use super::issue_kind_label;

    #[test]
    fn maps_issue_kinds_to_korean_labels() {
        assert_eq!(issue_kind_label(IssueKind::Missing).0, "누락");
        assert_eq!(issue_kind_label(IssueKind::StillListed).0, "잔존");
    }
}
