# 0단계 코드 검토 (Antigravity)

- 작성일: 2026-12-01
- 검토 대상: `crates/herdr-client`, `crates/ide-app/src/main.rs`, `crates/ide-core`, `Cargo.toml`, `.github/workflows/ci.yml`, `fixtures/herdr`
- 실행 확인 (`AGENTS.md` 명령):
  - `cargo fmt --all --check` — 통과
  - `cargo clippy --workspace --all-targets -- -D warnings` — 통과
  - `cargo test --workspace` — 단위 테스트 6개 통과 (`live.rs`는 샌드박스 소켓 제한으로 정상 건너뜀)
  - `cargo clippy -p herdr-client -p ide-core --all-targets --target x86_64-pc-windows-msvc -- -D warnings` — 통과

---

## 먼저 확인한 잘된 점

- **UI 스레드 블로킹 없음**: `ide-app/src/main.rs:54`에서 `cx.background_executor().spawn`으로 소켓 I/O를 분리해 `AGENTS.md` 규칙을 지킴.
- **크레이트 경계와 의존성 정리**: `herdr-client`·`ide-core`에 GPUI 의존성 없음, `gpui-kit = "=0.12.0"` 단일 고정, `[profile.dev.package."*"] opt-level = 2` 적절함.
- **픽스처 보안 및 방어 파싱**: `fixtures/herdr/`에 개인 정보(실제 경로·이메일·세션 ID) 없음. 알 수 없는 상태값(`some_future_state` → `AgentStatus::Unknown`) 테스트도 좋음.

---

## 꼭 고쳐야 할 문제 (중요도 순)

### 1. [높음] 매 2초마다 `herdr status` 서브프로세스 생성 + Windows 콘솔 깜빡임 + macOS Finder `PATH` 실패
- **위치**: `crates/ide-app/src/main.rs:30-41, 52-64`, `crates/herdr-client/src/lib.rs:137-152`
- **문제**:
  1. `fetch()`가 매 2초 폴링마다 `Client::discover()`를 다시 호출한다. `HERDR_SOCKET_PATH` 없이 IDE를 실행하면 **2초마다 `herdr status` 프로세스를 새로 띄운다.**
  2. Windows GUI 앱(`windows_subsystem = "windows"` 적용 시)에서 `Command::new`에 `CREATE_NO_WINDOW` (`0x0800_0000`)가 없으면 **2초마다 검은 콘솔 창이 깜빡**인다.
  3. macOS에서 Finder/Dock으로 실행하면 `PATH`에 `/opt/homebrew/bin`이 빠져 있어 `Command::new("herdr")`가 실패한다. 기본 소켓 경로(`~/.config/herdr/herdr.sock`) 폴백도 없어 `docs/plan.md` 3-4의 "herdr 밖에서 실행 시 기본 경로 연결"이 동작하지 않는다.
  4. `discover()`(143-151행)가 `HERDR_BIN_PATH=""`(빈 문자열)을 걸러내지 않고, `out.status.success()`와 `stderr`도 버려 실패 원인을 숨긴다.
- **수정 제안**:
  - 찾은 `Client`/`Endpoint`를 캐시해 재사용하고, **초기 연결 또는 요청 I/O 실패 시에만** `discover()`를 다시 호출한다.
  - Windows `Command`에 `std::os::windows::process::CommandExt::creation_flags(0x0800_0000)`(`CREATE_NO_WINDOW`) 적용.
  - macOS/Unix에서 `herdr status` 실행 실패 시 `/opt/homebrew/bin/herdr`, `/usr/local/bin/herdr` 시도 또는 `$XDG_CONFIG_HOME/herdr/herdr.sock` · `$HOME/.config/herdr/herdr.sock` 존재 여부 폴백 추가.
  - `BIN_ENV` 빈 문자열 필터링 + `out.status.success()`가 거짓이면 `stderr`를 `Error::NotFound` 메시지에 포함.

### 2. [높음] Windows Named Pipe의 `ERROR_PIPE_BUSY`(231) 미처리, 타임아웃 부재, `pipe_path` 접두어 취약점
- **위치**: `crates/herdr-client/src/lib.rs:28-29, 61-67, 227-235`
- **문제**:
  1. Windows Named Pipe는 Unix 소켓처럼 자동 백로그 대기를 하지 않아서, 다른 클라이언트나 herdr 내부 호출과 순간적으로 겹치면 `OpenOptions::open(path)`가 **`ERROR_PIPE_BUSY`(OS 오류 231)**로 바로 실패한다.
  2. Unix는 `IO_TIMEOUT`(5초)이 걸려 있지만(28-29, 223-224행), Windows `std::fs::File`에는 **I/O 타임아웃이 없다.** 파이프가 응답 없이 멈추면 `reader.read_line()`이 백그라운드 스레드를 영구 점유해 폴링 루프가 멈춘다.
  3. `pipe_path()`(61-67행)가 소문자 `\\.\pipe\`만 검사하므로 대문자(`\\.\PIPE\...`), `\\?\pipe\...`, 공백이 섞이면 `\\.\pipe\\\.\PIPE\...`처럼 잘못된 경로를 만든다.
- **수정 제안**:
  - Windows `connect()`에서 `err.raw_os_error() == Some(231)`일 때 짧은 백오프 재시도(예: 5회, 20~50ms) 추가.
  - `pipe_path()`에서 `trim()` 후 대소문자 무시 접두어 검사(`\\.\pipe\`, `\\?\pipe\`) 처리 및 단위 테스트 추가.
  - Windows 동기 `File`의 타임아웃 한계는 0단계에서 당장 `windows-sys`를 넣지 않더라도 코드 주석과 `docs/handoff.md`에 명시하고, 3단계 이벤트 구독(양방향 스트림 필요) 전환 시 overlapped/비동기 파이프로 교체한다.

### 3. [중간] `ide-app` 목록 스크롤 불가 + 긴 제목/경로 레이아웃 깨짐
- **위치**: `crates/ide-app/src/main.rs:125-166, 190-194, 209-231`
- **문제**:
  - `body`(190-194행)에 `flex_1()`, `min_h_0()`, 세로 스크롤(`overflow_y_scroll`)이 없어 에이전트가 많아져 창 높이를 넘기면 아래 항목이 잘린다.
  - `agent_row`의 고정폭 칸(`size_2()`, `w(px(72.))`, `w(px(64.))`)에 `flex_shrink_0()`이 없고, `terminal_title_stripped`·`cwd`·헤더 `endpoint`에 `min_w_0()`·`truncate()`가 없어 Windows 긴 경로(`C:\Users\...\GameServer\...`)나 긴 한글 제목이 컬럼을 찌그러뜨리거나 넘친다.
- **수정 제안**: `body`에 스크롤 컨테이너(`id` + `flex_1()` + `min_h_0()` + `overflow_y_scroll()`), 고정 칸에 `flex_shrink_0()`, 가변 텍스트 칸에 `min_w_0()` + `truncate()` 추가.

### 4. [중간] `parse_reply`의 `"error": null` 오판 가능성
- **위치**: `crates/herdr-client/src/lib.rs:194`
- **문제**: `if let Some(err) = v.get("error")`는 JSON 응답에 `"error": null`과 `"result": {...}`가 같이 오는 경우 정상 응답을 `Error::Server { code: None, message: "null" }`로 오판한다.
- **수정 제안**: `if let Some(err) = v.get("error").filter(|e| !e.is_null())`로 변경하고 단위 테스트 1건 추가. (3단계 지속 연결에 대비해 `id` 일치 검증도 그때 함께 넣거나 지금 미리 선택적으로 확인 가능.)

### 5. [중간] `plan.md` 7장의 0단계 계측 코드 누락 + 실패 시 이전 `endpoint` 잔류
- **위치**: `crates/ide-app/src/main.rs:73-92`
- **문제**:
  - `docs/plan.md` 7장(146행)에 *"0단계에서 간단한 계측 코드를 같이 넣는다"*가 명시돼 있으나, 첫 창/첫 응답 소요 시간 계측이 빠져 있다.
  - `apply()`(81-83행)에서 `fetched.endpoint`가 `None`이어도 기존 `self.endpoint`를 유지해, 연결 실패 안내와 옛 소켓 경로가 동시에 표시된다.
  - `agents.sort_by_key(|a| status_rank(a.agent_status))`(87행)에 보조 키(`pane_id`)가 없어 같은 상태 에이전트 순서가 흔들릴 수 있고, 상태 변화가 없어도 2초마다 무조건 `cx.notify()`를 호출한다.
- **수정 제안**: `Instant::now()`로 첫 로드 및 요청 소요 시간(ms) 로그 추가, 연결 실패 시 `endpoint` 정리, `(status_rank, pane_id)` 정렬 및 상태 변경 시에만 `cx.notify()`.

### 6. [중간] `.gitattributes` 누락(Windows CRLF 위험) 및 `ci.yml` 중복 빌드 방지
- **위치**: 저장소 루트, `.github/workflows/ci.yml`, `Cargo.toml`
- **문제**:
  - `.gitattributes`가 없어 Windows Git(`core.autocrlf=true`)에서 체크아웃 시 파일 줄바꿈이 바뀔 수 있다. 1단계에서 LF/CRLF/CP949 테스트 샘플이 `fixtures/`에 들어가면 Windows CI 테스트가 바로 깨진다.
  - `.github/workflows/ci.yml`에 `concurrency` 취소 설정이 없어 연속 푸시 시 무거운 macOS+Windows GPUI 빌드가 겹쳐 실행된다.
  - `Cargo.toml`이 `edition = "2024"`, `resolver = "3"`을 쓰므로 `rust-version`(MSRV)이나 `rust-toolchain.toml`이 없으면 구버전 Rust가 설치된 Windows PC에서 원인 파악이 늦어질 수 있다.
- **수정 제안**: 첫 커밋 전에 `.gitattributes`(`*.rs text eol=lf`, `fixtures/** -text`) 추가, `ci.yml`에 `concurrency` 블록 추가, `Cargo.toml`에 `rust-version` 명시 검토.

---

## 개선 제안 (낮음)

### 7. [낮음] `herdr-client` 송수신 왕복 단위 테스트 추가
- **위치**: `crates/herdr-client/src/lib.rs`, `crates/herdr-client/tests/live.rs`
- 현재 `Client::request()`의 소켓 연결·줄 단위 프레이밍(`\n`)·`NoReply`(EOF) 처리는 `tests/live.rs`에서만 실행되며, CI와 샌드박스에서는 건너뛴다.
- `#[cfg(unix)]` 단위 테스트에서 임시 `UnixListener`를 띄워 `request()` / `list_agents()` / `NoReply`를 검증하면 CI에서도 실제 송수신 코드가 항상 검증된다.

### 8. [낮음] Windows 실기 확인 항목 & 사소한 문서 정리
- Windows 실기 확인 시 `herdr status`의 실제 출력(`server:` 아래 키가 `socket:`인지 `pipe:`인지, 값이 `\\.\pipe\...`를 이미 포함하는지)을 확인해 `fixtures/herdr/status_windows.txt`와 단위 테스트를 추가하는 것을 권장.
- `docs/plan.md` 5장(102-103행)의 크레이트 표가 아직 `app`/`core`로 남아 있음(`ide-app`/`ide-core`로 변경됨).
- 0.5단계에서 `gpui-component` 아이콘/위젯을 시험할 때 `gpui_kit::application().with_assets(gpui_kit::assets::Assets)` 등록이 필요함.
