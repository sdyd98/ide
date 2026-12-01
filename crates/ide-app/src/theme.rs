//! Rider New UI(다크)와 비슷한 느낌의 색.
//! JetBrains 테마 파일을 가져온 것이 아니라, 같은 계열로 맞춘 자체 값이다.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, rgb};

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
pub const SUCCESS: u32 = 0x5fb865;
pub const INFO: u32 = 0x548af7;

fn hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// `gpui-component` 테마를 다크로 바꾸고, 기본 색을 위 값에 맞춘다.
/// (스크롤바, 입력창 같은 라이브러리 위젯도 같은 느낌이 되게)
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.colors.background = hsla(EDITOR_BG);
    theme.colors.foreground = hsla(TEXT);
    theme.colors.muted_foreground = hsla(MUTED);
    theme.colors.border = hsla(SEAM);
    theme.colors.title_bar = hsla(PANEL_BG);
    theme.colors.sidebar = hsla(PANEL_BG);
    theme.colors.tab_bar = hsla(PANEL_BG);
    theme.colors.list_active = hsla(SELECTED_BG);
    theme.colors.accent = hsla(HOVER_BG);
    theme.colors.primary = hsla(ACCENT);
}
