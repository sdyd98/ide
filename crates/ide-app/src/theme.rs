//! Rider Islands Dark + Visual Assist Dark 기준 색·치수·글꼴 (docs/rider-ui-contract.md 2장).
//!
//! 편집기 글꼴은 앱에 넣은 JetBrains Mono(SIL OFL 1.1, `assets/fonts/`)를 쓰고,
//! 한글 대체 글꼴은 시스템에 `netmarble`이 있으면 우선 사용하며 없으면 OS 기본 한글 글꼴을 쓴다.

use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    App, Background, FontFallbacks, FontFeatures, Global, Hsla, linear_color_stop, linear_gradient,
    px, rgb, rgba,
};

/// 앱에 포함한 JetBrains Mono 정식 글꼴 파일 (SIL OFL 1.1, `assets/fonts/OFL.txt`).
const JETBRAINS_MONO_REGULAR: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_MONO_BOLD: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf");
const JETBRAINS_MONO_ITALIC: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf");
const JETBRAINS_MONO_BOLD_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/JetBrainsMono-BoldItalic.ttf");

/// 편집기 글꼴 이름 (앱 내장 JetBrains Mono).
pub const EDITOR_FONT_FAMILY: &str = "JetBrains Mono";
/// 편집기 글자 크기 (Rider 설정: JetBrains Mono 17).
pub const EDITOR_FONT_SIZE: f32 = 17.;
/// 편집기 줄 높이 (winbox 1080p 100% 실측 29px = JetBrains Mono 17 자연 높이 24px × Rider 줄 간격 1.2).
/// CSS/GPUI의 `relative(1.2)`는 em 크기 기준(20.4px)이라 좁아지므로 실측 줄 높이 29px을 직접 쓴다.
pub const EDITOR_LINE_HEIGHT: f32 = 29.;
/// 오른쪽 여백 안내선 열 위치 (Rider 기준 120열).
pub const EDITOR_RIGHT_MARGIN_COL: usize = 120;

/// 바깥 바탕 (섬 사이 틈, 제목 줄, 상태바, 도구 막대 — `ManyIslandsDark.theme.json`).
pub const CANVAS_BG: u32 = 0x26282c;
/// 섬 바탕 (도구 창, 탭 줄 — `ToolWindow.background`, `EditorTabs.background`).
pub const ISLAND_BG: u32 = 0x191a1c;
/// 도구 창 내부 기본 바탕 (섬 바탕과 같음).
pub const PANEL_BG: u32 = ISLAND_BG;
/// 팝오버·메뉴·알림 배너 등 한 단계 띄운 어두운 바탕.
pub const SURFACE_BG: u32 = 0x2b2d30;
/// 편집기 바탕 (Visual Assist Dark `TEXT`).
pub const EDITOR_BG: u32 = 0x1e1e1e;
/// 구분선 (`*.separatorColor`).
pub const SEAM: u32 = 0x33353b;
/// 마우스 올림 불투명 근사 색 (투명 `#FFFFFF17`을 쓸 수 없는 곳용).
pub const HOVER_BG: u32 = 0x34363c;
/// 선택 배경 (포커스 있음 — `*.selectionBackground`).
pub const SELECTED_BG: u32 = 0x2a4371;
/// 선택 배경 (포커스 없음 — `*.selectionInactiveBackground`).
pub const SELECTED_INACTIVE_BG: u32 = 0x33353b;

/// 활성 탭 바탕·테두리 (`EditorTabs.underlinedTabBackground`).
pub const TAB_ACTIVE_BG: u32 = 0x233558;
pub const TAB_ACTIVE_BORDER: u32 = 0x2e4d89;
/// 비활성 창의 활성 탭 바탕·테두리 (`EditorTabs.inactiveUnderlined*`).
pub const TAB_INACTIVE_WIN_BG: u32 = 0x26282c;
pub const TAB_INACTIVE_WIN_BORDER: u32 = 0x40434a;
/// 안 고른 탭 글자 불투명도 (`EditorTabs.unselectedAlpha`).
pub const TAB_UNSELECTED_ALPHA: f32 = 0.75;

/// 도구 막대 고른 버튼 바탕 (맥·Windows Rider 실제 화면 실측: 회색 둥근 사각 `#3F4144`).
pub const STRIPE_ACTIVE_BG: u32 = 0x3f4144;

/// UI 기본 글자 (`*.foreground`).
pub const TEXT: u32 = 0xd1d3d9;
/// 흐린 글자 (상태바, 위치 경로 — `StatusBar.Widget.foreground`).
pub const MUTED: u32 = 0x9fa2a8;
/// 비활성·약한 보조 글자.
pub const SUBTLE: u32 = 0x6f737a;
/// 단축키 안내 같은 강조 글자.
pub const LINK: u32 = 0x548af7;
pub const ACCENT: u32 = 0x3871e1;

pub const WARNING: u32 = 0xe08855;
pub const WARNING_BG: u32 = 0x3d2e22;
pub const WARNING_BG_HOVER: u32 = 0x4a3727;
/// 빌드 오류(빨강)·경고(노랑) 표시 색 (빌드 창, 편집기 거터·밑줄, 상태바).
pub const BUILD_ERROR: u32 = 0xf75464;
pub const BUILD_ERROR_BG: u32 = 0x3b2328;
pub const BUILD_WARNING: u32 = 0xe5b567;
pub const SUCCESS: u32 = 0x5fb865;
pub const INFO: u32 = 0x548af7;
/// 변경 목록·비교 화면의 삭제/이름 바뀜 표시 색.
pub const DELETED: u32 = 0xd96b6b;
pub const RENAMED: u32 = 0xc77dff;
/// 토글 활성 배경 (Islands Dark 파란 틴트).
pub const TOGGLE_ACTIVE_BG: u32 = 0x233558;

/// Visual Assist Dark 편집기 요소 색 (docs/rider-ui-contract.md 2-4).
pub const EDITOR_TEXT: u32 = 0xdcdcdc;
pub const EDITOR_LINE_NUMBER: u32 = 0x2b91af;
pub const EDITOR_ACTIVE_LINE: u32 = 0x0f0f0f;
pub const EDITOR_SELECTION: u32 = 0x245b82;
/// `gpui-base`가 들여쓰기 안내선을 `border.opacity(0.85)`로 그리므로 `#1E1E1E` 위에서 `#464646`이 나오게 역산한 값(`#4D4D4D`).
pub const EDITOR_INDENT_GUIDE_BORDER: u32 = 0x4d4d4d;
pub const EDITOR_OCCURRENCE_BG: u32 = 0x3c4248;
pub const EDITOR_SEARCH_MATCH_BG: u32 = 0x636668;
pub const EDITOR_FOLD_BORDER: u32 = 0xa9a9a9;
/// 함수 구분선·오른쪽 여백선 1px 색.
pub const EDITOR_RULE: u32 = 0x4d4d4d;

/// 파일·프로젝트 종류별 아이콘 색 (Rider 계열).
pub const ICON_HEADER: u32 = 0xbd63c5;
pub const ICON_SOURCE: u32 = 0x548af7;
pub const ICON_PROJECT: u32 = 0xc77dff;
pub const ICON_OTHER: u32 = 0x9fa2a8;

/// Islands Dark OS별 치수 (docs/rider-ui-contract.md 2-3, 3장 G 실측 표).
/// macOS는 맥 Rider(1920×1080 1배), Windows는 Windows Rider(1080p 100%) 기준.
#[cfg(target_os = "macos")]
pub const TITLE_BAR_H: f32 = 42.;
#[cfg(not(target_os = "macos"))]
pub const TITLE_BAR_H: f32 = 34.;

#[cfg(target_os = "macos")]
pub const TAB_BAR_H: f32 = 40.;
#[cfg(not(target_os = "macos"))]
pub const TAB_BAR_H: f32 = 31.;

#[cfg(target_os = "macos")]
pub const TAB_ITEM_H: f32 = 28.;
#[cfg(not(target_os = "macos"))]
pub const TAB_ITEM_H: f32 = 24.;

#[cfg(target_os = "macos")]
pub const PANEL_HEADER_H: f32 = 40.;
#[cfg(not(target_os = "macos"))]
pub const PANEL_HEADER_H: f32 = 32.;

#[cfg(target_os = "macos")]
pub const STATUS_BAR_H: f32 = 29.;
#[cfg(not(target_os = "macos"))]
pub const STATUS_BAR_H: f32 = 24.;

#[cfg(target_os = "macos")]
pub const STRIPE_W: f32 = 40.;
#[cfg(not(target_os = "macos"))]
pub const STRIPE_W: f32 = 35.;

#[cfg(target_os = "macos")]
pub const STRIPE_BTN_SIZE: f32 = 30.;
#[cfg(not(target_os = "macos"))]
pub const STRIPE_BTN_SIZE: f32 = 27.;

#[cfg(target_os = "macos")]
pub const ISLAND_GAP: f32 = 5.;
#[cfg(not(target_os = "macos"))]
pub const ISLAND_GAP: f32 = 3.;

#[cfg(target_os = "macos")]
pub const ISLAND_RADIUS: f32 = 8.;
#[cfg(not(target_os = "macos"))]
pub const ISLAND_RADIUS: f32 = 7.;

pub const CONTROL_RADIUS: f32 = 8.;

#[cfg(target_os = "macos")]
pub const TREE_ROW_H: f32 = 24.;
#[cfg(not(target_os = "macos"))]
pub const TREE_ROW_H: f32 = 22.;

/// 기본 UI 글자 크기 (Rider New UI 기본 13px).
pub const FONT: f32 = 13.;
/// 보조 UI 글자 크기.
pub const FONT_SMALL: f32 = 12.;

/// Islands Dark 마우스 올림 반투명 색 (`#FFFFFF17`).
pub fn hover_overlay() -> Hsla {
    rgba(0xffffff17).into()
}

/// 두 sRGB 24비트 색을 `ratio`(0.0 = `base`, 1.0 = `tint`) 비율로 섞는다.
pub fn mix_rgb(base: u32, tint: u32, ratio: f32) -> u32 {
    let t = ratio.clamp(0.0, 1.0);
    let blend = |shift: u32| -> u32 {
        let a = ((base >> shift) & 0xff) as f32;
        let b = ((tint >> shift) & 0xff) as f32;
        (a * (1.0 - t) + b * t).round().clamp(0.0, 255.0) as u32
    };
    (blend(16) << 16) | (blend(8) << 8) | blend(0)
}

/// Rider 제목 줄 왼쪽 그라데이션: 프로젝트 칩 색을 바깥 바탕(`CANVAS_BG`)에 은은하게(22%) 섞어
/// 왼쪽 끝에서 시작해 약 1/3 폭(`0.34`)에서 바탕색으로 자연스럽게 사라지게 한다.
pub fn title_bar_project_gradient(chip_color: u32) -> Background {
    let left_tint = mix_rgb(CANVAS_BG, chip_color, 0.22);
    linear_gradient(
        90.,
        linear_color_stop(hsla(left_tint), 0.0),
        linear_color_stop(hsla(CANVAS_BG), 0.34),
    )
}

fn hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// 앱 시작 시 계산해 두는 편집기 한글 대체 글꼴 목록.
struct EditorFontState {
    fallbacks: FontFallbacks,
}

impl Global for EditorFontState {}

/// OS 기본 한글 글꼴 이름.
pub fn os_korean_font_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Apple SD Gothic Neo"
    }
    #[cfg(target_os = "windows")]
    {
        "Malgun Gothic"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "Noto Sans CJK KR"
    }
}

/// 시스템 글꼴 목록에서 `netmarble`(대소문자 무시)을 찾고, 없으면 시스템 한글 글꼴을 뒤에 붙인다.
pub fn resolve_korean_fallback_names(available_fonts: &[String]) -> Vec<String> {
    let mut names = Vec::new();
    // 정확히 "netmarble"이 있으면 최우선, 아니면 "netmarble"로 시작하는 글꼴(예: "netmarble Medium")을 찾는다.
    if let Some(exact) = available_fonts
        .iter()
        .find(|f| f.eq_ignore_ascii_case("netmarble"))
    {
        names.push(exact.clone());
    } else if let Some(prefixed) = available_fonts
        .iter()
        .find(|f| f.to_ascii_lowercase().starts_with("netmarble"))
    {
        names.push(prefixed.clone());
    }
    let os_fallback = os_korean_font_name();
    if !names.iter().any(|n| n.eq_ignore_ascii_case(os_fallback)) {
        names.push(os_fallback.to_string());
    }
    names
}

/// 내장 JetBrains Mono 글꼴을 텍스트 시스템에 등록한다. `theme::apply` 전에 한 번 부른다.
pub fn load_embedded_fonts(cx: &mut App) {
    let fonts = vec![
        Cow::Borrowed(JETBRAINS_MONO_REGULAR),
        Cow::Borrowed(JETBRAINS_MONO_BOLD),
        Cow::Borrowed(JETBRAINS_MONO_ITALIC),
        Cow::Borrowed(JETBRAINS_MONO_BOLD_ITALIC),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("[ide] JetBrains Mono 글꼴 등록 실패: {err}");
    }
}

/// 편집기·비교 화면에 적용할 한글 대체 글꼴 목록.
pub fn editor_font_fallbacks(cx: &App) -> FontFallbacks {
    cx.try_global::<EditorFontState>()
        .map(|s| s.fallbacks.clone())
        .unwrap_or_else(|| FontFallbacks::from_fonts(vec![os_korean_font_name().to_string()]))
}

/// 편집기·비교 화면에서 `->`, `!=`, `==` 등의 글꼴 합자(ligature)를 끈다.
/// macOS CoreText와 Windows DirectWrite 모두 `calt=0`·`liga=0`·`dlig=0`을 적용해야 꺼진다.
pub fn editor_no_ligatures() -> FontFeatures {
    FontFeatures(Arc::new(vec![
        ("calt".into(), 0),
        ("liga".into(), 0),
        ("dlig".into(), 0),
    ]))
}

/// `gpui-component` 테마를 Islands Dark + Visual Assist Dark로 맞춘다.
///
/// `Theme::global_mut`이 아니라 `Theme::update`를 쓴다. 그래야 라이브러리 안의 두 번째 색 사본(tokens)과
/// 기반 계층 투영까지 함께 갱신된다.
pub fn apply(cx: &mut App) {
    let available = cx.text_system().all_font_names();
    let fallback_names = resolve_korean_fallback_names(&available);
    cx.set_global(EditorFontState {
        fallbacks: FontFallbacks::from_fonts(fallback_names),
    });

    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        // 라이브러리는 이 값을 rem 크기로 쓴다. 간격(p_3, gap_2 등)도 같은 비율로 촘촘해진다.
        theme.font_size = px(FONT);
        theme.mono_font_family = EDITOR_FONT_FAMILY.into();
        theme.mono_font_size = px(EDITOR_FONT_SIZE);
        let c = &mut theme.colors;
        c.background = hsla(CANVAS_BG);
        c.foreground = hsla(TEXT);
        c.muted_foreground = hsla(MUTED);
        c.selection = hsla(EDITOR_SELECTION);
        // `gpui-base` 편집기의 들여쓰기 안내선은 `border.opacity(0.85)`로 그려져 `#1E1E1E` 위에서 `#464646`이 된다.
        c.border = hsla(EDITOR_INDENT_GUIDE_BORDER);
        c.title_bar = hsla(CANVAS_BG);
        c.title_bar_border = hsla(CANVAS_BG);
        c.sidebar = hsla(ISLAND_BG);
        c.tab_bar = hsla(ISLAND_BG);
        c.popover = hsla(SURFACE_BG);
        c.list_active = hsla(SELECTED_BG);
        c.accent = hsla(HOVER_BG);
        c.secondary = hsla(ISLAND_BG);
        c.secondary_hover = hsla(HOVER_BG);
        c.secondary_active = hsla(SELECTED_BG);
        c.primary = hsla(ACCENT);
        theme.highlight_theme = Arc::new(visual_assist_dark());
    });
}

/// 코드 색: Rider "Visual Assist Dark" 기준 (docs/rider-ui-contract.md 2-4).
///
/// | 대상 | 색 |
/// | :-- | :-- |
/// | 클래스·구조체·타입 | 금색 `#FFD700` |
/// | 네임스페이스 (`title` 슬롯) | 연두 `#B8D7A3` |
/// | 열거값 (`variant` 슬롯) | 주황 갈색 `#B9771E` |
/// | 함수·메서드 | 주황 `#FF8000` |
/// | 변수·멤버 변수 | 카키 `#BDB76B` |
/// | 매크로·대문자 상수 | 보라 `#BD63C5` |
/// | 키워드 | 파랑 `#569CD6` |
/// | 전처리 지시어 | 회색 `#9B9B9B` |
/// | 문자열 / 숫자 / 주석 | `#D69D85` / `#B5CEA8` / `#57A64A` |
/// | 줄 번호 / 현재 줄 / 선택 | `#2B91AF` / `#0F0F0F` / `#245B82` |
pub fn visual_assist_dark() -> HighlightTheme {
    let editor_bg = format!("#{EDITOR_BG:06X}");
    let editor_fg = format!("#{EDITOR_TEXT:06X}");
    let active_line = format!("#{EDITOR_ACTIVE_LINE:06X}");
    let line_number = format!("#{EDITOR_LINE_NUMBER:06X}");
    let theme = serde_json::json!({
        "name": "Visual Assist Dark",
        "appearance": "dark",
        "style": {
            "editor.background": editor_bg,
            "editor.foreground": editor_fg,
            "editor.active_line.background": active_line,
            "editor.line_number": line_number,
            "editor.active_line_number": line_number,
            "editor.invisible": "#3B3B3B",
            "syntax": {
                "type": { "color": "#FFD700" },
                "constructor": { "color": "#FFD700" },
                "enum": { "color": "#FFD700" },
                "title": { "color": "#B8D7A3" },
                "function": { "color": "#FF8000" },
                "variable": { "color": "#BDB76B" },
                "property": { "color": "#BDB76B" },
                "variable.special": { "color": "#569CD6" },
                "constant": { "color": "#BD63C5" },
                "variant": { "color": "#B9771E" },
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
    fn visual_assist_theme_parses_with_rider_colors() {
        let theme = super::visual_assist_dark();
        assert!(theme.style.syntax.function.is_some());
        assert!(theme.style.syntax.type_.is_some());
        assert!(theme.style.syntax.variant.is_some());
        assert!(theme.style.syntax.title.is_some());
        assert!(theme.style.editor_active_line.is_some());
    }

    #[test]
    fn embedded_jetbrains_mono_fonts_are_valid_ttf() {
        for bytes in [
            super::JETBRAINS_MONO_REGULAR,
            super::JETBRAINS_MONO_BOLD,
            super::JETBRAINS_MONO_ITALIC,
            super::JETBRAINS_MONO_BOLD_ITALIC,
        ] {
            // TrueType sfnt 헤더(0x00010000) 확인.
            assert!(bytes.len() > 100_000);
            assert_eq!(&bytes[..4], &[0x00, 0x01, 0x00, 0x00]);
        }
    }

    #[test]
    fn korean_fallback_prefers_netmarble_then_os_font() {
        let with_netmarble = vec![
            "Arial".to_string(),
            "netmarble".to_string(),
            "Consolas".to_string(),
        ];
        assert_eq!(
            super::resolve_korean_fallback_names(&with_netmarble),
            vec![
                "netmarble".to_string(),
                super::os_korean_font_name().to_string()
            ]
        );

        let with_prefixed = vec!["Netmarble Medium".to_string()];
        assert_eq!(
            super::resolve_korean_fallback_names(&with_prefixed),
            vec![
                "Netmarble Medium".to_string(),
                super::os_korean_font_name().to_string()
            ]
        );

        let without_netmarble = vec!["Arial".to_string(), "JetBrains Mono".to_string()];
        assert_eq!(
            super::resolve_korean_fallback_names(&without_netmarble),
            vec![super::os_korean_font_name().to_string()]
        );
    }

    #[test]
    fn editor_ligatures_disable_calt_liga_and_dlig() {
        let features = super::editor_no_ligatures();
        assert_eq!(features.is_calt_enabled(), Some(false));
        let tags = features.tag_value_list();
        assert!(tags.iter().any(|(t, v)| t == "calt" && *v == 0));
        assert!(tags.iter().any(|(t, v)| t == "liga" && *v == 0));
        assert!(tags.iter().any(|(t, v)| t == "dlig" && *v == 0));
    }

    #[test]
    fn title_bar_gradient_blends_chip_color_over_canvas_bg() {
        assert_eq!(
            super::mix_rgb(super::CANVAS_BG, super::ACCENT, 0.0),
            super::CANVAS_BG
        );
        assert_eq!(
            super::mix_rgb(super::CANVAS_BG, super::ACCENT, 1.0),
            super::ACCENT
        );
        let tinted = super::mix_rgb(super::CANVAS_BG, super::ACCENT, 0.22);
        // 파랑 칩(`#3871E1`)을 `#26282C`에 22% 섞으면 파랑 채널이 가장 크게 올라간다.
        assert!((tinted & 0xff) > (super::CANVAS_BG & 0xff));
        assert!(((tinted >> 8) & 0xff) > ((super::CANVAS_BG >> 8) & 0xff));
        let _bg = super::title_bar_project_gradient(super::ACCENT);
    }
}
