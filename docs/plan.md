# IDE 계획서 (v1.1)

- **이 문서가 유일한 계획서다.** 아래 문서는 근거 기록으로만 남긴다.
  - `docs/direction.md` — 사용자 답변으로 정한 방향 (Claude)
  - `docs/plan-review.md` — 처음 계획서 검토 + 옆 검토 확인 (Claude)
  - `docs/direction-review-antigravity.md` — 방향 검토 (Antigravity)
  - `~/.gemini/.../implementation_plan.md` — 처음 계획서 (Antigravity, 폐기)
- 작성: Claude / 검토: Antigravity / 2026-12-01

---

## 1. 무엇을 만드나

**LLM이 고치는 게임 서버 C++ 코드를 사람이 검토하고 지시하는 개인용 IDE.** Rust + GPUI로 만들고 macOS와 Windows에서 쓴다.

| 항목 | 정한 것 |
| :-- | :-- |
| IDE를 만드는 언어 | Rust (GPUI, `gpui-component`) |
| 다룰 코드 | 게임 서버 C++ |
| 대상 빌드 | Windows용 `.sln`/`.vcxproj`(직접 관리) + Linux용 `CMakeLists.txt`, **따로 있음** |
| 작업 방식 | 코딩은 LLM, 사용자는 가볍게 검토하고 지시 |
| LLM 실행 | herdr에서 실행(macOS, Windows 모두), IDE는 herdr API로 연결 |
| 쓰는 곳 | macOS, Windows 둘 다 |
| 빌드 | Windows: 그 자리에서 Visual Studio / macOS: 코드와 LLM은 맥 안, 빌드만 Linux 서버에 SSH로 원격 CMake |

---

## 2. 원칙

1. **읽기·검토·지시가 먼저, 타이핑은 나중.** 자동완성, 디버거, 통합 터미널은 만들지 않는다.
2. **필요한 기능만.** 기능을 넣기 전에 "내 작업에서 언제 쓰는가"를 한 줄로 쓴다. 못 쓰면 넣지 않는다.
3. **가볍고 빠르게.** 크레이트 3개로 시작하고, 성능 목표는 숫자로 잰다(7장).
4. **두 OS 모두 1급.** 모든 단계는 macOS와 Windows 둘 다에서 완료 기준을 통과해야 끝난다.
5. **결정은 사용자, 기록은 저장소.** 정한 것은 `docs/decisions.md`에 남긴다.

---

## 3. 기능

### 3-1. 바뀐 부분 보기
- 변경 파일 목록 + 전/후 비교(diff). `gpui-component`의 `diff` 모듈을 먼저 검토한다(0.5단계).
- **검토 기준점**: "검토 완료"를 누른 시점 이후의 변경만 보여 준다. LLM이 커밋하지 않아도 동작해야 한다.
  - 저장 방법: 임시 인덱스(`GIT_INDEX_FILE=<임시파일>`)에 `git add -A` → `git write-tree` → 숨은 ref(`refs/ide/reviewed/...`)에 보관. 사용자 staging area는 건드리지 않고, LLM이 새로 만든 파일까지 담는다.
  - 가드: 큰 파일, 빌드 산출물 경로는 제외. 오래된 기준점 ref는 정리한다.
- 줄바꿈·공백 무시 토글 (CRLF/LF가 섞인 코드 대비).
- git은 처음엔 `git` 명령을 호출해서 쓴다. 느려지면 `gix`로 바꾼다.

### 3-2. 바뀐 코드 따라가기 (탐색)
- **1단: 검색 기반 (기본, 두 OS 공통, 빌드 설정 불필요)**
  - `tree-sitter-cpp`로 클래스·함수·멤버 위치를 색인한다.
  - **매크로 무시 목록**: `GAME_API`, `DECLARE_PACKET(...)`처럼 파싱을 깨는 매크로를 설정 파일에 적어 두고, 파싱 전에 공백으로 치환한다(바이트 위치 유지).
  - 참조·호출 찾기: 텍스트 검색 결과를 구문 노드(`call_expression`, `field_expression`)로 걸러 흔한 이름(`Send`, `Update`)에서 생기는 잡음을 줄인다.
  - 헤더↔소스 전환: 같은 이름 파일 짝으로 찾는다.
- **2단: clangd (선택, 나중)**
  - Windows: `.vcxproj`에서 include 경로, 전처리 정의, 언어 표준을 읽어 `.clangd` 파일을 생성한다.
  - Linux CMake: `compile_commands.json`.
  - 오류 표시는 기본으로 끄고, 오류 확인은 실제 빌드 결과로 한다.

### 3-3. 코드에 바로 지시
- 줄 범위를 골라 지시를 쓴다. 여러 개를 모아 한 번에 보내는 "검토 묶음"도 된다.
- **화면별 방식 (0.5단계 확인):** 비교 화면은 `Diff`의 줄 사이 메모(GitHub PR 리뷰처럼). 일반 에디터는 줄 사이 위젯을 지원하지 않으므로 줄 강조 + 거터 아이콘(`LineDecoration`) + 떠 있는 입력창, 그리고 지시 기록 도구 창과 연결.
- **위치 추적**: 줄 번호 + 앞뒤 코드 몇 줄 + 소속 심볼(예: `Session::OnRecv`)을 함께 저장한다. LLM이 위쪽에 코드를 추가해 줄이 밀려도 위치를 다시 찾는다.
- **상태 4단계**: 작성 중 → 전송됨 → 변경 감지(다시 볼 것) → 확인 완료. "LLM이 그 줄을 건드렸다"를 "제대로 고쳤다"로 착각하지 않게 한다.
- **전송**
  - 짧은 지시 하나는 herdr `agent.prompt`로 바로 보낸다.
  - 묶음이나 코드 인용이 긴 지시는 `.ide/reviews/<시각>.md`에 쓰고, 에이전트에는 "이 파일의 항목 N건을 반영해 주세요" 한 줄만 보낸다. 지시 이력도 파일로 남는다.
  - 에이전트가 `idle`/`done`이고 `interactive_ready`일 때만 보낸다. 바쁘면 IDE 안 대기열에 둔다.

### 3-4. 작업 상황 보기
- herdr 연결
  - macOS: Unix 소켓(`HERDR_SOCKET_PATH`). Windows: 이름 있는 파이프 `\\.\pipe\<HERDR_SOCKET_PATH>` (herdr 통합 스크립트의 규칙. Windows 실제 확인은 남음).
  - IDE를 herdr 밖(Finder, 시작 메뉴)에서 실행하면 환경변수가 없다. 기본 경로를 찾아 연결하고, herdr가 재시작되면 다시 연결한다.
  - 상태 구독은 **패인마다** 해야 한다(`pane.agent_status_changed`는 `pane_id` 필수). 처음에 패인 목록을 받고, `pane.created`/`pane.closed`/`pane.agent_detected` 이벤트에 맞춰 구독을 늘리고 줄인다.
- 에이전트별 상태: 작업 중 / 대기 / 완료 / **멈춤(`blocked`, 승인이나 답을 기다림)**. 멈춤은 가장 눈에 띄게 보여 주고, 누르면 그 패인으로 이동(`agent.focus`).
- 빌드 결과(3-5)를 같은 화면에 보여 준다.

### 3-5. 빌드 + 오류 이동
- **Windows**: `vswhere`(미리보기판 포함)로 MSBuild를 찾아 `.sln`을 빌드한다. 출력 언어는 강제하지 않고 한글(`오류 C2065:`)·영어를 모두 파싱한다 (2026-12-02 결정, `docs/stage5-contract.md`).
- **macOS**: `.ide/scripts/remote-build.sh`(rsync로 작업 폴더 동기화 → ssh로 `cmake --build`)를 둔다(git 제외, 5장). **IDE 빌드 버튼과 맥에서 도는 LLM이 같은 스크립트를 쓴다.** 서버 경로를 맥 경로로 바꾸는 경로 매핑 설정을 둔다.
- 오류 형식 두 가지를 파싱한다: MSVC `path(line,col): error C2065: ...`, gcc/clang `path:line:col: error: ...`.
- 자동 빌드(선택): LLM 작업이 끝났을 때, **마지막 빌드 이후 실제 파일 변경이 있을 때만**, 디바운스를 두고, 이전 빌드는 취소한다.

### 3-6. 빌드 파일 짝 검사 (이 프로젝트 전용)
- 새로 생기거나 지워진 `.cpp`/`.h`가 `.vcxproj`(+`.vcxproj.filters`)와 `CMakeLists.txt` **양쪽에** 반영됐는지 확인하고, 한쪽만 고쳤으면 경고한다.

### 3-7. 파일 처리 기본기
- 인코딩 감지 순서: BOM(UTF-8 / UTF-16 LE / UTF-16 BE, `encoding_rs::Encoding::for_bom`) → UTF-8 → CP949. 저장할 때 원래 인코딩을 유지한다.
- **변환 중 깨진 글자가 생긴 파일은 읽기 전용으로 열고 알린다.** 그대로 저장하면 원본 바이트가 망가진다.
- 줄바꿈: 읽을 때 LF로 바꾸고 원래 상태를 기억한다 (`Lf` / `Crlf` / `Mixed`). `Mixed`면 줄마다 원래 줄바꿈을 기억해 고치지 않은 줄은 그대로 저장한다.
- 비교 화면용 `git diff` 출력도 파일 인코딩에 맞춰 변환한다 (CP949 파일의 한글이 깨지지 않게).
- 순수 ASCII 파일에 한글을 처음 넣어 저장할 때의 인코딩 정책(UTF-8 BOM / CP949)은 프로젝트 설정으로 둔다 (`/utf-8` 없는 MSVC 대비).
- LLM이 파일을 고치면 **묻지 않고 조용히 다시 불러온다**(스크롤·선택 유지). 사용자가 저장하지 않은 편집이 있을 때만 알린다.
- 파일 감시에서 빌드 산출물 폴더(`build/`, `x64/`, `.vs/`, `obj/` 등)를 뺀다.

### 3-8. 화면: Rider 스타일 (사용자 결정: 배치, 색과 느낌, 단축키, 검색·이동 방식 모두)

| Rider | 이 IDE |
| :-- | :-- |
| 위 메인 툴바: 프로젝트 위젯, 브랜치 위젯, 실행 구성 + 실행 버튼, 검색 | 프로젝트 이름, git 브랜치, 빌드 대상(Windows `.sln` / 원격 Linux) + 빌드 버튼(5단계), 검색 |
| 왼쪽 도구 창 막대 (위): Project, Commit, Structure | 프로젝트(파일 트리, 1단계), 변경(LLM이 바꾼 파일, 2단계), 구조(심볼, 4단계) |
| 왼쪽 막대 (아래): Build, Problems, Terminal | 빌드(5단계), 문제(5단계). 터미널은 herdr가 맡으므로 없음 |
| 오른쪽 막대: AI Assistant 등 | 에이전트(herdr, 0단계부터), 지시 기록(3단계) |
| 가운데 에디터 탭, 빈 화면의 단축키 안내 | 같음 |
| 상태바: 경로, 줄:열, 줄바꿈, 인코딩 | 같음. 인코딩(CP949 등)과 줄바꿈(CRLF/LF)을 3-7과 연결해 보여 준다. herdr 연결 상태도 표시 |
| 색: New UI Dark | 화면 틀은 같은 계열의 자체 색 토큰(`ide-app/src/theme.rs`). **코드 색은 Visual Assist(Visual Studio 다크) 느낌** (사용자 결정, `docs/spike-0.5.md`) |
| 아이콘 | Lucide(공개 라이선스, `gpui-kit-assets`). JetBrains 아이콘·로고는 쓰지 않는다 |
| 단축키: Rider 키맵 | 아래 표. 기능이 생기는 단계에서 함께 붙인다 |
| 검색·이동: Search Everywhere, Recent Files, File Structure | 같음. 파일은 1단계, 심볼은 4단계 |

단축키: **Rider의 Visual Studio 키맵을 따른다. macOS도 Windows와 똑같이 하고 Ctrl → ⌘, Alt → ⌥로만 바꾼다** (사용자 결정).
아래 Windows 값은 JetBrains 문서로 확인한 것이다. 빠진 항목은 해당 단계에서 같은 문서로 채운다.
출처: [Rider Visual Studio Keymap PDF](https://resources.jetbrains.com/storage/products/rider/docs/Rider_VS_win_shortcuts.pdf), [Keymaps comparison (Windows)](https://www.jetbrains.com/help/rider/Keymaps_Comparison_Windows.html)

| 동작 | Windows (VS 키맵) | macOS | 단계 |
| :-- | :-- | :-- | :-- |
| 어디서나 검색 | Shift 두 번 | ⇧ 두 번 | 1 |
| 파일로 이동 | Ctrl+Shift+T | ⇧⌘T | 1 |
| 최근 파일 | Ctrl+, (문서끼리 다름, 1단계에서 확정) | ⌘, | 1 |
| 탐색기 창 | Ctrl+Alt+L | ⌥⌘L | 1 |
| 탐색기에서 현재 파일 찾기 | Alt+Shift+L | ⌥⇧L | 1 |
| 파일 구조, 정의로 이동, 참조 찾기 | 4단계에서 문서로 확인 | Ctrl→⌘, Alt→⌥ | 4 |

주의: macOS에서 ⌘,는 보통 "설정 열기"다. 이 IDE에서는 사용자 결정대로 최근 파일에 쓰고, 설정은 다른 키로 둔다.

---

## 4. 만들지 않는 것 (지금은)

자동완성 UI, 디버거, 통합 터미널, 플러그인, Rust 등 다른 언어 지원, Linux용 IDE, 셰이더 지원.

---

## 5. 구조

| 크레이트 | 맡는 일 | GPUI 의존 |
| :-- | :-- | :-- |
| `ide-app` | 창, 파일 트리, 탭, 에디터·diff 화면, 에이전트 패널, 지시 입력 | 있음 |
| `ide-core` | git 기준점·diff, 심볼 색인, 빌드 실행·오류 파싱, 빌드 파일 짝 검사, 인코딩, 지시 저장·위치 추적 | 없음 |
| `herdr-client` | OS별 연결(소켓/파이프), 재연결, 패인별 구독, 지시 전송·대기열 | 없음 |

- 의존성: GPUI는 `gpui-component`가 고정한 `gpui-pre` 버전만 쓴다. `ropey`도 `gpui-component`와 같은 버전을 쓴다. 버전은 워크스페이스 `Cargo.toml` 한 곳에서 관리한다.
- 대상 프로젝트 안 `.ide/` 폴더에 IDE 데이터(검토 묶음, 기준점 정보, 매크로 목록, 경로 매핑, 원격 빌드 스크립트)를 둔다.
  - `.ide/`는 대상 저장소의 **`.git/info/exclude`**에 등록한다(팀 `.gitignore`는 건드리지 않음). LLM이 실수로 커밋하지 않게 한다.
  - `core`는 `.ide/`를 변경 목록, diff, 검토 기준점, 파일 감시에서 모두 뺀다.
- 테스트 샘플(`fixtures/`): CP949·BOM C++ 파일, 매크로가 많은 헤더, MSVC(영/한)·gcc 오류 로그, herdr 이벤트 JSON. **분업 전에 먼저 만든다.**

---

## 6. 단계

각 단계는 끝나면 바로 쓸 수 있어야 하고, macOS와 Windows 둘 다에서 완료 기준을 통과해야 한다.

**진행 상황** (자세한 내용은 `docs/handoff.md`)
- 0단계: macOS 완료(2026-12-01). Windows 실제 확인 남음.
- 0.5단계: macOS 완료(2026-12-01), 결과는 `docs/spike-0.5.md`. Windows 확인 남음.
- 1단계: macOS 완료, main에 합침(2026-12-01). 남은 확인: 사용자 직접 입력(영문·한글, ⇧ 두 번), Windows.
- 2단계: macOS 완료, main에 합침(2026-12-01). 남은 확인: Windows (git 경로, 긴 경로).
- 3단계: macOS 완료, main에 합침(2026-12-01). 시험용 에이전트로 보내기 → 반영 → 확인 완료까지 확인. 남은 확인: 여러 지시 묶어 보내기, 대기열 자동 전송, Windows.
- 5단계: macOS 완료, main에 합침(2026-12-02). Windows 실제 창 확인 완료(2026-12-02): VS 인식 → 도구 집합 안내 → 빌드 → 오류 줄 이동 → 멈춤 → 지시 보내기. 남은 확인: Windows에서 에이전트가 고치는 단계(herdr 관리자 권한 서버, 시험 claude 로그인).
- 솔루션으로 열기 (2026-12-02 사용자 요청, 5단계와 함께): `.sln`을 고르면 루트·솔루션을 자동으로 정하고, 폴더를 열면 하위 폴더 솔루션까지 찾아 고르게 한다. 최근 목록. 약속 `docs/sln-open-contract.md`. macOS 완료, main에 합침(2026-12-02). Windows 실제 창 확인 완료(2026-12-02).
- 6단계: 6-1 clangd 연결 약속 작성(2026-12-02, `docs/stage6-contract.md`), 엔진 완료(`stage6-engine`, macOS·Windows 실제 clangd 시험 통과). 화면 완료(`stage6-ui`, 샘플로 macOS·Windows 실제 창 확인, 2026-12-02). 남은 확인: 사용자 프로젝트. 6-2(프로젝트 규칙 호출 관계)는 그 뒤.

| 단계 | 내용 | 완료 기준 |
| :-- | :-- | :-- |
| **0. 환경** | macOS: rustup + Xcode 문제 해결(`runtime_shaders` 또는 Xcode 설치). Windows: VS Build Tools + Windows SDK + rustup. git init, CI(macOS+Windows), 크레이트 3개, 빈 창, herdr 연결 | 두 OS에서 창이 뜨고 herdr 에이전트 목록이 보인다 (Windows에서도 herdr 사용 확정) |
| **0.5 스파이크** | `gpui-component`의 에디터·diff·도킹, 한글 IME, 큰 C++ 파일, 줄 사이 위젯·거터 표시 가능 여부, 실제 게임 서버 코드로 `tree-sitter-cpp` 시험, MSBuild 영어/UTF-8 출력 옵션 | `docs/decisions.md`에 라이브러리 채택 범위와 **지시 UI 형태(줄 사이 인라인 vs 오른쪽 패널)** 기록 |
| **1. 코드 보기** | 파일 트리, 열기, C++ 강조, 빠른 파일 열기, 인코딩·줄바꿈, 자동 리로드, 감시 제외 | 게임 서버 코드를 깨짐 없이 빠르게 훑어본다 |
| **2. 변경 보기** | 변경 목록 + diff + 검토 기준점 + 공백 무시 + 빌드 파일 짝 검사 | LLM이 바꾼 것만 골라 보고, 빌드 파일 누락 경고를 받는다 |
| **3. 지휘** | 에이전트 상태 패널 + 지시(위치 추적, 상태 4단계, 파일 전송, 대기열) | IDE에서 줄을 골라 LLM에게 지시하고 반영을 확인한다 |
| **4. 탐색** | 1단 검색 기반 탐색(심볼 색인, 매크로 무시, 참조·호출, 헤더↔소스) | 바뀐 함수를 정의·호출처로 따라간다 |
| **5. 빌드** | Windows MSBuild + 오류 이동 / macOS 원격 빌드 스크립트 + 경로 매핑 / 자동 빌드(선택) | 검토 → 지시 → 빌드 확인이 한 화면에서 된다 **(MVP)** |
| **6. 정밀 탐색** | clangd 연결: 빌드 설정에서 compile_commands 생성, 지금 엔진이 먼저 답하고 clangd가 준비되면 정확한 답으로 교체, 호출 관계에 프로젝트 규칙(패킷 핸들러 등록) 더하기 (2026-12-02 결정, `docs/spike-clangd.md`) | 참조·호출 관계·정의로 이동이 clangd만큼 정확하고, 파일을 열자마자 답이 나온다 |

빌드를 5단계에 두는 이유: 사용자가 첫 버전 필수로 고른 것은 탐색이다. 그리고 LLM은 herdr 터미널에서 스스로 빌드할 수 있으므로 IDE 빌드 버튼은 탐색보다 덜 급하다. 다만 오류 파서(`core`)와 그 테스트는 `fixtures/`와 함께 미리 만들어 둘 수 있다.

---

## 7. 성능 목표 (처음 값, 게임 서버 규모를 알면 조정)

| 항목 | 목표 |
| :-- | :-- |
| 가장 큰 소스 파일 열기 → 화면 표시 | < 100ms |
| 스크롤 프레임 시간 p99 | < 8.3ms (120Hz 화면 기준) |
| LLM이 파일 저장 → 변경 목록 반영 | < 300ms |
| 파일 하나 다시 색인 | < 50ms |
| 지시 전송 → herdr 수락 | < 1초 |

0단계에서 간단한 계측 코드를 같이 넣는다.

---

## 8. 협업 (Claude + Antigravity)

- 공유 파일: `docs/plan.md`(이 문서), `docs/decisions.md`(결정 기록), `docs/handoff.md`(한 일 / 다음 할 일 / 질문), `AGENTS.md`(공용 코딩 규칙, 각 에이전트 설정 파일에서 참조).
- 0~0.5단계: 한쪽이 만들고 다른 쪽이 검토한다.
- **1단계부터 (사용자 확정): Antigravity = `ide-app`(화면), Claude = `ide-core` + `herdr-client`(엔진).** 동시에 진행하고 서로 상대 영역을 검토한다. 시작 전에 `ide-core`의 공개 타입과 `fixtures/`를 먼저 합의한다.
- 각자 브랜치에서 일하고, 같은 크레이트를 동시에 고치지 않는다. 테스트를 통과해야 넘긴다.
- 에이전트끼리의 직접 메시지는 사용자가 원할 때만 보낸다. 평소에는 `docs/handoff.md`로 주고받는다.
- 에이전트별 git worktree는 기본으로 쓰지 않는다. LLM 여러 개를 동시에 돌릴 때만 쓴다(Windows C++ 빌드 비용 때문).

---

## 9. 아직 정할 것

| 질문 | 필요한 시점 |
| :-- | :-- |
| 게임 서버 코드가 macOS·Windows 각각 어디에 있는지, 규모(파일 수, 가장 큰 파일) | 0.5단계 |
| 프로젝트 이름 | 0단계 (가칭으로 시작 가능) |
| macOS → Linux 서버 동기화 방식 (기본값 rsync) | 5단계 |
