# ide

LLM이 고치는 게임 서버 C++ 코드를 사람이 **검토하고 탐색하는** 개인용 IDE.
Rust와 GPUI(`gpui-kit`)로 만들고, macOS와 Windows를 똑같이 지원한다.

코딩은 터미널의 LLM 에이전트가 하고,
사람은 이 IDE에서 바뀐 코드를 훑어보고, 따라가 보고, 빌드 결과를 확인한다.
에이전트와는 연결하지 않는다. 지시는 에이전트에게 직접 한다.
자동완성, 디버거, 통합 터미널은 일부러 만들지 않는다.

> 개인 프로젝트라 사용자 한 명의 작업 방식(Rider 단축키·화면, Visual Studio 솔루션)에 맞춰 만든다.
> 범용 IDE가 아니다.

## 할 수 있는 것

| 단계 | 내용 | 상태 |
| :-- | :-- | :-- |
| 1. 코드 보기 | 솔루션(`.sln`)을 골라 열기(시작 폴더·솔루션 자동 결정, 최근 목록), 파일·솔루션 트리(`.sln`/`.vcxproj`/`.filters`), C++ 강조, 빠른 파일 열기, CP949·UTF-16 인코딩, 자동 다시 읽기 | 완료 |
| 2. 변경 보기 | 변경 목록, diff, 검토 기준점, 빌드 파일 짝 검사(`.vcxproj`·`CMakeLists.txt` 누락 경고) | 완료 |
| 4. 탐색 | 심볼 찾기, 정의로 이동, 참조·호출 찾기(기본은 내 코드만), 헤더↔소스 | 완료 |
| 5. 빌드 | Windows MSBuild 빌드(설치된 Visual Studio 자동 인식), 한글·영어 오류 목록과 줄 이동, 멈춤 | 완료 |
| 6. 정밀 탐색 | clangd 연결 (지금 엔진이 먼저 답하고 clangd가 정확한 답으로 교체, Windows는 clangd 받기) | 완료 (사용자 프로젝트 확인 남음) |

자세한 계획은 [`docs/plan.md`](docs/plan.md), 정한 것은 [`docs/decisions.md`](docs/decisions.md).

## 실행

필요한 것

- Rust 1.100 이상 (`rustup`)
- macOS: Xcode Command Line Tools (Xcode 전체는 필요 없음)
- Windows: Visual Studio Build Tools(C++ 데스크톱 개발) + Windows SDK
- (선택) clangd 15 이상: 정밀 탐색에 쓴다. macOS는 Command Line Tools에 들어 있고, Windows는 IDE에서 받을 수 있다.

```sh
# 솔루션 파일이나 폴더를 열어 실행 (인자를 빼면 마지막에 연 것을 다시 연다)
cargo run -p ide-app --release -- <솔루션.sln 또는 폴더>

# 시험용 샘플
cargo run -p ide-app --release -- samples/game-server/GameServer.sln
```

## 구조

| 경로 | 내용 |
| :-- | :-- |
| `crates/ide-app` | 화면 (GPUI). 실행 파일 이름 `ide` |
| `crates/ide-core` | 화면과 무관한 엔진: 솔루션 읽기, git diff, 심볼 색인(tree-sitter), 빌드 실행과 오류 파싱, 인코딩, clangd 연결 |
| `vendor/gpui-pre-macos` | 한글 입력 상태에서 ⌥ 단축키가 먹도록 한 줄 고친 GPUI macOS 사본 ([`vendor/README.md`](vendor/README.md)) |
| `samples/`, `fixtures/` | 시험용 C++ 샘플과 테스트 자료 |
| `docs/` | 계획, 결정, 작업 기록 |

## 만드는 방식

AI 에이전트 두 개가 나눠 만든다. Claude가 엔진(`ide-core`)과 검증을, Antigravity가 화면(`ide-app`)을 맡는다.
공용 규칙은 [`AGENTS.md`](AGENTS.md), 작업을 주고받은 기록은 [`docs/handoff.md`](docs/handoff.md)에 있다.

넘기기 전 확인:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 라이선스

[MIT](LICENSE).

함께 들어 있는 외부 자료:

- JetBrains Mono 글꼴: SIL Open Font License 1.1 ([`crates/ide-app/assets/fonts/OFL.txt`](crates/ide-app/assets/fonts/OFL.txt))
- `vendor/gpui-pre-macos`: Zed의 GPUI macOS 구현, Apache-2.0 ([`vendor/gpui-pre-macos/LICENSE-APACHE`](vendor/gpui-pre-macos/LICENSE-APACHE))
