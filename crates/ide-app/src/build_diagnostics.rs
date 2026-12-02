//! 5단계 빌드 오류·경고의 편집기 표시(거터 아이콘·물결 밑줄·마우스 올림 팝업)와
//! 편집 중 줄 번호 추적 유틸리티.
//!
//! - `gpui-base`의 `EditorState::diagnostics_mut()`는 편집할 때마다 내부 진단을 비운다.
//!   따라서 각 열린 편집 탭이 `Vec<TrackedDiagnostic>`을 들고 있다가 `InputEditsEvent`로
//!   줄 번호를 정확히 이동시킨 뒤 `DiagnosticSet`과 `LineDecorationCollection`에 다시 반영한다.
//! - 저장·편집을 해도 다음 빌드가 시작되기 전까지 오류·경고 표시가 유지된다
//!   (`docs/stage5-contract.md` 4-4).

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{
    Diagnostic as GpuiDiagnostic, DiagnosticSeverity, InputEdit, Position, Rope, RopeExt as _,
};
use gpui_kit::component::input::{LineDecoration, LineDecorationProvider};
use gpui_kit::{App, Hsla, rgb};
use ide_core::build::{Diagnostic as BuildDiagnostic, Severity};

use crate::changes_panel::normalize_rel_path;
use crate::theme::{BUILD_ERROR, BUILD_WARNING};

/// 열린 파일 하나 안에서 줄 번호를 추적하는 빌드 진단 항목.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedDiagnostic {
    /// 현재 버퍼 기준 0-based 줄 번호.
    pub row: usize,
    /// 컴파일러가 보고한 1-based 열 번호 (없으면 `None`).
    pub col_1based: Option<u32>,
    pub severity: Severity,
    pub code: Option<String>,
    pub message: String,
}

/// 진단 심각도 우선순위 (`Error > Warning > Note`).
fn severity_priority(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 3,
        Severity::Warning => 2,
        Severity::Note => 1,
    }
}

/// 경로 문자열을 현재 OS 규칙에 맞춰 비교 키로 정규화한다.
/// Windows는 드라이브 문자·대소문자 차이를 무시한다.
fn path_match_key(path: &Path) -> String {
    let normalized = normalize_rel_path(path);
    #[cfg(windows)]
    {
        normalized.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

/// 빌드 진단의 경로가 열린 편집 탭(`tab_rel`, `tab_abs`)을 가리키는지 확인한다.
pub fn diagnostic_matches_file(diag_path: &Path, tab_rel: &str, tab_abs: &Path) -> bool {
    let diag_key = path_match_key(diag_path);
    if diag_key.is_empty() {
        return false;
    }
    #[cfg(windows)]
    let rel_key = tab_rel.replace('\\', "/").to_lowercase();
    #[cfg(not(windows))]
    let rel_key = tab_rel.replace('\\', "/");

    if diag_key == rel_key {
        return true;
    }
    diag_key == path_match_key(tab_abs)
}

/// 전체 빌드 진단 목록에서 특정 편집 탭에 속한 항목만 뽑아 0-based 줄 번호로 바꾼다.
pub fn tracked_for_file(
    diagnostics: &[BuildDiagnostic],
    tab_rel: &str,
    tab_abs: &Path,
) -> Vec<TrackedDiagnostic> {
    let mut out = Vec::new();
    for diag in diagnostics {
        let (Some(path), Some(line)) = (diag.path.as_deref(), diag.line) else {
            continue;
        };
        if !diagnostic_matches_file(path, tab_rel, tab_abs) {
            continue;
        }
        out.push(TrackedDiagnostic {
            row: (line as usize).saturating_sub(1),
            col_1based: diag.col,
            severity: diag.severity,
            code: diag.code.clone(),
            message: diag.message.clone(),
        });
    }
    out
}

/// `InputEdit` 하나에 맞춰 추적 중인 진단들의 0-based 줄 번호를 이동한다.
///
/// IME 조합 확정이나 외부 리로드처럼 문서 전체 범위가 치환되는 경우에도
/// 줄 수 변화가 없으면 기존 줄 번호를 유지하고, 줄이 줄어들었을 때만 새 끝 줄로 맞춘다.
pub fn shift_tracked_for_edit(tracked: &mut [TrackedDiagnostic], edit: &InputEdit) {
    let start_row = edit.start_position.row;
    let old_end_row = edit.old_end_position.row;
    let new_end_row = edit.new_end_position.row;
    let row_delta = new_end_row as isize - old_end_row as isize;
    if row_delta == 0 {
        return;
    }
    for item in tracked.iter_mut() {
        if item.row > old_end_row {
            item.row = (item.row as isize + row_delta).max(0) as usize;
        } else if row_delta > 0
            && item.row == start_row
            && old_end_row == start_row
            && edit.start_position.column == 0
        {
            // 오류 줄 맨 앞에서 Enter를 쳐 새 줄을 넣은 경우 오류가 아래 줄로 따라간다.
            item.row = (item.row as isize + row_delta).max(0) as usize;
        } else if row_delta < 0 && item.row > new_end_row && item.row <= old_end_row {
            // 여러 줄이 함께 지워져 범위가 줄었을 때 잘린 구간의 진단은 새 끝 줄에 붙어 유지한다.
            item.row = new_end_row;
        }
    }
}

/// `InputEditsEvent`의 편집 배치를 순서대로 적용해 줄 번호를 이동한다.
pub fn shift_tracked_for_edits(tracked: &mut [TrackedDiagnostic], edits: &[(InputEdit, Rope)]) {
    for (edit, _) in edits {
        shift_tracked_for_edit(tracked, edit);
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 한 줄 텍스트와 컴파일러 1-based 열 번호에서 물결 밑줄을 그릴 0-based 문자(char) 열 범위 `(start, end)`를 계산한다.
///
/// 열 정보가 없거나 줄 끝을 벗어나면 들여쓰기를 뺀 줄 전체에 밑줄을 그어,
/// 물결선과 마우스 올림 팝업이 항상 잘 보이게 한다.
pub fn diagnostic_underline_char_range(line_text: &str, col_1based: Option<u32>) -> (u32, u32) {
    let trimmed_eol = line_text.trim_end_matches(['\r', '\n']);
    let chars: Vec<char> = trimmed_eol.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }

    let first_non_ws = chars.iter().position(|c| !c.is_whitespace()).unwrap_or(0);
    let last_non_ws_end = chars
        .iter()
        .rposition(|c| !c.is_whitespace())
        .map(|ix| ix + 1)
        .unwrap_or(chars.len());
    let fallback = if first_non_ws < last_non_ws_end {
        (first_non_ws as u32, last_non_ws_end as u32)
    } else {
        (0, chars.len() as u32)
    };

    let Some(col) = col_1based.filter(|&c| c >= 1) else {
        return fallback;
    };
    let idx = (col as usize) - 1;
    if idx >= chars.len() || chars[idx].is_whitespace() {
        return fallback;
    }

    let mut end = idx + 1;
    if is_ident_char(chars[idx]) {
        while end < chars.len() && is_ident_char(chars[end]) {
            end += 1;
        }
    } else {
        // 연산자·기호(예: `->`, `::`, `;`)면 인접한 비식별·비공백 토큰까지만 짧게 강조한다.
        let limit = (idx + 8).min(chars.len());
        while end < limit && !chars[end].is_whitespace() && !is_ident_char(chars[end]) {
            end += 1;
        }
    }
    (idx as u32, end as u32)
}

/// 마우스 올림 팝업(`DiagnosticPopover`는 마크다운으로 렌더링)에서 C++ 기호(`<T>`, `*`, `_` 등)가
/// 서식으로 깨지지 않게 이스케이프한다.
fn escape_markdown_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~' | '#' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// 마우스 올림 팝업에 보여 줄 진단 한 건의 마크다운 문구를 만든다.
pub fn format_diagnostic_popover_markdown(diag: &TrackedDiagnostic) -> String {
    let kind = match diag.severity {
        Severity::Error => "**오류**",
        Severity::Warning => "**경고**",
        Severity::Note => "**참고**",
    };
    let msg = escape_markdown_inline(diag.message.trim());
    match &diag.code {
        Some(code) if !code.is_empty() => format!("{kind} `{code}`: {msg}"),
        _ => format!("{kind}: {msg}"),
    }
}

/// 추적 중인 진단 목록을 `gpui-base` `DiagnosticSet`에 넣을 정렬된 목록으로 바꾼다.
///
/// - `DiagnosticSet`의 `SumTree` 탐색은 시작 오프셋 오름차순 삽입을 가정하므로 반드시 `(row, start, end)`로 정렬한다.
/// - 같은 범위에 여러 진단이 겹치면 하나의 항목으로 묶어 마우스 올림에서 모든 메시지를 볼 수 있게 한다.
pub fn build_gpui_diagnostics(tracked: &[TrackedDiagnostic], rope: &Rope) -> Vec<GpuiDiagnostic> {
    let line_count = rope.lines_len();
    if line_count == 0 || tracked.is_empty() {
        return Vec::new();
    }

    // `(row, start_col, end_col)` → `(최고 심각도, 메시지 목록)`
    let mut grouped: BTreeMap<(usize, u32, u32), (Severity, Vec<String>)> = BTreeMap::new();
    for item in tracked {
        let row = item.row.min(line_count.saturating_sub(1));
        let line_text = rope.slice_line(row).to_string();
        let (start_col, end_col) = diagnostic_underline_char_range(&line_text, item.col_1based);
        if start_col >= end_col {
            continue;
        }
        let line_md = format_diagnostic_popover_markdown(item);
        let entry = grouped
            .entry((row, start_col, end_col))
            .or_insert_with(|| (item.severity, Vec::new()));
        if severity_priority(item.severity) > severity_priority(entry.0) {
            entry.0 = item.severity;
        }
        if !entry.1.contains(&line_md) {
            entry.1.push(line_md);
        }
    }

    grouped
        .into_iter()
        .map(|((row, start_col, end_col), (severity, messages))| {
            let gpui_severity = match severity {
                Severity::Error => DiagnosticSeverity::Error,
                Severity::Warning => DiagnosticSeverity::Warning,
                Severity::Note => DiagnosticSeverity::Info,
            };
            GpuiDiagnostic::new(
                Position::new(row as u32, start_col)..Position::new(row as u32, end_col),
                messages.join("\n\n"),
            )
            .with_severity(gpui_severity)
        })
        .collect()
}

/// 편집 탭 거터에 빌드 오류(빨강)·경고(노랑) 아이콘과 은은한 줄 배경을 공급한다.
pub struct BuildDiagLineDecorations {
    rows: BTreeMap<usize, Severity>,
}

impl BuildDiagLineDecorations {
    pub fn from_tracked(tracked: &[TrackedDiagnostic]) -> Self {
        let mut rows: BTreeMap<usize, Severity> = BTreeMap::new();
        for item in tracked {
            // 참고(Note)는 물결 밑줄만 두고 거터 아이콘은 오류·경고만 표시한다.
            if !matches!(item.severity, Severity::Error | Severity::Warning) {
                continue;
            }
            rows.entry(item.row)
                .and_modify(|cur| {
                    if severity_priority(item.severity) > severity_priority(*cur) {
                        *cur = item.severity;
                    }
                })
                .or_insert(item.severity);
        }
        Self { rows }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

fn diag_row_bg(severity: Severity) -> Hsla {
    let mut c: Hsla = match severity {
        Severity::Error => rgb(BUILD_ERROR).into(),
        Severity::Warning => rgb(BUILD_WARNING).into(),
        Severity::Note => rgb(BUILD_WARNING).into(),
    };
    c.a = match severity {
        Severity::Error => 0.11,
        Severity::Warning => 0.07,
        Severity::Note => 0.05,
    };
    c
}

impl LineDecorationProvider for BuildDiagLineDecorations {
    fn line_decorations(&self, rows: Range<usize>, _cx: &App) -> Vec<LineDecoration> {
        let err_icon = IconName::CircleAlert.path();
        let warn_icon = IconName::TriangleAlert.path();
        self.rows
            .range(rows)
            .map(|(&row, &severity)| {
                let (icon, color) = match severity {
                    Severity::Error => (err_icon.clone(), rgb(BUILD_ERROR).into()),
                    Severity::Warning | Severity::Note => {
                        (warn_icon.clone(), rgb(BUILD_WARNING).into())
                    }
                };
                LineDecoration::new(row)
                    .with_background(diag_row_bg(severity))
                    .with_gutter_icon(icon, color)
            })
            .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        !self.rows.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use gpui_kit::base::input::{DiagnosticSeverity, InputEdit, Point, Rope};
    use ide_core::build::{Diagnostic as BuildDiagnostic, Severity};

    use super::{
        BuildDiagLineDecorations, TrackedDiagnostic, build_gpui_diagnostics,
        diagnostic_matches_file, diagnostic_underline_char_range,
        format_diagnostic_popover_markdown, shift_tracked_for_edit, tracked_for_file,
    };

    fn fake_tracked(
        row: usize,
        col: Option<u32>,
        severity: Severity,
        msg: &str,
    ) -> TrackedDiagnostic {
        TrackedDiagnostic {
            row,
            col_1based: col,
            severity,
            code: Some("C2065".into()),
            message: msg.into(),
        }
    }

    #[test]
    fn underline_range_highlights_identifier_or_trimmed_line() {
        // 식별자 시작 열: 식별자 끝까지 밑줄
        assert_eq!(
            diagnostic_underline_char_range("    int value = missing_var + 1;\n", Some(17)),
            (16, 27)
        );
        // 열 정보 없음: 앞뒤 공백 뺀 줄 전체
        assert_eq!(
            diagnostic_underline_char_range("    return 0;\r\n", None),
            (4, 13)
        );
        // 열이 줄 끝을 벗어남: 앞뒤 공백 뺀 줄 전체
        assert_eq!(diagnostic_underline_char_range("  foo()", Some(99)), (2, 7));
        // 빈 줄
        assert_eq!(diagnostic_underline_char_range("\n", Some(1)), (0, 0));
    }

    #[test]
    fn shift_tracked_follows_line_insertions_and_deletions() {
        let mut items = vec![
            fake_tracked(2, Some(5), Severity::Warning, "w1"),
            fake_tracked(10, Some(9), Severity::Error, "e1"),
        ];

        // 5번 줄에 두 줄 삽입 → 2번 줄은 그대로, 10번 줄은 12번 줄로 이동
        let insert_two = InputEdit {
            start_byte: 0,
            old_end_byte: 0,
            new_end_byte: 10,
            start_position: Point::new(5, 0),
            old_end_position: Point::new(5, 0),
            new_end_position: Point::new(7, 0),
        };
        shift_tracked_for_edit(&mut items, &insert_two);
        assert_eq!(items[0].row, 2);
        assert_eq!(items[1].row, 12);

        // 오류 줄(12번 줄) 맨 앞(col 0)에서 Enter → 오류가 13번 줄로 내려감
        let enter_before = InputEdit {
            start_byte: 0,
            old_end_byte: 0,
            new_end_byte: 1,
            start_position: Point::new(12, 0),
            old_end_position: Point::new(12, 0),
            new_end_position: Point::new(13, 0),
        };
        shift_tracked_for_edit(&mut items, &enter_before);
        assert_eq!(items[1].row, 13);

        // 3~6번 줄 삭제(3줄 감소) → 2번 줄 그대로, 13번 줄은 10번 줄로 복귀
        let delete_three = InputEdit {
            start_byte: 0,
            old_end_byte: 20,
            new_end_byte: 0,
            start_position: Point::new(3, 0),
            old_end_position: Point::new(6, 0),
            new_end_position: Point::new(3, 0),
        };
        shift_tracked_for_edit(&mut items, &delete_three);
        assert_eq!(items[0].row, 2);
        assert_eq!(items[1].row, 10);
    }

    #[test]
    fn builds_sorted_and_merged_gpui_diagnostics_with_escaped_cpp() {
        let rope = Rope::from("int a = 1;\nstd::vector<int>* ptr = bad_sym;\n");
        let tracked = vec![
            fake_tracked(1, Some(25), Severity::Warning, "first <int>*"),
            fake_tracked(1, Some(25), Severity::Error, "second _sym_"),
            fake_tracked(0, Some(5), Severity::Warning, "unused a"),
        ];
        let out = build_gpui_diagnostics(&tracked, &rope);
        assert_eq!(out.len(), 2);
        // 0번 줄이 먼저 정렬되어 SumTree 순서를 지킨다.
        assert_eq!(out[0].range.start.line, 0);
        assert_eq!(out[0].severity, DiagnosticSeverity::Warning);
        // 1번 줄 같은 범위 두 건이 합쳐지고 Error 우선순위를 따른다.
        assert_eq!(out[1].range.start.line, 1);
        assert_eq!(out[1].severity, DiagnosticSeverity::Error);
        assert!(out[1].message.contains("\\<int\\>\\*"));
        assert!(out[1].message.contains("\\_sym\\_"));
    }

    #[test]
    fn matches_rel_and_abs_paths_and_builds_gutter_provider() {
        let diag = BuildDiagnostic {
            severity: Severity::Error,
            code: Some("C2065".into()),
            path: Some(PathBuf::from(r"Server\Session.cpp")),
            line: Some(15),
            col: Some(3),
            message: "선언되지 않은 식별자".into(),
            project: Some("Server".into()),
        };
        assert!(diagnostic_matches_file(
            Path::new(r"Server\Session.cpp"),
            "Server/Session.cpp",
            Path::new("/work/Server/Session.cpp"),
        ));
        let tracked = tracked_for_file(
            &[diag],
            "Server/Session.cpp",
            Path::new("/work/Server/Session.cpp"),
        );
        assert_eq!(tracked.len(), 1);
        assert_eq!(tracked[0].row, 14);
        let provider = BuildDiagLineDecorations::from_tracked(&tracked);
        assert!(!provider.is_empty());
        let md = format_diagnostic_popover_markdown(&tracked[0]);
        assert!(md.starts_with("**오류** `C2065`: "));
    }
}
