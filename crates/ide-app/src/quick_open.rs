//! Rider 스타일 빠른 파일 열기 / 어디서나 검색 / 최근 파일 팝업 (`Entity<QuickOpenModal>`).
//!
//! - `⇧ 두 번` / `Shift 두 번`: 어디서나 검색 (1단계에서는 파일 검색)
//! - `⇧⌘T` / `Ctrl+Shift+T`: 파일로 이동 (`FileIndex::search`)
//! - `⌘,` / `Ctrl+,`: 최근 파일 목록

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{prelude::*, *};
use ide_core::project::FileIndex;

use crate::keymap::{self, ShortcutId};
use crate::theme::*;

const RESULT_LIMIT: usize = 50;

/// 팝업 모드.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickOpenMode {
    SearchEverywhere,
    GoToFile,
    RecentFiles,
}

impl QuickOpenMode {
    fn title(self) -> &'static str {
        match self {
            QuickOpenMode::SearchEverywhere => "어디서나 검색",
            QuickOpenMode::GoToFile => "파일로 이동",
            QuickOpenMode::RecentFiles => "최근 파일",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            QuickOpenMode::SearchEverywhere => "파일 이름 검색 (1단계는 파일만 지원)…",
            QuickOpenMode::GoToFile => "파일 경로 또는 이름 입력…",
            QuickOpenMode::RecentFiles => "최근 연 파일 거르기…",
        }
    }
}

/// 팝업에서 워크벤치로 알리는 이벤트.
pub enum QuickOpenEvent {
    SelectFile(PathBuf),
    Close,
}

#[derive(Debug, Clone)]
struct QuickOpenItem {
    full_path: PathBuf,
    /// 상대 경로 표시 문자열 (`/` 구분자).
    display_path: String,
    /// `display_path` 기준 강조할 char 인덱스(오름차순).
    indices: Vec<usize>,
}

/// 화면 중앙 상단에 떠 있는 검색 팝업.
pub struct QuickOpenModal {
    mode: QuickOpenMode,
    input: Entity<InputState>,
    project_root: Option<PathBuf>,
    index: Option<Arc<FileIndex>>,
    indexing: bool,
    recent_files: Vec<PathBuf>,
    results: Vec<QuickOpenItem>,
    selected: usize,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<QuickOpenEvent> for QuickOpenModal {}

impl QuickOpenModal {
    pub fn new(
        mode: QuickOpenMode,
        project_root: Option<PathBuf>,
        index: Option<Arc<FileIndex>>,
        indexing: bool,
        recent_files: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(mode.placeholder()));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.refresh_results(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.confirm_selected(cx);
                }
                _ => {}
            },
        );

        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);

        let mut modal = Self {
            mode,
            input,
            project_root,
            index,
            indexing,
            recent_files,
            results: Vec::new(),
            selected: 0,
            _subscriptions: vec![sub],
        };
        modal.refresh_results(cx);
        modal
    }

    /// 현재 모드를 돌려준다 (같은 단축키를 다시 누르면 닫는 토글에 사용).
    pub fn mode(&self) -> QuickOpenMode {
        self.mode
    }

    /// 현재 검색 입력창이 IME 조합 중인지 확인한다.
    pub fn is_composing(&self, cx: &App) -> bool {
        self.input.read(cx).is_composing()
    }

    /// 백그라운드 `scan_files`가 끝나면 색인을 주입하고 결과를 즉시 갱신한다.
    pub fn set_index(&mut self, index: Arc<FileIndex>, cx: &mut Context<Self>) {
        self.index = Some(index);
        self.indexing = false;
        self.refresh_results(cx);
        cx.notify();
    }

    fn refresh_results(&mut self, cx: &App) {
        let query = self.input.read(cx).value().to_string();
        self.results = match self.mode {
            QuickOpenMode::RecentFiles => {
                filter_recent_files(&self.recent_files, self.project_root.as_deref(), &query)
            }
            QuickOpenMode::SearchEverywhere | QuickOpenMode::GoToFile => {
                match (&self.index, &self.project_root) {
                    (Some(index), Some(root)) => index
                        .search(&query, RESULT_LIMIT)
                        .into_iter()
                        .map(|m| {
                            let full_path = if m.path.is_absolute() {
                                m.path.clone()
                            } else {
                                root.join(&m.path)
                            };
                            let display_path = m.path.to_string_lossy().replace('\\', "/");
                            QuickOpenItem {
                                full_path,
                                display_path,
                                indices: m.indices,
                            }
                        })
                        .collect(),
                    _ => Vec::new(),
                }
            }
        };
        self.selected = 0;
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.results.len();
        if len == 0 {
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
        self.selected = next;
        cx.notify();
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(item) = self.results.get(self.selected) {
            cx.emit(QuickOpenEvent::SelectFile(item.full_path.clone()));
        }
    }

    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // IME 조합 중에는 Esc/방향키를 입력기에 넘긴다.
        if self.is_composing(cx) {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" => {
                self.move_selection(-1, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.move_selection(1, cx);
                cx.stop_propagation();
            }
            "escape" => {
                cx.emit(QuickOpenEvent::Close);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn empty_hint(&self) -> &'static str {
        if self.mode == QuickOpenMode::RecentFiles {
            return "최근 연 파일이 없어요";
        }
        if self.project_root.is_none() {
            return "먼저 프로젝트 폴더를 열어 주세요";
        }
        if self.indexing && self.index.is_none() {
            return "프로젝트 파일을 색인하는 중…";
        }
        "일치하는 파일이 없어요"
    }
}

impl Render for QuickOpenModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode_badge = match self.mode {
            QuickOpenMode::SearchEverywhere => keymap::display(ShortcutId::SearchEverywhere),
            QuickOpenMode::GoToFile => keymap::display(ShortcutId::GoToFile),
            QuickOpenMode::RecentFiles => keymap::display(ShortcutId::RecentFiles),
        };

        // 반투명 배경(바깥 클릭 시 닫힘) + 중앙 상단 Rider 팝업 카드.
        div()
            .id("quick-open-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000066))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.))
            // 자식 Input이 up/down 액션을 가로채기 전에 캡처 단계에서 처리한다.
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.emit(QuickOpenEvent::Close);
                }),
            )
            .child(
                div()
                    .id("quick-open-card")
                    .w(px(620.))
                    .max_h(px(460.))
                    .bg(rgb(PANEL_BG))
                    .border_1()
                    .border_color(rgb(SELECTED_BG))
                    .rounded(px(8.))
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    // 카드 안쪽 클릭이 바깥 닫기로 전파되지 않게 막는다.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child(self.mode.title()),
                            )
                            .when(self.indexing, |d| {
                                d.child(
                                    div()
                                        .text_size(px(FONT_SMALL))
                                        .text_color(rgb(MUTED))
                                        .child("색인 중…"),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(px(FONT_SMALL))
                                    .text_color(rgb(SUBTLE))
                                    .child(mode_badge),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Search).size_4().text_color(rgb(MUTED)))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.input).appearance(false).bordered(false),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("quick-open-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .py_1()
                            .child(if self.results.is_empty() {
                                div()
                                    .px_4()
                                    .py_6()
                                    .flex()
                                    .justify_center()
                                    .text_color(rgb(MUTED))
                                    .child(self.empty_hint())
                            } else {
                                div().flex().flex_col().children(
                                    self.results.iter().enumerate().map(|(ix, item)| {
                                        let is_selected = ix == self.selected;
                                        let path = item.full_path.clone();
                                        let spans = split_highlighted_spans(
                                            &item.display_path,
                                            &item.indices,
                                        );
                                        div()
                                            .id(("quick-open-row", ix))
                                            .h(px(28.))
                                            .mx_1()
                                            .px_2p5()
                                            .rounded(px(4.))
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .cursor_pointer()
                                            .when(is_selected, |d| d.bg(rgb(SELECTED_BG)))
                                            .when(!is_selected, |d| {
                                                d.hover(|s| s.bg(rgb(HOVER_BG)))
                                            })
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.emit(QuickOpenEvent::SelectFile(path.clone()));
                                            }))
                                            .child(
                                                Icon::new(IconName::FileCode)
                                                    .size_3p5()
                                                    .text_color(rgb(MUTED)),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .flex()
                                                    .items_center()
                                                    .children(spans.into_iter().map(
                                                        |(text, matched)| {
                                                            div()
                                                                .when(matched, |d| {
                                                                    d.text_color(rgb(LINK))
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                })
                                                                .when(!matched, |d| {
                                                                    d.text_color(rgb(TEXT))
                                                                })
                                                                .child(text)
                                                        },
                                                    )),
                                            )
                                    }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_3()
                            .py_1()
                            .border_t_1()
                            .border_color(rgb(SEAM))
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_size(px(11.))
                            .text_color(rgb(SUBTLE))
                            .child("↑↓ 이동")
                            .child("Enter 열기")
                            .child("Esc 닫기"),
                    ),
            )
    }
}

/// 상대 경로 문자열을 `indices`(char 위치)에 따라 (조각, 강조 여부) 쌍으로 나눈다.
fn split_highlighted_spans(text: &str, indices: &[usize]) -> Vec<(String, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    if indices.is_empty() {
        return vec![(text.to_string(), false)];
    }

    let mut out = Vec::new();
    let mut buf = String::new();
    let mut cur_matched = false;
    let mut idx_pos = 0usize;

    for (char_ix, ch) in text.chars().enumerate() {
        while idx_pos < indices.len() && indices[idx_pos] < char_ix {
            idx_pos += 1;
        }
        let matched = idx_pos < indices.len() && indices[idx_pos] == char_ix;
        if matched != cur_matched && !buf.is_empty() {
            out.push((std::mem::take(&mut buf), cur_matched));
        }
        cur_matched = matched;
        buf.push(ch);
    }
    if !buf.is_empty() {
        out.push((buf, cur_matched));
    }
    out
}

/// 최근 연 파일 목록을 대소문자 무시 부분 일치로 거른다.
fn filter_recent_files(
    recent: &[PathBuf],
    project_root: Option<&Path>,
    query: &str,
) -> Vec<QuickOpenItem> {
    let q: Vec<char> = query.trim().to_lowercase().chars().collect();
    recent
        .iter()
        .filter_map(|full| {
            let display_path = match project_root.and_then(|r| full.strip_prefix(r).ok()) {
                Some(rel) => rel.to_string_lossy().replace('\\', "/"),
                None => full.to_string_lossy().replace('\\', "/"),
            };
            if q.is_empty() {
                return Some(QuickOpenItem {
                    full_path: full.clone(),
                    display_path,
                    indices: Vec::new(),
                });
            }
            let lower_chars: Vec<char> = display_path.to_lowercase().chars().collect();
            let mut indices = Vec::with_capacity(q.len());
            let mut search_from = 0;
            for &qc in &q {
                let found = lower_chars[search_from..]
                    .iter()
                    .position(|&c| c == qc)
                    .map(|off| search_from + off)?;
                indices.push(found);
                search_from = found + 1;
            }
            Some(QuickOpenItem {
                full_path: full.clone(),
                display_path,
                indices,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{filter_recent_files, split_highlighted_spans};

    #[test]
    fn splits_korean_and_ascii_highlight_spans() {
        let spans = split_highlighted_spans("src/한글/Session.cpp", &[4, 5, 7, 10]);
        assert_eq!(
            spans,
            vec![
                ("src/".into(), false),
                ("한글".into(), true),
                ("/".into(), false),
                ("S".into(), true),
                ("es".into(), false),
                ("s".into(), true),
                ("ion.cpp".into(), false),
            ]
        );
        // 빈 인덱스나 범위 초과 인덱스가 와도 안전해야 한다.
        assert_eq!(
            split_highlighted_spans("abc", &[99]),
            vec![("abc".into(), false)]
        );
    }

    #[test]
    fn filters_recent_files_by_subsequence() {
        let root = Path::new("/proj");
        let recent = vec![
            root.join("src/net/Session.cpp"),
            root.join("src/game/Player.h"),
        ];
        let items = filter_recent_files(&recent, Some(root), "snc");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].display_path, "src/net/Session.cpp");
        assert_eq!(items[0].indices.len(), 3);
    }
}
