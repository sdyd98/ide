//! 에디터 거터·줄 강조(`LineDecorationProvider`)와 비교 탭 줄 메모 위치 계산 유틸리티.
//!
//! - 일반 편집 탭은 `gpui-component`의 `LineDecorationProvider`로 지시가 있는 줄에 배경 강조와
//!   거터 아이콘(`MessageSquare`)을 함께 그린다 (docs/decisions.md, docs/stage3-contract.md 4-2).
//! - 비교 탭은 `DiffAnnotation::line`으로 대상 줄 바로 아래에 메모를 붙이고,
//!   현재 패치 덩어리 밖 줄에 달린 지시는 `DiffAnnotation::file`로 파일 상단에 보여 준다.

use std::collections::BTreeMap;
use std::ops::Range;

use gpui_kit::assets::IconName;
use gpui_kit::component::diff::{
    DiffAnnotation, DiffFile, DiffLinePosition, DiffLineRange, DiffSide, DiffState,
};
use gpui_kit::component::input::{LineDecoration, LineDecorationProvider, Position};
use gpui_kit::{App, ElementId, Hsla, SharedString, rgb};
use ide_core::notes::{Note, NoteStatus};

use crate::changes_panel::normalize_rel_path;
use crate::editor::resolve_editor_line;
use crate::notes_panel::note_status_color;

/// 한 줄에 여러 지시가 겹칠 때 강조 색 우선순위 (`Changed > Draft > Sent > Resolved`).
fn status_priority(status: NoteStatus) -> u8 {
    match status {
        NoteStatus::Changed => 3,
        NoteStatus::Draft => 2,
        NoteStatus::Sent => 1,
        NoteStatus::Resolved => 0,
    }
}

/// 파일 하나에 속한 지시들을 0-based 에디터 줄 번호별 최고 우선순위 상태로 정리한다.
pub fn build_note_row_map(notes: &[Note], display_rel_path: &str) -> BTreeMap<usize, NoteStatus> {
    let mut rows: BTreeMap<usize, NoteStatus> = BTreeMap::new();
    for note in notes {
        if normalize_rel_path(&note.path) != display_rel_path {
            continue;
        }
        let start = note.start_line.max(1) as usize - 1;
        let end = note.end_line.max(note.start_line).max(1) as usize - 1;
        // 지나치게 긴 범위로 렌더가 느려지지 않게 안전 상한을 둔다.
        let clamped_end = end.min(start.saturating_add(500));
        for row in start..=clamped_end {
            rows.entry(row)
                .and_modify(|cur| {
                    if status_priority(note.status) > status_priority(*cur) {
                        *cur = note.status;
                    }
                })
                .or_insert(note.status);
        }
    }
    rows
}

fn status_row_bg(status: NoteStatus) -> Hsla {
    let mut c: Hsla = rgb(note_status_color(status)).into();
    c.a = match status {
        NoteStatus::Changed => 0.18,
        NoteStatus::Draft => 0.14,
        NoteStatus::Sent => 0.12,
        NoteStatus::Resolved => 0.08,
    };
    c
}

fn status_gutter_color(status: NoteStatus) -> Hsla {
    rgb(note_status_color(status)).into()
}

/// 편집 탭에서 지시가 달린 줄의 배경 강조와 거터 아이콘을 공급한다.
pub struct NoteLineDecorations {
    rows: BTreeMap<usize, NoteStatus>,
}

impl NoteLineDecorations {
    pub fn from_notes(notes: &[Note], display_rel_path: &str) -> Self {
        Self {
            rows: build_note_row_map(notes, display_rel_path),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

impl LineDecorationProvider for NoteLineDecorations {
    fn line_decorations(&self, rows: Range<usize>, _cx: &App) -> Vec<LineDecoration> {
        let icon_path = IconName::MessageSquare.path();
        self.rows
            .range(rows)
            .map(|(&row, &status)| {
                LineDecoration::new(row)
                    .with_background(status_row_bg(status))
                    .with_gutter_icon(icon_path.clone(), status_gutter_color(status))
            })
            .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        !self.rows.is_empty()
    }
}

/// 0-based 선택 시작·끝 `Position`을 1-based 포함 줄 범위 `(start_line, end_line)`로 바꾼다.
/// 줄 전체 선택(예: 5행 0열 ~ 6행 0열)은 5행만 선택한 것으로 보정한다.
pub fn selection_line_range(start: Position, end: Position) -> (u32, u32) {
    let (a, b) = if (start.line, start.character) <= (end.line, end.character) {
        (start, end)
    } else {
        (end, start)
    };
    let start_line = a.line.saturating_add(1);
    let end_line = if b.line > a.line && b.character == 0 {
        b.line
    } else {
        b.line.saturating_add(1)
    };
    (start_line, end_line.max(start_line))
}

/// 비교 화면에서 고른 줄 범위(`DiffLineRange`)를 현재 파일 기준 1-based `(start_line, end_line)`로 바꾼다.
pub fn resolve_diff_range_lines(files: &[DiffFile], range: &DiffLineRange) -> (u32, u32) {
    let start_pos = DiffLinePosition::new(range.path().clone(), range.side(), range.start());
    let end_pos = DiffLinePosition::new(range.path().clone(), range.end_side(), range.end());
    let a = resolve_editor_line(files, &start_pos) as u32;
    let b = resolve_editor_line(files, &end_pos) as u32;
    if a <= b { (a, b) } else { (b, a) }
}

/// 비교 화면에서 기존 지시 하나를 붙일 `DiffAnnotation` 위치를 고른다.
/// `end_line`이 현재 패치에 보이면 그 줄 아래에, 아니면 `start_line`, 둘 다 없으면 파일 상단에 붙인다.
pub fn diff_annotation_for_note(
    diff_state: &DiffState,
    fallback_path: &str,
    note: &Note,
) -> DiffAnnotation {
    let id = note_annotation_id(note.id);
    let file_path: SharedString = diff_state
        .files()
        .first()
        .map(|f| f.path().clone())
        .unwrap_or_else(|| SharedString::from(fallback_path.to_string()));

    let end_pos = DiffLinePosition::new(
        file_path.clone(),
        DiffSide::Modified,
        note.end_line as usize,
    );
    if diff_state.has_line(&end_pos) {
        return DiffAnnotation::line(id, end_pos);
    }
    let start_pos = DiffLinePosition::new(
        file_path.clone(),
        DiffSide::Modified,
        note.start_line as usize,
    );
    if diff_state.has_line(&start_pos) {
        return DiffAnnotation::line(id, start_pos);
    }
    DiffAnnotation::file(id, file_path)
}

/// 비교 화면의 지시 카드 안정 ID.
pub fn note_annotation_id(note_id: u64) -> ElementId {
    ElementId::from(("diff-note", note_id as usize))
}

/// 비교 화면의 새 지시 입력 카드 ID.
pub fn composer_annotation_id() -> ElementId {
    ElementId::Name(SharedString::new_static("diff-note-composer"))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use gpui_kit::component::diff::{DiffLineRange, DiffSide};
    use gpui_kit::component::input::Position;
    use ide_core::notes::{Anchor, Note, NoteStatus};

    use crate::editor::parse_diff_files;

    use super::{build_note_row_map, resolve_diff_range_lines, selection_line_range};

    fn fake_note(id: u64, path: &str, start: u32, end: u32, status: NoteStatus) -> Note {
        Note {
            id,
            path: PathBuf::from(path),
            start_line: start,
            end_line: end,
            anchor: Anchor::default(),
            text: "메모".into(),
            status,
            created_at: 0,
            sent_at: None,
            sent_to: None,
            review_file: None,
        }
    }

    #[test]
    fn row_map_merges_overlapping_notes_by_priority() {
        let notes = vec![
            fake_note(1, "src/net/Session.cpp", 10, 12, NoteStatus::Resolved),
            fake_note(2, r"src\net\Session.cpp", 11, 13, NoteStatus::Draft),
            fake_note(3, "src/net/Session.cpp", 12, 12, NoteStatus::Changed),
            fake_note(4, "src/other/Other.cpp", 10, 10, NoteStatus::Draft),
        ];
        let map = build_note_row_map(&notes, "src/net/Session.cpp");
        assert_eq!(map.get(&9), Some(&NoteStatus::Resolved));
        assert_eq!(map.get(&10), Some(&NoteStatus::Draft));
        assert_eq!(map.get(&11), Some(&NoteStatus::Changed));
        assert_eq!(map.get(&12), Some(&NoteStatus::Draft));
        assert!(!map.contains_key(&13));
    }

    #[test]
    fn selection_line_range_handles_whole_line_and_reversed_selection() {
        // 같은 줄 커서 (0-based 4행 → 1-based 5행)
        assert_eq!(
            selection_line_range(Position::new(4, 3), Position::new(4, 3)),
            (5, 5)
        );
        // 줄 끝까지 선택 (5행 0열 ~ 6행 0열 → 5행만)
        assert_eq!(
            selection_line_range(Position::new(4, 0), Position::new(5, 0)),
            (5, 5)
        );
        // 여러 줄 역방향 선택
        assert_eq!(
            selection_line_range(Position::new(9, 4), Position::new(6, 2)),
            (7, 10)
        );
    }

    #[test]
    fn resolves_diff_line_range_on_modified_and_original_sides() {
        let patch = concat!(
            "--- a/src/a.cpp\n",
            "+++ b/src/a.cpp\n",
            "@@ -10,3 +20,4 @@\n",
            " keep\n",
            "-old\n",
            "+new1\n",
            "+new2\n",
            " tail\n",
        );
        let files = parse_diff_files(patch, Path::new("src/a.cpp")).unwrap();
        let mod_range = DiffLineRange::new("src/a.cpp", DiffSide::Modified, 21, 22);
        assert_eq!(resolve_diff_range_lines(&files, &mod_range), (21, 22));

        let orig_range = DiffLineRange::new("src/a.cpp", DiffSide::Original, 11, 11);
        assert_eq!(resolve_diff_range_lines(&files, &orig_range), (21, 21));
    }
}
