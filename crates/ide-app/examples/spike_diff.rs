//! 0.5단계 스파이크: `gpui-component` 비교(diff) 화면과 줄 아래 메모(annotation).
//!
//! 샘플의 PacketHandler.cpp를 "LLM이 고친 것처럼" 바꾼 사본과 비교한다.
//! 줄에 마우스를 올리면 나오는 + 버튼으로 메모를 달 수 있는지 본다 (GitHub PR 인라인 코멘트처럼).
//!
//! 사용: cargo run -p ide-app --example spike_diff [-- --unified]
//! 이 파일은 시험용이라 1단계에서 지운다.

use std::process::Command;

use gpui_kit::component::diff::{
    Diff, DiffAnnotation, DiffFile, DiffLinePosition, DiffMode, DiffSide, DiffState,
};
use gpui_kit::{prelude::*, *};

#[path = "../src/syntax.rs"]
mod syntax;
#[path = "../src/theme.rs"]
#[allow(dead_code)]
mod theme;

const ORIGINAL: &str = "samples/game-server/src/net/PacketHandler.cpp";

/// LLM이 고친 것처럼 원본을 바꾼다.
fn llm_edit(original: &str) -> String {
    original
        .replace(
            "    // TODO: 실제 계정 확인. 지금은 이름이 비어 있지 않으면 통과\n    result.result = packet.account[0] != '\\0' ? 0 : 1;",
            "    // 계정 이름과 비밀번호가 모두 있어야 통과\n    const bool hasAccount = packet.account[0] != '\\0';\n    const bool hasPassword = packet.password[0] != '\\0';\n    result.result = (hasAccount && hasPassword) ? 0 : 1;",
        )
        .replace(
            "        // 모르는 패킷: 끊지 않고 무시한다\n        return;",
            "        // 모르는 패킷: 로그를 남기고 무시한다\n        LogUnknownPacket(id);\n        return;",
        )
        .replace(
            "void PacketHandler::Update(float deltaTime) {",
            "void PacketHandler::LogUnknownPacket(PacketId id) {\n    std::fprintf(stderr, \"unknown packet %u\\n\", static_cast<unsigned>(id));\n}\n\nvoid PacketHandler::Update(float deltaTime) {",
        )
}

/// `git diff --no-index`로 원본과 사본의 패치를 만든다. 경로는 저장소 기준 이름으로 바꾼다.
fn make_patch() -> String {
    let original = std::fs::read_to_string(ORIGINAL).expect("샘플 파일 읽기 실패");
    let dir = std::env::temp_dir().join(format!("ide-spike-diff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.cpp");
    let new = dir.join("new.cpp");
    std::fs::write(&old, &original).unwrap();
    std::fs::write(&new, llm_edit(&original)).unwrap();
    let out = Command::new("git")
        .args(["diff", "--no-index", "--no-color"])
        .arg(&old)
        .arg(&new)
        .output()
        .expect("git 실행 실패");
    let _ = std::fs::remove_dir_all(&dir);
    let patch = String::from_utf8_lossy(&out.stdout).into_owned();
    let (old_s, new_s) = (old.to_string_lossy(), new.to_string_lossy());
    patch
        .replace(&format!("a{old_s}"), "a/src/net/PacketHandler.cpp")
        .replace(&format!("b{new_s}"), "b/src/net/PacketHandler.cpp")
}

struct Note {
    id: usize,
    position: DiffLinePosition,
    lines: String,
}

struct Spike {
    state: Entity<DiffState>,
    notes: Vec<Note>,
}

impl Render for Spike {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let annotations: Vec<DiffAnnotation> = self
            .notes
            .iter()
            .map(|n| DiffAnnotation::line(("note", n.id), n.position.clone()))
            .collect();
        let texts: Vec<(usize, String)> = self
            .notes
            .iter()
            .map(|n| {
                (
                    n.id,
                    format!(
                        "지시 #{} ({}): 이 부분을 이렇게 고쳐 줘 (예시 문구)",
                        n.id, n.lines
                    ),
                )
            })
            .collect();
        let this = cx.entity().downgrade();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1e1f22))
            .text_color(rgb(0xdfe1e5))
            .child(
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .bg(rgb(0x2b2d30))
                    .text_size(px(12.))
                    .child(format!(
                        "LLM이 바꾼 PacketHandler.cpp · 메모 {}개 · 줄에 마우스를 올리고 + 를 누르면 메모 추가",
                        self.notes.len()
                    )),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Diff::new(&self.state)
                        .line_number(true)
                        .syntax_highlight(true)
                        .annotations(annotations)
                        .render_annotation(move |annotation, _, _| {
                            let text = texts
                                .iter()
                                .find(|(id, _)| ElementId::from(("note", *id)) == *annotation.id())
                                .map(|(_, t)| t.clone())
                                .unwrap_or_default();
                            div()
                                .m_1()
                                .px_3()
                                .py_2()
                                .rounded(px(6.))
                                .bg(rgb(0x2b2d30))
                                .border_1()
                                .border_color(rgb(0x3574f0))
                                .text_size(px(12.))
                                .child(text)
                        })
                        .on_add_annotation(move |range, _, cx| {
                            let position =
                                DiffLinePosition::new(range.path().clone(), range.end_side(), range.end());
                            let lines = if range.start() == range.end() {
                                format!("{}줄", range.end())
                            } else {
                                format!("{}~{}줄", range.start(), range.end())
                            };
                            eprintln!("[spike] 메모 추가: {lines} ({:?})", range.end_side());
                            let _ = this.update(cx, |view, cx| {
                                let id = view.notes.len() + 1;
                                view.notes.push(Note { id, position, lines });
                                cx.notify();
                            });
                        }),
                ),
            )
    }
}

fn main() {
    let unified = std::env::args().any(|a| a == "--unified");
    syntax::register_cpp();
    let patch = make_patch();
    let files = DiffFile::parse(&patch).expect("패치 해석 실패");
    eprintln!(
        "[spike] 패치 {}줄, 파일 {}개",
        patch.lines().count(),
        files.len()
    );

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            theme::apply(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1300.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            let mode = if unified {
                DiffMode::Unified
            } else {
                DiffMode::Split
            };
            gpui_kit::open_window(options, cx, move |_, cx| {
                let state = cx.new(|cx| DiffState::new(files, cx).with_mode(mode));
                // 처음부터 메모 하나를 달아 둔다 (화면에 어떻게 보이는지 확인용).
                let first = Note {
                    id: 1,
                    position: DiffLinePosition::new(
                        "src/net/PacketHandler.cpp",
                        DiffSide::Modified,
                        45,
                    ),
                    lines: "45줄".into(),
                };
                cx.new(|_| Spike {
                    state,
                    notes: vec![first],
                })
            })
            .expect("창을 열지 못함");
            cx.activate(true);
        });
}
