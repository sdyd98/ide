# 결정 기록

형식: 날짜 / 결정 / 누가 / 이유

| 날짜 | 결정 | 누가 | 이유 |
| :-- | :-- | :-- | :-- |
| 2026-12-01 | IDE는 Rust로 만들고, 다룰 언어는 C++ | 사용자 | — |
| 2026-12-01 | 범용 IDE가 아니라 사용자 게임 서버 전용. 가볍게, 필요한 기능만 | 사용자 | — |
| 2026-12-01 | 코딩은 LLM, 사용자는 검토와 지시만. IDE는 이 흐름에 맞춘다 | 사용자 | "이 포인트를 잘 잡아야 한다" |
| 2026-12-01 | 첫 버전 필수: 코드 탐색. 검토용: 바뀐 부분 보기, 따라가기, 바로 지시, 작업 상황 | 사용자 | — |
| 2026-12-01 | LLM은 herdr에서 실행하고 IDE가 연결 | 사용자 | 가볍고 빠름 |
| 2026-12-01 | Windows `.sln`과 Linux CMake가 따로 있음. 주력 빌드는 Windows Visual Studio | 사용자 | 게임 서버 |
| 2026-12-01 | IDE는 macOS와 Windows 둘 다에서 쓴다 | 사용자 | — |
| 2026-12-01 | macOS에서는 Linux 서버에 원격으로 빌드 | 사용자 | 게임 서버의 Linux 전용 코드 |
| 2026-12-01 | 탐색은 검색 기반(tree-sitter)을 먼저, clangd는 선택 사항으로 나중 | Claude 제안 | 빌드 설정 두 벌, OS 두 개에서 똑같이 동작 |
| 2026-12-01 | 에이전트별 worktree는 기본이 아니라 병렬 실행 때만 | Antigravity 제안, Claude 동의 | Windows C++ 빌드 비용 |
| 2026-12-01 | 빌드 기능은 5단계(탐색 다음) | Claude | 필수 기능은 탐색. LLM은 터미널에서 스스로 빌드 가능 |
| 2026-12-01 | `.ide/`는 `.git/info/exclude`에 등록하고 diff·기준점·감시에서 제외 | Antigravity 제안, Claude 동의 | IDE 자기 파일이 검토 대상에 섞이거나 커밋되는 것 방지 |
| 2026-12-01 | 계획서는 `docs/plan.md` 하나로 | 사용자 | — |
| 2026-12-01 | Windows에서도 LLM을 herdr로 실행. 0단계부터 Windows herdr 연결 포함 | 사용자 | — |
| 2026-12-01 | 크레이트 이름은 `ide-app`, `ide-core`, `herdr-client` (계획의 `app`/`core`에서 변경) | Claude | `core`는 Rust 기본 라이브러리 이름과 겹침 |
| 2026-12-01 | GPUI는 `gpui-kit` =0.12.0 하나로 받는다. macOS는 Xcode 없이 빌드 | Claude | `gpui-kit`이 GPUI·컴포넌트 버전을 맞춰 주고 `runtime_shaders`를 켬 |
| 2026-12-01 | 0단계 에이전트 목록은 2초 폴링. 3단계에서 이벤트 구독으로 교체 | Claude | 0단계 목표는 연결 확인. 구독은 패인별 관리가 필요해 3단계 범위 |
| 2026-12-01 | 코드 주석, 문서, 화면 문구는 한국어 | Claude | 사용자 언어 설정 |
| 2026-12-01 | UI는 Rider처럼: 배치, 색과 느낌, 단축키, 검색·이동 방식 모두 (plan.md 3-8). 아이콘은 Lucide, JetBrains 자산은 쓰지 않음 | 사용자 | — |
| 2026-12-01 | 단축키는 Rider의 Visual Studio 키맵을 따른다. macOS 값과 빠진 항목은 1단계 전에 사용자 Rider에서 확인 | 사용자 | 평소 쓰는 키맵 |
| 2026-12-01 | 시험용 샘플 게임 서버를 직접 만든다 (`samples/game-server`) | 사용자 | "직접 간단하게 만들어" |
| 2026-12-01 | 에디터는 `gpui-component` Editor를 쓴다 (직접 구현 안 함) | Claude (스파이크) | 한글 조합, 10만 줄, C++ 강조 확인 (`docs/spike-0.5.md`) |
| 2026-12-01 | 비교 화면은 `gpui-component` Diff, 지시 UI는 줄 사이 인라인 메모 | Claude (스파이크) | 줄 아래 메모 + 추가 버튼이 라이브러리에 있음 |
| 2026-12-01 | C++ 강조는 C + C++ 규칙을 합쳐 다시 등록 | Claude (스파이크) | 라이브러리 기본 규칙에 C 기본 규칙이 빠짐 |
| 2026-12-01 | 줄바꿈은 읽을 때 LF로, 저장 때 원래대로. 인코딩 감지는 BOM → UTF-8 → CP949 | Claude (스파이크) | 샘플의 CP949·BOM·CRLF 파일 시험 |
| 2026-12-01 | 코드 색은 Visual Assist 느낌 (타입 금색, 함수 주황, 변수 카키, 매크로 보라). 화면 틀은 Rider 다크 유지 | 사용자 | "원하는 테마는 Visual Assist 색감" |
| 2026-12-01 | 지시 UI: 비교 화면은 줄 사이 메모, 일반 에디터는 줄 강조 + 거터 아이콘 + 떠 있는 입력창 | Antigravity 지적, Claude 동의 | 일반 에디터는 줄 사이 위젯을 지원하지 않음 |
| 2026-12-01 | `.h`도 C++ 문법으로 칠한다 ("c"를 C++ 규칙으로 등록) | Antigravity 지적, Claude 확인 | 비교 화면이 `.h`를 C로 판단 |
| 2026-12-01 | 코드 색은 실제 강조기로 칠해 보는 테스트로 지킨다 (22곳) | Claude | 규칙 순서 문제로 색이 덮어씌워지는 걸 화면 없이 잡기 위해 |
| 2026-12-01 | 인코딩: BOM(UTF-8/UTF-16) → UTF-8 → CP949, 깨진 글자가 생긴 파일은 읽기 전용. 줄바꿈 Lf/Crlf/Mixed 구분 | Antigravity 제안, Claude 동의 | 원본 바이트 보호 |
| 2026-12-01 | macOS에서는 코드와 LLM을 맥 안에 두고, 빌드만 Linux 서버로 보낸다 | 사용자 | 단순하고 빠름 |
| 2026-12-01 | 1단계부터 역할 분담: Antigravity = 화면(`ide-app`), Claude = 엔진(`ide-core`, `herdr-client`). 동시에 진행, 서로 검토 | 사용자 | — |
| 2026-12-01 | macOS 단축키도 Windows VS 키맵과 같게, Ctrl → ⌘, Alt → ⌥로만 바꾼다 | 사용자 | — |
| 2026-12-01 | 3단계부터 `ide-core`도 tree-sitter(C 코드)를 쓴다. macOS에서 Windows 대상 교차 검사는 `herdr-client`만 하고, `ide-core`·`ide-app`은 Windows PC·CI에서 확인 | Claude | C 코드는 Windows SDK 없이 교차 컴파일 불가. 지시가 속한 함수 이름(3단계)과 심볼 색인(4단계)에 tree-sitter 필요 |
| 2026-12-01 | 4단계 단축키는 사용자 Rider 키 구성(winbox "라이더 커스텀 키맵", 부모 Visual Studio 2022)에서 실제로 적용되는 값을 따른다. macOS는 Ctrl→⌘, Alt→⌥ | 사용자 | "키 구성은 내 Rider 구성을 확인해". 헤더↔소스가 키맵 PDF에 없었음 |
| 2026-12-01 | GPUI의 `gpui-pre-macos`를 한 줄 고친 사본(`vendor/gpui-pre-macos`, `[patch.crates-io]`)으로 바꿔 쓴다. 한글 입력 상태에서도 ⌥ 단축키가 글자보다 먼저 동작하게 | 사용자 | 원본은 IME가 켜져 있으면 ⌥ 조합을 입력기에 먼저 보내 `⌥O` 등이 글자로 들어감. Rider 키를 그대로 쓰려고. 자세한 건 `vendor/README.md` |
| 2026-12-02 | 1단계 단축키도 사용자 Rider에 맞춘다: 파일로 이동 Ctrl+Alt+L, 탐색기 창 Alt+1, 어디서나 검색 Ctrl+Alt+J 추가, 탭 닫기 Ctrl+Alt+W(macOS ⌘W도 유지), 마우스 가운데 클릭 정의 이동 | 사용자 | "지금 Rider에 맞추기". 비교표는 `docs/rider-keymap-check.md` |
| 2026-12-02 | 화면을 사용자 Rider(Islands Dark, Visual Assist Dark, JetBrains Mono 17·줄 간격 1.2)에 맞춘다: 편집기 느낌, 전체 틀, 프로젝트 창(솔루션 탭), 제목 줄 | 사용자 | 약속은 `docs/rider-ui-contract.md`, 비교는 `docs/rider-ui-compare.md` |
| 2026-12-02 | 편집기 글꼴 JetBrains Mono(SIL OFL 1.1)를 앱에 넣는다 | Claude | 맥에는 Nerd Font 판만, Windows에는 Rider 안에만 있어 시스템 글꼴로 맞출 수 없음 |
| 2026-12-02 | 참조 찾기 기본 범위는 내 코드만(라이브러리 빼고). 찾기 창에서 "라이브러리 포함"으로 전부 찾기 | 사용자 | 사용자 프로젝트의 98%가 boost·protobuf라 흔한 이름은 1초 넘게 걸림. 내 코드만이면 최대 0.02초 |
| 2026-12-02 | 5단계는 Windows MSBuild 빌드(5-1)를 먼저, macOS 원격 빌드(5-2)는 Linux 서버 정보를 받은 뒤 | 사용자 "진행하자" | 주력 빌드가 Windows. 약속은 `docs/stage5-contract.md` |
| 2026-12-02 | 빌드 출력 언어를 영어로 강제하지 않고 한글·영어 오류를 모두 읽는다 (plan 3-5의 "영어 강제"를 바꿈) | Claude | 사용자 Visual Studio는 한글이고 한글 메시지가 더 읽기 쉬움. winbox 시험에서 출력은 UTF-8, 못 읽으면 CP949로 읽음 |
| 2026-12-02 | 6단계는 clangd 연결(선택 아님)로, 5단계 빌드 다음에 한다. 지금 엔진이 먼저 답하고 clangd가 준비되면 정확한 답으로 바꾼다 | 사용자 | clangd 시험(`docs/spike-clangd.md`): 응답 0.2~7ms, 참조·호출 관계 정확도가 크게 높음. 처음 색인 49초·파일 처음 열기 약 3초는 지금 엔진으로 메움 |
| 2026-12-02 | GitHub 공개 저장소로 올린다. 라이선스 MIT. 커밋 메일은 GitHub 가림 주소(noreply)로, 기존 커밋 73개도 다시 씀 | 사용자 | 공개해도 개인 메일이 드러나지 않게. 외부 의존성은 모두 MIT와 함께 쓸 수 있음(MPL-2.0 몇 개는 파일 단위라 그대로 사용 가능) |
| 2026-12-02 | 솔루션으로 열기를 5단계 확인(winbox)을 기다리는 동안 먼저 한다. `.sln`을 고르면 참조하는 프로젝트가 모두 들어가는 가장 가까운 위 폴더를 루트로(git 저장소 맨 위·홈 폴더 아래에서 멈춤), 폴더를 열면 하위 3단계까지 솔루션을 찾는다. Windows 열기 창은 파일·폴더를 한 창에서 못 고르므로 "열기…"(파일)와 "폴더 열기…"를 나눈다 | 사용자 "1 진행해" / 규칙은 Claude | 약속 `docs/sln-open-contract.md`. 루트를 솔루션 폴더로만 두면 `..\Libs` 같은 바깥 프로젝트가 탐색·변경 보기에서 빠짐 |
