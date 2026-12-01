//! 왼쪽 "프로젝트" 도구 창 (`Entity<ProjectPanel>`).
//!
//! `ide_core::project::Project::list_dir`를 백그라운드에서 호출해 폴더를 펼칠 때마다
//! 한 단계씩 지연 로딩한다. 파일 감시(`Created`/`Removed`)가 오면 열려 있는 폴더만 다시 읽는다.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::project::{DirEntry, Project};
use ide_core::watch::FileEvent;

use crate::keymap::{self, ShortcutId};
use crate::theme::*;

/// 프로젝트 트리에서 워크벤치로 올리는 이벤트.
pub enum ProjectPanelEvent {
    OpenFile(PathBuf),
    RequestOpenProject,
    RequestLocateCurrentFile,
}

/// 화면에 그릴 납작해진 트리 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VisibleRow {
    path: PathBuf,
    name: String,
    is_dir: bool,
    depth: usize,
    expanded: bool,
    loading: bool,
}

/// 왼쪽 프로젝트 탐색기 독립 엔티티.
pub struct ProjectPanel {
    project: Option<Project>,
    /// 디렉터리 경로 → 자식 목록 (`list_dir` 결과).
    entries: HashMap<PathBuf, Vec<DirEntry>>,
    /// 현재 펼쳐진 디렉터리 경로 집합.
    expanded: HashSet<PathBuf>,
    /// 백그라운드에서 `list_dir`가 진행 중인 디렉터리 집합.
    loading: HashSet<PathBuf>,
    /// 현재 선택(강조)된 파일/폴더 경로.
    selected: Option<PathBuf>,
    /// 최근 목록 읽기 오류 메시지.
    error: Option<String>,
    /// 프로젝트를 바꿀 때마다 증가해 이전 프로젝트의 지연 응답을 버린다.
    generation: u64,
}

impl EventEmitter<ProjectPanelEvent> for ProjectPanel {}

impl ProjectPanel {
    pub fn new() -> Self {
        Self {
            project: None,
            entries: HashMap::new(),
            expanded: HashSet::new(),
            loading: HashSet::new(),
            selected: None,
            error: None,
            generation: 0,
        }
    }

    /// 새 프로젝트를 열고 루트 폴더를 백그라운드에서 읽는다.
    pub fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let root = project.root().to_path_buf();
        self.project = Some(project);
        self.entries.clear();
        self.expanded.clear();
        self.loading.clear();
        self.selected = None;
        self.error = None;
        self.expanded.insert(root.clone());
        self.load_dir(root, cx);
        cx.notify();
    }

    /// 현재 에디터에서 열린 파일을 트리에서 찾아 상위 폴더를 모두 펼치고 선택 표시한다 (`⌥⇧L` / `Alt+Shift+L`).
    pub fn locate_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let resolved = resolve_path(project.root(), path);
        let ancestors = ancestor_dirs_to_expand(project.root(), &resolved);
        for dir in ancestors {
            self.expanded.insert(dir.clone());
            if !self.entries.contains_key(&dir) {
                self.load_dir(dir, cx);
            }
        }
        self.selected = Some(resolved);
        cx.notify();
    }

    /// 파일 감시 이벤트(`Created`/`Removed`)를 반영해 영향을 받은 펼쳐진 폴더만 다시 읽는다.
    pub fn handle_file_events(&mut self, events: &[FileEvent], cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let root = project.root().to_path_buf();
        let mut dirs_to_reload: HashSet<PathBuf> = HashSet::new();

        for event in events {
            match event {
                FileEvent::Created(p) => {
                    let abs = resolve_path(&root, p);
                    if let Some(parent) = abs.parent() {
                        let parent = parent.to_path_buf();
                        if self.expanded.contains(&parent) || parent == root {
                            dirs_to_reload.insert(parent);
                        }
                    }
                }
                FileEvent::Removed(p) => {
                    let abs = resolve_path(&root, p);
                    self.entries.remove(&abs);
                    self.expanded.remove(&abs);
                    if let Some(parent) = abs.parent() {
                        let parent = parent.to_path_buf();
                        if self.expanded.contains(&parent) || parent == root {
                            dirs_to_reload.insert(parent);
                        }
                    }
                }
                FileEvent::Changed(_) => {}
            }
        }

        for dir in dirs_to_reload {
            self.load_dir(dir, cx);
        }
    }

    /// 펼쳐져 있는 모든 폴더를 새로고침한다.
    pub fn refresh_expanded(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let mut dirs: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        let root = project.root().to_path_buf();
        if !dirs.contains(&root) {
            dirs.push(root);
        }
        for dir in dirs {
            self.load_dir(dir, cx);
        }
    }

    fn toggle_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.selected = Some(dir.clone());
        if self.expanded.contains(&dir) {
            self.expanded.remove(&dir);
        } else {
            self.expanded.insert(dir.clone());
            if !self.entries.contains_key(&dir) {
                self.load_dir(dir, cx);
            }
        }
        cx.notify();
    }

    fn load_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if !self.loading.insert(dir.clone()) {
            return;
        }
        let generation = self.generation;
        let root = project.root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let dir_for_bg = dir.clone();
            let result = cx
                .background_executor()
                .spawn(async move { project.list_dir(&dir_for_bg) })
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel.generation != generation {
                    return;
                }
                panel.loading.remove(&dir);
                match result {
                    Ok(mut items) => {
                        // 엔진이 상대 경로를 돌려줘도 절대 경로로 통일해 트리 키를 일치시킨다.
                        for entry in &mut items {
                            entry.path = resolve_path(&root, &entry.path);
                        }
                        panel.entries.insert(dir, items);
                        panel.error = None;
                    }
                    Err(e) => {
                        if dir == root {
                            panel.error = Some(format!("폴더를 읽지 못했어요: {e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project_name = self.project.as_ref().map(|p| p.name());
        div()
            .flex_shrink_0()
            .h(px(36.))
            .px_3()
            .flex()
            .items_center()
            .gap_1p5()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("프로젝트"))
            .when_some(project_name, |d, name| {
                d.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(MUTED))
                        .child(name),
                )
            })
            .child(div().flex_1())
            .when(self.project.is_some(), |d| {
                d.child(
                    header_action(
                        "project-locate",
                        IconName::Crosshair,
                        keymap::tooltip_with_shortcut(
                            "열린 파일 위치 찾기",
                            ShortcutId::LocateCurrentFile,
                        ),
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(ProjectPanelEvent::RequestLocateCurrentFile);
                    })),
                )
                .child(
                    header_action("project-refresh", IconName::RefreshCw, "새로고침".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_expanded(cx);
                        })),
                )
            })
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        let Some(project) = &self.project else {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_color(rgb(MUTED)).child("열린 프로젝트가 없어요"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child(format!(
                            "상단 프로젝트 위젯이나 {}로 폴더를 열어 주세요",
                            keymap::display(ShortcutId::OpenProject)
                        )),
                )
                .child(
                    div()
                        .id("project-empty-open")
                        .mt_1()
                        .self_start()
                        .px_2p5()
                        .py_1()
                        .rounded(px(5.))
                        .bg(rgb(ACCENT))
                        .text_color(rgb(0xffffff))
                        .text_size(px(FONT_SMALL))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(ProjectPanelEvent::RequestOpenProject);
                        }))
                        .child("폴더 열기…"),
                );
        };

        if let Some(err) = &self.error {
            return div()
                .p_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(rgb(WARNING)).child(err.clone()));
        }

        let root = project.root();
        let rows = flatten_visible_rows(root, &self.entries, &self.expanded, &self.loading);

        if rows.is_empty() {
            let msg = if self.loading.contains(root) {
                "폴더 읽는 중…"
            } else {
                "표시할 파일이 없어요"
            };
            return div().p_3().text_color(rgb(MUTED)).child(msg);
        }

        div()
            .flex()
            .flex_col()
            .py_1()
            .children(rows.into_iter().enumerate().map(|(ix, row)| {
                let selected = self.selected.as_ref() == Some(&row.path);
                let indent = px(8. + (row.depth as f32) * 14.);
                let path = row.path.clone();
                let is_dir = row.is_dir;
                let (icon, icon_color) = row_icon(&row);

                div()
                    .id(("tree-row", ix))
                    .h(px(24.))
                    .pl(indent)
                    .pr_2()
                    .mx_1()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(rgb(SELECTED_BG)))
                    .when(!selected, |d| d.hover(|s| s.bg(rgb(HOVER_BG))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_dir {
                            this.toggle_dir(path.clone(), cx);
                        } else {
                            this.selected = Some(path.clone());
                            cx.emit(ProjectPanelEvent::OpenFile(path.clone()));
                            cx.notify();
                        }
                    }))
                    .child(if row.is_dir {
                        Icon::new(if row.expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size_3()
                        .text_color(rgb(MUTED))
                        .into_any_element()
                    } else {
                        div().w(px(12.)).flex_shrink_0().into_any_element()
                    })
                    .child(Icon::new(icon).size_3p5().text_color(rgb(icon_color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(if selected { TEXT } else { 0xd0d3d8 }))
                            .child(row.name),
                    )
                    .when(row.loading, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgb(SUBTLE))
                                .child("…"),
                        )
                    })
            }))
    }
}

impl Render for ProjectPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_BG))
            .child(self.header(cx))
            .child(
                div()
                    .id("project-tree-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.body(cx)),
            )
    }
}

fn header_action(id: &'static str, icon: IconName, tip: String) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(rgb(MUTED))
        .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(Icon::new(icon).size_3p5())
}

fn row_icon(row: &VisibleRow) -> (IconName, u32) {
    if row.is_dir {
        let icon = if row.expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        };
        return (icon, 0xb8bec7);
    }
    let ext = row
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("h" | "hpp" | "hxx" | "hh" | "inl" | "ipp") => (IconName::FileCode, 0xbd63c5),
        Some("cpp" | "cc" | "cxx" | "c") => (IconName::FileCode, 0x548af7),
        Some("sln" | "vcxproj" | "filters" | "props" | "cmake") => (IconName::FileCode, 0x5fb865),
        _ => (IconName::File, MUTED),
    }
}

/// 상대 경로면 프로젝트 루트 기준으로 합치고, 이미 절대 경로면 그대로 둔다.
pub(crate) fn resolve_path(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// `target` 파일이 보이도록 펼쳐야 할 상위 디렉터리 목록(루트 → 부모 순서).
fn ancestor_dirs_to_expand(root: &Path, target: &Path) -> Vec<PathBuf> {
    let Ok(rel) = target.strip_prefix(root) else {
        return Vec::new();
    };
    let mut dirs = vec![root.to_path_buf()];
    let mut cur = root.to_path_buf();
    if let Some(parent) = rel.parent() {
        for comp in parent.components() {
            cur.push(comp);
            dirs.push(cur.clone());
        }
    }
    dirs
}

/// 펼쳐진 폴더 상태를 DFS로 순회해 화면에 그릴 줄 목록을 만든다.
fn flatten_visible_rows(
    root: &Path,
    entries: &HashMap<PathBuf, Vec<DirEntry>>,
    expanded: &HashSet<PathBuf>,
    loading: &HashSet<PathBuf>,
) -> Vec<VisibleRow> {
    fn walk(
        dir: &Path,
        depth: usize,
        entries: &HashMap<PathBuf, Vec<DirEntry>>,
        expanded: &HashSet<PathBuf>,
        loading: &HashSet<PathBuf>,
        out: &mut Vec<VisibleRow>,
    ) {
        let Some(children) = entries.get(dir) else {
            return;
        };
        for child in children {
            let is_expanded = child.is_dir && expanded.contains(&child.path);
            let is_loading = child.is_dir && loading.contains(&child.path);
            out.push(VisibleRow {
                path: child.path.clone(),
                name: child.name.clone(),
                is_dir: child.is_dir,
                depth,
                expanded: is_expanded,
                loading: is_loading,
            });
            if is_expanded {
                walk(&child.path, depth + 1, entries, expanded, loading, out);
            }
        }
    }

    let mut out = Vec::new();
    walk(root, 0, entries, expanded, loading, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};

    use ide_core::project::DirEntry;

    use super::{ancestor_dirs_to_expand, flatten_visible_rows};

    #[test]
    fn flattens_only_expanded_subtrees() {
        let root = PathBuf::from("/proj");
        let src = root.join("src");
        let net = src.join("net");
        let hidden = root.join("legacy");

        let mut entries = HashMap::new();
        entries.insert(
            root.clone(),
            vec![
                DirEntry {
                    path: hidden.clone(),
                    name: "legacy".into(),
                    is_dir: true,
                },
                DirEntry {
                    path: src.clone(),
                    name: "src".into(),
                    is_dir: true,
                },
            ],
        );
        entries.insert(
            hidden.clone(),
            vec![DirEntry {
                path: hidden.join("Old.cpp"),
                name: "Old.cpp".into(),
                is_dir: false,
            }],
        );
        entries.insert(
            src.clone(),
            vec![DirEntry {
                path: net.clone(),
                name: "net".into(),
                is_dir: true,
            }],
        );
        entries.insert(
            net.clone(),
            vec![DirEntry {
                path: net.join("Session.cpp"),
                name: "Session.cpp".into(),
                is_dir: false,
            }],
        );

        let mut expanded = HashSet::new();
        expanded.insert(root.clone());
        expanded.insert(src.clone());
        expanded.insert(net.clone());

        let rows = flatten_visible_rows(&root, &entries, &expanded, &HashSet::new());
        let summary: Vec<(&str, usize)> = rows.iter().map(|r| (r.name.as_str(), r.depth)).collect();
        assert_eq!(
            summary,
            vec![("legacy", 0), ("src", 0), ("net", 1), ("Session.cpp", 2),]
        );
    }

    #[test]
    fn collects_ancestor_dirs_from_root_to_parent() {
        let root = PathBuf::from("/proj");
        let target = root.join("src").join("net").join("Session.cpp");
        let dirs = ancestor_dirs_to_expand(&root, &target);
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/proj"),
                PathBuf::from("/proj/src"),
                PathBuf::from("/proj/src/net"),
            ]
        );
        // 프로젝트 바깥 경로면 빈 목록
        assert!(ancestor_dirs_to_expand(&root, Path::new("/other/a.cpp")).is_empty());
    }
}
