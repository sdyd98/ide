# Rider식 작업 창 UI 검토 (Antigravity)

- 작성일: 2026-12-01
- 검토 대상: `crates/ide-app/src/main.rs`, `crates/ide-app/src/theme.rs`, `crates/ide-app/src/agents.rs` (커밋 `380961b`)
- 대조 기준: `docs/plan.md` 3-8, `docs/handoff.md`, `gpui-component 0.12.0` 실제 소스(`title_bar.rs`, `theme/mod.rs`, `root.rs`, `mono_font.rs`)
- 검증 실행: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` 통과 (`herdr-client` 임시 소켓 테스트 3건은 샌드박스 Unix 소켓 제한으로만 실패).

---

## 먼저 확인한 잘된 점

- **Rider New UI 골격이 깔끔하게 잡힘**: 상단 툴바(`TitleBar`) + 좌/우 40px 아이콘 막대 + 토글 도구 창 + 중앙 빈 화면 단축키 안내 + 하단 24px 상태바 배치가 직관적이다.
- **0단계 검토 반영 완료**: `Client` 재사용, 실패 시 재탐색, 느린 요청 계측, `(status_rank, pane_id)` 정렬, 변경 시에만 `cx.notify()`, `AppAssets` 아이콘 합성(`gpui-kit-assets` 기본 묶음에 Windows 창 버튼 SVG 4종이 모두 포함된 것도 확인함)이 잘 정리됐다.
- **UI 스레드 블로킹 없음**: `agents::fetch`는 여전히 `background_executor`에서만 동작.

---

## 꼭 고쳐야 할 문제 및 검토 결과 (중요도 순)

### 1. [높음 · 테마/GPUI] `theme.rs`가 `Theme::global_mut`을 직접 수정해 `gpui-component` 테마 투영이 갱신되지 않음 + 툴바 이중 경계선
- **위치**: `crates/ide-app/src/theme.rs:35-48`, `crates/ide-app/src/main.rs:106-167, 364-371`
- **원인 (`gpui-component 0.12.0` 소스 직접 확인)**:
  1. `gpui-component/src/theme/mod.rs:263-367`에 따르면 `Theme::global_mut(cx)`로 `theme.colors`만 고치면 **`theme.tokens`와 `gpui-base` 투영(`sync_base`)이 갱신되지 않는다.**
     - `gpui-component/src/root.rs:781`의 루트 배경은 `theme.tokens.background`를 읽고, 스크롤바·리사이즈 핸들·Dock·에디터·입력창은 `gpui-base` 투영을 읽는다.
     - 즉, 지금 `theme.rs`의 색 변경은 앞으로 0.5/1단계에 붙일 `gpui-component` 위젯(에디터, diff, 트리, 스크롤바, 팝오버)에 **제대로 반영되지 않는다.**
  2. `gpui-component/src/title_bar.rs:475-480`에서 `TitleBar`는 이미 자체적으로 `.border_b_1().border_color(cx.theme().title_bar_border)`와 **상단 그라데이션 배경**(`title_bar` 55% + `background` 45%)을 그린다.
     - 그런데 `theme.rs`가 `title_bar_border`를 설정하지 않았고, `main.rs:370-371`이 그 바로 아래에 `.border_t_1().border_color(rgb(SEAM))`을 한 번 더 그려 **색이 다른 2px 이중 선**이 생긴다.
  3. Windows `TitleBar` 창 버튼(`title_bar.rs:208-232`)은 `secondary_hover`, `secondary_active`, `danger`, `danger_active`, `danger_foreground`를 읽는데 `theme.rs`에서 맞추지 않았다.
- **수정 제안**:
  - `Theme::global_mut(cx)` 대신 **`Theme::update(cx, |theme| { ... })`**를 사용해 `tokens.reconcile`과 `sync_base`가 반드시 돌게 한다.
  - `theme.colors.title_bar_border = hsla(SEAM)`(및 `secondary_hover`, `secondary_active`, `popover`, `input`, `scrollbar_thumb` 등 주요 토큰)을 설정하고 `main.rs:370-371`의 중복 `border_t_1`을 제거한다.
  - Rider New UI처럼 단색 툴바를 원하면 `TitleBar::new().bg(rgb(PANEL_BG))`로 기본 그라데이션을 덮어쓴다.

---

### 2. [높음 · Windows] `TitleBar` 드래그 영역과 툴바 클릭 충돌 위험 + `window_min_size` 누락
- **위치**: `crates/ide-app/src/main.rs:106-167, 486-496`
- **문제**:
  1. **Windows 툴바 버튼 클릭 충돌**: `gpui-component/src/title_bar.rs:545`를 보면 `TitleBar`의 중앙 `#bar` 전체에 `WindowControlArea::Drag`(Win32 `WM_NCHITTEST -> HTCAPTION`)가 걸려 있고, `on_mouse_down`에서 `!window.default_prevented()`일 때 창 이동을 시작한다(`title_bar.rs:498-526`).
     - 지금 `main.rs:117-165`처럼 프로젝트 위젯·빌드 버튼·검색 아이콘을 일반 `div()`로 두면, 1·5단계에서 클릭 이벤트를 달았을 때 **Windows에서 클릭 대신 창 드래그/더블클릭으로 먹힐 위험**이 크다.
     - 툴바 안의 상호작용 요소는 `gpui-component`의 `Button`을 쓰거나, `on_mouse_down`에서 `window.prevent_default()` + non-drag 처리를 반드시 확인해야 한다.
  2. **`window_min_size` 미설정 (`main.rs:487-491`)**: 현재 고정폭 합계만 왼쪽 막대(40) + 왼쪽 패널(260) + 오른쪽 패널(340) + 오른쪽 막대(40) = **680px**이다. 창을 680px 미만으로 줄이면 가운데 에디터 영역이 0px로 찌그러지고 오른쪽 막대가 창 밖으로 밀린다.
  3. **Windows `TitleBar` 치수 차이**: `TitleBar` 기본 높이가 `34px`이고 Windows 창 버튼 폭도 `34px` 정사각형이다(`title_bar.rs:20, 263`). 표준 Windows 11 캡션 버튼(46px)보다 좁고, Rider New UI 메인 툴바 높이(40px)보다도 낮아 위아래 여백이 빡빡하다(특히 `size_5()` 프로젝트 아이콘 배지). 높이를 `40px`로 올릴 경우 Windows 창 버튼 정렬을 실기에서 함께 확인해야 한다.
- **수정 제안**:
  - `WindowOptions`에 `window_min_size: Some(size(px(800.), px(520.)))` 이상 추가.
  - Windows 실기 확인 항목에 "창 버튼(최소화·최대화·닫기) + 빈 공간 드래그/더블클릭 최대화 + 툴바 위젯 클릭 시 창이 끌리지 않는지"를 체크리스트로 포함.

---

### 3. [높음 · Windows/글꼴] 기본 `rem` 크기 `16px`(Rider보다 큼) + Windows 한글 글꼴 폴백 미검증
- **위치**: `crates/ide-app/src/theme.rs`, `crates/ide-app/src/main.rs:363`
- **원인 (`gpui-component` / `gpui-pre` 소스 확인)**:
  1. `gpui-component/src/theme/mod.rs:183`의 기본 `theme.font_size`는 **`16px`**이고, `root.rs:770`이 매 프레임 `window.set_rem_size(cx.theme().font_size)`를 호출한다.
     - 그래서 `main.rs:363`의 `.text_sm()`은 `14px`, `.text_xs()`는 `12px`로 그려진다. Rider New UI의 기본 UI 폰트 크기는 **`13px`**(보조 11~12px)이라 현재 UI 밀도가 Rider보다 한 단계 크다.
  2. Windows에서 `.SystemUIFont`는 `Segoe UI`로 매핑되고(`gpui-pre/src/text_system.rs:267`), 고정폭 기본값은 `Consolas` → `Cascadia Mono`다(`mono_font.rs:22-23`).
     - 두 글꼴 모두 한글 글리프가 없어 DirectWrite 폴백(`맑은 고딕` 등)으로 떨어지는데, 영문과 한글이 한 줄에 섞이는 UI(예: `herdr · 확인 필요 2`, `Ctrl+Shift+N 파일로 이동`)에서 **베이스라인·굵기(Semibold) 불일치**나 코드 에디터의 한글 주석 폭 어긋남이 생기기 쉽다.
- **수정 제안**:
  - `theme.rs`에서 `Theme::update` 안에 `theme.font_size = px(13.)`(또는 `14.` 기준 밀도 조정)을 명시해 Rider 밀도에 맞춘다.
  - 0.5단계 Windows 실기 스파이크에서 UI 글꼴(`Segoe UI` 폴백 vs `Malgun Gothic` / 번들 폰트)과 코드 고정폭 글꼴(한글 주석 포함)의 베이스라인·가독성을 직접 확인해 `docs/decisions.md`에 기록한다.

---

### 4. [높음 · 다음 단계 구조] 단일 `Workbench` 집중 구조 & 고정 패널 폭 → 0.5~1단계 전에 경계 분리 필요
- **위치**: `crates/ide-app/src/main.rs:68-74, 242, 260, 277`, `crates/ide-app/src/agents.rs:68, 236`
- **문제**:
  1. **고정 폭 패널(`w(260)`, `w(340)`, `h(200)`)**: 1280px 창에서 양쪽 패널을 열면 에디터/diff 폭이 `600px`밖에 안 남고 드래그 리사이즈가 불가능하다. 1단계 코드 보기와 2단계 diff 비교에서 바로 답답해진다.
  2. **모든 상태가 `Workbench` 하나에 집중**: 지금은 `agents`가 일반 필드로 들어 있고 `agents::panel_body(&self.agents)`가 `cx` 없는 정적 `Div` 함수다.
     - 3단계에서 에이전트 행 클릭(`agent.focus`)을 붙이려면 `cx`가 필요하고, 1~2단계에서 파일 트리·탭·에디터·diff가 들어오면 `Workbench` 하나가 비대해지며 **에이전트 상태가 바뀔 때마다 에디터 전체가 불필요하게 리렌더**된다.
  3. **포커스·키맵 인프라 부재**: `Workbench`에 `FocusHandle`과 `key_context`가 없다. 특히 Rider의 핵심인 **`Shift` 두 번(Search Everywhere)**은 일반 `KeyBinding`으로 등록할 수 없어 `on_modifiers_changed` / `observe_keystrokes` 기반 전용 상태 머신(단독 Shift 두 번, 다른 키 입력 시 취소, IME 조합 중 무시)이 필요하다.
- **수정 제안 (0.5~1단계 착수 전 설계)**:
  - **리사이즈/도킹 결정 (0.5단계)**: `gpui-component`의 `DockArea` 전체를 쓸지, 아니면 지금의 Rider식 `stripe` 바깥 틀은 유지하고 내부 분할만 `gpui-component`의 `resizable` (`h_resizable` / `v_resizable`)로 가볍게 갈지 비교·확정. (개인용 경량 IDE 원칙에는 후자가 더 Rider답고 단순할 가능성이 높음.)
  - **패널 Entity 분리 (1단계 시작 시)**: `AgentsPanel`부터 독립 `Entity<AgentsPanel>`(자체 `Render` + 폴링/구독 `Task`)로 분리해 `Workbench`는 레이아웃·포커스·전역 단축키만 담당하게 한다.
  - **단축키 단일 출처 (`keymap.rs`)**: `editor_area()` 안내 문구와 실제 `KeyBinding`을 한 테이블에서 생성해 OS별 표기와 실제 동작이 어긋나지 않게 한다.

---

### 5. [중간 · Rider UI/Windows 단축키] Rider New UI와의 차이점 & Windows 키맵 기준 확인 필요
- **위치**: `crates/ide-app/src/main.rs:106-219, 280-344, 431-457`, `crates/ide-app/src/theme.rs:8-15`
- **차이점**:
  1. **Windows 단축키 기준(IntelliJ 키맵 vs Rider Visual Studio 키맵)**: `main.rs:283-287`의 Windows 표기(`Ctrl+Shift+N`, `Ctrl+E`, `Alt+1`)는 **IntelliJ 키맵** 기준이다. 사용자가 Windows Rider에서 **Visual Studio(Rider 기본) 키맵**(`Ctrl+Shift+T`, `Ctrl+T` 등)을 쓰는지, **IntelliJ 키맵**을 쓰는지 1단계 전에 확인이 필요하다.
  2. **툴바에 `git 브랜치` 위젯 자리 누락**: `docs/plan.md` 3-8(94행)에 명시된 메인 툴바의 **git 브랜치 위젯**(Rider New UI에서 프로젝트 위젯 바로 오른쪽)이 `main.rs:115-165`에 빠져 있다.
  3. **도구 창 막대 버튼에 툴팁 & `blocked` 배지 없음 (`main.rs:405-418`)**:
     - 아이콘만 보고는 `FileDiff`(변경), `ListTree`(구조), `MessageSquare`(지시 기록)를 구분하기 어렵다. Rider처럼 hover 시 이름+단축키 툴팁이 필요하다.
     - 오른쪽 에이전트 패널을 접어 둔 상태에서도 **`blocked`(확인 필요) 에이전트가 있으면 `Bot` 막대 아이콘에 주황색 점/뱃지**가 뜨면 실전 사용성이 크게 좋아진다.
  4. **경계선(`SEAM`) 대비와 선택 표시 (`theme.rs:8-15`)**: `SEAM`이 `EDITOR_BG`(`#1e1f22`)와 동일해 도구 창과 에디터 사이 경계선이 사라지고, 선택된 도구 창 버튼(`#43454a`)이 Rider New UI의 포커스 강조(`ACCENT` 틴트)보다 다소 밋밋하다.
  5. **도구 창 헤더 우측 액션 슬롯 부재 (`main.rs:431-448`)**: Rider 도구 창 제목 줄 오른쪽에 들어가는 창 접기(`-`) 및 패널 전용 버튼(예: "검토 완료", 새로고침) 자리가 아직 없다.

---

### 6. [낮음 · 버그/디테일] `agents.rs` 끝 슬래시 경로에서 폴더명 소실 + `Blocked` 행 호버 대비
- **위치**: `crates/ide-app/src/agents.rs:182-186, 196-199`
- **문제**:
  1. `p.rsplit(['/', '\\']).next()`는 경로 끝에 `/` 또는 `\`가 붙어 있으면(예: `C:\` 또는 `/home/dev/server/`) **빈 문자열 `""`**을 돌려준다. `p.trim_end_matches(['/', '\\'])` 후 분리하고, 루트 경로(`/`나 `C:\`)면 원본을 그대로 보여 주는 편이 안전하다.
  2. `Blocked` 행(196-199행)에 마우스를 올리면 `WARNING_BG`가 회색 `HOVER_BG`로 덮인다. `Blocked` 행 전용 호버 색을 두거나 왼쪽 주황색 세로 막대(`border_l_2`)를 추가하면 호버 중에도 경고 상태가 유지된다.
  3. `main.rs:451`의 `.id(title)`은 `&'static str`이라 지금은 겹치지 않지만, 추후 도구 창이 동적으로 생기면 `"tool-body-{id}"` 형태로 명시적 ID를 쓰는 편이 안전하다.
  4. `main.rs:320-344` 상태바 우측에 1단계 이후 붙을 슬롯(줄:열, `CRLF/LF`, `CP949/UTF-8` — `plan.md` 3-8)이 자연스럽게 들어갈 수 있도록 좌측(경로/브레드크럼)·우측(인코딩/줄바꿈/herdr) 구역을 나눠 두면 좋다.
