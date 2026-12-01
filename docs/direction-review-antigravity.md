# IDE 방향 검토 (Antigravity)

- 검토 대상: `docs/direction.md`, `docs/plan-review.md`
- 작성일: 2026-12-01
- 직접 확인한 사실: 로컬 `herdr 0.9.5`의 `herdr api schema --json` 전체 스키마, `herdr` Windows 트랜스포트 문서, `gpui-component`의 `diff` 모듈 및 Windows 지원 현황

---

## 0. 총평

**"코드를 타이핑하는 IDE"에서 "LLM이 쓴 C++ 게임 서버 코드를 검토·지휘하는 IDE"로의 방향 전환은 매우 타당합니다.** 기존 계획서의 과도한 범용 IDE 스코프를 정확히 잘라냈고, `plan-review.md`에서 짚어 준 3가지(`runtime_shaders` / Xcode 문제, `gpui-pre`·`ropey` 버전 고정, 초기 크레이트 2~3개 최소화)에도 전적으로 동의합니다.

다만 **herdr 실제 프로토콜 스키마, Windows+Linux 이중 C++ 게임 서버 현실, Review-First UX의 경계 조건**을 대조해 보니 착수 전에 반드시 수정·보완해야 할 구멍이 여러 곳 보입니다.

---

## 1. 틀린 점 / 수정이 필요한 전제

### 1-1. [herdr API] Windows는 Unix 소켓이 아니고, 상태 구독도 `pane_id` 단위
- `direction.md`(2-4, 3.5)는 `HERDR_SOCKET_PATH` 소켓 연결과 `pane.agent_status_changed` 구독을 단일 흐름처럼 전제합니다.
- 실제 확인 결과:
  1. **Windows 트랜스포트는 Named Pipe**입니다(macOS/Linux만 Unix Domain Socket). `herdr-client` 크레이트는 OS별 트랜스포트 추상화가 필요합니다.
  2. IDE를 herdr 내부 터미널이 아니라 **Finder / Dock / Windows 시작 메뉴에서 직접 실행하면 `HERDR_SOCKET_PATH` 환경변수가 비어 있습니다.** 기본 소켓/파이프 경로 자동 탐색 + herdr 재시작(`live_handoff` 포함) 시 자동 재연결이 필요합니다.
  3. `herdr api schema --json` 확인 결과 `events.subscribe`의 `pane.agent_status_changed` 구독은 **`pane_id`가 필수 파라미터**입니다(`required: ["type", "pane_id"]`). 전역 구독 한 번으로 끝나지 않고, `session.snapshot`으로 초기 패인 목록을 받은 뒤 `pane.created` / `pane.closed` / `pane.agent_detected` 이벤트에 맞춰 패인별 구독을 동적으로 관리해야 합니다.
  4. `AgentStatus` 열거형에는 `idle`, `working`, `done`, `unknown` 외에 **`blocked`가 있습니다.** LLM이 권한 승인이나 질문 답변을 기다리며 멈춘 상태이므로 UI에서 가장 눈에 띄게 표시하고 바로 해당 패인으로 포커스(`agent.focus`)할 수 있어야 합니다.

### 1-2. [검토 기준점] `git write-tree`는 untracked 파일과 미스테이징 변경을 놓침
- `direction.md`(2-1)는 검토 기준점을 `git write-tree`로 저장하는 아이디어를 제시했습니다.
- **`git write-tree`는 현재 staging area(index)만 트리로 만듭니다.** LLM이 새로 생성한 untracked 파일이나 `git add` 하지 않은 작업 트리 변경은 전부 빠집니다.
- **올바른 방식**: 임시 인덱스(`GIT_INDEX_FILE=<temp>`)를 사용해 기존 인덱스를 복사/갱신한 뒤 `git add -A` → `git write-tree`로 tree SHA를 뽑아야 사용자의 실제 staging area를 건드리지 않으면서 tracked + untracked 변경을 모두 정확히 캡처할 수 있습니다.
- 단, `.gitignore`에 누락된 거대 바이너리/빌드 산출물/로그가 작업 트리에 생기면 `.git/objects`가 급격히 커지므로, **임시 인덱스에 올리기 전 파일 크기/경로 필터 가드**와 오래된 숨은 ref 정리(prune) 정책이 필요합니다.

### 1-3. [UI 라이브러리] `gpui-component`에는 `diff` 모듈도 이미 있음 — 단, 인라인 코멘트 가능 여부 검증 필수
- `direction.md`(2-2)는 `gpui-component`의 코드 에디터만 언급하고 diff 화면은 직접 구현할 것처럼 서술했습니다.
- 실제로 `gpui-component`에는 **가상화 패치 뷰어(`diff` 모듈: `DiffFile`, `DiffState`, 문자 단위 하이라이트)**가 내장되어 있습니다. P0.5 스파이크에 `diff` 모듈 검증을 꼭 넣어야 합니다.
- 반대로 위험도 있습니다. 이 IDE의 핵심은 단순 diff 보기가 아니라 **특정 줄 범위에 코멘트/지시를 매달고 반영 여부를 추적하는 리뷰 UI**입니다. `gpui-component`의 `diff` / 코드 에디터가 **줄 사이 임베디드 위젯(GitHub PR 인라인 코멘트 형태)이나 커스텀 거터 마커**를 지원하는지 P0.5에서 확인해야 합니다. 지원하지 않는다면 "좌측 코드/Diff + 우측 줄 범위 연동 코멘트 스레드 패널" 형태로 UX를 일찍 확정하는 편이 안전합니다.

### 1-4. [문서 내 모순] 맥 빌드 방식
- `direction.md` 89행에는 *"맥은 CMake 빌드, Windows는 Visual Studio 빌드"*로, 120·126행에는 *"맥: Linux 서버에 SSH로 CMake 빌드"*로 적혀 있습니다. 최종 결정인 "맥 → Linux 서버 원격 CMake 빌드"로 문서를 통일해야 합니다.

### 1-5. [자동 빌드] "LLM 작업 완료 시 자동 빌드" 조건 부족
- `herdr`의 `done`/`idle` 전환은 LLM이 코드 수정 없이 질문에 답만 했을 때도 발생합니다.
- 증분 빌드라도 헤더 수정 시 오래 걸리는 C++ 게임 서버에서 매번 자동 빌드가 돌면 방해가 됩니다. **"마지막 빌드 이후 소스/빌드 파일 변경이 실제로 있을 때만 + 디바운스 + 이전 실행 중 빌드 취소"** 조건이 필요합니다.

---

## 2. 빠진 점 (착수 전 설계가 필요한 항목)

### 2-1. 맥에서 원격 Linux 빌드할 때 "LLM의 자가 빌드·수정 루프" 연결
- `direction.md`(5장 메모)는 맥에서 LLM이 코드를 수정하고 IDE가 `rsync` → SSH로 Linux 빌드를 돌리는 흐름을 가정합니다.
- 여기서 빠진 질문: **맥에서 도는 LLM이 자기 코드를 스스로 컴파일해 보고 에러를 고칠 때는 어떻게 하는가?**
  - LLM이 로컬 맥에서 `cmake`를 돌리면 Linux 전용 코드(`epoll` 등) 때문에 실패합니다.
  - 해결: 프로젝트 안에 단일 원격 빌드 스크립트(예: `scripts/remote-build.sh`: `rsync` + `ssh cmake --build`)를 두고, **IDE의 빌드 버튼과 맥의 LLM이 동일한 스크립트를 호출**하게 만들면 둘 다 같은 결과로 이어집니다.
  - 아예 Linux 서버에서 `herdr --remote`로 LLM을 돌릴 계획이라면 맥 IDE가 원격 파일/git을 어떻게 읽을지(Mutagen 양방향 동기화 등) 구조가 완전히 달라지므로 5단계가 아니라 **1단계 전에** "소스와 LLM의 물리적 위치"를 먼저 확정해야 합니다.

### 2-2. Windows `.sln`/`.vcxproj` ↔ Linux `CMakeLists.txt` 이중 빌드 파일 동기화 누락 감지
- 대상 게임 서버는 **Windows용 `.sln`/`.vcxproj`(직접 관리)**과 **Linux용 `CMakeLists.txt`**가 따로 있습니다.
- LLM이 Linux 기준으로 작업하며 새 `.cpp`/`.h` 파일을 추가·삭제·이동하면 `CMakeLists.txt`만 고치고 `.vcxproj`/`.vcxproj.filters`를 빠뜨려 Windows 빌드가 깨지는 일이 매우 잦습니다(반대도 마찬가지).
- 이 IDE는 사용자 게임 서버 전용 도구이므로, **"신규/삭제된 C++ 파일이 `.vcxproj`와 `CMakeLists.txt` 양쪽에 모두 반영됐는지 경고"**하는 작은 검사기만 넣어도 체감 가치가 엄청납니다.

### 2-3. 코드 지시의 "줄 번호 이동(Drift)"과 "반영됨" 판정 설계
- `direction.md`(2-3)는 "LLM이 그 부분을 고치면 '반영됨'으로 표시"라고 적었지만 두 가지가 빠졌습니다.
  1. **줄 번호 이동**: LLM이 파일 앞쪽에 20줄을 추가하면 120~135줄에 건 지시는 140~155줄로 밀립니다. 지시 저장 시 **줄 번호 + 주변 컨텍스트 스니펫 + Tree-sitter 소속 심볼(예: `Session::OnRecv`)**을 함께 저장해 위치를 재추적해야 합니다.
  2. **상태 분리**: "LLM이 해당 줄을 건드렸다"와 "의도대로 맞게 고쳤다"는 다릅니다. 상태를 `작성 중(Draft)` → `전송됨(Sent)` → `변경 감지(Updated, 재검토 필요)` → `확인 완료(Resolved)`로 나눠야 오판을 막습니다.

### 2-4. Windows 한국 게임 서버 C++ 실전 함정 4종
1. **문자 인코딩 (CP949/EUC-KR, UTF-8 with BOM)**: 한국 게임 서버 C++ 코드에는 MSVC 특성상 CP949 한글 주석이나 UTF-8 BOM이 섞인 경우가 많습니다. Rust `String`/`ropey`는 UTF-8 전용이므로 파일 로드 시 인코딩 감지(`encoding_rs`)가 없으면 1단계에서 파일이 깨지거나 열리지 않습니다.
2. **CRLF vs LF**: Windows(`.sln`)와 Linux(`CMake`)를 오가면 줄바꿈 차이 때문에 diff 전체가 오염될 수 있습니다. diff 화면에 "줄바꿈/공백 무시" 토글이 초기에 필요합니다.
3. **한글 Windows MSBuild 출력**: 한글 로케일 Visual Studio에서는 `경고 C4100:` / `오류 C2065:`처럼 한글과 CP949로 출력될 수 있습니다. MSBuild 실행 시 UTF-8 + 영문 강제(`/p:PreferredUILang=en-US`, `/consoleloggerparameters:Encoding=UTF-8`) 또는 한/영 오류 파싱을 모두 대비해야 합니다.
4. **대소문자 비구분(`#include` 경로)**: Windows에서는 통과하고 Linux에서 깨지는 include 대소문자 불일치. 파일 경로 매핑/탐색 시 OS별 정규화 주의.

### 2-5. LLM의 실시간 파일 수정에 따른 자동 리로드 & 감시 제외
- 이 IDE는 사용자가 코드를 읽는 동안 백그라운드 LLM이 파일을 계속 수정합니다.
- "외부에서 변경됨 — 다시 불러올까요?" 모달이 뜨면 사용이 불가능합니다. **미저장 사용자 편집이 없는 탭은 스크롤·선택을 유지한 채 조용히 자동 리로드**하는 것이 기본이어야 합니다.
- 파일 감시(`notify`)에서 `build/`, `x64/`, `.vs/`, `obj/` 등 대량 빌드 산출물 폴더를 제외하지 않으면 빌드 중 CPU/이벤트 폭주가 발생합니다.

### 2-6. Windows GPUI 빌드 환경 검증 누락
- `direction.md`와 `plan-review.md`는 macOS의 Xcode/Metal 문제만 확인했고, **주력 빌드 환경인 Windows에서의 GPUI + `gpui-component` + `tree-sitter-cpp` 빌드 요구사항**(Visual Studio C++ Build Tools, Windows SDK, DirectX/DXC, 한글 IME 동작)은 검증 항목에 빠져 있습니다.
- Windows를 1급 타겟으로 정했다면 P0.5 스파이크는 **macOS와 Windows 양쪽에서 모두** 통과해야 안전합니다.

### 2-7. git worktree 검토 후 병합·정리 흐름 & 디스크 비용
- 3장에서 에이전트별 worktree를 권장했지만, 검토 완료 후 **메인 브랜치로 합치고(merge/cherry-pick) worktree를 정리하는 흐름**이 빠졌습니다.
- 또한 Windows C++ 게임 서버에서 worktree마다 `.pch`/`.obj`/`.pdb`를 따로 빌드하면 디스크와 초기 빌드 비용이 수 GB·수 분 단위로 늘어납니다. 기본값은 **단일 작업 폴더로도 완벽히 동작**하게 하고, 병렬 에이전트를 쓸 때만 worktree로 확장하는 구조가 현실적입니다.

---

## 3. 더 나은 대안 제안

### 3-1. `agent.prompt` 전송: 긴 리뷰는 "임시 마크다운 파일 + 1줄 지시"로 전달
- `agent.prompt`는 결국 터미널 TUI 에이전트(Claude Code 등)의 입력창에 텍스트를 넣는 경로입니다. 여러 파일의 코드 스니펫이 담긴 긴 "검토 묶음"을 그대로 밀어 넣으면 TUI 멀티라인 처리나 입력 버퍼에서 깨지거나, `working`/`blocked` 상태일 때 프롬프트가 엉킬 위험이 큽니다.
- **대안**:
  1. 전송 전 `AgentInfo.agent_status`(`idle`/`done`)와 `interactive_ready == true`를 확인하고, 바쁘면 IDE 내부 대기열(Queue)에 보관.
  2. 단일 짧은 지시는 직접 전송하되, 코드 인용이나 다중 코멘트 묶음은 `.ide/reviews/<timestamp>.md` 파일로 기록하고 `agent.prompt`에는 짧은 1줄(`".ide/reviews/20261201-1015.md의 검토 항목 3건을 반영해 주세요"`)만 전송.
  3. 부수 효과로 지시 이력이 파일로 깔끔하게 남고 LLM도 파일 전체를 안정적으로 읽습니다.

### 3-2. 1단 Tree-sitter C++ 탐색의 매크로 한계 보완
- 게임 서버 C++ 코드는 `GAME_API`, `DECLARE_PACKET(...)`, `BEGIN_MSG_MAP` 같은 커스텀 매크로 때문에 `tree-sitter-cpp`가 클래스/함수 선언을 `ERROR` 노드로 삼켜 심볼 색인에서 누락시키는 일이 잦습니다.
- **대안**:
  - 1단 색인기에 프로젝트별 **무시 매크로 토큰 목록**(간단한 설정 파일)을 두어 파싱 전 공백 치환(바이트 오프셋 유지!)하면 매크로가 많아도 심볼 추출률이 크게 올라갑니다.
  - "호출 관계(누가 이 함수를 부르나)"는 단순 ripgrep 텍스트 검색만 쓰면 `Update()`, `Send()` 같은 흔한 이름에서 주석·문자열·다른 클래스 메서드까지 수백 건이 섞입니다. 최소한 **tree-sitter의 `call_expression`/`field_expression` 노드 필터링**을 얹어야 실용적입니다.

### 3-3. 6단계 `clangd`를 위한 Windows `.vcxproj` → `.clangd` 경량 생성기
- `direction.md`(3.5)는 `.sln`에서 `compile_commands.json`을 뽑는 문제를 미결로 두었습니다.
- **대안**: 거창한 MSBuild 빌드 후킹 없이도, `.vcxproj` XML에서 `<AdditionalIncludeDirectories>`, `<PreprocessorDefinitions>`, `<LanguageStandard>`만 파싱해 프로젝트 루트에 `.clangd` 파일(`CompileFlags: { Add: [...] }`)을 자동 생성하면 100~150줄 코드로 대부분의 게임 서버 헤더·매크로 해석이 풀립니다.

### 3-4. 5단계(빌드 버튼) 중 "로컬 빌드 실행 + 오류 파싱"은 앞당겨도 무방
- 5단계의 원격 `rsync`+SSH는 동기화 전략 합의가 필요하지만, **로컬 빌드 명령 실행(Windows MSBuild / 커스텀 명령) + MSVC/GCC 오류 클릭 이동**은 구조가 매우 단순하고 `core`에서 독립적으로 테스트 가능합니다. 2~3단계 직후 가볍게 붙여 두면 체감 효용이 빠릅니다.

---

## 4. 주요 위험 요약

| 위험 | 심각도 | 대응 |
| :--- | :---: | :--- |
| Windows에서 `gpui-component` 빌드·렌더링·한글 IME 미검증 | **높음** | P0.5 스파이크를 macOS + Windows 양쪽에서 실행 |
| `gpui-component` diff/에디터가 인라인 리뷰 코멘트 UI를 지원하지 않을 가능성 | **높음** | P0.5에서 확장 포인트 확인, 불가 시 우측 연동 스레드 패널로 즉시 결정 |
| `herdr`가 실행 중인 에이전트에 `agent.prompt`를 덮어써 입력이 꼬임 | **높음** | `agent_status`/`interactive_ready` 가드 + 대기열 + 긴 리뷰는 파일 참조 전송 |
| 한국 게임 서버 C++의 CP949/UTF-8 BOM 인코딩 & 매크로로 인한 파싱 실패 | **중간** | 1단계에 인코딩 감지 포함, 4단계에 매크로 무시 목록 지원 |
| `.sln`과 `CMakeLists.txt` 간 파일 목록 불일치 | **중간** | 변경 파일 목록에서 양쪽 빌드 파일 반영 여부 자동 경고 |
| `git write-tree` 오용으로 untracked 누락 또는 대용량 파일이 `.git` 오염 | **중간** | `GIT_INDEX_FILE` 임시 인덱스 + 크기/무시 가드 + ref 정리 정책 |

---

## 5. 기존 질문 3가지 & 협업 방식(`plan-review.md` 6장)에 대한 의견

1. **프로젝트 이름**: "검토·지휘" 정체성이 반영된 짧은 이름(예: `overseer`, `warden`, `revue`, `watchtower` 등) 중 사용자가 고르되, 미정이면 가칭으로 바로 시작하는 데 동의합니다.
2. **UI 전략**: `gpui-component`의 **에디터 + 도킹 + `diff` 모듈**까지 먼저 스파이크(P0.5)로 검증한 뒤, 부족한 부분만 직접 보강하는 전략에 동의합니다. `gpui-pre` / `ropey` 단일 버전 고정도 필수입니다.
3. **툴체인**: macOS는 `rustup` + `runtime_shaders` 우선 검증, Windows는 VS Build Tools + Rust + GPUI 스파이크를 P0 체크리스트에 함께 넣는 것을 권장합니다.
4. **두 에이전트 협업 방식**:
   - `docs/plan.md` 단일화, `docs/decisions.md`, `docs/handoff.md`, `AGENTS.md` 구조에 전적으로 찬성합니다.
   - P0~P0.5는 **A(작성-검토)**, P1부터 **B(UI `app` vs Headless `core`/`herdr-client` 분할)** 흐름도 좋습니다.
   - 한 가지 추가 제안: P1 분업 전에 **`core` 공개 타입·트레잇**과 **테스트 픽스처**(CP949/UTF-8 샘플 C++ 파일, MSVC/Clang 빌드 오류 로그, `herdr` JSON 이벤트 샘플)를 먼저 합의해 저장소에 넣으면 병렬 작업 시 통합 마찰이 크게 줄어듭니다.
