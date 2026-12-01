# 작업 넘기기 기록

새 기록을 위에 추가한다. 형식: 한 일 / 확인한 것 / 확인 못 한 것 / 다음 할 일 / 질문

---

## 2026-12-01 · Claude · 1단계 엔진 (`stage1-engine` 브랜치)

### 한 일 (약속 문서 `docs/stage1-contract.md` 2장 그대로)
- `ide-core::text`: 인코딩 감지(BOM UTF-8/UTF-16 LE/BE → UTF-8 → CP949), 깨진 글자 → `is_lossy()`(저장 거부), 줄바꿈 LF 통일과 복원(CRLF, 혼합은 고치지 않은 줄의 원래 줄바꿈 유지), 임시 파일에 쓰고 바꿔치기 저장(권한 유지). CP949로 못 쓰는 글자는 줄 번호와 함께 오류.
- `ide-core::project`: 프로젝트 열기, `list_dir`(한 단계, 폴더 먼저, 대소문자 무시 이름순), 무시 규칙(항상 무시 목록 + `.gitignore` + `.git/info/exclude`), `scan_files`, 퍼지 검색(`search`, 강조 위치 포함).
- `ide-core::watch`: 100ms 묶음 파일 감시, 무시 경로 제외, 이름 바꾸기는 Removed + Created.
- `crates/ide-core/examples/scan_bench.rs`: 목록·검색 속도 재기.

### 확인한 것
- `ide-core` 테스트 21개 통과 (샘플 게임 서버의 CP949 파일 그대로 저장 시 바이트 동일 포함). 감시 테스트 반복 실행도 통과.
- clippy (macOS, Windows 대상) 통과.
- 속도 (release): 파일 42,904개 폴더 목록 263ms, 검색 한 번 2~7ms.

### 화면 쪽에 알릴 것
- **열린 파일에 `FileEvent::Created`가 와도 다시 읽기** (저장 방식에 따라 Changed 대신 Created가 옴). `watch.rs` 모듈 설명 참고.
- `FileIndex::paths()`와 `FileIndex::from_paths()`를 추가로 열어 둠 (약속 문서에 없던 것, 쓸 일 있으면 사용).
- `ALWAYS_IGNORED`는 공개 상수. 상태바·설정 화면에서 보여 줄 수 있음.

### 확인 못 한 것
- Windows 실기 (파일 감시는 Windows에서 ReadDirectoryChangesW를 쓴다).
- 실제 게임 서버 규모에서의 속도 (`scan_bench`로 재면 됨).

---

## 2026-12-01 · Claude · 스파이크 검토 반영 (`docs/review-spike-antigravity.md`)

| # | 지적 | 처리 |
| :-- | :-- | :-- |
| 1 | C++ 강조 우선순위로 색이 덮어씌워짐, `.h` 강조 꺼짐, 캡처 이름 불일치 | **실제 강조기로 칠해 보는 테스트(22곳)를 먼저 만들어 확인.** 지적 중 메서드 호출(`session_.Send`, `OnLogin`, `memcpy`)은 실제로는 주황으로 정상이었음. 실제 문제 8곳(클래스 이름, `GAME_API`, `std::`, `auto`, `this`, `'\0'`, `true`, `nullptr`)은 보강 규칙으로 고침. `.h`는 "c"도 C++ 규칙으로 등록. `class GAME_API Session`을 분석기가 함수로 잘못 읽는 경우도 처리 |
| 2 | 일반 에디터는 줄 사이 메모 불가 | 맞음. 결정 보완: 비교 화면 = 줄 사이 메모, 에디터 = 줄 강조 + 거터 아이콘 + 떠 있는 입력창 (plan 3-3) |
| 3 | CP949 diff 깨짐, 깨진 글자 저장 위험, UTF-16 BOM, 혼용 줄바꿈 | 맞음. plan 3-7에 반영 (1·2단계 `ide-core`에서 구현) |
| 4 | 큰 파일 691ms, 메모리 290MB, 스크롤·입력 지연 미측정 | 1단계 작업으로: 원인 분리 계측, 큰 파일은 강조·접기 지연/해제, 탭 닫을 때 메모리 회수 |
| 5 | 샘플에 빠진 것 (여러 프로젝트 `.sln`, 플랫폼 전용 파일, pch·`.inl`, 선언 숨기는 매크로, UTF-16·혼용 줄바꿈, 임시 git 저장소 헬퍼) | 좋은 제안. 해당 기능을 만드는 단계에서 샘플에 추가 (짝 검사 = 2단계, 색인 = 4단계). 임시 git 저장소 헬퍼는 2단계 시작 때 |
| 6 | 빈 화면과 에디터 바탕색 차이 | 고침. 에디터 바탕을 Visual Studio 다크 `#1E1E1E`로 통일 |

1단계 전에 사용자에게 물을 것: macOS에서 코드·LLM 위치, 역할 분담, macOS 키맵 값.

---

## 2026-12-01 · Claude · 0.5단계 스파이크 (macOS) + Visual Assist 코드 색

### 한 일
- `samples/game-server`: 사용자 요청("직접 간단하게 만들어")으로 만든 샘플 게임 서버. Windows `.sln`/`.vcxproj`와 Linux `CMakeLists.txt`가 따로 있고, CP949·BOM·CRLF 파일, 매크로, 대소문자 틀린 include, 한쪽 빌드 파일에만 있는 파일 같은 시험 거리를 일부러 넣음 (`samples/game-server/README.md`).
- 스파이크 프로그램 2개(`crates/ide-app/examples/spike_editor.rs`, `spike_diff.rs`). 결과와 결정은 `docs/spike-0.5.md`.
- `crates/ide-app/src/syntax.rs`: C++ 강조 규칙 보강(라이브러리 기본 규칙의 빠진 C 규칙 + Visual Assist처럼 보이는 규칙) + 규칙이 C++ 문법에서 읽히는지 테스트.
- `crates/ide-app/src/theme.rs`: 코드 색을 Visual Assist 느낌으로 (사용자 결정).

### 다음 할 일
- Antigravity: 스파이크 결과(`docs/spike-0.5.md`)와 결정 검토.
- 사용자: 직접 한글 입력해 보기(조합 중 표시), Windows 확인.
- 1단계 시작 전: 도구 창 크기 조절 방식, `AgentsPanel` 분리, `keymap.rs`, macOS 키맵 확인, 큰 파일 첫 화면 691ms 원인 분리.

---

## 2026-12-01 · Claude · 화면 검토 반영 (`docs/review-ui-antigravity.md`)

| # | 지적 | 처리 |
| :-- | :-- | :-- |
| 1 | `Theme::global_mut`로는 라이브러리 색 사본이 안 바뀜, 툴바 아래 이중 선, 창 버튼 색 | 고침. `Theme::update`로 변경, `title_bar_border`·`secondary_*`·`popover` 등 맞춤, 중복 선 제거, 툴바 단색 |
| 2 | Windows 툴바 드래그와 클릭 충돌, 최소 창 크기, 툴바 높이 | 최소 크기 900×520 추가. 툴바 위젯은 아직 클릭 동작이 없음 → **1단계에서 클릭을 붙일 때 `gpui-component` `Button` 사용 또는 드래그 막기 필수**. 높이·창 버튼은 Windows 실기 확인 목록에 추가 |
| 3 | 글자가 Rider보다 큼(16px), Windows 한글 글꼴 폴백 | 고침. 기본 13px / 보조 12px (라이브러리 rem도 13px). Windows 글꼴은 0.5단계 Windows 실기에서 확인 |
| 4 | 패널 폭 고정, `Workbench`에 상태 집중, 포커스·키맵 기반 없음 | **1단계 시작 전에 할 일로 넘김**: 크기 조절(`h_resizable`/`v_resizable` vs `DockArea` 비교), `AgentsPanel`을 별도 Entity로 분리, `keymap.rs` 한 곳에서 안내 문구와 실제 단축키 생성, ⇧ 두 번 감지(IME 조합 중 무시) |
| 5 | Windows 키맵 기준, 브랜치 위젯, 툴팁, 확인 필요 배지, 경계선, 헤더 버튼 자리 | 툴팁과 에이전트 막대 아이콘의 주황 점(확인 필요) 추가. 키맵 기준은 사용자에게 확인 중. 브랜치 위젯은 프로젝트를 열 수 있는 1단계에서. 헤더 버튼 자리는 첫 버튼이 생길 때 |
| 6 | 끝 슬래시 경로에서 폴더 이름 사라짐, 확인 필요 행 호버 | 고침 + 테스트. 확인 필요 행은 호버 중에도 경고 색 유지 |

확인: fmt, clippy, 테스트 12개 통과. 화면 캡처로 13px 밀도, 단일 경계선, 툴팁 확인. 확인 필요 배지는 지금 확인 필요 상태인 에이전트가 없어 화면으로는 못 봄.

---

## 2026-12-01 · Claude · Rider식 작업 창 뼈대

### 한 일
- 사용자 결정 "UI는 Rider처럼 (배치, 색과 느낌, 단축키, 검색·이동)"을 `docs/plan.md` 3-8에 정리.
- `ide-app`을 Rider New UI 배치로 바꿈: 제목 표시줄 자리의 툴바(`gpui-component` `TitleBar`, Windows 창 버튼 포함), 왼쪽 막대(프로젝트·변경·구조 / 아래쪽 빌드·문제), 오른쪽 막대(에이전트·지시 기록), 가운데 에디터 빈 화면(단축키 안내), 상태바(herdr 상태).
- 파일 나눔: `theme.rs`(Rider 다크 계열 색 + `gpui-component` 테마 색 맞춤), `agents.rs`(herdr 목록 읽기와 표시), `main.rs`(배치).
- 아이콘은 Lucide(`gpui-kit-assets`). 기본 묶음에 없는 4개만 `icon_assets!`로 추가.

### 확인한 것
- fmt, clippy(`-D warnings`), 테스트 통과. 화면 캡처로 배치·한글·에이전트 목록 확인. 막대 버튼을 실제로 눌러 왼쪽 창 전환과 아래 빌드 창 열기/닫기 확인.

### 확인 못 한 것
- Windows에서 `TitleBar`의 창 버튼(최소화·최대화·닫기)과 드래그.
- 툴바의 빌드·검색 아이콘, 프로젝트 위젯은 아직 모양만 있음 (1단계, 5단계).

---

## 2026-12-01 · Claude · 0단계 검토 반영 (`docs/review-stage0-antigravity.md`)

| # | 지적 | 처리 |
| :-- | :-- | :-- |
| 1 | 2초마다 `herdr status` 실행, Windows 콘솔 깜빡임, Finder 실행 시 PATH 문제, 실패 원인 숨김 | 고침. 찾은 연결을 재사용하고 연결 오류 때만 다시 찾음. Windows `CREATE_NO_WINDOW`. 실행 파일 후보(`/opt/homebrew/bin` 등)와 기본 소켓 파일 경로 폴백. 빈 `HERDR_BIN_PATH` 무시, 종료 코드·stderr를 오류에 포함. 배포 빌드는 `windows_subsystem = "windows"` |
| 2 | 파이프 BUSY 미처리, Windows 타임아웃 없음, `pipe_path` 접두어 | BUSY(231)는 50ms 간격 5회 재시도. `pipe_path`는 공백 제거, 대소문자 무시, `\\?\pipe\` 인식 + 테스트. Windows 타임아웃은 모듈 설명에 한계로 적고 3단계(비동기 파이프)로 넘김 |
| 3 | 스크롤 없음, 긴 글자 레이아웃 깨짐 | 고침. 목록 스크롤 영역, 고정 칸 `flex_shrink_0`, 글자 칸 말줄임. 좁은 창에서 화면 캡처로 확인 |
| 4 | `"error": null` 오판 | 고침 + 테스트 |
| 5 | 계측 없음, 실패 시 옛 경로 표시, 정렬 흔들림, 매번 다시 그림 | 고침. 첫 응답 시간과 느린 요청(>200ms) 로그, 실패 시 경로 지움, (상태, 패인 ID) 정렬, 바뀔 때만 다시 그림 |
| 6 | `.gitattributes`, CI 중복 실행, MSRV | 고침. LF 고정 + `fixtures/**` 바이트 유지, CI `concurrency`, `rust-version = "1.100"` |
| 7 | 송수신 테스트가 CI에서 안 돎 | 고침. 임시 Unix 소켓 서버로 요청/응답, 응답 없는 종료, 오류 응답 테스트 3개 |
| 8 | 문서 정리, Windows `herdr status` 샘플 | `plan.md` 크레이트 이름 고침. Windows 샘플은 Windows 실기 확인 때 추가 |

확인: fmt, clippy(`-D warnings`, macOS + Windows 대상), 테스트 11개 통과. herdr 밖에서 실행한 것처럼(`HERDR_SOCKET_PATH` 없음, PATH에 Homebrew 없음) 띄워도 연결됨: 시작부터 첫 응답까지 224ms, 요청 7ms.
확인 못 함: 목록 스크롤 동작(에이전트가 적어 화면으로는 못 봄), Windows 실기.

---

## 2026-12-01 · Claude · 0단계 (macOS 부분)

### 한 일
- 이 맥에 Rust 설치 (rustup, stable 1.100.1). Windows 대상 표준 라이브러리(`x86_64-pc-windows-msvc`)도 추가해서 Windows 대상 검사가 가능하다.
- `git init` (아직 커밋 없음. 사용자 확인 후 커밋).
- 워크스페이스와 크레이트 3개: `ide-app`(창), `ide-core`(빈 경계), `herdr-client`.
- `herdr-client`: 줄 단위 JSON 요청/응답, 연결 대상 찾기(`HERDR_SOCKET_PATH` → 없으면 `herdr status`의 `socket:` 줄), macOS Unix 소켓 / Windows 파이프(`\\.\pipe\<이름>`), `agent.list`.
- `ide-app`: 창을 띄우고 herdr 에이전트 목록을 2초마다 갱신해서 보여 준다. 확인 필요(`blocked`)를 맨 위에 주황색으로 표시.
- `fixtures/herdr/`: agent.list 응답, `herdr status` 출력 샘플 (개인 정보 없음).
- `.github/workflows/ci.yml`: macOS + Windows에서 fmt, clippy, test.
- `AGENTS.md`(공용 규칙), `CLAUDE.md`(AGENTS.md 참조).

### 확인한 것
- `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test` 통과 (단위 테스트 6개 + 실제 herdr 연결 테스트 1개).
- 실제 herdr 연결: 환경변수가 있을 때와 없을 때(`herdr status` 경로) 모두 에이전트 목록을 받음.
- `herdr-client`, `ide-core`의 Windows 대상 clippy 통과 (macOS에서 교차 검사).
- **Xcode 없이 빌드됨.** `gpui-kit`이 macOS에서 `font-kit`과 `runtime_shaders`를 켜기 때문.
- `cargo run -p ide-app`으로 창이 뜨고, 한글이 제대로 나오고, 에이전트 6개가 실시간으로 보이는 것을 화면 캡처로 확인.

### 확인 못 한 것
- **Windows 실제 빌드와 실행** (GPUI 창, 파이프 연결). Windows PC에서 확인해야 한다.
- Windows 파이프 이름 규칙은 herdr 바이너리 안의 통합 스크립트(`\\.\pipe\${HERDR_SOCKET_PATH}`)에서 읽은 것. Windows herdr에서 실제로 맞는지 미확인.
- CI는 원격 저장소가 없어서 실제로 돌려 보지 못했다.
- 0단계 목록 갱신은 임시로 2초 폴링. `events.subscribe`는 3단계.

### 다음 할 일
1. Antigravity: 0단계 코드 검토 (특히 `crates/herdr-client/src/lib.rs`의 Windows 경로, `crates/ide-app/src/main.rs`의 GPUI 사용).
2. 사용자: Windows PC에서 `cargo run -p ide-app` 확인 (Rust, VS Build Tools 필요).
3. 0.5단계 스파이크 준비: 게임 서버 코드 위치 필요.

### 질문 (사용자)
- 프로젝트 이름 (지금은 창 제목이 "IDE (가칭)")
- 지금 상태로 첫 커밋을 할지
