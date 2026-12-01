//! Rider New UI(다크)와 비슷한 느낌의 색.
//! JetBrains 테마 파일을 가져온 것이 아니라, 같은 계열로 맞춘 자체 값이다.

use std::sync::Arc;

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, px, rgb};

/// 에디터 바탕. 코드 색(Visual Assist / Visual Studio 다크)의 바탕과 같게 맞춰, 빈 화면과 파일을 연 화면의 밝기를 같게 한다.
pub const EDITOR_BG: u32 = 0x1e1e1e;
/// 도구 창, 툴바, 상태바 바탕.
pub const PANEL_BG: u32 = 0x2b2d30;
/// 패널과 패널 사이 1px 선.
pub const SEAM: u32 = 0x1e1f22;
pub const HOVER_BG: u32 = 0x393b40;
/// 선택된 도구 창 막대 버튼.
pub const SELECTED_BG: u32 = 0x43454a;

pub const TEXT: u32 = 0xdfe1e5;
pub const MUTED: u32 = 0x868a91;
pub const SUBTLE: u32 = 0x6f737a;
/// 단축키 안내 같은 강조 글자.
pub const LINK: u32 = 0x548af7;
pub const ACCENT: u32 = 0x3574f0;

pub const WARNING: u32 = 0xe08855;
pub const WARNING_BG: u32 = 0x3d2e22;
pub const WARNING_BG_HOVER: u32 = 0x4a3727;
pub const SUCCESS: u32 = 0x5fb865;
pub const INFO: u32 = 0x548af7;
/// 변경 목록·비교 화면의 삭제/이름 바뀜 표시 색.
pub const DELETED: u32 = 0xd96b6b;
pub const RENAMED: u32 = 0xc77dff;
/// 토글 활성 배경( Rider 다크 계열 파란 틴트 ).
pub const TOGGLE_ACTIVE_BG: u32 = 0x2d3f5e;

/// 기본 글자 크기 (Rider New UI 기본 UI 글꼴 13px).
pub const FONT: f32 = 13.;
/// 보조 글자 크기.
pub const FONT_SMALL: f32 = 12.;

fn hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// `gpui-component` 테마를 다크로 바꾸고, 기본 색과 글자 크기를 위 값에 맞춘다.
/// (스크롤바, 입력창, 창 버튼 같은 라이브러리 위젯도 같은 느낌이 되게)
///
/// `Theme::global_mut`이 아니라 `Theme::update`를 쓴다. 그래야 라이브러리 안의 두 번째 색 사본(tokens)과
/// 기반 계층 투영까지 함께 갱신된다.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        // 라이브러리는 이 값을 rem 크기로 쓴다. 간격(p_3, gap_2 등)도 같은 비율로 촘촘해진다.
        theme.font_size = px(FONT);
        let c = &mut theme.colors;
        c.background = hsla(EDITOR_BG);
        c.foreground = hsla(TEXT);
        c.muted_foreground = hsla(MUTED);
        c.border = hsla(SEAM);
        c.title_bar = hsla(PANEL_BG);
        c.title_bar_border = hsla(SEAM);
        c.sidebar = hsla(PANEL_BG);
        c.tab_bar = hsla(PANEL_BG);
        c.popover = hsla(PANEL_BG);
        c.list_active = hsla(SELECTED_BG);
        c.accent = hsla(HOVER_BG);
        c.secondary = hsla(PANEL_BG);
        c.secondary_hover = hsla(HOVER_BG);
        c.secondary_active = hsla(SELECTED_BG);
        c.primary = hsla(ACCENT);
        theme.highlight_theme = Arc::new(visual_assist_dark());
    });
}

/// 코드 색: Visual Assist(Visual Studio 다크) 느낌 (사용자 결정).
///
/// Visual Assist 자체 기본값은 공식 문서에 숫자로 나와 있지 않아서, Visual Assist를 본뜬 공개 테마
/// (github.com/artem-ogre/visual-assist-theme-qtcreator, `visual-assist-enhanced-syntax.xml`)의 값을 쓰고,
/// 바탕·일반 글자·줄 번호는 Visual Studio 다크 값을 쓴다.
///
/// | 대상 | 색 |
/// | :-- | :-- |
/// | 클래스·구조체·타입·네임스페이스 | 금색 `#FFD700` |
/// | 함수·메서드 | 주황 `#FF8000` |
/// | 변수·멤버 변수 | 카키 `#BDB76B` |
/// | 매크로·대문자 상수 | 보라 `#BD63C5` |
/// | 키워드 | 파랑 `#569CD6` |
/// | 전처리 지시어 | 회색 `#9B9B9B` |
/// | 문자열 / 숫자 / 주석 | `#D69D85` / `#B5CEA8` / `#57A64A` |
///
/// 한계: tree-sitter는 의미 분석을 하지 않아서 매개변수와 지역 변수, 멤버 변수를 Visual Assist만큼
/// 나눠 칠하지 못한다. 더 정확한 색은 clangd 의미 토큰(6단계)으로 보강할 수 있다.
pub fn visual_assist_dark() -> HighlightTheme {
    let theme = serde_json::json!({
        "name": "Visual Assist Dark",
        "appearance": "dark",
        "style": {
            "editor.background": "#1E1E1E",
            "editor.foreground": "#DCDCDC",
            "editor.active_line.background": "#FFFFFF0A",
            "editor.line_number": "#2B91AF",
            "editor.active_line_number": "#DCDCDC",
            "editor.invisible": "#3B3B3B",
            "syntax": {
                "type": { "color": "#FFD700" },
                "constructor": { "color": "#FFD700" },
                "enum": { "color": "#FFD700" },
                "function": { "color": "#FF8000" },
                "variable": { "color": "#BDB76B" },
                "property": { "color": "#BDB76B" },
                "variable.special": { "color": "#569CD6" },
                "constant": { "color": "#BD63C5" },
                "variant": { "color": "#BD63C5" },
                "keyword": { "color": "#569CD6" },
                "boolean": { "color": "#569CD6" },
                "preproc": { "color": "#9B9B9B" },
                "string": { "color": "#D69D85" },
                "string.escape": { "color": "#FFD68F" },
                "number": { "color": "#B5CEA8" },
                "comment": { "color": "#57A64A" },
                "comment.doc": { "color": "#608B4E" },
                "operator": { "color": "#B4B4B4" },
                "punctuation": { "color": "#B4B4B4" },
                "punctuation.bracket": { "color": "#B4B4B4" },
                "punctuation.delimiter": { "color": "#B4B4B4" },
                "label": { "color": "#C8C8C8" },
                "attribute": { "color": "#9B9B9B" }
            }
        }
    });
    serde_json::from_value(theme).expect("Visual Assist 색 설정이 잘못됨")
}

#[cfg(test)]
mod tests {
    #[test]
    fn visual_assist_theme_parses() {
        let theme = super::visual_assist_dark();
        assert!(theme.style.syntax.function.is_some());
        assert!(theme.style.syntax.type_.is_some());
    }
}
