use std::ops::{Range, RangeInclusive};
use std::rc::Rc;

use gpui_kit::base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit as BaseInputEdit, InputHighlighter,
    InputHighlighterFactory, Rope, RopeExt as _,
};
use gpui_kit::component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use tree_sitter::{InputEdit, Point};

pub fn editor_highlighter_factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        LanguageRegistry::singleton()
            .language(language)
            .is_some()
            .then(|| Box::new(IdeInputHighlighter::new(language)) as Box<dyn InputHighlighter>)
    })
}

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
