//! 하단 "빌드" 도구 창 (`Entity<BuildPanel>`, `⌥0` / `Alt+0`).
//!
//! - 위쪽에 빌드 결과 요약(진행 중 경과 시간 / 성공·실패·취소, 오류·경고 수, 걸린 시간)과
//!   도구 집합 지정 해제·멈춤·다시 빌드 버튼을 둔다.
//! - 아래쪽 두 탭:
//!   - `"문제"`: 파일별로 묶은 오류·경고(오류 있는 파일·오류 항목 먼저), 체크박스로 여러 개를 골라
//!     `"에이전트에게 고치라고 보내기"`로 3단계 지시 기록에 바로 보낼 수 있다.
//!   - `"출력"`: MSBuild 원문을 `uniform_list`로 가상 렌더링해 수천 줄에서도 멈추지 않는다.
//! - 항목 클릭 또는 `↑↓` + `Enter`로 해당 파일·줄·열로 이동하고, `Space`로 선택 체크박스를 토글한다.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::build::{BuildOutcome, Diagnostic, Severity};

use crate::changes_panel::normalize_rel_path;
use crate::editor::file_type_icon;
use crate::keymap::{self, ShortcutId};
use crate::theme::{self, *};

/// 빌드 출력 원문 보관 상한 (메모리 보호용).
const MAX_OUTPUT_LINES: usize = 30_000;

/// 빌드 창 하단 탭.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildTab {
    Problems,
    Output,
}

/// 빌드 실행 상태.
#[derive(Debug, Clone)]
pub enum BuildRunState {
    Idle,
    Running {
        label: String,
        started: Instant,
    },
    Finished {
        label: String,
        outcome: BuildOutcome,
    },
}

/// 도구 집합 없음 / Visual Studio 없음 안내 배너.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildSetupBanner {
    /// Visual Studio / Build Tools를 찾지 못함.
    NoVisualStudio,
    /// 프로젝트가 요구하는 플랫폼 도구 집합이 PC에 없음.
    MissingToolsets {
        missing: Vec<String>,
        available: Vec<String>,
    },
}

/// 파일별로 묶은 진단 그룹 (`"문제"` 탭 표시 단위).
#[derive(Debug, Clone)]
pub struct DiagnosticFileGroup {
    /// 정규화된 상대/절대 경로 (`None`이면 링커·솔루션 수준 오류).
    pub key: String,
    pub path: Option<PathBuf>,
    pub display_name: String,
    pub parent_dir: String,
    pub error_count: usize,
    pub warning_count: usize,
    /// 원본 `diagnostics` 벡터의 인덱스 목록 (오류 → 경고 → 참고, 줄·열 순).
    pub diag_indices: Vec<usize>,
}

/// 빌드 도구 창에서 워크벤치로 알리는 이벤트.
pub enum BuildPanelEvent {
    /// 오류·경고 항목을 눌러 해당 파일·줄·열로 이동 (`line`은 1-based, `col`은 1-based 또는 None).
    JumpTo { path: PathBuf, line: u32, col: u32 },
    /// `[v145로 빌드]` 선택 → `.ide/build.json`에 저장하고 보류된 빌드 즉시 실행.
    AcceptToolsetOverride(String),
    /// 저장된 도구 집합 지정을 초기화(`.ide/build.json`에서 제거).
    ClearToolsetOverride,
    /// 빌드 창 안의 `[빌드]` 버튼 클릭.
    TriggerBuild,
    /// 빌드 창 안의 `[멈춤]` 버튼 클릭.
    CancelBuild,
    /// 선택한 오류들을 3단계 지시 기록에 넣어 에이전트에게 보내기 요청.
    SendDiagnosticsToAgent(Vec<Diagnostic>),
    /// 빌드 설정 파일(`.ide/build.json`)을 편집기로 열기.
    OpenBuildSettings,
}

/// 진단 목록을 파일별로 묶고, 오류가 있는 파일·오류 항목을 앞쪽에 정렬한다.
pub fn group_diagnostics_by_file(diagnostics: &[Diagnostic]) -> Vec<DiagnosticFileGroup> {
    let mut by_key: BTreeMap<String, (Option<PathBuf>, Vec<usize>)> = BTreeMap::new();
    for (idx, diag) in diagnostics.iter().enumerate() {
        let key = diag
            .path
            .as_deref()
            .map(normalize_rel_path)
            .unwrap_or_default();
        by_key
            .entry(key)
            .or_insert_with(|| (diag.path.clone(), Vec::new()))
            .1
            .push(idx);
    }

    let mut groups: Vec<DiagnosticFileGroup> = by_key
        .into_iter()
        .map(|(key, (path, mut indices))| {
            indices.sort_by_key(|&i| {
                let d = &diagnostics[i];
                (
                    severity_rank(d.severity),
                    d.line.unwrap_or(u32::MAX),
                    d.col.unwrap_or(u32::MAX),
                    i,
                )
            });
            let error_count = indices
                .iter()
                .filter(|&&i| diagnostics[i].severity == Severity::Error)
                .count();
            let warning_count = indices
                .iter()
                .filter(|&&i| diagnostics[i].severity == Severity::Warning)
                .count();
            let (display_name, parent_dir) = if key.is_empty() {
                ("(프로젝트 / 링커)".to_string(), String::new())
            } else if let Some((dir, name)) = key.rsplit_once('/') {
                (name.to_string(), dir.to_string())
            } else {
                (key.clone(), String::new())
            };
            DiagnosticFileGroup {
                key,
                path,
                display_name,
                parent_dir,
                error_count,
                warning_count,
                diag_indices: indices,
            }
        })
        .collect();

    // 오류가 있는 파일을 먼저, 그 안에서 경로 없는 프로젝트/링커 오류 먼저, 다음 이름순.
    groups.sort_by(|a, b| {
        let a_has_err = a.error_count > 0;
        let b_has_err = b.error_count > 0;
        b_has_err
            .cmp(&a_has_err)
            .then_with(|| b.error_count.cmp(&a.error_count))
            .then_with(|| a.path.is_some().cmp(&b.path.is_some()))
            .then_with(|| a.key.to_ascii_lowercase().cmp(&b.key.to_ascii_lowercase()))
    });
    groups
}

/// 다음/이전 오류 이동(`⌥PageDown` / `⌥PageUp`)에 사용할 진단 인덱스 순서.
/// 파일 경로가 있는 오류가 하나 이상이면 오류만 순회하고, 오류가 없으면 경고·참고까지 순회한다.
pub fn navigable_diagnostic_indices(diagnostics: &[Diagnostic]) -> Vec<usize> {
    let groups = group_diagnostics_by_file(diagnostics);
    let mut errors = Vec::new();
    let mut others = Vec::new();
    for g in groups {
        if g.path.is_none() {
            continue;
        }
        for idx in g.diag_indices {
            if diagnostics[idx].severity == Severity::Error {
                errors.push(idx);
            } else {
                others.push(idx);
            }
        }
    }
    if !errors.is_empty() { errors } else { others }
}

/// 3단계 지시 기록에 넣을 빌드 오류/경고 메모 문구를 만든다.
pub fn format_diagnostic_note_text(diag: &Diagnostic) -> String {
    let kind = match diag.severity {
        Severity::Error => "빌드 오류",
        Severity::Warning => "빌드 경고",
        Severity::Note => "빌드 참고",
    };
    let head = match &diag.code {
        Some(code) => format!("[{kind} {code}]"),
        None => format!("[{kind}]"),
    };
    let loc = match (diag.line, diag.col) {
        (Some(l), Some(c)) => format!(" ({l}:{c})"),
        (Some(l), None) => format!(" ({l}줄)"),
        _ => String::new(),
    };
    let proj = diag
        .project
        .as_deref()
        .map(|p| format!(" [{p}]"))
        .unwrap_or_default();
    format!("{head}{loc}{proj} {} — 고쳐 주세요", diag.message.trim())
}

/// 소요 시간을 한국어 요약(`"0.8초"`, `"12초"`, `"1분 15초"`)으로 바꾼다.
pub fn format_duration_korean(dur: Duration) -> String {
    let secs = dur.as_secs();
    if secs >= 60 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{mins}분")
        } else {
            format!("{mins}분 {rem}초")
        }
    } else if secs >= 10 {
        format!("{secs}초")
    } else {
        format!("{:.1}초", dur.as_secs_f64())
    }
}

fn severity_rank(s: Severity) -> u8 {
    match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Note => 2,
    }
}

fn severity_visual(s: Severity) -> (IconName, u32) {
    match s {
        Severity::Error => (IconName::CircleAlert, BUILD_ERROR),
        Severity::Warning => (IconName::TriangleAlert, BUILD_WARNING),
        Severity::Note => (IconName::Info, INFO),
    }
}

/// 출력 줄 색을 가볍게 판별한다 (원문 파싱 없이 키워드만 확인).
fn output_line_color(line: &str) -> u32 {
    if line.starts_with("> ") {
        return LINK;
    }
    let lower = line.to_ascii_lowercase();
    if lower.contains(": error ")
        || lower.contains(": fatal error ")
        || line.contains(": 오류 ")
        || line.contains(": 심각한 오류 ")
    {
        BUILD_ERROR
    } else if lower.contains(": warning ") || line.contains(": 경고 ") {
        BUILD_WARNING
    } else {
        TEXT
    }
}

/// 하단 "빌드" 도구 창 독립 엔티티.
pub struct BuildPanel {
    focus_handle: FocusHandle,
    problems_scroll: ScrollHandle,
    output_scroll: UniformListScrollHandle,
    project_opened: bool,
    active_tab: BuildTab,
    run_state: BuildRunState,
    diagnostics: Vec<Diagnostic>,
    /// 빌드 중 실시간 집계(끝나기 전에도 헤더·상태바에 즉시 표시).
    live_errors: usize,
    live_warnings: usize,
    output_lines: Vec<String>,
    /// 출력이 잘렸는지 여부(`MAX_OUTPUT_LINES` 초과).
    output_truncated: bool,
    follow_output: bool,
    /// 현재 적용 중인 도구 집합 지정 (예: `Some("v145")`).
    toolset_override: Option<String>,
    /// 도구 집합 없음 / VS 없음 안내 배너.
    setup_banner: Option<BuildSetupBanner>,
    /// `[설치 방법]` 펼침 여부.
    show_install_guide: bool,
    /// 빌드 실행 전/후 안내 문구 (`(오류 여부, 메시지)`).
    notice: Option<(bool, String)>,
    /// 접혀 있는 파일 그룹 키 집합.
    collapsed_files: HashSet<String>,
    /// 에이전트에게 보낼 대상으로 체크한 `diagnostics` 인덱스 집합.
    checked_indices: HashSet<usize>,
    /// 현재 키보드/클릭으로 선택(하이라이트)된 `diagnostics` 인덱스.
    selected_diag: Option<usize>,
}

impl EventEmitter<BuildPanelEvent> for BuildPanel {}

impl BuildPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            problems_scroll: ScrollHandle::new(),
            output_scroll: UniformListScrollHandle::new(),
            project_opened: false,
            active_tab: BuildTab::Problems,
            run_state: BuildRunState::Idle,
            diagnostics: Vec::new(),
            live_errors: 0,
            live_warnings: 0,
            output_lines: Vec::new(),
            output_truncated: false,
            follow_output: true,
            toolset_override: None,
            setup_banner: None,
            show_install_guide: false,
            notice: None,
            collapsed_files: HashSet::new(),
            checked_indices: HashSet::new(),
            selected_diag: None,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn is_running(&self) -> bool {
        matches!(self.run_state, BuildRunState::Running { .. })
    }

    pub fn error_count(&self) -> usize {
        match &self.run_state {
            BuildRunState::Finished { outcome, .. } => outcome.errors,
            _ => self.live_errors,
        }
    }

    /// 상태바 오른쪽에 보여 줄 짧은 빌드 요약 `(강조 색, 문구)`를 돌려준다.
    pub fn status_bar_summary(&self) -> Option<(u32, String)> {
        match &self.run_state {
            BuildRunState::Idle => None,
            BuildRunState::Running { started, .. } => {
                let secs = started.elapsed().as_secs();
                let counts = if self.live_errors > 0 || self.live_warnings > 0 {
                    format!(" · 오류 {} · 경고 {}", self.live_errors, self.live_warnings)
                } else {
                    String::new()
                };
                Some((INFO, format!("빌드 중… {secs}초{counts}")))
            }
            BuildRunState::Finished { outcome, .. } => {
                let dur = format_duration_korean(outcome.duration);
                if outcome.cancelled {
                    Some((MUTED, format!("빌드 취소됨 · {dur}")))
                } else if outcome.success {
                    if outcome.warnings > 0 {
                        Some((
                            SUCCESS,
                            format!("빌드 성공 {dur} · 경고 {}", outcome.warnings),
                        ))
                    } else {
                        Some((SUCCESS, format!("빌드 성공 {dur}")))
                    }
                } else if outcome.errors > 0 || outcome.warnings > 0 {
                    Some((
                        BUILD_ERROR,
                        format!("오류 {} · 경고 {}", outcome.errors, outcome.warnings),
                    ))
                } else {
                    Some((BUILD_ERROR, format!("빌드 실패 {dur}")))
                }
            }
        }
    }

    pub fn reset_for_project(&mut self, project_opened: bool, cx: &mut Context<Self>) {
        self.project_opened = project_opened;
        self.run_state = BuildRunState::Idle;
        self.diagnostics.clear();
        self.live_errors = 0;
        self.live_warnings = 0;
        self.output_lines.clear();
        self.output_truncated = false;
        self.toolset_override = None;
        self.setup_banner = None;
        self.show_install_guide = false;
        self.notice = None;
        self.collapsed_files.clear();
        self.checked_indices.clear();
        self.selected_diag = None;
        cx.notify();
    }

    pub fn set_toolset_override(&mut self, toolset: Option<String>, cx: &mut Context<Self>) {
        self.toolset_override = toolset;
        if self.toolset_override.is_some()
            && matches!(
                self.setup_banner,
                Some(BuildSetupBanner::MissingToolsets { .. })
            )
        {
            self.setup_banner = None;
            self.show_install_guide = false;
        }
        cx.notify();
    }

    pub fn set_setup_banner(&mut self, banner: Option<BuildSetupBanner>, cx: &mut Context<Self>) {
        self.setup_banner = banner;
        self.show_install_guide = false;
        if self.setup_banner.is_some() {
            self.active_tab = BuildTab::Problems;
        }
        cx.notify();
    }

    pub fn set_notice(&mut self, notice: Option<(bool, String)>, cx: &mut Context<Self>) {
        self.notice = notice;
        cx.notify();
    }

    /// 새 빌드 시작 시 상태를 초기화한다.
    pub fn begin_build(&mut self, label: String, command_preview: String, cx: &mut Context<Self>) {
        self.run_state = BuildRunState::Running {
            label,
            started: Instant::now(),
        };
        self.diagnostics.clear();
        self.live_errors = 0;
        self.live_warnings = 0;
        self.output_lines.clear();
        self.output_truncated = false;
        if !command_preview.is_empty() {
            self.output_lines.push(format!("> {command_preview}"));
        }
        self.setup_banner = None;
        self.show_install_guide = false;
        self.notice = None;
        self.collapsed_files.clear();
        self.checked_indices.clear();
        self.selected_diag = None;
        self.active_tab = BuildTab::Output;
        cx.notify();
    }

    /// 50ms 단위로 묶어 도착한 빌드 출력 줄과 진단을 한 번에 반영한다.
    pub fn push_batch(
        &mut self,
        lines: Vec<String>,
        diags: Vec<Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        let had_lines = !lines.is_empty();
        for line in lines {
            if self.output_lines.len() >= MAX_OUTPUT_LINES {
                self.output_truncated = true;
                let drop_n = MAX_OUTPUT_LINES / 10;
                self.output_lines.drain(..drop_n);
            }
            self.output_lines.push(line);
        }
        for d in diags {
            match d.severity {
                Severity::Error => self.live_errors += 1,
                Severity::Warning => self.live_warnings += 1,
                Severity::Note => {}
            }
            self.diagnostics.push(d);
        }
        if had_lines && self.follow_output && !self.output_lines.is_empty() {
            self.output_scroll
                .scroll_to_item(self.output_lines.len() - 1, ScrollStrategy::Bottom);
        }
        cx.notify();
    }

    /// 빌드 종료 결과를 반영한다. 오류나 경고가 있으면 자동으로 `"문제"` 탭을 보여 준다.
    pub fn finish_build(&mut self, outcome: BuildOutcome, cx: &mut Context<Self>) {
        let label = match &self.run_state {
            BuildRunState::Running { label, .. } => label.clone(),
            _ => "빌드".to_string(),
        };
        self.live_errors = outcome.errors;
        self.live_warnings = outcome.warnings;
        // "빌드를 멈추는 중…" 등 진행 중 안내 띠를 종료 시 비운다 (실패 직후 set_notice로 넣는 오류는 유지).
        self.notice = None;
        let show_problems = !self.diagnostics.is_empty() || !outcome.success;
        self.run_state = BuildRunState::Finished { label, outcome };
        if show_problems && !self.diagnostics.is_empty() {
            self.active_tab = BuildTab::Problems;
        }
        cx.notify();
    }

    /// `⌥PageDown` / `⌥PageUp`으로 다음/이전 빌드 오류를 선택하고 반환한다.
    pub fn step_error(&mut self, forward: bool, cx: &mut Context<Self>) -> Option<Diagnostic> {
        let nav = navigable_diagnostic_indices(&self.diagnostics);
        if nav.is_empty() {
            return None;
        }
        let next_pos = match self
            .selected_diag
            .and_then(|cur| nav.iter().position(|&i| i == cur))
        {
            Some(pos) => {
                if forward {
                    (pos + 1) % nav.len()
                } else {
                    (pos + nav.len() - 1) % nav.len()
                }
            }
            None => {
                if forward {
                    0
                } else {
                    nav.len() - 1
                }
            }
        };
        let target_idx = nav[next_pos];
        let diag = self.diagnostics[target_idx].clone();
        if let Some(p) = &diag.path {
            self.collapsed_files.remove(&normalize_rel_path(p));
        }
        self.selected_diag = Some(target_idx);
        self.active_tab = BuildTab::Problems;
        self.scroll_selected_problem_into_view();
        cx.notify();
        Some(diag)
    }

    /// 현재 펼쳐져 있는 `"문제"` 목록의 평탄한 진단 인덱스 목록.
    fn visible_problem_indices(&self) -> Vec<(usize, usize)> {
        let groups = group_diagnostics_by_file(&self.diagnostics);
        let mut flat = Vec::new();
        let mut child_ix = 0usize;
        for group in groups {
            // 파일 그룹 헤더가 직계 자식 1개 차지
            child_ix += 1;
            if !self.collapsed_files.contains(&group.key) {
                for idx in group.diag_indices {
                    flat.push((idx, child_ix));
                    child_ix += 1;
                }
            }
        }
        flat
    }

    fn scroll_selected_problem_into_view(&self) {
        let Some(sel) = self.selected_diag else {
            return;
        };
        if let Some((_, child_ix)) = self
            .visible_problem_indices()
            .into_iter()
            .find(|&(idx, _)| idx == sel)
        {
            self.problems_scroll.scroll_to_item(child_ix);
        }
    }

    fn move_problem_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let visible = self.visible_problem_indices();
        if visible.is_empty() {
            return;
        }
        let cur_pos = self
            .selected_diag
            .and_then(|sel| visible.iter().position(|&(idx, _)| idx == sel));
        let next_pos = match cur_pos {
            Some(pos) => (pos as isize + delta).rem_euclid(visible.len() as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    visible.len() - 1
                }
            }
        };
        let (diag_idx, child_ix) = visible[next_pos];
        self.selected_diag = Some(diag_idx);
        self.problems_scroll.scroll_to_item(child_ix);
        cx.notify();
    }

    fn emit_jump_for_index(&self, idx: usize, cx: &mut Context<Self>) {
        let Some(diag) = self.diagnostics.get(idx) else {
            return;
        };
        let Some(path) = diag.path.clone() else {
            return;
        };
        let line = diag.line.unwrap_or(1).max(1);
        // `Diagnostic::col`은 1-based, 에디터 이동은 0-based UTF-8 열.
        let col = diag.col.unwrap_or(1).saturating_sub(1);
        cx.emit(BuildPanelEvent::JumpTo { path, line, col });
    }

    fn toggle_check(&mut self, idx: usize, cx: &mut Context<Self>) {
        if !self.checked_indices.remove(&idx) {
            self.checked_indices.insert(idx);
        }
        cx.notify();
    }

    fn toggle_file_checks(&mut self, indices: &[usize], cx: &mut Context<Self>) {
        let all_checked =
            !indices.is_empty() && indices.iter().all(|idx| self.checked_indices.contains(idx));
        if all_checked {
            for idx in indices {
                self.checked_indices.remove(idx);
            }
        } else {
            for &idx in indices {
                self.checked_indices.insert(idx);
            }
        }
        cx.notify();
    }

    fn check_all_errors(&mut self, cx: &mut Context<Self>) {
        self.checked_indices.clear();
        for (idx, d) in self.diagnostics.iter().enumerate() {
            if d.severity == Severity::Error {
                self.checked_indices.insert(idx);
            }
        }
        // 오류가 하나도 없으면 경고까지 선택한다.
        if self.checked_indices.is_empty() {
            for idx in 0..self.diagnostics.len() {
                self.checked_indices.insert(idx);
            }
        }
        cx.notify();
    }

    fn send_selected_to_agent(&mut self, cx: &mut Context<Self>) {
        let mut indices: Vec<usize> = if !self.checked_indices.is_empty() {
            self.checked_indices.iter().copied().collect()
        } else if let Some(sel) = self.selected_diag {
            vec![sel]
        } else {
            return;
        };
        indices.sort_unstable();
        let chosen: Vec<Diagnostic> = indices
            .into_iter()
            .filter_map(|i| self.diagnostics.get(i).cloned())
            .collect();
        if chosen.is_empty() {
            return;
        }
        self.checked_indices.clear();
        cx.emit(BuildPanelEvent::SendDiagnosticsToAgent(chosen));
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let is_running = self.is_running();
        let is_problems = self.active_tab == BuildTab::Problems;
        let problem_count = self.diagnostics.len();
        let line_count = self.output_lines.len();
        let toolset_override = self.toolset_override.clone();

        let (status_icon, status_color, status_text) = match &self.run_state {
            BuildRunState::Idle => (None, MUTED, "대기 중".to_string()),
            BuildRunState::Running { label, started } => {
                let secs = started.elapsed().as_secs();
                let extra = if self.live_errors > 0 || self.live_warnings > 0 {
                    format!(" · 오류 {} · 경고 {}", self.live_errors, self.live_warnings)
                } else {
                    String::new()
                };
                (
                    Some(IconName::LoaderCircle),
                    INFO,
                    format!("{label} 중… {secs}초{extra}"),
                )
            }
            BuildRunState::Finished { label, outcome } => {
                let dur = format_duration_korean(outcome.duration);
                if outcome.cancelled {
                    (
                        Some(IconName::Square),
                        MUTED,
                        format!("{label} 취소됨 · {dur}"),
                    )
                } else if outcome.success {
                    let warn = if outcome.warnings > 0 {
                        format!(" · 경고 {}", outcome.warnings)
                    } else {
                        String::new()
                    };
                    (
                        Some(IconName::CircleCheck),
                        SUCCESS,
                        format!("{label} 성공 · {dur}{warn}"),
                    )
                } else {
                    (
                        Some(IconName::CircleAlert),
                        BUILD_ERROR,
                        format!(
                            "{label} 실패 · 오류 {} · 경고 {} · {dur}",
                            outcome.errors, outcome.warnings
                        ),
                    )
                }
            }
        };

        div()
            .flex_shrink_0()
            .h(px(PANEL_HEADER_H))
            .px_3()
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("빌드"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(status_color))
                    .when_some(status_icon, |d, icon| d.child(Icon::new(icon).size_3p5()))
                    .child(status_text),
            )
            .when_some(toolset_override, |d, ts| {
                d.child(
                    div()
                        .id("build-toolset-override-chip")
                        .flex_shrink_0()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(rgb(EDITOR_BG))
                        .border_1()
                        .border_color(rgb(SEAM))
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .tooltip(|window, cx| {
                            Tooltip::new(
                                "저장된 도구 집합 지정입니다. ×를 누르면 원래 설정으로 되돌립니다.",
                            )
                            .build(window, cx)
                        })
                        .child(format!("도구 집합: {ts}"))
                        .child(
                            div()
                                .id("build-toolset-override-clear")
                                .size(px(14.))
                                .rounded(px(3.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(BuildPanelEvent::ClearToolsetOverride);
                                }))
                                .child(Icon::new(IconName::Close).size_3()),
                        ),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        tab_chip(
                            "build-tab-problems",
                            if problem_count > 0 {
                                format!("문제 ({problem_count})")
                            } else {
                                "문제".into()
                            },
                            is_problems,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_tab = BuildTab::Problems;
                            cx.notify();
                        })),
                    )
                    .child(
                        tab_chip(
                            "build-tab-output",
                            if line_count > 0 {
                                format!("출력 ({line_count})")
                            } else {
                                "출력".into()
                            },
                            !is_problems,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_tab = BuildTab::Output;
                            cx.notify();
                        })),
                    ),
            )
            .when(is_running, |d| {
                d.child(
                    div()
                        .id("build-panel-cancel")
                        .flex_shrink_0()
                        .h(px(24.))
                        .px_2()
                        .rounded(px(5.))
                        .bg(rgb(BUILD_ERROR_BG))
                        .border_1()
                        .border_color(rgb(BUILD_ERROR))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(BUILD_ERROR))
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(BuildPanelEvent::CancelBuild);
                        }))
                        .child(Icon::new(IconName::Square).size_3())
                        .child("멈춤"),
                )
            })
            .when(!is_running && self.project_opened, |d| {
                d.child(
                    div()
                        .id("build-panel-run")
                        .flex_shrink_0()
                        .size(px(24.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                        .tooltip(|window, cx| {
                            Tooltip::new(keymap::tooltip_with_shortcut(
                                "솔루션 빌드",
                                ShortcutId::BuildSolution,
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(BuildPanelEvent::TriggerBuild);
                        }))
                        .child(Icon::new(IconName::Hammer).size_3p5()),
                )
            })
            .when(self.project_opened, |d| {
                d.child(
                    div()
                        .id("build-panel-settings")
                        .flex_shrink_0()
                        .size(px(24.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                        .tooltip(|window, cx| {
                            Tooltip::new("빌드 설정 열기 (.ide/build.json)").build(window, cx)
                        })
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(BuildPanelEvent::OpenBuildSettings);
                        }))
                        .child(Icon::new(IconName::SlidersHorizontal).size_3p5()),
                )
            })
    }

    fn render_setup_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let banner = self.setup_banner.as_ref()?;
        match banner {
            BuildSetupBanner::NoVisualStudio => Some(
                div()
                    .flex_shrink_0()
                    .mx_2()
                    .mt_2()
                    .p_2p5()
                    .rounded(px(6.))
                    .bg(rgb(WARNING_BG))
                    .border_1()
                    .border_color(rgb(WARNING))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(WARNING))
                            .child(Icon::new(IconName::TriangleAlert).size_3p5())
                            .child("Visual Studio(또는 Build Tools)를 찾지 못했어요"),
                    )
                    .child(
                        div()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(TEXT))
                            .child(if cfg!(windows) {
                                "Visual Studio Installer에서 \"C++를 사용한 데스크톱 개발\" 워크로드 또는 MSBuild 도구를 설치해 주세요."
                            } else {
                                "로컬 Windows Visual Studio 빌드는 Windows에서 동작해요. macOS 원격 빌드는 5-2 단계에서 붙일 예정이에요."
                            }),
                    ),
            ),
            BuildSetupBanner::MissingToolsets { missing, available } => {
                let missing_str = missing.join(", ");
                let avail_str = available.join(", ");
                let msg = if available.is_empty() {
                    format!(
                        "프로젝트는 {missing_str}을(를) 쓰는데 이 PC에 설치된 x64 C++ 도구 집합을 찾지 못했어요."
                    )
                } else {
                    format!(
                        "프로젝트는 {missing_str}을(를) 쓰는데 이 PC에는 {avail_str}만 있어요."
                    )
                };
                // `available`은 최신 도구 집합 순으로 정렬되어 들어온다.
                let ordered_avail = available.clone();

                Some(
                    div()
                        .flex_shrink_0()
                        .mx_2()
                        .mt_2()
                        .p_2p5()
                        .rounded(px(6.))
                        .bg(rgb(WARNING_BG))
                        .border_1()
                        .border_color(rgb(WARNING))
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .text_size(px(FONT_SMALL))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(TEXT))
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .size_3p5()
                                                .text_color(rgb(WARNING)),
                                        )
                                        .child(msg),
                                )
                                .children(ordered_avail.into_iter().enumerate().map(|(ix, ts)| {
                                    let ts_click = ts.clone();
                                    let is_primary = ix == 0;
                                    div()
                                        .id(("build-use-toolset", ix))
                                        .px_2p5()
                                        .py_0p5()
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .text_size(px(FONT_SMALL))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .when(is_primary, |d| {
                                            d.bg(rgb(ACCENT))
                                                .text_color(rgb(0xffffff))
                                                .hover(|s| s.opacity(0.9))
                                        })
                                        .when(!is_primary, |d| {
                                            d.bg(rgb(SURFACE_BG))
                                                .border_1()
                                                .border_color(rgb(SEAM))
                                                .text_color(rgb(TEXT))
                                                .hover(|s| s.bg(rgb(HOVER_BG)))
                                        })
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(BuildPanelEvent::AcceptToolsetOverride(
                                                ts_click.clone(),
                                            ));
                                        }))
                                        .child(format!("{ts}로 빌드"))
                                }))
                                .child(
                                    div()
                                        .id("build-toolset-install-guide")
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(5.))
                                        .bg(rgb(SURFACE_BG))
                                        .border_1()
                                        .border_color(rgb(SEAM))
                                        .cursor_pointer()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(TEXT))
                                        .hover(|s| s.bg(rgb(HOVER_BG)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_install_guide = !this.show_install_guide;
                                            cx.notify();
                                        }))
                                        .child("설치 방법"),
                                ),
                        )
                        .when(self.show_install_guide, |d| {
                            d.child(
                                div()
                                    .p_2()
                                    .rounded(px(4.))
                                    .bg(rgb(EDITOR_BG))
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "Visual Studio Installer → 수정 → 개별 구성 요소에서 \"{missing_str}\"용 MSVC C++ x64/x86 빌드 도구를 체크해 설치하거나, 위 버튼으로 설치된 도구 집합을 대신 쓰도록 저장(.ide/build.json)할 수 있어요."
                                    )),
                            )
                        }),
                )
            }
        }
    }

    fn render_problems_tab(&self, cx: &mut Context<Self>) -> Div {
        if !self.project_opened {
            return div()
                .flex_1()
                .p_3()
                .text_color(rgb(MUTED))
                .child("열린 프로젝트가 없어요");
        }

        if self.diagnostics.is_empty() {
            let msg = match &self.run_state {
                BuildRunState::Idle => format!(
                    "아직 빌드하지 않았어요. {}로 솔루션을 빌드해 보세요.",
                    keymap::display(ShortcutId::BuildSolution)
                ),
                BuildRunState::Running { .. } => {
                    "빌드하는 중이에요… 오류가 나오면 여기에 모여요.".into()
                }
                BuildRunState::Finished { outcome, .. } if outcome.cancelled => {
                    "빌드가 취소되었어요.".into()
                }
                BuildRunState::Finished { outcome, .. } if outcome.success => {
                    "오류와 경고가 없어요.".into()
                }
                BuildRunState::Finished { .. } => {
                    "파싱된 오류 항목이 없어요. \"출력\" 탭에서 원문을 확인해 주세요.".into()
                }
            };
            return div()
                .flex_1()
                .p_3()
                .text_size(px(FONT_SMALL))
                .text_color(rgb(MUTED))
                .child(msg);
        }

        let groups = group_diagnostics_by_file(&self.diagnostics);
        let checked_count = self.checked_indices.len();
        let can_send = checked_count > 0 || self.selected_diag.is_some();
        let send_label = if checked_count > 0 {
            format!("에이전트에게 고치라고 보내기 ({checked_count}건)")
        } else {
            "에이전트에게 고치라고 보내기".to_string()
        };

        let mut list_children: Vec<AnyElement> = Vec::new();
        for (g_ix, group) in groups.into_iter().enumerate() {
            let collapsed = self.collapsed_files.contains(&group.key);
            let group_key = group.key.clone();
            let all_checked = !group.diag_indices.is_empty()
                && group
                    .diag_indices
                    .iter()
                    .all(|idx| self.checked_indices.contains(idx));
            let group_indices_for_check = group.diag_indices.clone();
            let (file_icon, file_icon_color) = group
                .path
                .as_deref()
                .map(file_type_icon)
                .unwrap_or((IconName::Boxes, ICON_PROJECT));

            list_children.push(
                div()
                    .id(("build-file-hdr", g_ix))
                    .flex_shrink_0()
                    .mx_2()
                    .px_1p5()
                    .h(px(26.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .hover(|s| s.bg(hover_overlay()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed_files.remove(&group_key) {
                            this.collapsed_files.insert(group_key.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id(("build-file-check", g_ix))
                            .size(px(18.))
                            .rounded(px(3.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(hover_overlay()))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_file_checks(&group_indices_for_check, cx);
                            }))
                            .child(
                                Icon::new(if all_checked {
                                    IconName::SquareCheck
                                } else {
                                    IconName::Square
                                })
                                .size_3p5()
                                .text_color(rgb(if all_checked { LINK } else { SUBTLE })),
                            ),
                    )
                    .child(
                        Icon::new(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size_3()
                        .text_color(rgb(MUTED)),
                    )
                    .child(
                        Icon::new(file_icon)
                            .size_3p5()
                            .text_color(rgb(file_icon_color)),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(TEXT))
                            .child(group.display_name),
                    )
                    .when(!group.parent_dir.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgb(SUBTLE))
                                .child(group.parent_dir),
                        )
                    })
                    .child(div().flex_1())
                    .when(group.error_count > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded(px(10.))
                                .bg(rgb(BUILD_ERROR_BG))
                                .text_size(px(11.))
                                .text_color(rgb(BUILD_ERROR))
                                .child(format!("오류 {}", group.error_count)),
                        )
                    })
                    .when(group.warning_count > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded(px(10.))
                                .bg(rgb(WARNING_BG))
                                .text_size(px(11.))
                                .text_color(rgb(BUILD_WARNING))
                                .child(format!("경고 {}", group.warning_count)),
                        )
                    })
                    .into_any_element(),
            );

            if collapsed {
                continue;
            }

            for idx in group.diag_indices {
                let diag = &self.diagnostics[idx];
                let is_selected = self.selected_diag == Some(idx);
                let is_checked = self.checked_indices.contains(&idx);
                let (sev_icon, sev_color) = severity_visual(diag.severity);
                let code = diag.code.clone();
                let msg = diag.message.clone();
                let full_tip = match &diag.code {
                    Some(c) => format!("[{c}] {}", diag.message),
                    None => diag.message.clone(),
                };
                let loc = match (diag.line, diag.col) {
                    (Some(l), Some(c)) => Some(format!("{l}:{c}")),
                    (Some(l), None) => Some(format!("{l}줄")),
                    _ => None,
                };
                let project_tag = diag.project.clone();

                list_children.push(
                    div()
                        .id(("build-diag-row", idx))
                        .flex_shrink_0()
                        .mx_2()
                        .pl(px(24.))
                        .pr_2()
                        .h(px(24.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .cursor_pointer()
                        .text_size(px(FONT_SMALL))
                        .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                        .when(!is_selected, |d| d.hover(|s| s.bg(hover_overlay())))
                        .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            this.selected_diag = Some(idx);
                            this.emit_jump_for_index(idx, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .id(("build-diag-check", idx))
                                .size(px(18.))
                                .rounded(px(3.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(hover_overlay()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_check(idx, cx);
                                }))
                                .child(
                                    Icon::new(if is_checked {
                                        IconName::SquareCheck
                                    } else {
                                        IconName::Square
                                    })
                                    .size_3p5()
                                    .text_color(rgb(if is_checked { LINK } else { SUBTLE })),
                                ),
                        )
                        .child(
                            Icon::new(sev_icon)
                                .size_3p5()
                                .flex_shrink_0()
                                .text_color(rgb(sev_color)),
                        )
                        .when_some(code, |d, c| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1()
                                    .rounded(px(3.))
                                    .bg(rgb(EDITOR_BG))
                                    .text_size(px(10.))
                                    .text_color(rgb(sev_color))
                                    .child(c),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(TEXT))
                                .child(msg),
                        )
                        .when_some(project_tag, |d, proj| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(SUBTLE))
                                    .child(format!("[{proj}]")),
                            )
                        })
                        .when_some(loc, |d, l| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(rgb(LINK))
                                    .child(l),
                            )
                        })
                        .into_any_element(),
                );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            // 문제 탭 액션 막대: 오류 전체 선택 + 에이전트에게 고치라고 보내기
            .child(
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("build-select-all-errors")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(EDITOR_BG))
                            .border_1()
                            .border_color(rgb(SEAM))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(rgb(TEXT))
                            .hover(|s| s.bg(hover_overlay()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.check_all_errors(cx);
                            }))
                            .child("오류 전체 선택"),
                    )
                    .when(checked_count > 0, |d| {
                        d.child(
                            div()
                                .id("build-clear-selection")
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.checked_indices.clear();
                                    cx.notify();
                                }))
                                .child("선택 해제"),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("build-send-to-agent")
                            .px_2p5()
                            .py_0p5()
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(px(FONT_SMALL))
                            .when(can_send, |d| {
                                d.bg(rgb(ACCENT))
                                    .text_color(rgb(0xffffff))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.send_selected_to_agent(cx);
                                    }))
                            })
                            .when(!can_send, |d| {
                                d.bg(rgb(EDITOR_BG))
                                    .border_1()
                                    .border_color(rgb(SEAM))
                                    .text_color(rgb(SUBTLE))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("고칠 오류를 체크하거나 고른 뒤 눌러 주세요")
                                            .build(window, cx)
                                    })
                            })
                            .child(Icon::new(IconName::Send).size_3())
                            .child(send_label),
                    ),
            )
            .child(
                div()
                    .id("build-problems-list")
                    .track_scroll(&self.problems_scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .py_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(list_children),
            )
    }

    fn render_output_tab(&self, cx: &mut Context<Self>) -> Div {
        let line_count = self.output_lines.len();
        let follow = self.follow_output;
        let truncated = self.output_truncated;

        let body: AnyElement = if line_count == 0 {
            div()
                .flex_1()
                .p_3()
                .text_size(px(FONT_SMALL))
                .text_color(rgb(MUTED))
                .child("빌드 출력이 여기에 표시돼요.")
                .into_any_element()
        } else {
            let entity = cx.entity().clone();
            let fallbacks = theme::editor_font_fallbacks(cx);
            uniform_list("build-output-list", line_count, move |range, _, cx| {
                let panel = entity.read(cx);
                let no_ligatures = theme::editor_no_ligatures();
                range
                    .map(|ix| {
                        let line = panel.output_lines.get(ix).map(String::as_str).unwrap_or("");
                        let color = output_line_color(line);
                        let mut row = div()
                            .h(px(19.))
                            .px_3()
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .font_family(EDITOR_FONT_FAMILY)
                            .font_features(no_ligatures.clone())
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(color))
                            .child(line.to_string());
                        row.style().text.font_fallbacks = Some(fallbacks.clone());
                        row
                    })
                    .collect()
            })
            .track_scroll(&self.output_scroll)
            .flex_1()
            .size_full()
            .bg(rgb(EDITOR_BG))
            .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(truncated, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(SUBTLE))
                                .child(format!("최근 {MAX_OUTPUT_LINES}줄까지 표시")),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("build-output-follow")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .border_1()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.))
                            .when(follow, |d| {
                                d.bg(rgb(TOGGLE_ACTIVE_BG))
                                    .border_color(rgb(TAB_ACTIVE_BORDER))
                                    .text_color(rgb(TEXT))
                            })
                            .when(!follow, |d| {
                                d.bg(rgb(EDITOR_BG))
                                    .border_color(rgb(SEAM))
                                    .text_color(rgb(MUTED))
                                    .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.follow_output = !this.follow_output;
                                if this.follow_output && !this.output_lines.is_empty() {
                                    this.output_scroll.scroll_to_item(
                                        this.output_lines.len() - 1,
                                        ScrollStrategy::Bottom,
                                    );
                                }
                                cx.notify();
                            }))
                            .child("자동 스크롤"),
                    )
                    .when(line_count > 0, |d| {
                        d.child(
                            div()
                                .id("build-output-copy")
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(rgb(EDITOR_BG))
                                .border_1()
                                .border_color(rgb(SEAM))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(rgb(TEXT))
                                .hover(|s| s.bg(hover_overlay()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let joined = this.output_lines.join("\n");
                                    cx.write_to_clipboard(ClipboardItem::new_string(joined));
                                    this.notice =
                                        Some((false, "빌드 출력을 클립보드에 복사했어요".into()));
                                    cx.notify();
                                }))
                                .child("출력 복사"),
                        )
                    }),
            )
            .child(div().flex_1().min_h_0().flex().child(body))
    }
}

impl Render for BuildPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = self.render_setup_banner(cx);
        let notice = self.notice.clone();
        let tab_body = match self.active_tab {
            BuildTab::Problems => self.render_problems_tab(cx),
            BuildTab::Output => self.render_output_tab(cx),
        };

        div()
            .id("build-panel-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ISLAND_BG))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.active_tab != BuildTab::Problems
                    || event.keystroke.modifiers.alt
                    || event.keystroke.modifiers.control
                    || event.keystroke.modifiers.platform
                {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "up" => {
                        this.move_problem_selection(-1, cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        this.move_problem_selection(1, cx);
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(idx) = this.selected_diag {
                            this.emit_jump_for_index(idx, cx);
                            cx.stop_propagation();
                        }
                    }
                    "space" => {
                        if let Some(idx) = this.selected_diag {
                            this.toggle_check(idx, cx);
                            cx.stop_propagation();
                        }
                    }
                    _ => {}
                }
            }))
            .child(self.header(cx))
            .when_some(banner, |d, b| d.child(b))
            .when_some(notice, |d, (is_err, msg)| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .mx_2()
                        .mt_1p5()
                        .px_2p5()
                        .py_1()
                        .rounded(px(4.))
                        .bg(rgb(if is_err { WARNING_BG } else { EDITOR_BG }))
                        .border_1()
                        .border_color(rgb(if is_err { WARNING } else { SEAM }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(if is_err { WARNING } else { TEXT }))
                        .child(msg)
                        .child(
                            div()
                                .id("build-notice-close")
                                .size(px(16.))
                                .rounded(px(3.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(hover_overlay()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.notice = None;
                                    cx.notify();
                                }))
                                .child(Icon::new(IconName::Close).size_3()),
                        ),
                )
            })
            .child(tab_body)
    }
}

fn tab_chip(id: &'static str, label: String, active: bool) -> Stateful<Div> {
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
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use ide_core::build::{Diagnostic, OutputParser, Severity};

    use super::{
        format_diagnostic_note_text, format_duration_korean, group_diagnostics_by_file,
        navigable_diagnostic_indices,
    };

    #[test]
    fn groups_diagnostics_errors_first_and_orders_navigation() {
        let diags = vec![
            Diagnostic {
                severity: Severity::Warning,
                code: Some("C4819".into()),
                message: "경고".into(),
                path: Some(PathBuf::from("src/A.cpp")),
                line: Some(1),
                col: Some(1),
                project: Some("GameServer".into()),
            },
            Diagnostic {
                severity: Severity::Error,
                code: Some("C2065".into()),
                message: "오류".into(),
                path: Some(PathBuf::from("src/Z.cpp")),
                line: Some(20),
                col: Some(5),
                project: Some("GameServer".into()),
            },
            Diagnostic {
                severity: Severity::Warning,
                code: Some("C4100".into()),
                message: "미사용".into(),
                path: Some(PathBuf::from("src/Z.cpp")),
                line: Some(3),
                col: Some(1),
                project: Some("GameServer".into()),
            },
            Diagnostic {
                severity: Severity::Error,
                code: Some("LNK2019".into()),
                message: "링커 오류".into(),
                path: None,
                line: None,
                col: None,
                project: Some("GameServer".into()),
            },
        ];

        let groups = group_diagnostics_by_file(&diags);
        // 오류가 있는 그룹(링커, src/Z.cpp)이 경고만 있는 src/A.cpp보다 먼저 나온다.
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].display_name, "(프로젝트 / 링커)");
        assert_eq!(groups[1].key, "src/Z.cpp");
        assert_eq!(groups[1].diag_indices, vec![1, 2]); // 같은 파일 안에서도 오류(1)가 경고(2)보다 먼저
        assert_eq!(groups[2].key, "src/A.cpp");

        // 다음/이전 오류 이동은 경로가 있는 오류만 먼저 순회한다.
        assert_eq!(navigable_diagnostic_indices(&diags), vec![1]);

        let note = format_diagnostic_note_text(&diags[1]);
        assert!(note.contains("[빌드 오류 C2065]"));
        assert!(note.contains("(20:5)"));
        assert!(note.contains("[GameServer]"));
        assert!(note.contains("오류"));

        assert_eq!(format_duration_korean(Duration::from_millis(900)), "0.9초");
        assert_eq!(format_duration_korean(Duration::from_secs(12)), "12초");
        assert_eq!(format_duration_korean(Duration::from_secs(75)), "1분 15초");
    }

    #[test]
    fn parses_real_winbox_msbuild_korean_fixture_into_file_groups() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("저장소 루트")
            .to_path_buf();
        let log_path = repo_root.join("fixtures/build-logs/msbuild-ko-v145.log");
        let log_text = std::fs::read_to_string(&log_path).expect("한글 MSBuild 픽스처 읽기");

        let mut parser = OutputParser::new(Path::new(r"C:\work\gs"));
        let mut seen = std::collections::HashSet::new();
        let mut diags = Vec::new();
        for line in log_text.lines() {
            if let Some(d) = parser.push(line)
                && seen.insert(d.clone())
            {
                diags.push(d);
            }
        }
        assert!(
            !diags.is_empty(),
            "실제 MSBuild 로그에서 진단이 파싱되어야 함"
        );
        let groups = group_diagnostics_by_file(&diags);
        assert!(!groups.is_empty());
        assert!(
            groups[0].error_count > 0,
            "첫 번째 파일 그룹에 오류가 있어야 함"
        );
        assert!(!navigable_diagnostic_indices(&diags).is_empty());
    }
}
