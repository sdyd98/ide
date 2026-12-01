//! 0.5단계 스파이크: `gpui-component` 코드 에디터로 C++ 파일을 열어 본다.
//!
//! 사용:
//!   cargo run -p ide-app --example spike_editor -- <파일>          (CRLF를 LF로 바꿔서 넣음)
//!   cargo run -p ide-app --example spike_editor -- <파일> --raw    (CRLF를 그대로 넣음)
//!
//! 확인할 것: C++ 강조, CP949/BOM 파일, CRLF 처리, 큰 파일(10만 줄) 여는 시간과 스크롤, 한글 입력.
//! 결과는 docs/spike-0.5.md에 적는다. 이 파일은 시험용이라 1단계에서 지운다.

use std::time::Instant;

#[path = "../src/syntax.rs"]
mod syntax;
#[path = "../src/theme.rs"]
#[allow(dead_code)]
mod theme;

use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::{prelude::*, *};

/// 바이트를 글자로 바꾼다. UTF-8 BOM → UTF-8 → CP949 순서로 본다.
fn decode(bytes: &[u8]) -> (String, &'static str) {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return (String::from_utf8_lossy(rest).into_owned(), "UTF-8 BOM");
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_owned(), "UTF-8"),
        Err(_) => {
            // WHATWG의 EUC-KR은 Windows CP949(UHC)를 포함한다.
            let (text, _, had_errors) = encoding_rs::EUC_KR.decode(bytes);
            let label = if had_errors {
                "CP949 (깨진 글자 있음)"
            } else {
                "CP949"
            };
            (text.into_owned(), label)
        }
    }
}

struct Spike {
    editor: Entity<EditorState>,
    info: String,
}

impl Render for Spike {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1e1e1e))
            .text_color(rgb(0xdfe1e5))
            .child(
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .bg(rgb(0x2b2d30))
                    .text_size(px(12.))
                    .child(self.info.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&self.editor).h_full().bordered(false)),
            )
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .unwrap_or_else(|| "samples/game-server/src/net/PacketHandler.cpp".into());
    let rest: Vec<String> = args.collect();
    let raw = rest.iter().any(|a| a == "--raw");
    // --stock: 라이브러리 기본 C++ 규칙 그대로 (비교용)
    if !rest.iter().any(|a| a == "--stock") {
        syntax::register_cpp();
    }

    let started = Instant::now();
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path} 읽기 실패: {e}"));
    let (mut text, encoding) = decode(&bytes);
    let crlf = text.matches("\r\n").count();
    if !raw {
        text = text.replace("\r\n", "\n");
    }
    let lines = text.lines().count();
    let decoded_ms = started.elapsed().as_secs_f64() * 1000.0;
    let info = format!(
        "{path} · {encoding} · {} · {lines}줄 · {} KB · 읽기+변환 {decoded_ms:.1}ms{}",
        if crlf > 0 {
            format!("CRLF {crlf}줄")
        } else {
            "LF".into()
        },
        bytes.len() / 1024,
        if raw { " · CRLF 그대로 넣음" } else { "" }
    );
    eprintln!("[spike] {info}");

    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        theme::apply(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1100.), px(760.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            let built = Instant::now();
            let editor = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("cpp")
                    .line_number(true)
                    .folding(true)
                    .default_value(text)
            });
            let state_ms = built.elapsed().as_secs_f64() * 1000.0;
            // 다음 프레임 두 번을 지나면 첫 화면이 그려진 뒤다.
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| {
                    eprintln!(
                        "[spike] 에디터 상태 생성 {state_ms:.1}ms · 첫 화면까지 {:.1}ms",
                        built.elapsed().as_secs_f64() * 1000.0
                    );
                });
            });
            let focus = editor.focus_handle(cx);
            window.focus(&focus, cx);
            cx.new(|_| Spike { editor, info })
        })
        .expect("창을 열지 못함");
        cx.activate(true);
    });
}
