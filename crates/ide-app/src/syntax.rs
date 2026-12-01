//! C++ 구문 강조 규칙 등록.
//!
//! `gpui-component`의 기본 "cpp" 규칙은 tree-sitter-cpp 규칙만 담고 있다. 그 규칙은 C 규칙을 물려받는다는
//! 전제로 C++에만 있는 것만 적혀 있어서 주석·문자열·기본 키워드 색이 빠진다 (docs/spike-0.5.md).
//! 그래서 [Visual Assist 느낌 보강 규칙] + [C 규칙] + [C++ 규칙]을 합쳐 "cpp"로 다시 등록한다.

use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry};

/// Visual Assist처럼 보이게 하는 보강 규칙. 같은 글자에 여러 규칙이 걸리면 앞의 것이 이기므로 맨 앞에 둔다.
/// - 전처리 지시어(`#include` 등)는 회색 (`preproc`)
/// - 매크로 정의와, 대문자 이름으로 호출하는 매크로(`DECLARE_PACKET(...)`)는 보라 (`constant`)
/// - `void`, `int`, `unsigned long` 같은 기본 타입은 키워드처럼 파랑 (Visual Studio와 같게. 클래스만 금색)
// 내용에 `"#`가 들어 있어서 r##"…"## 로 감싼다.
const VISUAL_ASSIST_OVERRIDES: &str = r##"
[
  "#define" "#elif" "#else" "#endif" "#if" "#ifdef" "#ifndef" "#include"
  (preproc_directive)
] @preproc

(primitive_type) @keyword
(sized_type_specifier) @keyword

(preproc_def name: (identifier) @constant)
(preproc_function_def name: (identifier) @constant)

((call_expression function: (identifier) @constant)
 (#match? @constant "^[A-Z][A-Z0-9_]*$"))
"##;

/// "cpp" 강조 규칙을 다시 등록한다. 앱 시작 때 한 번 부른다.
pub fn register_cpp() {
    let highlights = format!(
        "{VISUAL_ASSIST_OVERRIDES}\n{}\n{}",
        tree_sitter_c::HIGHLIGHT_QUERY,
        tree_sitter_cpp::HIGHLIGHT_QUERY
    );
    let config = LanguageConfig::new(
        "cpp",
        tree_sitter_cpp::LANGUAGE.into(),
        vec![],
        &highlights,
        "",
        "",
    );
    LanguageRegistry::singleton().register("cpp", &config);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 합친 규칙이 C++ 문법에서 오류 없이 읽혀야 한다 (규칙 하나만 틀려도 강조 전체가 꺼진다).
    #[test]
    fn combined_query_compiles_for_cpp() {
        let language: tree_sitter::Language = tree_sitter_cpp::LANGUAGE.into();
        let source = format!(
            "{VISUAL_ASSIST_OVERRIDES}\n{}\n{}",
            tree_sitter_c::HIGHLIGHT_QUERY,
            tree_sitter_cpp::HIGHLIGHT_QUERY
        );
        tree_sitter::Query::new(&language, &source).expect("강조 규칙 오류");
    }
}
