//! C/C++ 코드 접기 하이라이터 (`#include` 묶음 자동 접기 포함).
//!
//! `gpui-component` 기본 하이라이터는 여러 줄짜리 AST 노드만 접기 후보로 올리므로,
//! Rider처럼 연속된 `#include` 지시어 묶음도 함께 접을 수 있게 커스텀 `InputHighlighter`를 제공한다.

use std::ops::{Range, RangeInclusive};
use std::rc::Rc;

use gpui_kit::base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit as BaseInputEdit, InputHighlighter,
    InputHighlighterFactory, Rope, RopeExt as _,
};
use gpui_kit::component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use tree_sitter::{InputEdit, Point};

/// 편집기용 커스텀 하이라이터 팩토리.
/// C/C++ 파일에서 기존 구문 블록 접기에 더해 연속된 `#include` 묶음 접기 범위를 함께 돌려준다.
pub fn editor_highlighter_factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        LanguageRegistry::singleton()
            .language(language)
            .is_some()
            .then(|| Box::new(IdeInputHighlighter::new(language)) as Box<dyn InputHighlighter>)
    })
}

/// C/C++ 소스에서 2줄 이상 이어진 `#include` 묶음의 `(start_row, end_row_exclusive)` 목록을 찾는다.
///
/// - 두 `#include` 사이의 빈 줄과 `//` 한 줄 주석은 같은 묶음으로 포함한다.
/// - 묶음 끝 뒤의 빈 줄·주석은 포함하지 않는다.
/// - `#ifdef`/`#endif`/`#pragma` 등 다른 전처리 지시어나 코드가 나오면 묶음을 끊는다.
/// - 반환되는 `end_row_exclusive`는 `FoldRange::new(start, end_exclusive)`에 바로 넘길 수 있다
///   (`gpui-base` `FoldMap`이 `start + 1 .. end_exclusive` 줄을 숨김).
pub fn find_include_groups(text: &str) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    let mut group_start: Option<usize> = None;
    let mut last_include: usize = 0;

    for (row, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim();
        if is_include_line(trimmed) {
            if group_start.is_none() {
                group_start = Some(row);
            }
            last_include = row;
        } else if group_start.is_some() && (trimmed.is_empty() || trimmed.starts_with("//")) {
            // 묶음 중간의 빈 줄·한 줄 주석은 다음 `#include`가 이어질 수 있으므로 보류한다.
        } else if let Some(start) = group_start.take()
            && last_include > start
        {
            groups.push((start, last_include + 1));
        }
    }
    if let Some(start) = group_start
        && last_include > start
    {
        groups.push((start, last_include + 1));
    }
    groups
}

/// 줄 앞 공백을 뗀 문자열이 `#include` 지시어인지 판별한다.
pub fn is_include_line(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix('#') else {
        return false;
    };
    let rest = rest.trim_start();
    let Some(after) = rest.strip_prefix("include") else {
        return false;
    };
    after.is_empty()
        || after.starts_with(char::is_whitespace)
        || after.starts_with('<')
        || after.starts_with('"')
}

/// `Rope`에서 2줄 이상 이어진 `#include` 묶음의 `FoldRange` 목록을 뽑는다.
fn find_include_fold_ranges_rope(text: &Rope) -> Vec<FoldRange> {
    let mut groups = Vec::new();
    let mut group_start: Option<usize> = None;
    let mut last_include: usize = 0;
    let line_count = text.lines_len();

    for row in 0..line_count {
        let line = text.slice_line(row).to_string();
        let trimmed = line.trim();
        if is_include_line(trimmed) {
            if group_start.is_none() {
                group_start = Some(row);
            }
            last_include = row;
        } else if group_start.is_some() && (trimmed.is_empty() || trimmed.starts_with("//")) {
            // 중간 빈 줄·주석 보류
        } else if let Some(start) = group_start.take()
            && last_include > start
        {
            groups.push(FoldRange::new(start, last_include + 1));
        }
    }
    if let Some(start) = group_start
        && last_include > start
    {
        groups.push(FoldRange::new(start, last_include + 1));
    }
    groups
}

struct IdeInputHighlighter {
    inner: SyntaxHighlighter,
    is_cpp_like: bool,
}

impl IdeInputHighlighter {
    fn new(language: &str) -> Self {
        let is_cpp_like = matches!(language, "cpp" | "c" | "c++");
        Self {
            inner: SyntaxHighlighter::new(language),
            is_cpp_like,
        }
    }
}

impl InputHighlighter for IdeInputHighlighter {
    fn language(&self) -> SharedString {
        self.inner.language().clone()
    }

    fn update(
        &mut self,
        edit: Option<BaseInputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        self.inner.update(edit.map(to_tree_sitter_edit), text, None);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.styles(range, resolver)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        let mut ranges = if self.is_cpp_like {
            find_include_fold_ranges_rope(text)
        } else {
            Vec::new()
        };
        if let Some(tree) = self.inner.tree() {
            ranges.extend(extract_fold_ranges_in_rows(tree, text, 0..=usize::MAX));
        }
        ranges.sort_by_key(|r| r.start_line);
        ranges.dedup_by_key(|r| r.start_line);
        ranges
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        let start_row = text.offset_to_point(range.start).row;
        let end_row = text.offset_to_point(range.end.min(text.len())).row;
        let mut ranges = Vec::new();
        if self.is_cpp_like {
            for inc in find_include_fold_ranges_rope(text) {
                if inc.start_line <= end_row + 1 && inc.end_line + 1 >= start_row {
                    ranges.push(inc);
                }
            }
        }
        if let Some(tree) = self.inner.tree() {
            ranges.extend(extract_fold_ranges_in_rows(tree, text, start_row..=end_row));
        }
        ranges.sort_by_key(|r| r.start_line);
        ranges.dedup_by_key(|r| r.start_line);
        ranges
    }
}

fn to_tree_sitter_edit(edit: BaseInputEdit) -> InputEdit {
    InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: Point::new(edit.start_position.row, edit.start_position.column),
        old_end_position: Point::new(edit.old_end_position.row, edit.old_end_position.column),
        new_end_position: Point::new(edit.new_end_position.row, edit.new_end_position.column),
    }
}

/// AST의 여러 줄 노드를 접기 후보로 뽑는다 (`gpui-component` 기본 규칙과 동일).
fn extract_fold_ranges_in_rows(
    tree: &tree_sitter::Tree,
    text: &Rope,
    rows: RangeInclusive<usize>,
) -> Vec<FoldRange> {
    fn collect(
        node: tree_sitter::Node,
        text: &Rope,
        rows: &RangeInclusive<usize>,
        ranges: &mut Vec<FoldRange>,
    ) {
        let start = node.start_position().row;
        let end = node.end_position().row;
        if end == start || end + 1 < *rows.start() || start > *rows.end() {
            return;
        }
        if let Some(range) = fold_range_for_node(node, text) {
            ranges.push(range);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            collect(child, text, rows, ranges);
        }
    }

    let root = tree.root_node();
    let mut ranges = Vec::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        collect(child, text, &rows, &mut ranges);
    }
    ranges.sort_by_key(|range| range.start_line);
    ranges.dedup_by_key(|range| range.start_line);
    ranges
}

fn fold_range_for_node(node: tree_sitter::Node, text: &Rope) -> Option<FoldRange> {
    let start = node.start_position().row;
    let end = node.end_position().row;
    let line_count = text.lines_len();
    if start >= line_count || end >= line_count {
        return None;
    }
    let start_line = text.slice_line(start).to_string();
    let end_line = text.slice_line(end).to_string();
    let line_start = text.line_start_offset(end);
    let rest = end_line.get(node.end_byte().checked_sub(line_start)?..)?;
    if closes_opened_bracket(&start_line, &end_line) || has_code_after(rest) {
        (end - start >= 2).then(|| FoldRange::new(start, end))
    } else {
        Some(FoldRange::new(start, end + 1))
    }
}

fn closes_opened_bracket(first_row: &str, last_row: &str) -> bool {
    let Some(open) = first_row.trim_end().chars().last() else {
        return false;
    };
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        _ => return false,
    };
    last_row.trim_start().starts_with(close)
}

fn has_code_after(rest: &str) -> bool {
    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ';' || c == ',');
    !(rest.is_empty() || rest.starts_with("--") || rest.starts_with("//") || rest.starts_with('#'))
}

#[cfg(test)]
mod tests {
    use super::find_include_groups;

    #[test]
    fn groups_consecutive_includes_for_folding() {
        let src = r#"#pragma once

#include <vector>
#include <string>
// 내부 헤더
#include "net/Session.h"

class Session {};
"#;
        assert_eq!(find_include_groups(src), vec![(2, 6)]);

        let single = "#include <vector>\nint main() {}\n";
        assert!(find_include_groups(single).is_empty());

        let with_ifdef = "#include <a>\n#include <b>\n#ifdef _WIN32\n#include <windows.h>\n#include <winsock2.h>\n#endif\n";
        assert_eq!(find_include_groups(with_ifdef), vec![(0, 2), (3, 5)]);
    }
}
