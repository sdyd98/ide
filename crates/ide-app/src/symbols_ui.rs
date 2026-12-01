//! 4단계 심볼 탐색 공용 표시·계산 보조 함수 (docs/stage4-contract.md).
//!
//! - Visual Assist 코드 색감에 맞춘 심볼 종류별 아이콘·색상
//! - 정의로 이동(`Lookup`) 결과 판정 (단일 이동 / 후보 선택 / 참조 찾기 전환 / 없음)
//! - 파일 구조(`OutlineItem`)에서 현재 커서가 속한 가장 안쪽 심볼 찾기
//! - unified diff 패치에서 수정된 줄 범위 추출 (`symbols_in_lines` 입력용)
//! - UTF-8 바이트 열(`Symbol::col`, `Usage::col`) ↔ 문자 열 안전 변환

use std::path::Path;

use gpui_kit::assets::IconName;
use ide_core::symbols::{Lookup, OutlineItem, Symbol, SymbolKind, UsageKind};

use crate::changes_panel::normalize_rel_path;
use crate::theme::{INFO, MUTED, SUCCESS};

/// Visual Assist 다크 색감에 맞춘 심볼 종류 색 토큰.
const VA_TYPE_GOLD: u32 = 0xffd700;
const VA_FUNC_ORANGE: u32 = 0xff8000;
const VA_VAR_KHAKI: u32 = 0xbdb76b;
const VA_MACRO_PURPLE: u32 = 0xbd63c5;

/// 심볼 종류에 대응하는 Lucide 아이콘과 색상을 돌려준다.
pub fn symbol_kind_visual(kind: SymbolKind) -> (IconName, u32) {
    match kind {
        SymbolKind::Namespace => (IconName::Package, INFO),
        SymbolKind::Class => (IconName::Box, VA_TYPE_GOLD),
        SymbolKind::Struct => (IconName::Boxes, VA_TYPE_GOLD),
        SymbolKind::Union => (IconName::Layers, VA_TYPE_GOLD),
        SymbolKind::Enum => (IconName::ListOrdered, VA_TYPE_GOLD),
        SymbolKind::EnumMember => (IconName::Tag, VA_MACRO_PURPLE),
        SymbolKind::Function => (IconName::SquareFunction, VA_FUNC_ORANGE),
        SymbolKind::Method => (IconName::Braces, VA_FUNC_ORANGE),
        SymbolKind::Field => (IconName::Diamond, VA_VAR_KHAKI),
        SymbolKind::Variable => (IconName::Variable, VA_VAR_KHAKI),
        SymbolKind::TypeAlias => (IconName::Type, VA_TYPE_GOLD),
        SymbolKind::Macro => (IconName::Hash, VA_MACRO_PURPLE),
        SymbolKind::Local => (IconName::Variable, VA_VAR_KHAKI),
    }
}

/// 참조 종류(`UsageKind`)에 대응하는 짧은 라벨과 색상을 돌려준다.
pub fn usage_kind_visual(kind: UsageKind) -> (&'static str, u32) {
    match kind {
        UsageKind::Call => (kind.label(), VA_FUNC_ORANGE),
        UsageKind::Definition => (kind.label(), SUCCESS),
        UsageKind::Declaration => (kind.label(), INFO),
        UsageKind::Other => (kind.label(), MUTED),
    }
}

/// 심볼/참조 위치를 `정규화된/경로:줄` 꼴 문자열로 만든다.
pub fn format_symbol_location(path: &Path, line: u32) -> String {
    format!("{}:{line}", normalize_rel_path(path))
}

/// 파일명만 떼어 `파일명:줄` 꼴 문자열로 만든다 (좁은 팝업 보조 표시용).
pub fn format_short_location(path: &Path, line: u32) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| normalize_rel_path(path));
    format!("{name}:{line}")
}

/// 정의로 이동(`F12`, `⌘/Ctrl+클릭`) 호출 뒤 화면이 취할 동작.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GotoDecision {
    /// 후보가 하나라 바로 이동.
    Jump(Symbol),
    /// 후보가 여럿이라 선택 팝업을 띄움.
    Pick(Vec<Symbol>),
    /// 커서가 정의/선언 위에 있고 반대쪽이 없어 참조 찾기로 전환.
    /// `Some(sym)`이면 그 심볼로 바로 조회하고, `None`이면 현재 파일의 `outline`에서 심볼을 찾는다.
    FallbackToUsages(Option<Symbol>),
    /// 정의를 찾지 못함.
    NotFound,
}

/// 같은 `(qualified_name, kind)`에 정의(`is_definition == true`)가 있으면 선언 항목을 접어
/// 단일 정의로 바로 이동하거나 중복 없는 후보 목록을 만든다.
pub fn dedup_targets_preferring_definitions(targets: &[Symbol]) -> Vec<Symbol> {
    let mut has_def = std::collections::HashSet::new();
    for sym in targets {
        if sym.is_definition {
            has_def.insert((sym.qualified_name(), sym.kind));
        }
    }
    let mut out = Vec::new();
    for sym in targets {
        if !sym.is_definition && has_def.contains(&(sym.qualified_name(), sym.kind)) {
            continue;
        }
        out.push(sym.clone());
    }
    out
}

/// `SymbolIndex::lookup` 결과를 바탕으로 정의로 이동 동작을 판정한다.
///
/// - 커서가 선언·정의 위(`on_declaration == true`)이고 반대쪽이 없으면 `lookup.here`로 참조 찾기로 전환한다.
/// - 사용처(`on_declaration == false`)에서는 같은 심볼의 정의+선언이 함께 돌아와도 정의로 바로 이동하고,
///   오버로드·다른 클래스처럼 정의 후보가 여럿일 때만 선택 팝업을 띄운다.
pub fn resolve_goto_decision(
    lookup: &Lookup,
    current_rel_path: &Path,
    current_line: u32,
) -> GotoDecision {
    let cur_norm = normalize_rel_path(current_rel_path);
    if lookup.on_declaration {
        let opposites: Vec<Symbol> = lookup
            .targets
            .iter()
            .filter(|sym| !(normalize_rel_path(&sym.path) == cur_norm && sym.line == current_line))
            .cloned()
            .collect();
        return match opposites.len() {
            0 => GotoDecision::FallbackToUsages(
                lookup
                    .here
                    .clone()
                    .or_else(|| lookup.targets.first().cloned()),
            ),
            1 => GotoDecision::Jump(opposites.into_iter().next().unwrap()),
            _ => GotoDecision::Pick(opposites),
        };
    }

    let preferred = dedup_targets_preferring_definitions(&lookup.targets);
    match preferred.len() {
        0 => GotoDecision::NotFound,
        1 => GotoDecision::Jump(preferred.into_iter().next().unwrap()),
        _ => GotoDecision::Pick(preferred),
    }
}

/// 파일 구조(`OutlineItem`) 목록에서 현재 커서 줄(1-based)이 속한 가장 안쪽 항목의 인덱스를 찾는다.
pub fn active_outline_index(items: &[OutlineItem], cursor_line: u32) -> Option<usize> {
    if items.is_empty() || cursor_line == 0 {
        return None;
    }
    // 1순위: 커서 줄을 포함하는 범위([line, end_line]) 중 가장 깊은(범위가 가장 좁은) 항목.
    let mut best: Option<(usize, u32, u32)> = None;
    for (ix, item) in items.iter().enumerate() {
        let start = item.symbol.line;
        let end = item.symbol.end_line.max(start);
        if cursor_line >= start && cursor_line <= end {
            let span = end.saturating_sub(start);
            let better = match best {
                None => true,
                Some((_, best_depth, best_span)) => {
                    item.depth > best_depth || (item.depth == best_depth && span <= best_span)
                }
            };
            if better {
                best = Some((ix, item.depth, span));
            }
        }
    }
    if let Some((ix, _, _)) = best {
        return Some(ix);
    }

    // 2순위: 커서보다 위쪽에 있는 가장 가까운 선언.
    items
        .iter()
        .enumerate()
        .rev()
        .find(|(_, item)| item.symbol.line <= cursor_line)
        .map(|(ix, _)| ix)
}

/// 현재 파일의 `outline`에서 특정 줄과 이름에 해당하는 심볼을 찾는다 (`on_declaration` 참조 찾기 보강용).
pub fn find_outline_symbol_at(items: &[OutlineItem], line: u32, name: &str) -> Option<Symbol> {
    items
        .iter()
        .find(|item| item.symbol.line == line && item.symbol.name == name)
        .or_else(|| {
            items.iter().find(|item| {
                item.symbol.line <= line && line <= item.symbol.end_line && item.symbol.name == name
            })
        })
        .or_else(|| items.iter().find(|item| item.symbol.line == line))
        .map(|item| item.symbol.clone())
}

/// unified diff 패치 문자열에서 수정 측(새 파일 기준) 바뀐 줄 범위 `(시작, 끝)`(1-based, 포함) 목록을 뽑는다.
///
/// 추가(`+`)된 줄은 그대로 범위로 넣고, 순수 삭제(`-`)만 있는 자리는 대응하는 새 파일 줄 위치를
/// 1줄 범위로 넣어 삭제가 일어난 함수도 `symbols_in_lines`에 잡히게 한다.
pub fn extract_changed_line_ranges(patch: &str) -> Vec<(u32, u32)> {
    let mut changed_lines: Vec<u32> = Vec::new();
    let mut in_hunk = false;
    let mut new_line: u32 = 0;

    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some(start) = parse_hunk_new_start(rest) {
                in_hunk = true;
                new_line = start;
            } else {
                in_hunk = false;
            }
            continue;
        }
        if !in_hunk {
            continue;
        }
        if line.starts_with("+++ ") || line.starts_with("--- ") || line.starts_with("diff --git ") {
            in_hunk = false;
            continue;
        }
        if line.starts_with('+') {
            changed_lines.push(new_line.max(1));
            new_line = new_line.saturating_add(1);
        } else if line.starts_with('-') {
            // 삭제 직전/직후의 새 파일 줄을 걸어 두면 삭제된 코드가 속한 함수가 잡힌다.
            changed_lines.push(new_line.max(1));
        } else if line.starts_with(' ') {
            new_line = new_line.saturating_add(1);
        } else if line.starts_with('\\') {
            // "\ No newline at end of file"
        } else {
            in_hunk = false;
        }
    }

    if changed_lines.is_empty() {
        return Vec::new();
    }
    changed_lines.sort_unstable();
    changed_lines.dedup();

    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut start = changed_lines[0];
    let mut end = changed_lines[0];
    for &ln in &changed_lines[1..] {
        if ln <= end.saturating_add(1) {
            end = ln;
        } else {
            ranges.push((start, end));
            start = ln;
            end = ln;
        }
    }
    ranges.push((start, end));
    ranges
}

/// `@@ -old,n +new_start,m @@ ...` 에서 `new_start`를 뽑는다.
fn parse_hunk_new_start(after_at_at: &str) -> Option<u32> {
    let header = after_at_at.split(" @@").next()?;
    for token in header.split_whitespace() {
        if let Some(plus_part) = token.strip_prefix('+') {
            let num_str = plus_part.split(',').next()?;
            return num_str.parse::<u32>().ok();
        }
    }
    None
}

/// 한 줄 문자열에서 0-based UTF-8 바이트 열(`col`)을 0-based 문자(`char`) 열로 안전하게 바꾼다.
pub fn byte_col_to_char_col(line_text: &str, byte_col: u32) -> u32 {
    let target = (byte_col as usize).min(line_text.len());
    let mut clamped = target;
    while clamped > 0 && !line_text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    line_text[..clamped].chars().count() as u32
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn make_symbol(
        name: &str,
        scope: Option<&str>,
        path: &str,
        line: u32,
        end_line: u32,
        is_definition: bool,
    ) -> Symbol {
        Symbol {
            name: name.into(),
            scope: scope.map(str::to_string),
            kind: SymbolKind::Method,
            path: PathBuf::from(path),
            line,
            col: 4,
            end_line,
            is_definition,
            from_macro: false,
        }
    }

    #[test]
    fn resolves_goto_decision_for_usage_declaration_and_self_only() {
        let def = make_symbol(
            "Send",
            Some("PacketHandler"),
            "src/net/PacketHandler.cpp",
            42,
            50,
            true,
        );
        let decl = make_symbol(
            "Send",
            Some("PacketHandler"),
            "src/net/PacketHandler.h",
            14,
            14,
            false,
        );
        let session_def = make_symbol("Send", Some("Session"), "src/net/Session.cpp", 20, 28, true);
        let session_decl = make_symbol("Send", Some("Session"), "src/net/Session.h", 11, 11, false);

        // 사용처에서 같은 심볼의 정의+선언이 같이 오면 정의로 바로 이동한다.
        let l1 = Lookup {
            name: "Send".into(),
            targets: vec![def.clone(), decl.clone()],
            on_declaration: false,
            here: None,
            ambiguous: false,
        };
        assert_eq!(
            resolve_goto_decision(&l1, Path::new("src/net/PacketHandler.cpp"), 20),
            GotoDecision::Jump(def.clone())
        );

        // 다른 클래스 후보가 섞여 있으면 각 클래스의 정의만 모아 선택 팝업을 띄운다.
        let l2 = Lookup {
            name: "Send".into(),
            targets: vec![def.clone(), session_def.clone(), decl.clone(), session_decl],
            on_declaration: false,
            here: None,
            ambiguous: true,
        };
        assert_eq!(
            resolve_goto_decision(&l2, Path::new("src/main.cpp"), 10),
            GotoDecision::Pick(vec![def.clone(), session_def])
        );

        // 정의 위에서 선언이 있으면 선언으로 이동
        let l3 = Lookup {
            name: "Send".into(),
            targets: vec![decl.clone()],
            on_declaration: true,
            here: Some(def.clone()),
            ambiguous: false,
        };
        assert_eq!(
            resolve_goto_decision(&l3, Path::new("src/net/PacketHandler.cpp"), 42),
            GotoDecision::Jump(decl.clone())
        );

        // 선언/정의 위에서 반대쪽이 없고 here가 주어졌을 때 → here로 참조 찾기
        let helper = make_symbol("Helper", None, "src/net/PacketHandler.cpp", 10, 18, true);
        let l4 = Lookup {
            name: "Helper".into(),
            targets: vec![],
            on_declaration: true,
            here: Some(helper.clone()),
            ambiguous: false,
        };
        assert_eq!(
            resolve_goto_decision(&l4, Path::new("src/net/PacketHandler.cpp"), 10),
            GotoDecision::FallbackToUsages(Some(helper))
        );

        // 선언/정의 위에서 자기 자신만 targets로 돌아왔을 때도 → 참조 찾기
        let l5 = Lookup {
            name: "Send".into(),
            targets: vec![def.clone()],
            on_declaration: true,
            here: None,
            ambiguous: false,
        };
        assert_eq!(
            resolve_goto_decision(&l5, Path::new("src\\net\\PacketHandler.cpp"), 42),
            GotoDecision::FallbackToUsages(Some(def))
        );
    }

    #[test]
    fn picks_innermost_active_outline_item() {
        let items = vec![
            OutlineItem {
                symbol: Symbol {
                    kind: SymbolKind::Class,
                    ..make_symbol(
                        "PacketHandler",
                        None,
                        "src/net/PacketHandler.h",
                        5,
                        40,
                        true,
                    )
                },
                depth: 0,
            },
            OutlineItem {
                symbol: make_symbol(
                    "OnLogin",
                    Some("PacketHandler"),
                    "src/net/PacketHandler.h",
                    12,
                    22,
                    true,
                ),
                depth: 1,
            },
            OutlineItem {
                symbol: make_symbol(
                    "Send",
                    Some("PacketHandler"),
                    "src/net/PacketHandler.h",
                    25,
                    35,
                    true,
                ),
                depth: 1,
            },
        ];

        assert_eq!(active_outline_index(&items, 7), Some(0));
        assert_eq!(active_outline_index(&items, 15), Some(1));
        assert_eq!(active_outline_index(&items, 30), Some(2));
        // 본문 밖 아래쪽이면 직전 항목
        assert_eq!(active_outline_index(&items, 45), Some(2));
    }

    #[test]
    fn extracts_changed_line_ranges_from_unified_diff() {
        let patch = "\
diff --git a/src/net/PacketHandler.cpp b/src/net/PacketHandler.cpp
--- a/src/net/PacketHandler.cpp
+++ b/src/net/PacketHandler.cpp
@@ -10,6 +10,8 @@ void PacketHandler::OnLogin() {
     int a = 1;
+    int b = 2;
+    int c = 3;
     Send(a);
@@ -30,4 +32,3 @@ void PacketHandler::OnChat() {
     log();
-    old_line();
     done();
";
        assert_eq!(extract_changed_line_ranges(patch), vec![(11, 12), (33, 33)]);
    }

    #[test]
    fn converts_utf8_byte_col_to_char_col_safely() {
        // "// 한글 " = 3 + 3 + 3 + 1 = 10 bytes, 6 chars
        let line = "// 한글 Send();";
        assert_eq!(byte_col_to_char_col(line, 10), 6);
        // UTF-8 문자 중간 바이트가 들어와도 패닉 없이 앞 경계로 내린다.
        assert_eq!(byte_col_to_char_col(line, 4), 3);
        assert_eq!(byte_col_to_char_col(line, 999), line.chars().count() as u32);
    }
}
