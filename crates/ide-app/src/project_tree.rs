use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::project::{DirEntry, Project};
use ide_core::solution::{ItemKind, Solution, SolutionNode};
use ide_core::watch::FileEvent;

use crate::changes_panel::normalize_rel_path;
use crate::editor::file_type_icon;
use crate::keymap::{self, ShortcutId};
use crate::list_nav::{self, ListKey};
use crate::theme::*;

const SOLUTION_ROOT_KEY: &str = "__solution_root__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectViewMode {
    Solution,
    Files,
}

pub enum ProjectPanelEvent {
    OpenFile(PathBuf),
    RequestOpenProject,
    RequestOpenFolder,
    RequestLocateCurrentFile,
    RequestReloadSolution,
    Notice(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VisibleRow {
    path: PathBuf,
    name: String,
    is_dir: bool,
    depth: usize,
    expanded: bool,
    loading: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SolutionRowKind {
    SolutionRoot {
        project_count: usize,
    },
    Folder,
    Project {
        path: PathBuf,
        loaded: bool,
    },
    File {
        path: PathBuf,
        kind: ItemKind,
        missing: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SolutionVisibleRow {
    key: String,
    name: String,
    depth: usize,
    expandable: bool,
    expanded: bool,
    kind: SolutionRowKind,
}

pub struct ProjectPanel {
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    project: Option<Project>,
    mode: ProjectViewMode,
    solution: Option<Solution>,
    solution_nodes: Vec<SolutionNode>,
    solution_missing: HashSet<String>,
    solution_expanded: HashSet<String>,
    solution_selected: Option<String>,
    entries: HashMap<PathBuf, Vec<DirEntry>>,
    expanded: HashSet<PathBuf>,
    loading: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    error: Option<String>,
    panel_hovered: bool,
    #[cfg(target_os = "macos")]
    mode_menu_open: bool,
    generation: u64,
}

impl EventEmitter<ProjectPanelEvent> for ProjectPanel {}

impl ProjectPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            project: None,
            mode: ProjectViewMode::Files,
            solution: None,
            solution_nodes: Vec::new(),
            solution_missing: HashSet::new(),
            solution_expanded: HashSet::new(),
            solution_selected: None,
            entries: HashMap::new(),
            expanded: HashSet::new(),
            loading: HashSet::new(),
            selected: None,
            error: None,
            panel_hovered: false,
            #[cfg(target_os = "macos")]
            mode_menu_open: false,
            generation: 0,
        }
    }

    pub fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let root = project.root().to_path_buf();
        self.project = Some(project);
        self.mode = ProjectViewMode::Files;
        self.solution = None;
        self.solution_nodes.clear();
        self.solution_missing.clear();
        self.solution_expanded.clear();
        self.solution_selected = None;
        self.entries.clear();
        self.expanded.clear();
        self.loading.clear();
        self.selected = None;
        self.error = None;
        #[cfg(target_os = "macos")]
        {
            self.mode_menu_open = false;
        }
        self.expanded.insert(root.clone());
        self.load_dir(root, cx);
        cx.notify();
    }

    pub fn set_solution(
        &mut self,
        solution: Option<Solution>,
        nodes: Vec<SolutionNode>,
        missing_files: HashSet<String>,
        initial_load: bool,
        cx: &mut Context<Self>,
    ) {
        let had_solution = self.solution.is_some();
        self.solution = solution;
        self.solution_nodes = nodes;
        self.solution_missing = missing_files;

        if let Some(sln) = &self.solution {
            if initial_load || !had_solution {
                self.mode = ProjectViewMode::Solution;
                self.solution_expanded.clear();
                self.solution_expanded.insert(SOLUTION_ROOT_KEY.to_string());
                let expand_projects = sln.projects.len() == 1;
                seed_initial_solution_expansions(
                    &self.solution_nodes,
                    "",
                    expand_projects,
                    &mut self.solution_expanded,
                );
            } else {
                self.solution_expanded.insert(SOLUTION_ROOT_KEY.to_string());
            }
        } else {
            self.mode = ProjectViewMode::Files;
            self.solution_expanded.clear();
            self.solution_selected = None;
        }
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: ProjectViewMode, cx: &mut Context<Self>) {
        let effective = if self.solution.is_some() {
            mode
        } else {
            ProjectViewMode::Files
        };
        if self.mode != effective {
            self.mode = effective;
            cx.notify();
        }
    }

    pub fn locate_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let root = project.root().to_path_buf();
        let resolved = resolve_path(&root, path);

        let ancestors = ancestor_dirs_to_expand(&root, &resolved);
        for dir in ancestors {
            self.expanded.insert(dir.clone());
            if !self.entries.contains_key(&dir) {
                self.load_dir(dir, cx);
            }
        }
        self.selected = Some(resolved.clone());

        if self.solution.is_some() {
            let rel_norm = relative_norm_for_solution(&root, &resolved);
            if let Some(chain) = find_solution_file_chain(&self.solution_nodes, &rel_norm) {
                self.solution_expanded.insert(SOLUTION_ROOT_KEY.to_string());
                for ancestor_key in chain.iter().take(chain.len().saturating_sub(1)) {
                    self.solution_expanded.insert(ancestor_key.clone());
                }
                self.solution_selected = chain.last().cloned();
            }
        }

        self.scroll_to_selected();
        cx.notify();
    }

    pub fn locate_directory(&mut self, abs_dir: &Path, cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let root = project.root().to_path_buf();
        let resolved = resolve_path(&root, abs_dir);
        self.mode = ProjectViewMode::Files;
        let ancestors = ancestor_dirs_to_expand(&root, &resolved);
        for dir in ancestors {
            self.expanded.insert(dir.clone());
            if !self.entries.contains_key(&dir) {
                self.load_dir(dir, cx);
            }
        }
        self.expanded.insert(resolved.clone());
        if !self.entries.contains_key(&resolved) {
            self.load_dir(resolved.clone(), cx);
        }
        self.selected = Some(resolved);
        self.scroll_to_selected();
        cx.notify();
    }

    pub fn locate_solution_container(
        &mut self,
        project_name: Option<&str>,
        filter_prefix: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.solution.is_none() {
            return;
        }
        self.mode = ProjectViewMode::Solution;
        self.solution_expanded.insert(SOLUTION_ROOT_KEY.to_string());
        let Some(project_name) = project_name else {
            self.solution_selected = Some(SOLUTION_ROOT_KEY.to_string());
            self.scroll_to_selected();
            cx.notify();
            return;
        };
        if let Some(chain) =
            find_solution_container_chain(&self.solution_nodes, project_name, filter_prefix)
        {
            for key in &chain {
                self.solution_expanded.insert(key.clone());
            }
            self.solution_selected = chain.last().cloned();
            self.scroll_to_selected();
        }
        cx.notify();
    }

    fn scroll_to_selected(&self) {
        let Some(project) = &self.project else {
            return;
        };
        match self.mode {
            ProjectViewMode::Files => {
                let Some(sel) = &self.selected else {
                    return;
                };
                let rows = flatten_visible_rows(
                    project.root(),
                    &self.entries,
                    &self.expanded,
                    &self.loading,
                );
                if let Some(ix) = rows.iter().position(|r| &r.path == sel) {
                    self.scroll_handle.scroll_to_item(ix);
                }
            }
            ProjectViewMode::Solution => {
                let Some(sln) = &self.solution else {
                    return;
                };
                let Some(sel) = &self.solution_selected else {
                    return;
                };
                let rows = flatten_solution_rows(
                    sln,
                    &self.solution_nodes,
                    &self.solution_expanded,
                    &self.solution_missing,
                );
                if let Some(ix) = rows.iter().position(|r| &r.key == sel) {
                    self.scroll_handle.scroll_to_item(ix);
                }
            }
        }
    }

    pub fn handle_file_events(&mut self, events: &[FileEvent], cx: &mut Context<Self>) {
        let Some(project) = &self.project else {
            return;
        };
        let root = project.root().to_path_buf();
        let mut dirs_to_reload: HashSet<PathBuf> = HashSet::new();
        let mut missing_changed = false;

        for event in events {
            match event {
                FileEvent::Created(p) => {
                    let abs = resolve_path(&root, p);
                    let norm = relative_norm_for_solution(&root, &abs);
                    if self.solution_missing.remove(&norm) {
                        missing_changed = true;
                    }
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
                    if self.solution.is_some() {
                        let norm = relative_norm_for_solution(&root, &abs);
                        if solution_contains_file(&self.solution_nodes, &norm) {
                            self.solution_missing.insert(norm);
                            missing_changed = true;
                        }
                    }
                }
                FileEvent::Changed(_) | FileEvent::Rescan(_) => {}
            }
        }

        for dir in dirs_to_reload {
            self.load_dir(dir, cx);
        }
        if missing_changed {
            cx.notify();
        }
    }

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
        if self.solution.is_some() {
            cx.emit(ProjectPanelEvent::RequestReloadSolution);
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    fn on_list_key(&mut self, key: ListKey, cx: &mut Context<Self>) -> bool {
        let Some(project) = &self.project else {
            return false;
        };
        let root = project.root().to_path_buf();
        let handled = match (self.mode, &self.solution) {
            (ProjectViewMode::Solution, Some(_)) => self.solution_list_key(key, &root, cx),
            _ => self.files_list_key(key, &root, cx),
        };
        if handled {
            self.scroll_to_selected();
            cx.notify();
        }
        handled
    }

    fn files_list_key(&mut self, key: ListKey, root: &Path, cx: &mut Context<Self>) -> bool {
        let rows = flatten_visible_rows(root, &self.entries, &self.expanded, &self.loading);
        if rows.is_empty() {
            return false;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|sel| rows.iter().position(|r| &r.path == sel));
        let Some(ix) =
            current.filter(|_| matches!(key, ListKey::Open | ListKey::Expand | ListKey::Collapse))
        else {
            let paths: Vec<PathBuf> = rows.iter().map(|r| r.path.clone()).collect();
            self.selected = list_nav::step(&paths, self.selected.as_ref(), key)
                .or_else(|| paths.first().cloned());
            return true;
        };
        let row = &rows[ix];
        match key {
            ListKey::Open if row.is_dir => self.toggle_dir(row.path.clone(), cx),
            ListKey::Open => cx.emit(ProjectPanelEvent::OpenFile(row.path.clone())),
            ListKey::Expand if row.is_dir && !row.expanded => {
                self.toggle_dir(row.path.clone(), cx);
            }
            ListKey::Expand => {
                if let Some(child) = rows.get(ix + 1).filter(|c| c.depth > row.depth) {
                    self.selected = Some(child.path.clone());
                }
            }
            ListKey::Collapse if row.is_dir && row.expanded => {
                self.toggle_dir(row.path.clone(), cx);
            }
            _ => {
                if let Some(parent) = rows[..ix].iter().rev().find(|r| r.depth < row.depth) {
                    self.selected = Some(parent.path.clone());
                }
            }
        }
        true
    }

    fn solution_list_key(&mut self, key: ListKey, root: &Path, cx: &mut Context<Self>) -> bool {
        let Some(solution) = &self.solution else {
            return false;
        };
        let rows = flatten_solution_rows(
            solution,
            &self.solution_nodes,
            &self.solution_expanded,
            &self.solution_missing,
        );
        if rows.is_empty() {
            return false;
        }
        let current = self
            .solution_selected
            .as_ref()
            .and_then(|sel| rows.iter().position(|r| &r.key == sel));
        let Some(ix) =
            current.filter(|_| matches!(key, ListKey::Open | ListKey::Expand | ListKey::Collapse))
        else {
            let keys: Vec<String> = rows.iter().map(|r| r.key.clone()).collect();
            self.solution_selected = list_nav::step(&keys, self.solution_selected.as_ref(), key)
                .or_else(|| keys.first().cloned());
            return true;
        };
        let row = &rows[ix];
        match key {
            ListKey::Open if row.expandable => self.toggle_solution_node(row.key.clone(), cx),
            ListKey::Open => {
                if let SolutionRowKind::File { path, .. } = &row.kind {
                    cx.emit(ProjectPanelEvent::OpenFile(resolve_path(root, path)));
                }
            }
            ListKey::Expand if row.expandable && !row.expanded => {
                self.toggle_solution_node(row.key.clone(), cx);
            }
            ListKey::Expand => {
                if let Some(child) = rows.get(ix + 1).filter(|c| c.depth > row.depth) {
                    self.solution_selected = Some(child.key.clone());
                }
            }
            ListKey::Collapse if row.expandable && row.expanded => {
                self.toggle_solution_node(row.key.clone(), cx);
            }
            _ => {
                if let Some(parent) = rows[..ix].iter().rev().find(|r| r.depth < row.depth) {
                    self.solution_selected = Some(parent.key.clone());
                }
            }
        }
        true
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

    fn toggle_solution_node(&mut self, key: String, cx: &mut Context<Self>) {
        self.solution_selected = Some(key.clone());
        if self.solution_expanded.contains(&key) {
            self.solution_expanded.remove(&key);
        } else {
            self.solution_expanded.insert(key);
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
        let has_solution = self.solution.is_some();
        let mode = self.mode;
        #[cfg(target_os = "macos")]
        let show_actions = self.project.is_some() && (self.panel_hovered || self.mode_menu_open);
        #[cfg(not(target_os = "macos"))]
        let show_actions = self.project.is_some() && self.panel_hovered;

        let mut bar = div()
            .flex_shrink_0()
            .h(px(PANEL_HEADER_H))
            .px_2p5()
            .flex()
            .items_center()
            .gap_1();

        #[cfg(target_os = "macos")]
        {
            let active_label = if has_solution && mode == ProjectViewMode::Solution {
                "솔루션"
            } else {
                "파일"
            };
            if has_solution {
                let menu_open = self.mode_menu_open;
                bar = bar.child(
                    div()
                        .id("project-mode-dropdown")
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .when(menu_open, |d| d.bg(hover_overlay()))
                        .hover(|s| s.bg(hover_overlay()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mode_menu_open = !this.mode_menu_open;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .child(active_label),
                        )
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size_3()
                                .text_color(rgb(MUTED)),
                        ),
                );
            } else {
                bar = bar.child(
                    div()
                        .px_2()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(active_label),
                );
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            bar = bar
                .when(has_solution, |d| {
                    d.child(mode_tab_button(
                        "project-tab-solution",
                        "솔루션",
                        mode == ProjectViewMode::Solution,
                        cx.listener(|this, _, _, cx| {
                            this.set_mode(ProjectViewMode::Solution, cx);
                        }),
                    ))
                })
                .child(mode_tab_button(
                    "project-tab-files",
                    "파일",
                    mode == ProjectViewMode::Files || !has_solution,
                    cx.listener(|this, _, _, cx| {
                        this.set_mode(ProjectViewMode::Files, cx);
                    }),
                ));
        }

        bar.child(div().flex_1()).when(show_actions, |d| {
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
                header_action("project-refresh", IconName::RefreshCw, "새로고침".into()).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.refresh_expanded(cx);
                    }),
                ),
            )
        })
    }

    #[cfg(target_os = "macos")]
    fn mode_dropdown_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.mode_menu_open || self.solution.is_none() {
            return None;
        }
        let mode = self.mode;
        let items = [
            ("project-menu-solution", "솔루션", ProjectViewMode::Solution),
            ("project-menu-files", "파일", ProjectViewMode::Files),
        ];

        Some(
            div()
                .id("project-mode-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.mode_menu_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("project-mode-menu-card")
                        .absolute()
                        .top(px(PANEL_HEADER_H - 2.))
                        .left(px(8.))
                        .w(px(148.))
                        .p_1()
                        .rounded(px(CONTROL_RADIUS))
                        .bg(rgb(SURFACE_BG))
                        .border_1()
                        .border_color(rgb(SEAM))
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .children(items.into_iter().map(|(id, label, target_mode)| {
                            let active = mode == target_mode;
                            div()
                                .id(id)
                                .h(px(26.))
                                .px_2()
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .text_size(px(FONT))
                                .text_color(rgb(TEXT))
                                .when(active, |d| d.bg(rgb(SELECTED_BG)))
                                .when(!active, |d| d.hover(|s| s.bg(hover_overlay())))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mode_menu_open = false;
                                    this.set_mode(target_mode, cx);
                                }))
                                .child(if active {
                                    Icon::new(IconName::Check)
                                        .size_3p5()
                                        .text_color(rgb(TEXT))
                                        .into_any_element()
                                } else {
                                    div().w(px(14.)).flex_shrink_0().into_any_element()
                                })
                                .child(label)
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_empty_project(&self, cx: &mut Context<Self>) -> Div {
        div()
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
                        "{}로 솔루션(.sln)이나 폴더를 열거나 창에 끌어 놓아 주세요",
                        keymap::display(ShortcutId::OpenProject)
                    )),
            )
            .child(
                div()
                    .mt_1()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .id("project-empty-open")
                            .px_2p5()
                            .py_1()
                            .rounded(px(CONTROL_RADIUS))
                            .bg(rgb(ACCENT))
                            .text_color(rgb(0xffffff))
                            .text_size(px(FONT_SMALL))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ProjectPanelEvent::RequestOpenProject);
                            }))
                            .child("열기…"),
                    )
                    .child(
                        div()
                            .id("project-empty-open-folder")
                            .px_2p5()
                            .py_1()
                            .rounded(px(CONTROL_RADIUS))
                            .bg(rgb(SURFACE_BG))
                            .border_1()
                            .border_color(rgb(SEAM))
                            .text_color(rgb(TEXT))
                            .text_size(px(FONT_SMALL))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(HOVER_BG)))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ProjectPanelEvent::RequestOpenFolder);
                            }))
                            .child("폴더 열기…"),
                    ),
            )
    }

    fn render_files_rows(
        &self,
        root: &Path,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let rows = flatten_visible_rows(root, &self.entries, &self.expanded, &self.loading);
        if rows.is_empty() {
            let msg = if self.loading.contains(root) {
                "폴더 읽는 중…"
            } else {
                "표시할 파일이 없어요"
            };
            return vec![
                div()
                    .p_3()
                    .text_color(rgb(MUTED))
                    .child(msg)
                    .into_any_element(),
            ];
        }

        let selected_bg = if focused {
            SELECTED_BG
        } else {
            SELECTED_INACTIVE_BG
        };
        let weak = cx.weak_entity();
        let root_owned = root.to_path_buf();

        rows.into_iter()
            .enumerate()
            .map(|(ix, row)| {
                let selected = self.selected.as_ref() == Some(&row.path);
                let indent = px(8. + (row.depth as f32) * 14.);
                let path = row.path.clone();
                let path_for_menu = row.path.clone();
                let rel_for_menu = relative_norm_for_solution(&root_owned, &row.path);
                let is_dir = row.is_dir;
                let expanded = row.expanded;
                let (icon, icon_color) = file_tab_row_icon(&row);
                let weak_menu = weak.clone();

                div()
                    .id(("files-tree-row", ix))
                    .flex_shrink_0()
                    .h(px(TREE_ROW_H))
                    .pl(indent)
                    .pr_2()
                    .mx_1p5()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(rgb(selected_bg)))
                    .when(!selected, |d| d.hover(|s| s.bg(hover_overlay())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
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
                            .text_size(px(FONT))
                            .text_color(rgb(TEXT))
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
                    .context_menu(move |menu, _, _| {
                        build_tree_context_menu(
                            menu,
                            is_dir,
                            expanded,
                            Some(path_for_menu.clone()),
                            Some(rel_for_menu.clone()),
                            None,
                            weak_menu.clone(),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn render_solution_rows(
        &self,
        root: &Path,
        solution: &Solution,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let rows = flatten_solution_rows(
            solution,
            &self.solution_nodes,
            &self.solution_expanded,
            &self.solution_missing,
        );
        let selected_bg = if focused {
            SELECTED_BG
        } else {
            SELECTED_INACTIVE_BG
        };
        let weak = cx.weak_entity();
        let root_owned = root.to_path_buf();

        rows.into_iter()
            .enumerate()
            .map(|(ix, row)| {
                let selected = self.solution_selected.as_deref() == Some(row.key.as_str());
                let indent = px(8. + (row.depth as f32) * 14.);
                let (icon, icon_color, dimmed, badge, tip, abs_path, rel_path, is_file) =
                    match &row.kind {
                        SolutionRowKind::SolutionRoot { project_count } => (
                            IconName::Layers,
                            ACCENT,
                            false,
                            Some((format!("· {project_count} 프로젝트"), MUTED)),
                            Some(normalize_rel_path(&solution.path)),
                            Some(resolve_path(&root_owned, &solution.path)),
                            Some(normalize_rel_path(&solution.path)),
                            false,
                        ),
                        SolutionRowKind::Folder => (
                            if row.expanded {
                                IconName::FolderOpen
                            } else {
                                IconName::Folder
                            },
                            0xb8bec7,
                            false,
                            None,
                            None,
                            None,
                            None,
                            false,
                        ),
                        SolutionRowKind::Project { path, loaded } => {
                            let rel = normalize_rel_path(path);
                            (
                                IconName::Boxes,
                                if *loaded { ICON_PROJECT } else { WARNING },
                                !*loaded,
                                (!*loaded).then(|| ("(읽지 못함)".to_string(), WARNING)),
                                Some(rel.clone()),
                                Some(resolve_path(&root_owned, path)),
                                Some(rel),
                                false,
                            )
                        }
                        SolutionRowKind::File {
                            path,
                            kind,
                            missing,
                        } => {
                            let (ic, col) = solution_item_icon(*kind, path);
                            let rel = normalize_rel_path(path);
                            let tip_text = if *missing {
                                format!("{rel} (파일 없음)")
                            } else {
                                rel.clone()
                            };
                            (
                                ic,
                                col,
                                *missing,
                                None,
                                Some(tip_text),
                                Some(resolve_path(&root_owned, path)),
                                Some(rel),
                                true,
                            )
                        }
                    };

                let key_click = row.key.clone();
                let key_menu = row.key.clone();
                let expandable = row.expandable;
                let expanded = row.expanded;
                let abs_for_click = abs_path.clone();
                let weak_menu = weak.clone();

                let mut row_el = div()
                    .id(("solution-tree-row", ix))
                    .flex_shrink_0()
                    .h(px(TREE_ROW_H))
                    .pl(indent)
                    .pr_2()
                    .mx_1p5()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .when(dimmed, |d| d.opacity(0.55))
                    .when(selected, |d| d.bg(rgb(selected_bg)))
                    .when(!selected, |d| d.hover(|s| s.bg(hover_overlay())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        if is_file {
                            this.solution_selected = Some(key_click.clone());
                            if let Some(p) = &abs_for_click {
                                cx.emit(ProjectPanelEvent::OpenFile(p.clone()));
                            }
                            cx.notify();
                        } else if expandable {
                            this.toggle_solution_node(key_click.clone(), cx);
                        } else {
                            this.solution_selected = Some(key_click.clone());
                            cx.notify();
                        }
                    }))
                    .child(if row.expandable {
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
                            .min_w_0()
                            .truncate()
                            .text_size(px(FONT))
                            .when(
                                matches!(row.kind, SolutionRowKind::SolutionRoot { .. }),
                                |d| d.font_weight(FontWeight::SEMIBOLD),
                            )
                            .text_color(rgb(TEXT))
                            .child(row.name),
                    )
                    .when_some(badge, |d, (text, color)| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(color))
                                .child(text),
                        )
                    });

                if let Some(tip_text) = tip {
                    row_el = row_el.tooltip(move |window, cx| {
                        Tooltip::new(tip_text.clone()).build(window, cx)
                    });
                }

                row_el
                    .context_menu(move |menu, _, _| {
                        build_tree_context_menu(
                            menu,
                            !is_file,
                            expanded,
                            abs_path.clone(),
                            rel_path.clone(),
                            (!is_file && expandable).then(|| key_menu.clone()),
                            weak_menu.clone(),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for ProjectPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);

        let content: AnyElement = match &self.project {
            None => self.render_empty_project(cx).into_any_element(),
            Some(project) => {
                if let Some(err) = &self.error {
                    div()
                        .p_3()
                        .text_color(rgb(WARNING))
                        .child(err.clone())
                        .into_any_element()
                } else {
                    let root = project.root().to_path_buf();
                    let items = match (self.mode, &self.solution) {
                        (ProjectViewMode::Solution, Some(sln)) => {
                            self.render_solution_rows(&root, sln, focused, cx)
                        }
                        _ => self.render_files_rows(&root, focused, cx),
                    };
                    div()
                        .id("project-tree-scroll")
                        .track_scroll(&self.scroll_handle)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .py_1()
                        .flex()
                        .flex_col()
                        .children(items)
                        .into_any_element()
                }
            }
        };

        #[cfg(target_os = "macos")]
        let mode_menu = self.mode_dropdown_overlay(cx);

        let root_div = div()
            .id("project-panel-root")
            .relative()
            .track_focus(&self.focus_handle)
            .on_hover(cx.listener(|this, hovered, _, cx| {
                if this.panel_hovered != *hovered {
                    this.panel_hovered = *hovered;
                    cx.notify();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ISLAND_BG))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !this.focus_handle.is_focused(window) {
                    return;
                }
                let Some(key) = list_nav::list_key(&event.keystroke, list_nav::vim_keys_on(cx))
                else {
                    return;
                };
                if this.on_list_key(key, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(self.header(cx))
            .child(content);

        #[cfg(target_os = "macos")]
        let root_div = root_div
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.mode_menu_open && event.keystroke.key == "escape" {
                    this.mode_menu_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .when_some(mode_menu, |d, menu| d.child(menu));

        root_div
    }
}

#[cfg(not(target_os = "macos"))]
fn mode_tab_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px_2()
        .rounded(px(6.))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(FONT))
        .when(active, |d| {
            d.bg(rgb(TAB_ACTIVE_BG))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
        })
        .when(!active, |d| {
            d.text_color(rgb(MUTED))
                .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
        })
        .on_click(on_click)
        .child(label)
}

fn build_tree_context_menu(
    mut menu: gpui_kit::component::menu::PopupMenu,
    is_container: bool,
    expanded: bool,
    abs_path: Option<PathBuf>,
    rel_path: Option<String>,
    solution_key: Option<String>,
    weak: WeakEntity<ProjectPanel>,
) -> gpui_kit::component::menu::PopupMenu {
    if !is_container {
        if let Some(path) = abs_path.clone() {
            let weak_open = weak.clone();
            menu = menu.item(PopupMenuItem::new("파일 열기").on_click(move |_, _, cx| {
                let _ = weak_open.update(cx, |_, cx| {
                    cx.emit(ProjectPanelEvent::OpenFile(path.clone()));
                });
            }));
        }
    } else if let Some(key) = solution_key {
        let weak_toggle = weak.clone();
        let label = if expanded { "접기" } else { "펼치기" };
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = weak_toggle.update(cx, |panel, cx| {
                panel.toggle_solution_node(key.clone(), cx);
            });
        }));
    } else if let Some(dir) = abs_path.clone() {
        let weak_toggle = weak.clone();
        let label = if expanded { "접기" } else { "펼치기" };
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = weak_toggle.update(cx, |panel, cx| {
                panel.toggle_dir(dir.clone(), cx);
            });
        }));
    }

    if let Some(rel) = rel_path {
        let weak_copy = weak.clone();
        menu = menu.item(
            PopupMenuItem::new("상대 경로 복사").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                let _ = weak_copy.update(cx, |_, cx| {
                    cx.emit(ProjectPanelEvent::Notice(format!(
                        "경로를 복사했어요: {rel}"
                    )));
                });
            }),
        );
    }
    if let Some(abs) = abs_path {
        let abs_str = abs.to_string_lossy().into_owned();
        let weak_copy = weak.clone();
        menu = menu.item(
            PopupMenuItem::new("전체 경로 복사").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                let _ = weak_copy.update(cx, |_, cx| {
                    cx.emit(ProjectPanelEvent::Notice("전체 경로를 복사했어요".into()));
                });
            }),
        );
    }

    menu = menu.separator();
    let weak_locate = weak.clone();
    menu = menu.item(
        PopupMenuItem::new(keymap::tooltip_with_shortcut(
            "열린 파일 위치 찾기",
            ShortcutId::LocateCurrentFile,
        ))
        .on_click(move |_, _, cx| {
            let _ = weak_locate.update(cx, |_, cx| {
                cx.emit(ProjectPanelEvent::RequestLocateCurrentFile);
            });
        }),
    );
    menu.item(PopupMenuItem::new("새로고침").on_click(move |_, _, cx| {
        let _ = weak.update(cx, |panel, cx| {
            panel.refresh_expanded(cx);
        });
    }))
}

fn header_action(id: &'static str, icon: IconName, tip: String) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(rgb(MUTED))
        .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(Icon::new(icon).size_3p5())
}

fn file_tab_row_icon(row: &VisibleRow) -> (IconName, u32) {
    if row.is_dir {
        let icon = if row.expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        };
        return (icon, 0xb8bec7);
    }
    file_type_icon(&row.path)
}

fn solution_item_icon(kind: ItemKind, path: &Path) -> (IconName, u32) {
    match kind {
        ItemKind::Header => (IconName::FileCode, ICON_HEADER),
        ItemKind::Source => (IconName::FileCode, ICON_SOURCE),
        ItemKind::Other => file_type_icon(path),
    }
}

pub(crate) fn resolve_path(root: &Path, path: &Path) -> PathBuf {
    let combined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    normalize_lexical_path(&combined)
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut out = PathBuf::new();
    let mut normal_depth = 0usize;
    let mut has_root = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                has_root = true;
                out.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 {
                    out.pop();
                    normal_depth -= 1;
                } else if !has_root {
                    out.push("..");
                }
            }
            Component::Normal(seg) => {
                out.push(seg);
                normal_depth += 1;
            }
        }
    }
    out
}

pub(crate) fn relative_norm_for_solution(root: &Path, abs_or_rel: &Path) -> String {
    if let Ok(rel) = abs_or_rel.strip_prefix(root) {
        return normalize_rel_path(rel);
    }
    if !abs_or_rel.is_absolute() && !abs_or_rel.has_root() {
        return normalize_rel_path(abs_or_rel);
    }
    if let Some(rel) = diff_relative_path(root, abs_or_rel) {
        return normalize_rel_path(&rel);
    }
    normalize_rel_path(abs_or_rel)
}

fn diff_relative_path(base: &Path, target: &Path) -> Option<PathBuf> {
    let base_comps: Vec<_> = base.components().collect();
    let target_comps: Vec<_> = target.components().collect();
    let mut common = 0;
    while common < base_comps.len()
        && common < target_comps.len()
        && path_components_match(base_comps[common], target_comps[common])
    {
        common += 1;
    }
    if common == 0 {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in common..base_comps.len() {
        out.push("..");
    }
    for comp in &target_comps[common..] {
        out.push(comp.as_os_str());
    }
    Some(out)
}

fn path_components_match(a: std::path::Component<'_>, b: std::path::Component<'_>) -> bool {
    if cfg!(windows) {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

fn paths_eq_for_solution(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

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

fn solution_node_key(parent_prefix: &str, node: &SolutionNode) -> String {
    match node {
        SolutionNode::Folder { name, .. } => format!("{parent_prefix}/dir:{name}"),
        SolutionNode::Project { name, path, .. } => {
            format!("{parent_prefix}/proj:{name}:{}", normalize_rel_path(path))
        }
        SolutionNode::File { path, .. } => {
            format!("{parent_prefix}/file:{}", normalize_rel_path(path))
        }
    }
}

fn seed_initial_solution_expansions(
    nodes: &[SolutionNode],
    parent_prefix: &str,
    expand_projects: bool,
    expanded: &mut HashSet<String>,
) {
    for node in nodes {
        let key = solution_node_key(parent_prefix, node);
        match node {
            SolutionNode::Folder { children, .. } => {
                if parent_prefix.is_empty() {
                    expanded.insert(key.clone());
                    seed_initial_solution_expansions(children, &key, expand_projects, expanded);
                }
            }
            SolutionNode::Project { .. } if expand_projects => {
                expanded.insert(key);
            }
            _ => {}
        }
    }
}

fn flatten_solution_rows(
    solution: &Solution,
    nodes: &[SolutionNode],
    expanded: &HashSet<String>,
    missing_files: &HashSet<String>,
) -> Vec<SolutionVisibleRow> {
    fn walk(
        nodes: &[SolutionNode],
        parent_prefix: &str,
        depth: usize,
        expanded: &HashSet<String>,
        missing_files: &HashSet<String>,
        out: &mut Vec<SolutionVisibleRow>,
    ) {
        for node in nodes {
            let key = solution_node_key(parent_prefix, node);
            match node {
                SolutionNode::Folder { name, children } => {
                    let is_expanded = expanded.contains(&key);
                    out.push(SolutionVisibleRow {
                        key: key.clone(),
                        name: name.clone(),
                        depth,
                        expandable: !children.is_empty(),
                        expanded: is_expanded,
                        kind: SolutionRowKind::Folder,
                    });
                    if is_expanded {
                        walk(children, &key, depth + 1, expanded, missing_files, out);
                    }
                }
                SolutionNode::Project {
                    name,
                    path,
                    loaded,
                    children,
                } => {
                    let is_expanded = expanded.contains(&key);
                    out.push(SolutionVisibleRow {
                        key: key.clone(),
                        name: name.clone(),
                        depth,
                        expandable: !children.is_empty(),
                        expanded: is_expanded,
                        kind: SolutionRowKind::Project {
                            path: path.clone(),
                            loaded: *loaded,
                        },
                    });
                    if is_expanded {
                        walk(children, &key, depth + 1, expanded, missing_files, out);
                    }
                }
                SolutionNode::File { name, path, kind } => {
                    let norm = normalize_rel_path(path);
                    let missing = missing_files.contains(&norm);
                    out.push(SolutionVisibleRow {
                        key,
                        name: name.clone(),
                        depth,
                        expandable: false,
                        expanded: false,
                        kind: SolutionRowKind::File {
                            path: path.clone(),
                            kind: *kind,
                            missing,
                        },
                    });
                }
            }
        }
    }

    let root_expanded = expanded.contains(SOLUTION_ROOT_KEY);
    let mut out = vec![SolutionVisibleRow {
        key: SOLUTION_ROOT_KEY.to_string(),
        name: solution.name.clone(),
        depth: 0,
        expandable: !nodes.is_empty(),
        expanded: root_expanded,
        kind: SolutionRowKind::SolutionRoot {
            project_count: solution.projects.len(),
        },
    }];
    if root_expanded {
        walk(nodes, "", 1, expanded, missing_files, &mut out);
    }
    out
}

fn find_solution_file_chain(nodes: &[SolutionNode], target_norm: &str) -> Option<Vec<String>> {
    fn walk(
        nodes: &[SolutionNode],
        parent_prefix: &str,
        target_norm: &str,
        chain: &mut Vec<String>,
    ) -> bool {
        for node in nodes {
            let key = solution_node_key(parent_prefix, node);
            match node {
                SolutionNode::File { path, .. } => {
                    let norm = normalize_rel_path(path);
                    if paths_eq_for_solution(&norm, target_norm) {
                        chain.push(key);
                        return true;
                    }
                }
                SolutionNode::Folder { children, .. } | SolutionNode::Project { children, .. } => {
                    chain.push(key.clone());
                    if walk(children, &key, target_norm, chain) {
                        return true;
                    }
                    chain.pop();
                }
            }
        }
        false
    }

    let mut chain = Vec::new();
    walk(nodes, "", target_norm, &mut chain).then_some(chain)
}

fn find_solution_container_chain(
    nodes: &[SolutionNode],
    project_name: &str,
    filter_prefix: Option<&str>,
) -> Option<Vec<String>> {
    fn walk_filter(
        nodes: &[SolutionNode],
        parent_prefix: &str,
        parts: &[&str],
        chain: &mut Vec<String>,
    ) -> bool {
        let Some((&head, tail)) = parts.split_first() else {
            return true;
        };
        for node in nodes {
            if let SolutionNode::Folder { name, children } = node
                && name.eq_ignore_ascii_case(head)
            {
                let key = solution_node_key(parent_prefix, node);
                chain.push(key.clone());
                if walk_filter(children, &key, tail, chain) {
                    return true;
                }
                chain.pop();
            }
        }
        false
    }

    fn walk_project(
        nodes: &[SolutionNode],
        parent_prefix: &str,
        project_name: &str,
        filter_parts: &[&str],
        chain: &mut Vec<String>,
    ) -> bool {
        for node in nodes {
            let key = solution_node_key(parent_prefix, node);
            match node {
                SolutionNode::Project { name, children, .. }
                    if name.eq_ignore_ascii_case(project_name) =>
                {
                    chain.push(key.clone());
                    if !filter_parts.is_empty() {
                        walk_filter(children, &key, filter_parts, chain);
                    }
                    return true;
                }
                SolutionNode::Folder { children, .. } => {
                    chain.push(key.clone());
                    if walk_project(children, &key, project_name, filter_parts, chain) {
                        return true;
                    }
                    chain.pop();
                }
                _ => {}
            }
        }
        false
    }

    let filter_parts: Vec<&str> = filter_prefix
        .map(|f| {
            f.split(['/', '\\'])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut chain = Vec::new();
    walk_project(nodes, "", project_name, &filter_parts, &mut chain).then_some(chain)
}

fn solution_contains_file(nodes: &[SolutionNode], target_norm: &str) -> bool {
    find_solution_file_chain(nodes, target_norm).is_some()
}

pub fn collect_missing_solution_files(root: &Path, solution: &Solution) -> HashSet<String> {
    let mut missing = HashSet::new();
    for proj in &solution.projects {
        for item in &proj.items {
            let abs = resolve_path(root, &item.path);
            if !abs.exists() {
                missing.insert(normalize_rel_path(&item.path));
            }
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};

    use ide_core::project::DirEntry;
    use ide_core::solution::{ItemKind, Solution, SolutionNode, SolutionProject};

    use super::{
        SOLUTION_ROOT_KEY, SolutionRowKind, ancestor_dirs_to_expand, find_solution_container_chain,
        find_solution_file_chain, flatten_solution_rows, flatten_visible_rows,
        relative_norm_for_solution,
    };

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
        assert!(ancestor_dirs_to_expand(&root, Path::new("/other/a.cpp")).is_empty());
    }

    #[test]
    fn flattens_solution_tree_and_locates_files_and_containers() {
        let sln = Solution {
            path: PathBuf::from("GameServer.sln"),
            name: "GameServer".into(),
            projects: vec![
                SolutionProject {
                    name: "ServerCore".into(),
                    path: PathBuf::from("ServerCore/ServerCore.vcxproj"),
                    solution_folder: vec!["Core".into()],
                    items: Vec::new(),
                    loaded: true,
                    configuration_map: Vec::new(),
                },
                SolutionProject {
                    name: "MissingProj".into(),
                    path: PathBuf::from("Missing/Missing.vcxproj"),
                    solution_folder: Vec::new(),
                    items: Vec::new(),
                    loaded: false,
                    configuration_map: Vec::new(),
                },
            ],
            configurations: vec!["Debug|x64".into(), "Release|x64".into()],
        };
        let nodes = vec![
            SolutionNode::Folder {
                name: "Core".into(),
                children: vec![SolutionNode::Project {
                    name: "ServerCore".into(),
                    path: PathBuf::from("ServerCore/ServerCore.vcxproj"),
                    loaded: true,
                    children: vec![SolutionNode::Folder {
                        name: "Source Files".into(),
                        children: vec![
                            SolutionNode::File {
                                name: "Session.cpp".into(),
                                path: PathBuf::from("ServerCore/net/Session.cpp"),
                                kind: ItemKind::Source,
                            },
                            SolutionNode::File {
                                name: "Gen.pb.cc".into(),
                                path: PathBuf::from("ServerCore/proto/Gen.pb.cc"),
                                kind: ItemKind::Source,
                            },
                        ],
                    }],
                }],
            },
            SolutionNode::Project {
                name: "MissingProj".into(),
                path: PathBuf::from("Missing/Missing.vcxproj"),
                loaded: false,
                children: Vec::new(),
            },
        ];

        let chain = find_solution_file_chain(&nodes, "ServerCore/net/Session.cpp")
            .expect("솔루션 트리에서 Session.cpp를 찾아야 함");
        assert_eq!(chain.len(), 4);

        let filter_chain =
            find_solution_container_chain(&nodes, "ServerCore", Some("Source Files"))
                .expect("필터 체인을 찾아야 함");
        assert_eq!(filter_chain.len(), 3);

        let mut expanded = HashSet::new();
        expanded.insert(SOLUTION_ROOT_KEY.to_string());
        for k in &chain[..3] {
            expanded.insert(k.clone());
        }
        let mut missing = HashSet::new();
        missing.insert("ServerCore/proto/Gen.pb.cc".to_string());

        let rows = flatten_solution_rows(&sln, &nodes, &expanded, &missing);
        let names: Vec<(&str, usize)> = rows.iter().map(|r| (r.name.as_str(), r.depth)).collect();
        assert_eq!(
            names,
            vec![
                ("GameServer", 0),
                ("Core", 1),
                ("ServerCore", 2),
                ("Source Files", 3),
                ("Session.cpp", 4),
                ("Gen.pb.cc", 4),
                ("MissingProj", 1),
            ]
        );
        assert!(matches!(
            rows[5].kind,
            SolutionRowKind::File { missing: true, .. }
        ));
        assert!(matches!(
            rows[6].kind,
            SolutionRowKind::Project { loaded: false, .. }
        ));

        let base = std::env::temp_dir().join("ide_solution_workspace");
        let root = base.join("game");
        let resolved_outside = super::resolve_path(&root, Path::new("../ShareDir/proto/x.proto"));
        assert_eq!(
            resolved_outside,
            base.join("ShareDir").join("proto").join("x.proto")
        );
        let rel = relative_norm_for_solution(&root, &resolved_outside);
        assert_eq!(rel, "../ShareDir/proto/x.proto");
    }

    #[test]
    fn loads_real_multi_project_fixture_and_game_server_solutions() {
        use std::collections::HashSet;
        use std::path::PathBuf;

        use ide_core::solution;

        use super::{
            SOLUTION_ROOT_KEY, SolutionRowKind, collect_missing_solution_files,
            find_solution_file_chain, flatten_solution_rows,
        };

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("저장소 루트")
            .to_path_buf();

        let multi_root = repo_root.join("fixtures/solution-multi");
        let slns = solution::find_solutions(&multi_root);
        assert_eq!(slns, vec![PathBuf::from("Multi.sln")]);
        let multi = solution::load(&multi_root, &slns[0]).expect("Multi.sln 읽기");
        assert_eq!(multi.name, "Multi");
        assert!(!multi.configurations.is_empty());
        let nodes = multi.tree();
        let missing = collect_missing_solution_files(&multi_root, &multi);
        assert!(
            multi.projects.iter().any(|p| !p.loaded),
            "없는 프로젝트(loaded=false)가 포함되어야 함"
        );
        let chain = find_solution_file_chain(&nodes, "Server/src/net/Session.cpp")
            .expect("Multi.sln 트리에서 Session.cpp를 찾아야 함");
        let mut expanded = HashSet::new();
        expanded.insert(SOLUTION_ROOT_KEY.to_string());
        for k in &chain[..chain.len() - 1] {
            expanded.insert(k.clone());
        }
        let rows = flatten_solution_rows(&multi, &nodes, &expanded, &missing);
        assert!(rows.iter().any(|r| matches!(
            &r.kind,
            SolutionRowKind::File { path, missing: false, .. }
            if path == std::path::Path::new("Server/src/net/Session.cpp")
        )));
        assert!(
            multi
                .locate(std::path::Path::new("Server/src/net/Session.cpp"))
                .is_some()
        );

        let sample_root = repo_root.join("samples/game-server");
        let sample_slns = solution::find_solutions(&sample_root);
        assert_eq!(sample_slns, vec![PathBuf::from("GameServer.sln")]);
        let game = solution::load(&sample_root, &sample_slns[0]).expect("GameServer.sln 읽기");
        assert_eq!(game.name, "GameServer");
        assert!(
            game.locate(std::path::Path::new("src/net/Session.cpp"))
                .is_some()
        );
    }
}
