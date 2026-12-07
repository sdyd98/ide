use std::cell::{Cell, RefCell};
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use gpui_kit::base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit as BaseInputEdit, InputHighlighter,
    InputHighlighterFactory, Rope, RopeExt as _,
};
use gpui_kit::component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use gpui_kit::{Context, HighlightStyle, SharedString, Task, Window};
use tree_sitter::{InputEdit, Point};

const BACKGROUND_PARSE_BYTES: usize = 256 * 1024;
const EDIT_PARSE_BUDGET: Duration = Duration::from_millis(2);
const EDIT_PARSE_DEBOUNCE: Duration = Duration::from_millis(150);

static SPARE_HIGHLIGHTERS: Mutex<Vec<(String, SyntaxHighlighter)>> = Mutex::new(Vec::new());

fn has_spare_highlighter(language: &str) -> bool {
    SPARE_HIGHLIGHTERS
        .lock()
        .is_ok_and(|spare| spare.iter().any(|(lang, _)| lang == language))
}

pub fn prepare_highlighter(language: &str) {
    if has_spare_highlighter(language) {
        return;
    }
    let language = language.to_string();
    std::thread::spawn(move || {
        let built = SyntaxHighlighter::new(&language);
        if let Ok(mut spare) = SPARE_HIGHLIGHTERS.lock()
            && !spare.iter().any(|(lang, _)| *lang == language)
        {
            spare.push((language, built));
        }
    });
}

fn take_highlighter(language: &str) -> SyntaxHighlighter {
    let spare = SPARE_HIGHLIGHTERS.lock().ok().and_then(|mut spare| {
        let ix = spare.iter().position(|(lang, _)| lang == language)?;
        Some(spare.swap_remove(ix).1)
    });
    prepare_highlighter(language);
    spare.unwrap_or_else(|| SyntaxHighlighter::new(language))
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IncludeRow {
    Include,
    Filler,
    Other,
}

fn include_row(text: &Rope, row: usize) -> IncludeRow {
    let line = text.slice_line(row).to_string();
    let trimmed = line.trim();
    if is_include_line(trimmed) {
        IncludeRow::Include
    } else if trimmed.is_empty() || trimmed.starts_with("//") {
        IncludeRow::Filler
    } else {
        IncludeRow::Other
    }
}

fn find_include_fold_ranges_rope(text: &Rope) -> Vec<FoldRange> {
    include_fold_ranges_in_rows(text, 0, text.lines_len())
}

fn include_fold_ranges_near(text: &Rope, start_row: usize, end_row: usize) -> Vec<FoldRange> {
    let line_count = text.lines_len();
    if line_count == 0 {
        return Vec::new();
    }
    let mut first = start_row.min(line_count - 1);
    while first > 0 && include_row(text, first - 1) != IncludeRow::Other {
        first -= 1;
    }
    let mut last = end_row.min(line_count - 1);
    while last + 1 < line_count && include_row(text, last + 1) != IncludeRow::Other {
        last += 1;
    }
    include_fold_ranges_in_rows(text, first, last + 1)
}

fn include_fold_ranges_in_rows(text: &Rope, first: usize, end_excl: usize) -> Vec<FoldRange> {
    let mut groups = Vec::new();
    let mut group_start: Option<usize> = None;
    let mut last_include: usize = 0;

    for row in first..end_excl {
        match include_row(text, row) {
            IncludeRow::Include => {
                if group_start.is_none() {
                    group_start = Some(row);
                }
                last_include = row;
            }
            IncludeRow::Filler if group_start.is_some() => {}
            _ => {
                if let Some(start) = group_start.take()
                    && last_include > start
                {
                    groups.push(FoldRange::new(start, last_include + 1));
                }
            }
        }
    }
    if let Some(start) = group_start
        && last_include > start
    {
        groups.push(FoldRange::new(start, last_include + 1));
    }
    groups
}

fn fold_ranges_with_tree(
    tree: Option<&tree_sitter::Tree>,
    text: &Rope,
    is_cpp_like: bool,
) -> Vec<FoldRange> {
    let mut ranges = if is_cpp_like {
        find_include_fold_ranges_rope(text)
    } else {
        Vec::new()
    };
    if let Some(tree) = tree {
        ranges.extend(extract_fold_ranges_in_rows(tree, text, 0..=usize::MAX));
    }
    ranges.sort_by_key(|r| r.start_line);
    ranges.dedup_by_key(|r| r.start_line);
    ranges
}

struct IdeInputHighlighter {
    language: String,
    inner: Rc<RefCell<SyntaxHighlighter>>,
    is_cpp_like: bool,
    parse_pending: Rc<Cell<bool>>,
    parse_task: Option<Task<()>>,
}

impl IdeInputHighlighter {
    fn new(language: &str) -> Self {
        Self {
            language: language.to_string(),
            inner: Rc::new(RefCell::new(take_highlighter(language))),
            is_cpp_like: matches!(language, "cpp" | "c" | "c++"),
            parse_pending: Rc::new(Cell::new(false)),
            parse_task: None,
        }
    }

    fn parse_in_background(
        &mut self,
        text: &Rope,
        wait: Duration,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        self.parse_pending.set(true);
        let language = self.language.clone();
        let is_cpp_like = self.is_cpp_like;
        let inner = self.inner.clone();
        let pending = self.parse_pending.clone();
        let text = text.clone();
        self.parse_task = Some(cx.spawn_in(window, async move |editor, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let parsed_text = text.clone();
            let (parsed, folds) = cx
                .background_executor()
                .spawn(async move {
                    let mut parsed = take_highlighter(&language);
                    parsed.update(None, &text, None);
                    let folds = fold_ranges_with_tree(parsed.tree(), &text, is_cpp_like);
                    (parsed, folds)
                })
                .await;
            if *inner.borrow().text() != parsed_text {
                return;
            }
            *inner.borrow_mut() = parsed;
            pending.set(false);
            let _ = editor.update(cx, |state, cx| {
                state.apply_highlighter_fold_candidates(folds, cx);
            });
        }));
    }
}

impl InputHighlighter for IdeInputHighlighter {
    fn language(&self) -> SharedString {
        self.inner.borrow().language().clone()
    }

    fn update(
        &mut self,
        edit: Option<BaseInputEdit>,
        text: &Rope,
        _folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let edit = edit.map(to_tree_sitter_edit);
        let has_tree = self.inner.borrow().tree().is_some();
        let whole = edit.is_none() || self.parse_pending.get() || !has_tree;
        if text.len() <= BACKGROUND_PARSE_BYTES {
            self.parse_task = None;
            self.parse_pending.set(false);
            let edit = if whole { None } else { edit };
            self.inner.borrow_mut().update(edit, text, None);
            return;
        }
        if !whole
            && self
                .inner
                .borrow_mut()
                .update(edit, text, Some(EDIT_PARSE_BUDGET))
        {
            return;
        }
        if whole {
            self.inner.borrow_mut().edit_tree(edit, text);
        }
        let wait = if has_tree && edit.is_some() {
            EDIT_PARSE_DEBOUNCE
        } else {
            Duration::ZERO
        };
        self.parse_in_background(text, wait, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        fold_ranges_with_tree(self.inner.borrow().tree(), text, self.is_cpp_like)
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        let start_row = text.offset_to_point(range.start).row;
        let end_row = text.offset_to_point(range.end.min(text.len())).row;
        let mut ranges = Vec::new();
        if self.is_cpp_like {
            for inc in include_fold_ranges_near(text, start_row, end_row) {
                if inc.start_line <= end_row + 1 && inc.end_line + 1 >= start_row {
                    ranges.push(inc);
                }
            }
        }
        if let Some(tree) = self.inner.borrow().tree() {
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
    use gpui_kit::base::input::Rope;

    use super::{find_include_fold_ranges_rope, find_include_groups, include_fold_ranges_near};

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

    #[test]
    fn include_groups_near_an_edit_match_the_whole_file_scan() {
        let src = "#pragma once\n\n#include <a>\n\n// 주석\n#include <b>\n#include <c>\nint x;\n#include <d>\n#include <e>\n\n#ifdef W\n#include <f>\n#endif\nint y;\n#include <g>\n#include <h>";
        let rope = Rope::from(src);
        let whole = find_include_fold_ranges_rope(&rope);
        assert_eq!(
            whole
                .iter()
                .map(|r| (r.start_line, r.end_line))
                .collect::<Vec<_>>(),
            vec![(2, 7), (8, 10), (15, 17)]
        );
        let as_pairs = |ranges: Vec<_>| -> Vec<(usize, usize)> {
            ranges
                .iter()
                .map(|r: &gpui_kit::base::input::FoldRange| (r.start_line, r.end_line))
                .collect()
        };
        let whole = as_pairs(whole);
        let lines = src.lines().count();
        for start in 0..lines {
            for end in start..lines {
                let near = as_pairs(include_fold_ranges_near(&rope, start, end));
                for group in &near {
                    assert!(whole.contains(group), "rows {start}..={end}: {group:?}");
                }
                for group in whole.iter().filter(|(s, e)| *s <= end && *e > start) {
                    assert!(near.contains(group), "rows {start}..={end}: {group:?}");
                }
            }
        }
        assert!(include_fold_ranges_near(&Rope::from(""), 0, 0).is_empty());
    }
}
