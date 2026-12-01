# IDE 방향 정리

> 최종 계획은 `docs/plan.md`. 이 문서는 근거 기록이다.

- 작성: Claude, 2026-12-01
- 근거: 사용자 답변 (아래 0장). 기존 계획서 검토는 `docs/plan-review.md`.

---

## 0. 사용자가 정한 것

| 항목 | 답 |
| :-- | :-- |
| IDE를 만드는 언어 | Rust (GPUI) |
| IDE로 다룰 언어 | C++ |
| 대상 프로그램 빌드 방식 | CMake + **Visual Studio 빌드도 필수. 주력 빌드는 Windows** |
| 성격 | 범용 아님. 사용자 프로그램 전용, 가볍고 빠르게, 필요한 기능만 하나씩 |
| **작업 방식** | **실제 코딩은 LLM이 한다. 사용자는 가볍게 검토만 한다.** ← 가장 중요한 전제 |
| 꼭 필요한 기능 | 코드 탐색 |
| 검토할 때 필요한 것 | 바뀐 부분 한눈에 보기 / 바뀐 코드 따라가기 / 코드에 바로 지시 / 작업 상황 보기 (넷 다) |
| LLM 실행 위치 | herdr에서 실행하고 IDE가 herdr에 연결 |

---

## 1. 이 IDE의 정체성

**"C++ 코드를 타이핑하는 IDE"가 아니라 "LLM이 쓴 C++ 코드를 읽고, 검토하고, 지시하는 IDE".**

그래서 우선순위가 일반 IDE와 거꾸로다.

| 일반 IDE에서 핵심 | 이 IDE에서 |
| :-- | :-- |
| 자동완성, 스니펫, 리팩토링 단축키 | 후순위 (LLM이 함) |
| 디버거 | 후순위 (필요해지면) |
| 통합 터미널 | 안 만듦 (herdr가 함) |
| 변경 비교(diff) | **핵심** |
| 코드 탐색(정의·참조·호출 관계) | **핵심** |
| 코드 위에서 LLM에게 지시 | **핵심 (이 IDE만의 기능)** |
| 에이전트 상태·빌드 결과 | **핵심** |

---

## 2. 핵심 기능 4가지

### 2-1. 바뀐 부분 한눈에
- 변경 파일 목록 + 전/후 비교(diff) 화면.
- **"검토 기준점"** 개념: 사용자가 "검토 완료"를 누른 시점을 기억하고, 그 뒤로 LLM이 바꾼 것만 보여준다. LLM이 커밋을 하든 안 하든 동작해야 한다.
  - 구현 아이디어: 검토 완료 시점의 작업 트리를 git 객체로 저장(`git write-tree` 등)해 숨은 ref로 보관 → 현재와 비교.
- git은 처음엔 `git` 명령을 호출해서 쓴다(가볍고 정확). 느려지면 `gix`로.

### 2-2. 바뀐 코드 따라가기
- diff에서 한 줄을 누르면 전체 파일의 그 위치로 이동.
- clangd로: 정의 이동, 참조 찾기, **호출 관계(누가 이 함수를 부르나)**, 헤더↔소스 전환.
- CMake에서 `CMAKE_EXPORT_COMPILE_COMMANDS=ON`으로 `compile_commands.json`을 만들어 clangd에 준다.
- 보기 위주라 에디터는 `gpui-component` 코드 에디터로 충분하다. 직접 에디터 캔버스를 만들 이유가 사라졌다.

### 2-3. 코드에 바로 지시
- 줄을 고르고 지시를 쓰면 → 파일·줄 범위·해당 코드·지시를 묶어 LLM에게 보낸다.
- 여러 개를 모아 한 번에 보내는 "검토 묶음" 방식도 지원(PR 리뷰처럼).
- 보낸 지시는 기록으로 남기고, LLM이 그 부분을 고치면 "반영됨"으로 표시.
- 전달 경로: herdr 소켓 API의 `agent.prompt`.

### 2-4. 작업 상황 보기
- herdr 소켓 API `events.subscribe`로 `pane.agent_status_changed` 같은 이벤트를 받아 에이전트별 상태(작업 중/대기/완료)를 실시간 표시. 폴링하지 않는다.
- 빌드: CMake 빌드 버튼 + 오류 클릭 시 해당 줄로 이동. 선택 사항으로 "LLM이 작업을 끝내면 자동 빌드".

(herdr API에 `agent.list`, `agent.prompt`, `agent.read`, `events.subscribe`, `pane.agent_status_changed`가 있는 것을 `herdr api schema`로 확인함. 소켓 경로는 환경변수 `HERDR_SOCKET_PATH`.)

---

## 3. 설계상 중요한 결정 하나: 에이전트별 작업 공간

여러 LLM이 **같은 폴더를 동시에 고치면 "누가 뭘 바꿨는지"를 구분할 수 없고**, 서로 덮어쓸 수 있다.

- 권장: 에이전트마다 **git worktree**(같은 저장소의 별도 작업 폴더)를 하나씩 준다. herdr에 worktree 기능이 있다.
- 그러면 IDE는 에이전트별 변경을 깔끔하게 따로 보여줄 수 있다.
- 비용: worktree마다 CMake 빌드 폴더와 clangd 인덱스가 따로 필요. 검토 중인 worktree에만 clangd를 띄우는 식으로 줄인다.

---

## 3.5 Windows / Visual Studio 빌드 (사용자 추가 요구)

주력 빌드가 Windows + Visual Studio라서 아래가 바뀐다.

- **Windows 지원이 필수가 됨.** (원래 4장의 "Windows 지원 안 함"은 폐기.) GPUI와 `gpui-component`는 Windows를 지원한다. herdr도 Windows 빌드(preview 채널)와 SSH 원격 머신 기능이 있다(`herdr --default-config`, `herdr machine --help`로 확인).
- **빌드 실행**: `cmake --build <dir> --config Debug`는 Visual Studio 생성기에서도 동작(내부적으로 MSBuild 호출). CMake가 아닌 `.sln`이면 `vswhere`로 MSBuild를 찾아 `msbuild X.sln /m /p:Configuration=...`.
- **오류 형식이 다름**: MSVC/MSBuild는 `path(line,col): error C2065: ... [proj.vcxproj]` 형식. clang/gcc의 `path:line:col: error:`와 둘 다 파싱해야 한다.
- **코드 탐색(clangd)의 함정**: CMake의 `CMAKE_EXPORT_COMPILE_COMMANDS`는 Makefile/Ninja 생성기에서만 동작하고 **Visual Studio 생성기에서는 `compile_commands.json`을 만들지 않는다.**
  - 대응 후보: 탐색용으로만 "Ninja + MSVC" 구성을 따로 한 번 돌려 `compile_commands.json`을 얻는다(실제 빌드는 계속 Visual Studio).
  - `.sln`이 CMake로 생성된 게 아니라 따로 관리된다면 MSBuild 프로젝트에서 컴파일 명령을 뽑는 별도 방법이 필요하다.
- **실행 위치 (사용자 결정)**: **맥과 Windows 둘 다에서 IDE를 쓰고, 각자 그 자리에서 빌드한다.** → IDE는 처음부터 두 OS에서 빌드·실행돼야 한다. 맥은 Linux 서버에 SSH로 CMake 빌드(5장 메모), Windows는 그 자리에서 Visual Studio(`.sln`) 빌드.
  - 경로 구분자, 줄바꿈(CRLF), 파일 감시, 셸(cmd/PowerShell vs zsh) 차이를 `core`에서 감싼다.
  - CI에서 macOS + Windows 둘 다 빌드한다.
- **대상 프로그램 (사용자 답)**: **게임 서버.** Windows용 `.sln`(직접 관리)과 Linux용 CMake가 **따로** 있다. 빌드 설정이 두 벌이다.
  - Windows `.sln`은 CMake가 만든 게 아니므로 `compile_commands.json`을 CMake로 얻을 수 없다. MSBuild 프로젝트에서 컴파일 명령을 뽑는 방법이 따로 필요하다.
  - Linux CMake 설정은 `compile_commands.json`을 만들 수 있지만, 맥에서 clangd가 Linux 전용 헤더(epoll 등)를 못 찾아 오류 표시가 시끄러울 수 있다.

### 코드 탐색을 2단으로 (권장)
빌드 설정이 두 벌이고 OS가 두 개라서, clangd 하나에만 기대면 준비가 무겁고 OS마다 결과가 달라진다.
1. **1단: 검색 기반 탐색 (기본, 두 OS 공통)** — tree-sitter-cpp로 심볼(클래스·함수·멤버) 위치를 색인하고, ripgrep 엔진으로 참조를 찾는다. 빌드 설정이 없어도 즉시 동작하고 맥/Windows 결과가 같다. GitHub 코드 탐색과 같은 방식. LLM 코드 검토에는 대부분 이걸로 충분.
2. **2단: clangd (선택, 정밀)** — `compile_commands.json`이 준비된 쪽에서만 켠다. 오버로드·템플릿·매크로처럼 1단이 헷갈리는 경우에 쓴다. 오류 표시는 기본으로 끄고, 오류 확인은 실제 빌드 결과로 한다.
→ 5장의 4단계(clangd)는 "1단 검색 기반 탐색"으로 바꾸고, clangd는 그 뒤로 미룬다.

---

## 4. 만들지 않는 것 (지금은)

자동완성 UI, 디버거, 통합 터미널, 플러그인 시스템, Rust 언어 지원, 범용 언어 지원, Linux 지원, 셰이더 지원.
필요해지면 "언제 쓰는지" 한 줄을 적고 붙인다.

---

## 5. 단계 (각 단계가 끝나면 바로 쓸 수 있게)

| 단계 | 내용 | 끝나면 할 수 있는 것 |
| :-- | :-- | :-- |
| 0 | Rust 설치, Xcode 문제 해결(`runtime_shaders` 또는 Xcode 설치), git init, 빈 창, herdr 연결 확인 | 창이 뜨고 herdr 에이전트 목록이 보인다 |
| 1 | 파일 트리, 파일 열기, C++ 강조(tree-sitter-cpp), 빠른 파일 열기 | C++ 프로젝트를 빠르게 훑어본다 |
| 2 | 변경 목록 + diff + 검토 기준점 | LLM이 바꾼 것만 골라 본다 |
| 3 | 에이전트 상태 패널 + 줄 골라 지시 보내기 | IDE에서 LLM을 지휘한다 |
| 4 | 검색 기반 탐색(tree-sitter 심볼 색인 + 참조 검색) + 헤더↔소스 전환 | 바뀐 코드를 따라가며 검토한다 (맥·Windows 동일) |
| 5 | 빌드 버튼 + 오류 이동. Windows: `.sln`을 MSBuild로. 맥: Linux 서버에 SSH로 CMake 빌드 (+ 작업 끝나면 자동 빌드) | 검토 → 지시 → 빌드 확인이 한 화면에서 |
| 6 (선택) | clangd 정밀 탐색 | 템플릿·오버로드가 많은 곳도 정확히 |

순서 이유: 2·3이 이 IDE만의 가치라 먼저. 탐색은 빌드 설정 없이 되는 검색 기반으로 먼저, clangd는 필요해지면.

### 5단계 원격 빌드(맥 → Linux 서버) 메모
- 사용자 답: 맥에서는 **Linux 서버에 원격으로** 빌드한다.
- 정해야 할 것: LLM이 맥에서 바꾼(아직 커밋 안 된) 코드를 서버로 어떻게 보내나 — `rsync`로 작업 폴더 동기화(빠름, 커밋 불필요) vs git push/pull(깔끔하지만 커밋 필요). 기본값으로 `rsync` 권장.
- 서버 빌드 오류의 경로(`/home/.../src/x.cpp`)를 맥 경로로 바꿔야 클릭 이동이 된다 → 경로 매핑 설정 하나.
- herdr에 SSH 머신 기능이 있으니, 서버 쪽 작업도 herdr를 통해 볼 수 있는지 5단계에서 확인.

크레이트는 처음엔 2~3개: `app`(화면), `core`(git·diff·clangd·CMake), 필요하면 `herdr-client`.

---

## 6. 아직 모르는 것

- 게임 서버 코드가 맥·Windows 각각 어디에 있는지 (이 맥에서 찾지 못함) — 1단계 전에 필요
- 맥 → Linux 서버 코드 동기화 방법 (rsync 권장) — 5단계 전에 필요
- 프로젝트 규모(파일 수, 가장 큰 파일 크기) — 성능 목표 기준
- 프로젝트 이름
- 두 에이전트(Claude, Antigravity) 역할 분담
