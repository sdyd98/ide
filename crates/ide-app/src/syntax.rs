//! C++ 구문 강조 규칙 등록.
//!
//! `gpui-component`의 기본 "cpp" 규칙은 tree-sitter-cpp 규칙만 담고 있다. 그 규칙은 C 규칙을 물려받는다는
//! 전제로 C++에만 있는 것만 적혀 있어서 주석·문자열·기본 키워드 색이 빠진다 (docs/spike-0.5.md).
//! 그래서 [Visual Assist 느낌 보강 규칙] + [C 규칙] + [C++ 규칙]을 합쳐 "cpp"로 다시 등록한다.

use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry};

/// Visual Assist Dark 기준 보강 규칙 (docs/rider-ui-contract.md 2-4).
/// 같은 글자에 여러 규칙이 걸리면 앞의 것이 이기므로 맨 앞에 둔다.
/// - 전처리 지시어(`#include` 등)는 회색 (`preproc`)
/// - 매크로 정의와, 대문자 이름으로 호출하는 매크로(`DECLARE_PACKET(...)`)는 보라 (`constant`)
/// - `void`, `int`, `auto`, `this`, `true`, `nullptr` 같은 것은 키워드처럼 파랑
/// - 네임스페이스(`std::`)는 `title` 슬롯(`#B8D7A3`), 열거값(`enumerator`)은 `variant` 슬롯(`#B9771E`)
/// - 문자 리터럴(`'\0'`)은 문자열 색(`#D69D85`)
/// - `class GAME_API Session { ... }`: 내보내기 매크로 때문에 분석기가 함수 정의로 잘못 읽는 모양을 보정한다.
// 내용에 `"#`가 들어 있어서 r##"…"## 로 감싼다.
const VISUAL_ASSIST_OVERRIDES: &str = r##"
[
  "#define" "#elif" "#else" "#endif" "#if" "#ifdef" "#ifndef" "#include"
  (preproc_directive)
] @preproc

(primitive_type) @keyword
(sized_type_specifier) @keyword
(auto) @keyword
(this) @keyword
(true) @keyword
(false) @keyword
(null) @keyword

(namespace_identifier) @title
(enumerator name: (identifier) @variant)
(char_literal) @string

((class_specifier name: (type_identifier) @constant)
 (#match? @constant "_(API|EXPORT|DLL)$"))
((struct_specifier name: (type_identifier) @constant)
 (#match? @constant "_(API|EXPORT|DLL)$"))
(function_definition
  type: [(class_specifier) (struct_specifier)]
  declarator: (identifier) @type)
((labeled_statement label: (statement_identifier) @keyword)
 (#match? @keyword "^(public|protected|private)$"))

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
    // 비교 화면은 `.h`를 "c"로 판단한다. 게임 서버의 `.h`는 C++ 헤더이므로 "c"도 같은 C++ 규칙으로 등록한다.
    LanguageRegistry::singleton().register("c", &config);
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

    /// 실제 강조기로 코드를 칠해 보고, 단어별 색이 Rider Visual Assist Dark처럼 나오는지 본다.
    mod colors {
        use gpui_kit::component::Rope;
        use gpui_kit::component::highlighter::SyntaxHighlighter;
        use gpui_kit::{Hsla, rgb};

        const CODE: &str = r##"#include "net/Session.h"
#define MAX_USER 100
enum class ZoneState {
    Idle = 0,
    Running = 1,
};
class GAME_API Session {
public:
    void Send(int id);
    Player* player_;
};
void PacketHandler::OnLogin(const CS_Login& packet) {
    session_.Send(1001, &packet, sizeof(packet));
    std::memcpy(buffer, data, size);
    auto* self = this;
    const char c = '\0';
    bool ok = true;
    void* p = nullptr;
    DECLARE_PACKET(CS_Move, 1002)
    struct PKT_LOGIN { int id; };
    // 주석
    int count = MAX_USER;
}
"##;

        fn hex(c: u32) -> Hsla {
            rgb(c).into()
        }

        fn close(a: Hsla, b: Hsla) -> bool {
            let (a, b) = (a.to_rgb(), b.to_rgb());
            (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01
        }

        /// `needle`이 처음 나오는 위치의 글자 색.
        fn color_of(
            styles: &[(std::ops::Range<usize>, gpui_kit::HighlightStyle)],
            needle: &str,
        ) -> Option<Hsla> {
            let at = CODE.find(needle).unwrap_or_else(|| panic!("{needle} 없음"));
            styles
                .iter()
                .filter(|(r, _)| r.start <= at && at < r.end)
                .filter_map(|(_, s)| s.color)
                .next_back()
        }

        #[test]
        fn visual_assist_colors() {
            super::super::register_cpp();
            let theme = crate::theme::visual_assist_dark();
            let rope = Rope::from(CODE);
            let mut highlighter = SyntaxHighlighter::new("cpp");
            highlighter.update(None, &rope, None);
            let styles = highlighter.styles(&(0..CODE.len()), &theme);

            let expect = [
                ("#include", 0x9B9B9B, "전처리 지시어"),
                ("\"net/Session.h\"", 0xD69D85, "include 문자열"),
                ("MAX_USER 100", 0xBD63C5, "매크로 정의"),
                ("ZoneState", 0xFFD700, "열거형 이름"),
                ("Idle", 0xB9771E, "열거값"),
                ("Running", 0xB9771E, "열거값"),
                ("Session {", 0xFFD700, "클래스 이름"),
                ("GAME_API", 0xBD63C5, "대문자 매크로"),
                ("void Send", 0x569CD6, "기본 타입"),
                ("Send(int", 0xFF8000, "메서드 선언"),
                ("player_", 0xBDB76B, "멤버 변수"),
                ("OnLogin", 0xFF8000, "클래스 밖 메서드 정의"),
                ("Send(1001", 0xFF8000, "멤버 함수 호출"),
                ("session_.", 0xBDB76B, "변수"),
                ("memcpy", 0xFF8000, "네임스페이스 함수 호출"),
                ("std::", 0xB8D7A3, "네임스페이스"),
                ("auto*", 0x569CD6, "auto"),
                ("this", 0x569CD6, "this"),
                ("'\\0'", 0xD69D85, "문자 리터럴"),
                ("true", 0x569CD6, "true"),
                ("nullptr", 0x569CD6, "nullptr"),
                ("DECLARE_PACKET", 0xBD63C5, "매크로 호출"),
                ("PKT_LOGIN", 0xFFD700, "대문자 구조체 이름은 타입 그대로"),
                ("// 주석", 0x57A64A, "주석"),
                ("1001", 0xB5CEA8, "숫자"),
            ];
            let mut wrong = Vec::new();
            for (needle, want, what) in expect {
                let got = color_of(&styles, needle);
                if !got.is_some_and(|g| close(g, hex(want))) {
                    let got = got.map(|g| {
                        let c = g.to_rgb();
                        format!(
                            "#{:02X}{:02X}{:02X}",
                            (c.r * 255.).round() as u8,
                            (c.g * 255.).round() as u8,
                            (c.b * 255.).round() as u8
                        )
                    });
                    wrong.push(format!("{what} `{needle}`: 기대 #{want:06X}, 실제 {got:?}"));
                }
            }
            assert!(
                wrong.is_empty(),
                "색이 다른 곳 {}개:\n{}",
                wrong.len(),
                wrong.join("\n")
            );
        }
    }
}
