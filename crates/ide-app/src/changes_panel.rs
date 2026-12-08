use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::buildfiles::BuildFileIssue;
use ide_core::review::{ChangeSet, ChangeStatus, DiffOptions, FileChange};

use crate::list_nav::{self, ListFocus, ListKey};
use crate::theme::*;

pub fn default_diff_options() -> DiffOptions {
    DiffOptions {
        ignore_whitespace: false,
        ignore_line_endings: true,
    }
}

pub fn normalize_rel_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn status_visual(status: ChangeStatus) -> (&'static str, u32, IconName) {
    match status {
        ChangeStatus::Added => ("A", SUCCESS, IconName::FilePlus),
        ChangeStatus::Modified => ("M", INFO, IconName::FilePen),
        ChangeStatus::Deleted => ("D", DELETED, IconName::FileMinus),
        ChangeStatus::Renamed => ("R", RENAMED, IconName::FileDiff),
    }
}

pub enum ChangesPanelEvent {
    OpenDiff(FileChange),
    OpenBuildFile(PathBuf),
    MarkReviewed,
    Refresh,
    DiffOptionsChanged(DiffOptions),
}

pub struct ChangesPanel {
    project_opened: bool,
    loading: bool,
    initializing_baseline: bool,
    confirming_review: bool,
    marking_reviewed: bool,
    error: Option<String>,
    changeset: Option<ChangeSet>,
    issues: Vec<BuildFileIssue>,
    selected_path: Option<String>,
    diff_options: DiffOptions,
    list: ListFocus,
}

impl EventEmitter<ChangesPanelEvent> for ChangesPanel {}

impl ChangesPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            list: ListFocus::new(cx),
            project_opened: false,
            loading: false,
            initializing_baseline: false,
            confirming_review: false,
            marking_reviewed: false,
            error: None,
            changeset: None,
            issues: Vec::new(),
            selected_path: None,
            diff_options: default_diff_options(),
        }
    }

    pub fn change_count(&self) -> usize {
        self.changeset.as_ref().map_or(0, |cs| cs.files.len())
    }

    pub fn is_initializing_baseline(&self) -> bool {
        self.initializing_baseline
    }

    pub fn is_loading(&self) -> bool {
        self.loading && self.changeset.is_none()
    }

    pub fn reset_for_project(&mut self, project_opened: bool, cx: &mut Context<Self>) {
        self.project_opened = project_opened;
        self.loading = project_opened;
        self.initializing_baseline = false;
        self.confirming_review = false;
        self.marking_reviewed = false;
        self.error = None;
        self.changeset = None;
        self.issues.clear();
        self.selected_path = None;
        cx.notify();
    }

    pub fn set_initializing_baseline(&mut self, initializing: bool, cx: &mut Context<Self>) {
        if self.initializing_baseline != initializing {
            self.initializing_baseline = initializing;
            if initializing {
                self.loading = true;
            }
            cx.notify();
        }
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.loading != loading {
            self.loading = loading;
            cx.notify();
        }
    }

    pub fn set_marking_reviewed(&mut self, busy: bool, cx: &mut Context<Self>) {
        if busy {
            self.confirming_review = false;
        }
        if self.marking_reviewed != busy {
            self.marking_reviewed = busy;
            cx.notify();
        }
    }

    pub fn set_result(
        &mut self,
        changeset: ChangeSet,
        issues: Vec<BuildFileIssue>,
        cx: &mut Context<Self>,
    ) {
        self.loading = false;
        self.initializing_baseline = false;
        self.marking_reviewed = false;
        if changeset.files.is_empty() {
            self.confirming_review = false;
        }
        self.error = None;
        self.changeset = Some(changeset);
        self.issues = issues;
        cx.notify();
    }

    pub fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.loading = false;
        self.initializing_baseline = false;
        self.confirming_review = false;
        self.marking_reviewed = false;
        self.error = Some(message);
        cx.notify();
    }

    pub fn set_diff_options(&mut self, options: DiffOptions, cx: &mut Context<Self>) {
        if self.diff_options != options {
            self.diff_options = options;
            cx.notify();
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.list.focus_handle().clone()
    }

    fn on_list_key(&mut self, key: ListKey, cx: &mut Context<Self>) -> bool {
        let Some(changeset) = &self.changeset else {
            return false;
        };
        let paths: Vec<String> = changeset
            .files
            .iter()
            .map(|c| normalize_rel_path(&c.path))
            .collect();
        match key {
            ListKey::Open => {
                let Some(change) = self.selected_path.as_ref().and_then(|sel| {
                    paths
                        .iter()
                        .position(|p| p == sel)
                        .map(|ix| changeset.files[ix].clone())
                }) else {
                    return false;
                };
                cx.emit(ChangesPanelEvent::OpenDiff(change));
                true
            }
            ListKey::Expand | ListKey::Collapse => false,
            _ => {
                let Some(next) = list_nav::step(&paths, self.selected_path.as_ref(), key) else {
                    return false;
                };
                self.selected_path = Some(next);
                self.list.request_reveal();
                cx.notify();
                true
            }
        }
    }

    pub fn set_selected_path(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        let next = path.map(normalize_rel_path);
        if self.selected_path != next {
            self.selected_path = next;
            cx.notify();
        }
    }

    fn toggle_ignore_whitespace(&mut self, cx: &mut Context<Self>) {
        self.diff_options.ignore_whitespace = !self.diff_options.ignore_whitespace;
        cx.emit(ChangesPanelEvent::DiffOptionsChanged(self.diff_options));
        cx.notify();
    }

    fn toggle_ignore_line_endings(&mut self, cx: &mut Context<Self>) {
        self.diff_options.ignore_line_endings = !self.diff_options.ignore_line_endings;
        cx.emit(ChangesPanelEvent::DiffOptionsChanged(self.diff_options));
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.change_count();
        let badge = if self.loading && self.changeset.is_none() {
            Some("…".to_string())
        } else if count > 0 {
            Some(count.to_string())
        } else {
            None
        };
        let can_mark_reviewed = self.project_opened && !self.marking_reviewed && count > 0;

        div()
            .flex_shrink_0()
            .h(px(PANEL_HEADER_H))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("변경"))
                    .when_some(badge, |d, b| {
                        d.child(
                            div()
                                .px_1p5()
                                .rounded(px(10.))
                                .bg(rgb(SELECTED_BG))
                                .text_size(px(11.))
                                .text_color(rgb(TEXT))
                                .child(b),
                        )
                    }),
            )
            .when(self.project_opened, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id("changes-refresh")
                                .size(px(24.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_color(rgb(MUTED))
                                .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                                .tooltip(|window, cx| {
                                    Tooltip::new("변경 목록 새로고침").build(window, cx)
                                })
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(ChangesPanelEvent::Refresh);
                                }))
                                .child(Icon::new(IconName::RefreshCw).size_3p5()),
                        )
                        .child(
                            div()
                                .id("changes-mark-reviewed")
                                .h(px(24.))
                                .px_2()
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(FONT_SMALL))
                                .when(can_mark_reviewed, |b| {
                                    b.cursor_pointer()
                                        .bg(rgb(ACCENT))
                                        .text_color(rgb(0xffffff))
                                        .hover(|s| s.bg(rgb(LINK)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirming_review = !this.confirming_review;
                                            cx.notify();
                                        }))
                                })
                                .when(!can_mark_reviewed, |b| {
                                    b.bg(rgb(HOVER_BG)).text_color(rgb(SUBTLE))
                                })
                                .tooltip(|window, cx| {
                                    Tooltip::new(
                                        "지금 상태를 새 검토 기준점으로 저장하고 목록 비우기",
                                    )
                                    .build(window, cx)
                                })
                                .child(Icon::new(IconName::CheckCheck).size_3p5())
                                .child(if self.marking_reviewed {
                                    "저장 중…"
                                } else {
                                    "검토 완료"
                                }),
                        ),
                )
            })
    }

    fn confirm_review_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let count = self.change_count();
        if !self.confirming_review || self.marking_reviewed || count == 0 {
            return None;
        }
        Some(
            div()
                .flex_shrink_0()
                .px_2()
                .py_1p5()
                .bg(rgb(WARNING_BG))
                .border_b_1()
                .border_color(rgb(SEAM))
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(WARNING))
                        .child(format!(
                            "바뀐 파일 {count}개를 지금 시점으로 검토 완료할까요?"
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id("changes-confirm-review-ok")
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(rgb(ACCENT))
                                .hover(|s| s.bg(rgb(LINK)))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(rgb(0xffffff))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirming_review = false;
                                    cx.emit(ChangesPanelEvent::MarkReviewed);
                                    cx.notify();
                                }))
                                .child("확인"),
                        )
                        .child(
                            div()
                                .id("changes-confirm-review-cancel")
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(rgb(HOVER_BG))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(rgb(TEXT))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirming_review = false;
                                    cx.notify();
                                }))
                                .child("취소"),
                        ),
                ),
        )
    }

    fn options_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ignore_ws = self.diff_options.ignore_whitespace;
        let ignore_eol = self.diff_options.ignore_line_endings;

        div()
            .flex_shrink_0()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_1()
            .child(
                option_chip(
                    "changes-opt-whitespace",
                    "공백 무시",
                    "공백 변경을 비교에서 숨김",
                    ignore_ws,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_ignore_whitespace(cx);
                })),
            )
            .child(
                option_chip(
                    "changes-opt-eol",
                    "줄바꿈 무시",
                    "CRLF / LF 줄바꿈 차이를 비교에서 숨김",
                    ignore_eol,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_ignore_line_endings(cx);
                })),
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
                        .child("프로젝트를 열면 기준점 이후 바뀐 파일이 여기에 보여요"),
                );
        }

        if let Some(err) = &self.error {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .p_2()
                        .rounded(px(6.))
                        .bg(rgb(WARNING_BG))
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(WARNING))
                        .child(err.clone()),
                )
                .child(
                    div()
                        .id("changes-retry")
                        .self_start()
                        .px_2p5()
                        .py_1()
                        .rounded(px(4.))
                        .bg(rgb(HOVER_BG))
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(TEXT))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(SELECTED_BG)))
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(ChangesPanelEvent::Refresh);
                        }))
                        .child("다시 시도"),
                );
        }

        let Some(changeset) = &self.changeset else {
            if self.initializing_baseline {
                return div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_color(rgb(INFO))
                            .child(Icon::new(IconName::LoaderCircle).size_3p5())
                            .child(div().text_color(rgb(TEXT)).child("처음 기준점을 찍는 중…")),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(SUBTLE))
                            .child(
                                "프로젝트당 처음 한 번만 시간이 걸려요. 다음부터는 바로 열려요.",
                            ),
                    );
            }
            return div()
                .p_3()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(FONT_SMALL))
                .text_color(rgb(MUTED))
                .child(Icon::new(IconName::LoaderCircle).size_3p5())
                .child("변경 목록을 확인하는 중…");
        };

        if changeset.files.is_empty() {
            let age = format_baseline_age(changeset.baseline.created_at, SystemTime::now());
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1p5()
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
                                .child("검토 후 바뀐 파일이 없어요"),
                        ),
                )
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child(format!("검토 기준점: {age}")),
                );
        }

        div().py_1().flex().flex_col().children(
            changeset
                .files
                .iter()
                .enumerate()
                .map(|(ix, change)| self.change_row(ix, change, cx)),
        )
    }

    fn change_row(&self, ix: usize, change: &FileChange, cx: &mut Context<Self>) -> Div {
        let (code, color, _icon) = status_visual(change.status);
        let status_label = change.status.label();
        let norm_path = normalize_rel_path(&change.path);
        let is_selected = self.selected_path.as_deref() == Some(norm_path.as_str());
        let (file_name, parent_dir) = split_name_and_dir(&change.path);
        let subtitle = change_subtitle(change, parent_dir.as_deref());
        let file_issues = issues_for_change(change, &self.issues);
        let has_issues = !file_issues.is_empty();
        let change_for_click = change.clone();
        let tip = if let Some(old) = &change.old_path {
            format!(
                "{status_label} · {} → {}",
                normalize_rel_path(old),
                norm_path
            )
        } else {
            format!("{status_label} · {norm_path}")
        };

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(("change-row", ix))
                    .relative()
                    .mx_1()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_selected, |d| {
                        d.bg(rgb(SELECTED_BG)).child(self.list.marker())
                    })
                    .when(!is_selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_path = Some(normalize_rel_path(&change_for_click.path));
                        cx.emit(ChangesPanelEvent::OpenDiff(change_for_click.clone()));
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(16.))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(color))
                                    .child(code),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(if change.status == ChangeStatus::Deleted {
                                        MUTED
                                    } else {
                                        TEXT
                                    }))
                                    .child(file_name),
                            )
                            .when(has_issues, |d| {
                                d.child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size_3p5()
                                        .flex_shrink_0()
                                        .text_color(rgb(WARNING)),
                                )
                            })
                            .child(diff_stat_badge(change)),
                    )
                    .when_some(subtitle, |d, sub| {
                        d.child(
                            div()
                                .pl(px(22.))
                                .text_size(px(11.))
                                .text_color(rgb(SUBTLE))
                                .truncate()
                                .child(sub),
                        )
                    }),
            )
            .when(has_issues, |d| {
                d.children(file_issues.into_iter().enumerate().map(|(j, issue)| {
                    let build_file = issue.build_file.clone();
                    let build_tip = format!("{} 열기", normalize_rel_path(&issue.build_file));
                    div()
                        .id(("change-issue", ix * 100 + j))
                        .ml(px(24.))
                        .mr_2()
                        .mb_0p5()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(rgb(WARNING_BG))
                        .hover(|s| s.bg(rgb(WARNING_BG_HOVER)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(11.))
                        .text_color(rgb(WARNING))
                        .tooltip(move |window, cx| {
                            Tooltip::new(build_tip.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(ChangesPanelEvent::OpenBuildFile(build_file.clone()));
                        }))
                        .child(Icon::new(IconName::TriangleAlert).size_3().flex_shrink_0())
                        .child(div().min_w_0().truncate().child(issue.message()))
                }))
            })
    }
}

impl Render for ChangesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let confirm = self.confirm_review_bar(cx);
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
            .child(self.header(cx))
            .when_some(confirm, |d, bar| d.child(bar))
            .when(self.project_opened, |d| d.child(self.options_bar(cx)))
            .child(
                div()
                    .id("changes-panel-body")
                    .track_scroll(self.list.scroll())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
    }
}

fn option_chip(
    id: &'static str,
    label: &'static str,
    tip: &'static str,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(11.))
        .when(active, |d| {
            d.bg(rgb(TOGGLE_ACTIVE_BG)).text_color(rgb(TEXT))
        })
        .when(!active, |d| {
            d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(HOVER_BG)))
        })
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(label)
}

fn diff_stat_badge(change: &FileChange) -> Div {
    if change.binary {
        return div()
            .flex_shrink_0()
            .text_size(px(11.))
            .text_color(rgb(SUBTLE))
            .child("바이너리");
    }
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1()
        .text_size(px(11.))
        .when(change.additions > 0, |d| {
            d.child(
                div()
                    .text_color(rgb(SUCCESS))
                    .child(format!("+{}", change.additions)),
            )
        })
        .when(change.deletions > 0, |d| {
            d.child(
                div()
                    .text_color(rgb(DELETED))
                    .child(format!("-{}", change.deletions)),
            )
        })
}

pub fn split_name_and_dir(path: &Path) -> (String, Option<String>) {
    let norm = normalize_rel_path(path);
    match norm.rsplit_once('/') {
        Some((dir, name)) if !dir.is_empty() => (name.to_string(), Some(dir.to_string())),
        _ => (norm, None),
    }
}

fn change_subtitle(change: &FileChange, parent_dir: Option<&str>) -> Option<String> {
    if let Some(old) = &change.old_path {
        let old_norm = normalize_rel_path(old);
        return match parent_dir {
            Some(dir) => Some(format!("{old_norm} → {dir}")),
            None => Some(format!("← {old_norm}")),
        };
    }
    parent_dir.map(str::to_string)
}

pub fn issues_for_change<'a>(
    change: &FileChange,
    issues: &'a [BuildFileIssue],
) -> Vec<&'a BuildFileIssue> {
    let cur = normalize_rel_path(&change.path);
    let old = change.old_path.as_deref().map(normalize_rel_path);
    issues
        .iter()
        .filter(|issue| {
            let src = normalize_rel_path(&issue.source);
            src == cur || old.as_deref() == Some(src.as_str())
        })
        .collect()
}

pub fn format_baseline_age(created_at: SystemTime, now: SystemTime) -> String {
    let secs = now
        .duration_since(created_at)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if secs < 60 {
        "방금 전".into()
    } else if secs < 3600 {
        format!("{}분 전", secs / 60)
    } else if secs < 86_400 {
        format!("{}시간 전", secs / 3600)
    } else {
        format!("{}일 전", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use ide_core::buildfiles::{BuildFileIssue, IssueKind};
    use ide_core::review::{ChangeStatus, FileChange};

    use super::{
        default_diff_options, format_baseline_age, issues_for_change, normalize_rel_path,
        split_name_and_dir,
    };

    #[test]
    fn default_options_match_contract() {
        let opt = default_diff_options();
        assert!(!opt.ignore_whitespace);
        assert!(opt.ignore_line_endings);
    }

    #[test]
    fn splits_windows_and_unix_paths_identically() {
        assert_eq!(
            split_name_and_dir(Path::new("src/net/PacketHandler.cpp")),
            ("PacketHandler.cpp".into(), Some("src/net".into()))
        );
        assert_eq!(
            split_name_and_dir(Path::new(r"src\net\PacketHandler.cpp")),
            ("PacketHandler.cpp".into(), Some("src/net".into()))
        );
        assert_eq!(
            split_name_and_dir(Path::new("CMakeLists.txt")),
            ("CMakeLists.txt".into(), None)
        );
        assert_eq!(
            normalize_rel_path(Path::new(r"src\legacy\OldItem.cpp")),
            "src/legacy/OldItem.cpp"
        );
    }

    #[test]
    fn matches_build_file_issues_for_renamed_and_added_files() {
        let renamed = FileChange {
            path: PathBuf::from("src/net/NewSession.cpp"),
            old_path: Some(PathBuf::from("src/net/OldSession.cpp")),
            status: ChangeStatus::Renamed,
            additions: 3,
            deletions: 1,
            binary: false,
        };
        let issues = vec![
            BuildFileIssue {
                source: PathBuf::from(r"src\net\NewSession.cpp"),
                build_file: PathBuf::from("GameServer.vcxproj"),
                kind: IssueKind::Missing,
            },
            BuildFileIssue {
                source: PathBuf::from("src/net/OldSession.cpp"),
                build_file: PathBuf::from("CMakeLists.txt"),
                kind: IssueKind::StillListed,
            },
            BuildFileIssue {
                source: PathBuf::from("src/other/Unrelated.cpp"),
                build_file: PathBuf::from("GameServer.vcxproj"),
                kind: IssueKind::Missing,
            },
        ];
        let matched = issues_for_change(&renamed, &issues);
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[0].kind, IssueKind::Missing);
        assert_eq!(matched[1].kind, IssueKind::StillListed);
    }

    #[test]
    fn formats_baseline_age_in_korean() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100_000);
        assert_eq!(
            format_baseline_age(now - Duration::from_secs(12), now),
            "방금 전"
        );
        assert_eq!(
            format_baseline_age(now - Duration::from_secs(180), now),
            "3분 전"
        );
        assert_eq!(
            format_baseline_age(now - Duration::from_secs(7200), now),
            "2시간 전"
        );
        assert_eq!(
            format_baseline_age(now - Duration::from_secs(90_000), now),
            "1일 전"
        );
    }
}
