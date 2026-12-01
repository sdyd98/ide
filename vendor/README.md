# vendor — 고쳐 쓰는 외부 크레이트

워크스페이스 `Cargo.toml`의 `[patch.crates-io]`가 crates.io 원본 대신 이 폴더의 사본을 쓰게 한다.
사본은 워크스페이스 검사(fmt, clippy, test) 대상에서 빠져 있다 (`exclude = ["vendor"]`).

## gpui-pre-macos 0.3.15

- 원본: crates.io `gpui-pre-macos` 0.3.15 (Zed `gpui_macos`, Apache-2.0, `LICENSE-APACHE`). `.cargo-ok`와 `Cargo.lock`만 뺐다.
- 바꾼 곳: `src/window.rs`의 `handle_key_event` 안 `is_ime_printable_key` 조건에 `&& !key_down_event.keystroke.modifiers.alt` 한 줄 (주석 "ide 패치"로 표시).
- 이유: 원본은 IME 입력 소스(한글·일본어·중국어)가 켜져 있으면 Ctrl·Fn·Cmd가 없는 글자 키를 단축키보다 입력기에 먼저 보낸다. Option은 빠지지 않아서, 한글 입력 상태에서 편집기에 커서가 있으면 `⌥O`(헤더↔소스), `⌥\`, `⌥3`, `⇧⌥F` 같은 Rider 단축키 대신 글자가 들어갔다.
- 효과: Option 조합은 영문 입력일 때처럼 단축키를 먼저 본다. 단축키가 없는 Option 조합은 그다음 입력기로 가므로 글자 입력은 그대로다. 한글 조합 중(밑줄 글자가 있을 때)에는 원본대로 입력기가 먼저 받는다.
- 확인: 2026-12-01 macOS 한글 2벌식 입력 상태, 실제 창에서 `⌥O`·`⌥\`·`⌥3`·`⇧⌥F` 정상 (`docs/review-stage4-ui-claude.md` 1번).

### gpui-kit 버전을 올릴 때

1. 새 gpui-kit이 쓰는 `gpui-pre-macos` 버전을 `Cargo.lock`에서 확인한다.
2. 그 버전의 원본으로 이 폴더를 다시 만들고 위 한 줄을 다시 넣는다 (원본에 이미 고쳐져 있으면 이 폴더와 `[patch.crates-io]`를 지운다).
