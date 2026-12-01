# 공용 작업 규칙 (Claude, Antigravity 공통)

## 먼저 읽을 것
- `docs/plan.md` — 유일한 계획서
- `docs/decisions.md` — 정해진 것 (바꾸려면 사용자 확인 후 여기에 기록)
- `docs/handoff.md` — 지난 작업자가 남긴 "한 일 / 다음 할 일 / 질문"

## 구조
- `crates/ide-app` — 화면 (GPUI). 바이너리 이름 `ide`.
- `crates/ide-core` — 화면과 무관한 엔진. **GPUI 의존 금지.**
- `crates/herdr-client` — herdr API 연결. **GPUI 의존 금지.**
- `fixtures/` — 테스트 샘플. 개인 정보(실제 경로, 이메일, 세션 ID) 넣지 말 것.

## 규칙
- GPUI는 `gpui-kit`(=0.12.0)으로만 쓴다. crates.io `gpui` 크레이트를 추가하지 않는다.
- GPUI의 `observe_keystrokes`·`subscribe`·`observe` 콜백 안에서는 첫 인자(`this`)를 쓰고 `WeakEntity::update`로 자기 자신을 다시 빌리지 않는다.
- 블로킹 I/O(파일, 소켓, git, 빌드)는 UI 스레드에서 하지 않는다.
- macOS와 Windows가 둘 다 1급이다. OS별 코드는 `cfg`로 나누고, 화면 밖 크레이트는 Windows 대상 검사도 통과시킨다.
- 코드 주석과 문서는 한국어. 화면 문구도 한국어.
- 같은 크레이트를 두 에이전트가 동시에 고치지 않는다. 각자 브랜치에서 작업한다.
- 다른 에이전트에게 직접 메시지를 보내는 건 사용자가 원할 때만. 평소엔 `docs/handoff.md`.

## 넘기기 전 확인
```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
# herdr-client의 Windows 검사 (macOS에서; 처음 한 번 rustup target add x86_64-pc-windows-msvc)
cargo clippy -p herdr-client --all-targets --target x86_64-pc-windows-msvc -- -D warnings
# ide-core와 ide-app은 C 코드(tree-sitter)가 들어 있어 macOS에서 Windows용으로 미리 컴파일할 수 없다.
# Windows PC나 CI(Windows)에서 확인한다.
```
화면을 바꿨으면 `cargo run -p ide-app`으로 직접 띄워 확인한다.
