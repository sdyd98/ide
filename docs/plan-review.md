# IDE 구현 계획서 검토 (Claude)

- 검토 대상: Antigravity CLI가 쓴 `implementation_plan.md`
  (`~/.gemini/antigravity-cli/brain/ba7e7bb6-eda6-4f51-b845-490936eb2a15/implementation_plan.md`)
- 검토일: 2026-12-01
- 직접 확인한 것: 이 맥의 개발 도구 설치 상태, crates.io의 `gpui` / `gpui-component` 최신 버전·의존성, `gpui-component` README

---

## 0. 방향 수정 (2026-12-01, 사용자 확인)

- IDE는 **Rust로 만들고**, 이 IDE로 편집할 **대상 언어는 C++**이다.
- **범용 IDE가 아니다.** 사용자의 C++ 프로그램 작업에 맞춘 개인용 도구다. 가볍고 빠르게 만들고, 기능은 필요할 때 하나씩 붙인다.

이에 따라 아래 검토 내용 중 바뀌는 것:
- 3-4의 "Rust 먼저"는 **"C++ 먼저, Rust 언어 지원은 하지 않음"**으로 바뀐다.
- 원래 계획의 MVP 기준인 "이 IDE로 이 IDE(Rust)를 개발"은 맞지 않다. **"내 C++ 프로젝트로 하루 작업을 이 IDE에서 할 수 있다"**로 바꾼다.
- 원래 계획에서 빠져도 되는 것: rust-analyzer, Cargo 프로젝트 모델, WGSL/셰이더, Rust 테스트 러너, 플러그인 API, 범용 언어 지원, 12개 크레이트 구조.
- 4장 MVP 표는 C++ 기준으로 다시 썼다.

---

## 1. 총평

방향(GPUI 기반, 화면과 핵심 엔진 분리, 즉시 계층 + LSP 2계층, 한글 IME 선반영)은 맞다.
문제는 **범위와 일정**이다. Phase 0~4(약 8~11주)에 Rust+C++ 동시 지원, 직접 만든 에디터 캔버스,
LSP 3종, 터미널, 레이아웃 저장까지 넣었다. Zed 팀이 여러 해 걸린 영역이라 이대로면 첫 쓸 만한 결과물이 크게 늦어진다.

**권장: 편집 대상을 C++ 하나로, 기능은 사용자 작업에 필요한 것만으로 줄이고, `gpui-component`에 이미 있는 에디터·도킹을 먼저 쓴 뒤 부족한 부분만 직접 만든다.**

---

## 2. 잘된 점 (유지)

1. **Headless Core 분리** — 프로젝트 모델, 검색, LSP, 빌드 러너를 GPUI 없이 테스트 가능하게 둔 것. 두 에이전트가 나눠 일할 때도 경계가 된다.
2. **좌표 Newtype + proptest** — UTF-8/UTF-16/화면 좌표 어긋남은 실제로 가장 흔한 버그. 초기에 막는 게 맞다.
3. **한글 IME를 Phase 1에 포함** — 나중에 붙이기 가장 어려운 부분.
4. **UI 스레드 블로킹 금지 원칙**, 대용량 파일 안전 모드.
5. **"이 IDE로 이 IDE를 개발"을 MVP 완료 기준으로 삼은 것** — 좋은 기준.

---

## 3. 문제점 (중요도 순)

### 3-1. [막힘] 첫 빌드가 이 맥에서 실패할 가능성 높음
- 확인 결과: `rustc`/`cargo` 없음, **Xcode 미설치(Command Line Tools만 있음), `metal` 컴파일러 없음**, `lldb-dap` 없음. `clangd`는 `/usr/bin/clangd`에 있음.
- GPUI는 기본 설정에서 빌드 시 Metal 셰이더를 컴파일하므로 Xcode가 필요하다.
- 대응: (a) Xcode 설치, 또는 (b) `gpui`의 `runtime_shaders` feature 사용(crates.io `gpui 0.2.2`에 존재 확인). Phase 0 체크리스트에 추가해야 함.
- `lldb-dap`은 Phase 5에서 필요하므로 지금 설치할 필요 없음.

### 3-2. [막힘] `gpui`와 `gpui-component`를 같이 쓰면 버전 충돌
- 계획서는 "`gpui` (+ 선택적 `gpui-component`)"라고 썼다.
- 그런데 `gpui-component 0.12.0`은 crates.io의 `gpui`(0.2.2)가 아니라 **스냅샷 크레이트 `gpui-pre =0.3.15`**에 고정돼 있다.
- 둘을 같이 넣으면 서로 다른 GPUI 타입이 두 벌 생겨 컴파일이 안 된다.
- 대응: `gpui-component`를 쓸 거면 **GPUI는 `gpui-component`가 고정한 버전만** 쓴다. 워크스페이스 `Cargo.toml`에서 한 곳에서만 버전을 관리.
- 비슷하게 `gpui-component`는 `ropey =2.0.0-beta.1`을 고정한다. 핵심 엔진도 같은 ropey 버전을 써야 버퍼 변환 비용이 없다.

### 3-3. [범위] 에디터 캔버스를 직접 만드는 결정 재검토
- `gpui-component` README: "Code Editor: Stable performance at 200K lines with Tree-sitter highlighting and LSP diagnostics, completion, and hover", "Dock Layout: Resizable panels, draggable tabs, nested splits, and edge docks — all serializable".
- 즉 계획서 Phase 0(도킹 워크벤치), Phase 1(에디터) 상당 부분, Phase 3 일부, Phase 4 레이아웃 저장이 이미 라이브러리에 있다.
- 대응: Phase 0 전에 **1~2일 스파이크**로 `example-editor`, `example-dock`을 돌려 보고 아래를 확인 후 결정.
  - 한글 IME 조합 입력이 제대로 되는지
  - 10만 줄 파일 스크롤·타이핑
  - 멀티 커서, 폴딩, 인레이 힌트 지원 여부
  - 키맵을 JetBrains식으로 바꿀 수 있는지
- 부족하면 그 부분만 직접 구현. 처음부터 전부 직접 만들지 않는다.

### 3-4. [범위] Rust와 C++ 동시 지원 → (수정) C++ 전용
- 프로젝트 모델(Cargo/CMake), LSP(rust-analyzer/clangd), 빌드 출력 파서, 테스트 러너가 모두 두 배가 된다. WGSL, TOML, CMake 문법도 Phase 1에 들어가 있다.
- ~~대응: MVP는 Rust 전용.~~ (0장 방향 수정으로 폐기)
- 대응: **편집 대상은 C++만.** Rust는 IDE를 만드는 언어일 뿐, IDE가 지원할 언어가 아니다.
- C++ 전용이 되면서 새로 중요해지는 것:
  - **clangd는 `compile_commands.json`이 있어야 제대로 동작한다.** 사용자 프로젝트의 빌드 방식(CMake / Makefile / Visual Studio 솔루션 / Unreal 등)에 따라 이 파일을 만드는 방법이 다르다. 이게 프로젝트 모델의 거의 전부다.
  - 이 맥의 `/usr/bin/clangd`는 Command Line Tools에 들어 있는 Apple 버전이다. 최신 기능이 필요하면 Homebrew `llvm`의 clangd를 쓴다.
  - C++에서 자주 쓰는 **헤더↔소스 전환**은 clangd 확장(`textDocument/switchSourceHeader`)으로 바로 된다.
  - 빌드 오류 이동은 clang/gcc의 `file:line:col: error:` 형식만 파싱하면 된다.
  - 디버거는 `lldb-dap`(Homebrew `llvm` 또는 Xcode에 포함)로, 필요해질 때 붙인다.

### 3-5. [설계 충돌] Headless 버퍼 vs 라이브러리 에디터
- 계획서는 버퍼(`ide-editor`)를 GPUI 없는 크레이트로 두려 한다. 그런데 `gpui-component` 에디터를 쓰면 버퍼는 그 컴포넌트 안에 있다.
- 대응: 초기에는 **버퍼는 라이브러리 에디터에 맡기고**, Headless Core는 프로젝트 모델·검색·LSP 관리·빌드 러너에 집중. 직접 에디터가 필요해지는 시점에 `ide-editor`를 만든다.

### 3-6. [기대치] "Rider 수준" 인텔리전스의 한계
- Rider의 강점은 자체 의미 분석 엔진(ReSharper)이다. 이 계획은 LSP를 쓰므로 자동완성·리팩토링 품질 상한은 VS Code/Zed와 같다.
- 차별점은 **UX(프로젝트 모델, 실행 구성, 키보드 흐름, 디버거 화면)**에서 나와야 한다. 계획서에 "무엇이 Rider스러움인지"를 측정 가능한 목록으로 적어 두는 게 좋다.

### 3-7. [측정] 완료 기준이 모호함
- "120fps로 동작", "지연 없이" → 측정 방법이 없다.
- 대응 예: "10만 줄 파일 스크롤 중 프레임 시간 p99 < 8.3ms", "키 입력→화면 반영 < 16ms", "rust-analyzer 첫 진단 표시까지 < N초"처럼 숫자로. 간단한 벤치/계측 코드를 Phase 0에 같이 넣는다.

### 3-8. [누락] 계획서에 없는 것
- **git 초기화**(현재 폴더는 git 저장소가 아니고 비어 있음) — 두 에이전트 협업 전에 필수
- 설정 시스템(설정 파일, 키맵 사용자 정의)
- 자동 저장/크래시 복구, IDE 자체 로그
- UI 테스트 전략 (`gpui-component`에 headless UI 통합 테스트 기능 있음)
- CI(빌드·clippy·테스트)
- macOS 앱 번들·서명(데일리 드라이버로 쓰려면 결국 필요)
- 라이선스 결정(GPUI·gpui-component는 Apache-2.0, alacritty_terminal은 Apache-2.0 — 문제 없음)

### 3-9. [일정] 기간 추정
- Phase 1(2~3주), Phase 3(3주)는 직접 구현 기준이면 매우 낙관적이다.
- 범위를 줄이고 라이브러리를 쓰면 오히려 현실적이 된다.

---

## 4. 수정 제안: 줄인 MVP (C++ 대상 개인용 기준)

| 순서 | 내용 | 완료 기준 |
| :-- | :-- | :-- |
| P0 | 툴체인(rustup, Xcode 또는 runtime_shaders), git init, 크레이트 2~3개(`app` UI / `core` 엔진) | `cargo run`으로 빈 창이 뜬다 |
| P0.5 | `gpui-component` 스파이크: 에디터, 한글 IME, 큰 C++ 파일, tree-sitter-cpp 강조 | 채택/부분 채택/직접 구현 결정 기록 |
| P1 | 사용자 C++ 프로젝트 폴더 열기, 파일 트리, 탭, 저장, 빠른 파일 열기(퍼지) | 내 프로젝트 파일을 열고 고치고 저장 |
| P2 | `compile_commands.json` 준비 + clangd 연동(진단, 정의 이동, 참조 찾기, 자동완성, 호버, 헤더↔소스 전환) | 내 프로젝트 코드에서 정상 동작 |
| P3 | 빌드 버튼(사용자 빌드 명령 실행) + 오류 클릭 이동 | **고치기 → 빌드 → 오류 이동을 이 IDE 안에서 (MVP)** |
| 이후 | 사용자가 필요하다고 할 때마다 하나씩: 파일 내용 검색, 디버거(lldb-dap), 터미널, Git 등 | 기능마다 "언제 쓰는지" 한 줄로 정하고 붙임 |

원칙:
- 크레이트는 처음엔 최소(2~3개). 커질 때 나눈다.
- 기능 추가 전에 "내 작업에서 언제 쓰는가"를 한 줄로 적는다. 못 적으면 안 넣는다.
- 성능 목표는 사용자 프로젝트의 가장 큰 파일 기준으로 잰다.

---

## 5. 옆 에이전트가 물은 3가지에 대한 의견

1. **프로젝트 이름** — 사용자 결정 사항. 정해지기 전엔 가칭으로 시작해도 나중에 바꾸기 쉽다.
2. **UI 전략** — "하이브리드"에 동의하되 더 나아가서, **에디터도 일단 `gpui-component` 것을 쓰고** 스파이크 결과로 직접 구현 범위를 정하자.
3. **툴체인** — rustup 설치는 진행. 단 **Xcode 문제(3-1)를 같이 해결**해야 첫 빌드가 된다.

---

## 6. 두 에이전트 협업 방식 제안

### 기본 원칙
1. **결정은 사용자, 기록은 저장소.** 에이전트끼리 정한 건 사용자가 확인한 뒤에만 확정.
2. **계획서를 저장소 안으로.** 지금 계획서는 Antigravity 전용 폴더(`~/.gemini/...`)에 있어 Claude가 바로 못 본다. `docs/plan.md`로 옮겨 하나만 유지.
3. **git 먼저.** 각 에이전트는 자기 브랜치(또는 git worktree)에서 일하고, 합치기 전에 상대가 검토.
4. **같은 크레이트를 동시에 건드리지 않는다.** 크레이트 단위로 담당을 나눈다.
5. **테스트가 계약서.** Headless Core는 테스트가 통과해야 넘긴다.

### 공유 파일
- `docs/plan.md` — 계획 (하나만)
- `docs/decisions.md` — 결정 기록 (날짜, 결정, 이유)
- `docs/handoff.md` — 각 에이전트가 "한 일 / 다음 할 일 / 질문"을 남기는 곳
- `AGENTS.md` — 공용 코딩 규칙. 각 에이전트 설정 파일(`CLAUDE.md` 등)에서 이 파일을 참조

### 역할 나누기 선택지
- **A. 작성자-검토자**: Antigravity가 구현, Claude가 diff 검토 + 테스트 보강 (또는 반대). 단순하고 충돌이 없지만 속도는 1배.
- **B. 영역 분할**: Antigravity는 화면(`app` 크레이트: 창, 트리, 탭, 에디터 UI), Claude는 엔진(`core` 크레이트: 프로젝트 열기, `compile_commands.json`, clangd 관리, 빌드 실행·오류 파싱). 병렬 진행, 서로 상대 영역을 검토. 인터페이스(트레잇/타입)를 먼저 합의해야 함.
- 권장: P0~P0.5는 **A**(한쪽이 뼈대를 세우고 다른 쪽이 검토), P1부터 **B**.

### herdr 활용
- Claude는 `herdr pane read`로 옆 패널 화면을 읽을 수 있고, `herdr pane send-text`로 글을 보낼 수 있다.
- 다만 상대 에이전트에게 직접 지시를 보내는 건 **사용자가 요청할 때만** 한다. 평소 소통은 `docs/handoff.md`로.

---

## 7. Antigravity 검토(`docs/direction-review-antigravity.md`)에 대한 Claude 확인 (2026-12-01)

직접 확인한 것:
- `events.subscribe`의 `pane.agent_status_changed` 구독은 `pane_id`가 필수다 — **맞음** (`herdr api schema` 확인). 패인 생성·종료 이벤트에 맞춰 구독을 동적으로 관리해야 한다.
- 에이전트 상태에 `blocked`가 있다 — **맞음** (`herdr agent prompt --help`). `interactive_ready` 필드도 스키마에 있음.
- `git write-tree`는 index만 담아 untracked·미스테이징 변경을 놓친다 — **맞음.** 임시 `GIT_INDEX_FILE` + `git add -A` 방식으로 고친다.
- `direction.md`의 맥 빌드 문장 모순 — **맞음**, 고침.
- 확인 못 한 것: Windows에서 herdr가 Named Pipe를 쓴다는 점, `gpui-component`의 `diff` 모듈 — 옆 에이전트 확인 내용으로만 둠. P0.5 스파이크에서 확인.

동의하고 계획에 넣을 것:
- `.vcxproj`와 `CMakeLists.txt`의 파일 목록 불일치 경고 (이 프로젝트 전용 기능으로 가치 큼)
- 지시 위치 추적(줄 번호 + 주변 코드 + 소속 심볼)과 상태 4단계(작성 중 → 전송됨 → 변경 감지 → 확인 완료)
- 긴 검토 묶음은 `.ide/reviews/*.md` 파일로 쓰고 에이전트에는 한 줄만 보냄 + 바쁠 때는 대기열
- 파일 인코딩 감지(CP949, UTF-8 BOM), 줄바꿈·공백 무시 토글, 한글 MSBuild 출력 대비
- LLM 수정 시 조용한 자동 리로드, 빌드 산출물 폴더 감시 제외
- P0.5 스파이크를 맥·Windows 양쪽에서
- 맥의 LLM과 IDE가 같은 원격 빌드 스크립트를 쓰기
- 자동 빌드는 실제 변경 있을 때만 + 디바운스 + 이전 빌드 취소
- worktree는 기본값이 아니라 병렬 에이전트를 쓸 때만 (Windows C++ 빌드 비용 때문) — Claude의 3장 권장을 이걸로 수정
- tree-sitter 매크로 무시 목록, 호출 검색에 구문 노드 필터
- 6단계 clangd용 `.vcxproj` → `.clangd` 생성기
- 로컬 빌드 + 오류 이동은 앞당김
- 분업 전에 `core` 타입과 테스트 샘플(인코딩 샘플, MSVC/clang 오류 로그, herdr 이벤트 JSON) 먼저 합의
