//! Rider New UI(다크)와 비슷한 느낌의 색.
//! JetBrains 테마 파일을 가져온 것이 아니라, 같은 계열로 맞춘 자체 값이다.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, px, rgb};

/// 에디터 바탕, 패널 사이 경계선.
pub const EDITOR_BG: u32 = 0x1e1f22;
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
    });
}
