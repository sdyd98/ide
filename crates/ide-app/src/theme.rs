use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    App, Background, FontFallbacks, FontFeatures, Global, Hsla, linear_color_stop, linear_gradient,
    px, rgb, rgba,
};

const JETBRAINS_MONO_REGULAR: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_MONO_BOLD: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf");
const JETBRAINS_MONO_ITALIC: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf");
const JETBRAINS_MONO_BOLD_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/JetBrainsMono-BoldItalic.ttf");

pub const EDITOR_FONT_FAMILY: &str = "JetBrains Mono";
pub const EDITOR_FONT_SIZE: f32 = 17.;
pub const EDITOR_LINE_HEIGHT: f32 = 29.;
pub const EDITOR_RIGHT_MARGIN_COL: usize = 120;

pub const CANVAS_BG: u32 = 0x26282c;
pub const ISLAND_BG: u32 = 0x191a1c;
pub const PANEL_BG: u32 = ISLAND_BG;
pub const SURFACE_BG: u32 = 0x2b2d30;
pub const EDITOR_BG: u32 = 0x1e1e1e;
pub const SEAM: u32 = 0x33353b;
pub const HOVER_BG: u32 = 0x34363c;
pub const SELECTED_BG: u32 = 0x2a4371;
pub const SELECTED_INACTIVE_BG: u32 = 0x33353b;

pub const TAB_ACTIVE_BG: u32 = 0x233558;
pub const TAB_ACTIVE_BORDER: u32 = 0x2e4d89;
pub const TAB_INACTIVE_WIN_BG: u32 = 0x26282c;
pub const TAB_INACTIVE_WIN_BORDER: u32 = 0x40434a;
pub const TAB_UNSELECTED_ALPHA: f32 = 0.75;

pub const STRIPE_ACTIVE_BG: u32 = 0x3f4144;

pub const TEXT: u32 = 0xd1d3d9;
pub const MUTED: u32 = 0x9fa2a8;
pub const SUBTLE: u32 = 0x6f737a;
pub const LINK: u32 = 0x548af7;
pub const ACCENT: u32 = 0x3871e1;

pub const WARNING: u32 = 0xe08855;
pub const WARNING_BG: u32 = 0x3d2e22;
pub const WARNING_BG_HOVER: u32 = 0x4a3727;
pub const BUILD_ERROR: u32 = 0xf75464;
pub const BUILD_ERROR_BG: u32 = 0x3b2328;
pub const BUILD_WARNING: u32 = 0xe5b567;
pub const SUCCESS: u32 = 0x5fb865;
pub const INFO: u32 = 0x548af7;
pub const DELETED: u32 = 0xd96b6b;
pub const RENAMED: u32 = 0xc77dff;
pub const TOGGLE_ACTIVE_BG: u32 = 0x233558;

pub const EDITOR_TEXT: u32 = 0xdcdcdc;
pub const EDITOR_LINE_NUMBER: u32 = 0x2b91af;
pub const EDITOR_ACTIVE_LINE: u32 = 0x0f0f0f;
pub const EDITOR_SELECTION: u32 = 0x245b82;
pub const EDITOR_INDENT_GUIDE_BORDER: u32 = 0x4d4d4d;
pub const EDITOR_OCCURRENCE_BG: u32 = 0x3c4248;
pub const EDITOR_SEARCH_MATCH_BG: u32 = 0x636668;
pub const EDITOR_FOLD_BORDER: u32 = 0xa9a9a9;
pub const EDITOR_RULE: u32 = 0x4d4d4d;

pub const ICON_HEADER: u32 = 0xbd63c5;
pub const ICON_SOURCE: u32 = 0x548af7;
pub const ICON_PROJECT: u32 = 0xc77dff;
pub const ICON_OTHER: u32 = 0x9fa2a8;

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

pub const FONT: f32 = 13.;
pub const FONT_SMALL: f32 = 12.;

pub fn hover_overlay() -> Hsla {
    rgba(0xffffff17).into()
}

pub fn mix_rgb(base: u32, tint: u32, ratio: f32) -> u32 {
    let t = ratio.clamp(0.0, 1.0);
    let blend = |shift: u32| -> u32 {
        let a = ((base >> shift) & 0xff) as f32;
        let b = ((tint >> shift) & 0xff) as f32;
        (a * (1.0 - t) + b * t).round().clamp(0.0, 255.0) as u32
    };
    (blend(16) << 16) | (blend(8) << 8) | blend(0)
}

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

struct EditorFontState {
    fallbacks: FontFallbacks,
}

impl Global for EditorFontState {}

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

pub fn resolve_korean_fallback_names(available_fonts: &[String]) -> Vec<String> {
    let mut names = Vec::new();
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

pub fn editor_font_fallbacks(cx: &App) -> FontFallbacks {
    cx.try_global::<EditorFontState>()
        .map(|s| s.fallbacks.clone())
        .unwrap_or_else(|| FontFallbacks::from_fonts(vec![os_korean_font_name().to_string()]))
}

pub fn editor_no_ligatures() -> FontFeatures {
    FontFeatures(Arc::new(vec![
        ("calt".into(), 0),
        ("liga".into(), 0),
        ("dlig".into(), 0),
    ]))
}

pub fn apply(cx: &mut App) {
    let available = cx.text_system().all_font_names();
    let fallback_names = resolve_korean_fallback_names(&available);
    cx.set_global(EditorFontState {
        fallbacks: FontFallbacks::from_fonts(fallback_names),
    });

    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_size = px(FONT);
        theme.mono_font_family = EDITOR_FONT_FAMILY.into();
        theme.mono_font_size = px(EDITOR_FONT_SIZE);
        let c = &mut theme.colors;
        c.background = hsla(CANVAS_BG);
        c.foreground = hsla(TEXT);
        c.muted_foreground = hsla(MUTED);
        c.selection = hsla(EDITOR_SELECTION);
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
        assert!((tinted & 0xff) > (super::CANVAS_BG & 0xff));
        assert!(((tinted >> 8) & 0xff) > ((super::CANVAS_BG >> 8) & 0xff));
        let _bg = super::title_bar_project_gradient(super::ACCENT);
    }
}
