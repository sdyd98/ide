# 0.5단계 스파이크 검토 (Antigravity)

- 작성일: 2026-12-01
- 검토 대상: `docs/spike-0.5.md`, `docs/handoff.md`, `docs/decisions.md`, `crates/ide-app/src/syntax.rs`, `crates/ide-app/src/theme.rs`, `crates/ide-app/examples/spike_editor.rs`, `crates/ide-app/examples/spike_diff.rs`, `samples/game-server/`
- 대조 근거: `gpui-component 0.12.0` (`highlighter.rs`, `registry.rs`, `diff/presentation.rs`), `gpui-base 0.12.0` (`line_decorations.rs`), `tree-sitter-c 0.24.2`, `tree-sitter-cpp 0.23.4` 실제 소스

---

## 총평

`gpui-component`의 `Editor`와 `Diff`를 채택하고, 라이브러리 기본 C++ 규칙의 결함(C 기본 규칙 누락)을 찾아낸 점, 그리고 시험용 샘플 게임 서버(`samples/game-server` + `.gitattributes`의 `samples/** -text`)를 깔끔하게 구성한 점 모두 매우 잘한 결정입니다.

다만 라이브러리 내부 코드를 대조해 보니 **C++ 강조 규칙의 우선순위 충돌·`.h` 파일 강조 누락, 일반 에디터의 인라인 메모 불가, CP949 diff 깨짐** 등 1~2단계에서 바로 발목을 잡을 문제가 여러 건 확인되어 중요도 순으로 정리합니다.

---

## 꼭 고쳐야 할 문제 및 검토 결과 (중요도 순)

### 1. [높음 · syntax.rs / theme.rs] `gpui-component` 강조 우선순위 때문에 메서드·상수·매크로 색이 덮어씌워짐 + Diff에서 `.h` 헤더 강조가 전부 꺼짐
- **위치**: `crates/ide-app/src/syntax.rs:9-46`, `crates/ide-app/Cargo.toml:15`, `crates/ide-app/src/theme.rs:90-128`
- **직접 확인한 원인 (`gpui-component 0.12.0` + `tree-sitter-c/cpp` 소스)**:
  1. **`.h` 파일이 Diff에서 강조되지 않음**:
     - `gpui-component/src/diff/presentation.rs:334-335`에서 `.cc/.cxx/.hpp/.hxx`는 `"cpp"`, **`.h`는 `"c"`**로 자동 감지한다. (`.inl`/`.ipp`는 `"text"`.)
     - 그런데 `Cargo.toml`은 `tree-sitter-cpp` feature만 켰고, `syntax::register_cpp()`도 `"cpp"`만 등록한다.
     - 결과적으로 `samples/game-server`의 모든 헤더(`.h`)는 Diff 화면에서 `"c"`로 잡혀 **구문 강조가 아예 꺼진다.**
  2. **`tree-sitter-c`의 `(identifier) @variable`과 `(field_identifier) @property`가 Visual Assist 색을 덮어씀**:
     - `gpui-component/src/highlighter/highlighter.rs:1345-1355`와 `unique_styles`→`merge_highlight_style`(1607행)의 실제 동작은 **혼합 우선순위**다:
       - **같은 노드 범위가 연달아 잡힐 때**: **앞의 규칙이 이김** (`last_range == &node_range`).
       - **부모 노드(`call_expression`, `function_declarator`)가 먼저 잡히고, 뒤이어 자식 노드(`identifier`, `field_identifier`)가 따로 잡힐 때**: 사이에 다른 노드가 끼어 `last_range != &node_range`가 되므로 **뒤에 나오는 자식 규칙이 앞의 부모 규칙을 덮어씀.**
     - `tree-sitter-c::HIGHLIGHT_QUERY`는 Neovim/Helix 기준(뒤가 이김)으로 작성돼 있어 맨 1행이 `(identifier) @variable`, 3행이 `((identifier) @constant ...)`, 65행이 `(field_identifier) @property`다. 이를 그대로 이어 붙이면:
       - `GAME_API`, `MSG_NOSIGNAL` 같은 대문자 상수·오브젝트 매크로는 1행 `@variable`이 3행 `@constant`를 이겨 **보라(`#BD63C5`)가 아니라 카키(`#BDB76B`)**가 된다.
       - `session_.Send(...)`, `player->Update(...)`는 부모 `call_expression`의 `@function`(주황)을 자식 `(field_identifier) @property`(카키)가 덮어써 **주황이 아니라 카키**가 된다.
       - `void PacketHandler::OnLogin(...)` 같은 클래스 밖 메서드 정의와 `std::memcpy(...)`도 자식 `(identifier) @variable`이 `@function`을 덮어쓴다.
     - 실제로 `gpui-component` 자체의 `rust/highlights.scm`은 이 문제 때문에 `(identifier) @variable`을 아예 쓰지 않는다.
  3. **`theme.rs`와 C/C++ 캡처 이름 불일치 5건**:
     - `theme.rs:108`은 `"variable.special"`을 파랑(`#569CD6`)으로 두었지만, `tree-sitter-cpp` 32행은 `(this) @variable.builtin`을 쓴다. `SyntaxColors::style()`(`registry.rs:300`)에서 `"variable.builtin"`은 `"variable"`로 폴백되어 **`this`가 파랑이 아니라 카키**로 나온다.
     - `tree-sitter-cpp` 25-26행이 대문자 네임스페이스만 `@type`으로 잡아 `std::`, `config::`가 흰색으로 남는다(`spike-0.5.md:40`에서 확인된 한계). `(namespace_identifier) @type` 한 줄이면 바로 해결된다.
     - `tree-sitter-cpp` 28·33행에서 `auto`가 `@type`(금색), `nullptr`가 `@constant`(보라)로 잡히고 `true`/`false` 규칙이 빠져 있다. Visual Studio/Visual Assist에서는 셋 다 키워드 파랑(`#569CD6`)이다.
     - `tree-sitter-c` 63행에서 문자 리터럴(`'\0'`)이 `@number`(연두)로 잡힌다(Visual Studio/VA에서는 문자열 주황 `#D69D85`).
     - `tree-sitter-c` 55-56행의 `@delimiter`는 `SyntaxColors`에 없는 이름이라 무시된다(`@punctuation.delimiter`여야 적용).
  4. **테스트 부재**: `syntax.rs:54` 테스트는 쿼리 컴파일만 확인하므로 위 덮어쓰기 버그를 잡지 못한다.
- **수정 제안**:
  - `tree-sitter-c`/`cpp` 쿼리를 그대로 이어 붙이는 대신, `gpui-component`의 우선순위 방식에 맞춘 전용 `cpp_highlights.scm`을 두고, `"cpp"`와 `"c"` 둘 다 C++ 문법으로 등록(또는 Diff/Editor에서 `.h`/`.inl`/`.ipp`를 `"cpp"`로 강제 지정).
  - `syntax.rs` 테스트에서 실제 `SyntaxHighlighter::styles()`를 돌려 `PacketHandler::OnLogin`(주황), `session_.Send`(주황), `GAME_API`(보라), `std`(금색), `this`/`auto`/`nullptr`/`void`(파랑), `'\0'`(주황), `#include`(회색) 색이 의도대로 나오는지 단언(assert)한다.

---

### 2. [높음 · 스파이크 결론 1, 2] 일반 코드 에디터(`Editor`)는 줄 사이 인라인 메모를 지원하지 않음
- **위치**: `docs/spike-0.5.md:30`, `docs/decisions.md:29`
- **문제**:
  - 스파이크 결정은 *"지시 UI는 줄 사이 인라인으로 한다. 오른쪽 패널 방식은 쓰지 않는다."*로 결론 내렸다.
  - 그런데 `gpui-base-0.12.0/src/input/editor/line_decorations.rs`를 확인한 결과, **`gpui-component`의 `Diff`만 `annotations`(줄 사이 위젯 삽입)를 지원하고, 일반 코드 에디터(`Editor`)는 `LineDecoration`(줄 배경색 + 거터 아이콘)만 지원한다.**
  - 우리 IDE의 핵심 흐름(`docs/plan.md` 3-2, 3-3)은 Diff에서 바뀐 줄을 보다가 정의 이동으로 **전체 파일(에디터)을 열어 연관 함수를 따라가며 지시를 남기는 것**까지 포함한다.
- **수정 제안**:
  - 결정 문구를 보완해 **Diff 화면 = `Diff` `annotations` 줄 사이 인라인 메모**, **일반 에디터 = `LineDecoration`(줄 강조 + 거터 메모 아이콘) + 플로팅 팝오버(또는 지시 기록 패널 연동)**로 역할 분담을 명확히 해 두어야 3단계에서 막히지 않는다.

---

### 3. [높음 · 스파이크 결론 4, 5] CP949 파일의 `git diff` 깨짐 + 인코딩/줄바꿈 손실 방지 가드 누락
- **위치**: `docs/spike-0.5.md:32-33`, `crates/ide-app/examples/spike_editor.rs:22-39, 87-90`, `spike_diff.rs:57`
- **문제**:
  1. **CP949 파일의 Diff가 깨짐**: `spike_diff.rs:57`처럼 `git diff` 출력을 `String::from_utf8_lossy`로 읽으면, `src/legacy/OldItem.cpp` 같은 CP949 파일의 변경 패치는 한글 주석이 전부 ``로 깨진다. 2단계 `ide-core`에서는 `git diff` 원시 바이트를 파일별로 인코딩 변환한 뒤 `DiffFile::parse`에 넘겨야 한다.
  2. **디코딩 실패 시 원본 바이트 손상 위험**: `spike_editor.rs:24`의 `String::from_utf8_lossy`와 `had_errors == true`인 CP949 파일을 그대로 편집·저장하게 두면 ``(U+FFFD)가 원본 바이트를 영구 덮어쓴다. 디코딩 오류가 있는 파일은 **읽기 전용 잠금 또는 저장 전 경고**가 필요하다.
  3. **UTF-16 LE/BE BOM 누락**: Windows Visual Studio 리소스(`.rc`)나 오래된 설정/헤더는 UTF-16 LE BOM인 경우가 있다. 현재 순서(`UTF-8 BOM → UTF-8 → CP949`)에서는 UTF-16이 CP949로 오판되어 깨진다. `encoding_rs::Encoding::for_bom(bytes)`를 맨 앞에 두면 UTF-8/UTF-16LE/UTF-16BE BOM을 한 번에 잡는다.
  4. **혼용 줄바꿈(`Mixed`) & ASCII-only 레거시 파일의 MSVC `/utf-8` 함정**:
     - 파일에 CRLF와 LF가 섞여 있을 때 무조건 CRLF로 되돌려 저장하면 수정하지 않은 줄까지 git diff가 오염된다(`LineEnding::{Lf, Crlf, Mixed}` 구분 필요).
     - `samples/game-server/README.md:21`에 적힌 대로 `/utf-8` 없는 MSVC에서는 순수 ASCII 파일(UTF-8로 감지됨)에 한글 주석을 처음 추가해 저장할 때 CP949/UTF-8 BOM 정책을 신경 써야 컴파일 경고를 피할 수 있다.

---

### 4. [중간 · 스파이크 결론 1 / 성능] 큰 파일(10만 줄) 첫 화면 640~691ms + 메모리 ~290MB 대응과 스크롤 p99 미측정
- **위치**: `docs/spike-0.5.md:18, 25, 49`
- **문제**:
  - 4.7MB(10만 줄) 파일 하나에 첫 화면 `691ms`(목표 `< 100ms`의 약 7배)와 메모리 `~290MB`(원본 대비 약 60배)가 쓰였다. 이런 생성 파일을 탭 3~4개만 열어 둬도 메모리가 1GB를 넘는다.
  - 또한 `docs/plan.md` 7장의 핵심 지표인 **스크롤 프레임 시간 p99(< 8.3ms)**와 **키 입력 지연**은 아직 숫자로 재지 못했다.
- **권장 대응 (1단계)**:
  - 첫 화면 691ms 중 tree-sitter 초기 파싱 vs 줄 배치/폴딩 비용을 분리 계측한다(`folding(false)` / `.language("text")` 비교).
  - 일정 기준(예: 1MB 또는 2만 줄 이상) 파일은 구문 강조·폴딩을 끄거나 지연 적용하고 상태바에 알리며, 탭을 닫을 때 `EditorState`를 즉시 drop해 메모리를 회수한다.

---

### 5. [중간 · samples/game-server] 실제 한국 게임 서버 구조를 흉내 내기에 빠진 시험 거리
현재 샘플의 단일 `.sln`/`.vcxproj` + `CMakeLists.txt`, 매크로, CP949, BOM, 대소문자 틀린 include, `Inventory.cpp` 누락, 10만 줄 생성 스크립트는 아주 좋은 출발점입니다. 2·4·5·6단계에서 실제 게임 서버와 부딪힐 5가지가 더 들어가면 검증력이 크게 올라갑니다.

1. **멀티 프로젝트 `.sln` + `.props` + 상대 경로 include**: 실제 한국 게임 서버 솔루션은 보통 `Core/NetLib`(정적 라이브러리) + `Protocol`(공용 헤더) + `GameServer`처럼 `.vcxproj`가 여러 개고, 공용 `.props` 시트와 `$(SolutionDir)` 매크로, CMake의 `add_subdirectory()`를 쓴다. (2단계 짝 검사 + 6단계 `.vcxproj` → `.clangd` 생성기 시험에 필수.)
2. **플랫폼 전용 파일(정상 불일치)과 역방향 누락**:
   - 실제 서버는 `IocpPoller.cpp`(Windows `.vcxproj`에만 있음)와 `EpollPoller.cpp`(Linux `CMakeLists.txt`에만 있음)처럼 **한쪽에만 있는 게 정상인 파일**이 꼭 존재한다. 이게 샘플에 없으면 2단계 짝 검사기가 오탐을 내기 쉽다.
   - 반대로 **`.vcxproj`에만 있고 `CMakeLists.txt`에는 빠진 파일**과 **`.vcxproj`에는 있는데 `.vcxproj.filters`에만 빠진 파일**도 한 개씩 있으면 양방향 검증이 된다.
3. **Precompiled Header(`pch.h`/`stdafx.h`) + `.inl` 인라인/템플릿 파일 + 오버로드/가상함수**:
   - 한국 게임 서버에서 흔한 `.inl` 파일(현재 `gpui-component` 언어 감지에 빠져 있음), 깊은 네임스페이스(`game::combat`), 같은 이름 오버로드(`Send(...)` 2종), `virtual ... override` 패턴을 넣으면 1·2·4단계 테스트가 현실에 가까워진다.
4. **선언 자체를 숨기는 매크로 & 인코딩 엣지 샘플**:
   - `DECLARE_SINGLETON(WorldManager)` 또는 토큰 결합(`##`) 기반 핸들러 매크로(4단계 매크로 무시 목록 한계 확인용).
   - UTF-16 LE BOM 파일(예: `.rc` 또는 레거시 헤더) 1개 + CRLF/LF 혼용 파일 1개.
5. **Diff/기준점 테스트용 git 초기화 방법**: `samples/game-server`는 이 저장소 안 일반 디렉터리라 `.git`을 중첩할 수 없다. 2단계 단위/통합 테스트에서 `samples/game-server`를 임시 폴더로 복사해 `git init`한 뒤 기준점·diff를 시험하는 공용 테스트 헬퍼를 두는 방향이 깔끔하다.

---

### 6. [낮음 · theme.rs] 빈 에디터와 열린 에디터 바탕색 미세 차이 + Diff 녹색 배경 대비 확인
- **위치**: `crates/ide-app/src/theme.rs:11, 95, 117`
- `theme.rs:11`의 `EDITOR_BG`는 `#1E1F22`(Rider 다크), `visual_assist_dark()` 95행의 `"editor.background"`는 `#1E1E1E`(VS 다크)여서 빈 화면과 파일 열린 화면 사이에 미세한 밝기 단차가 생긴다(의도한 것이면 OK, 통일할 거면 하나로 맞추기).
- Visual Assist의 주석 색(`#57A64A`, 녹색)이 `Diff`의 추가된 줄(녹색 배경) 위에서 읽기 편한지 2단계에서 실제 확인해 필요 시 Diff 추가/삭제 배경 투명도를 조정하면 좋다.

---

## 1단계 시작 전에 꼭 정해야 할 것 (체크리스트)

1. **[필수] macOS에서 코드·LLM의 물리적 위치 (`docs/plan.md` 9장)**: 맥 로컬에 코드와 LLM을 두고 원격 빌드만 Linux로 보낼지, `herdr --remote`로 Linux에서 직접 돌릴지. 후자면 1단계 파일 트리·파일 열기 구조 자체가 달라진다.
2. **[필수] 두 에이전트 1단계 역할 분담 확정 + `ide-core` 공개 타입·`fixtures/` 선합의**: 제안(`ide-app` = Antigravity, `ide-core` + `herdr-client` = Claude) 확정 후, 병렬 작업 전에 `ide-core`의 1단계 계약(`FileDocument`, `Encoding`, `LineEnding`, `FileTree`/`IgnoreFilter`, `FileWatchEvent`)을 먼저 합의.
3. **[필수] Rider Visual Studio 키맵의 macOS 키 값 확정**: `main.rs:313-315`의 `"확인 중"` 항목(Go to File, Recent Files, Explorer 토글 + 4단계 Go to Declaration/Find Usages/File Structure)을 사용자 macOS Rider 기준으로 확정해 `keymap.rs` 단일 표로 구성.
4. **[필수] 도구 창 크기 조절 방식 확정 (`h_resizable`/`v_resizable` vs `DockArea`) + `AgentsPanel` Entity 분리**: 1단계에서 파일 트리·에디터 탭을 넣기 전에 결정 필요. 현재 Rider식 `stripe` 뼈대를 살리는 방향이면 **`h_resizable`/`v_resizable` + 중앙 탭바**가 `DockArea` 전체보다 훨씬 가볍고 Rider에 가깝다.
5. **[권장] 일반 에디터의 지시 UI 방식 보완 & 대용량 파일 임계치 합의**: 위 2번(에디터 = `LineDecoration` + 팝오버/지시 패널)과 4번(큰 파일 강조 지연/해제 기준)을 `docs/decisions.md`에 짧게 보완 기록.
6. **[권장] Windows 0·0.5단계 실기 확인 시점**: Windows가 주력 환경이므로 1단계 코드가 커지기 전에 Windows PC에서 창·`TitleBar`·한글 글꼴/IME·`herdr` 파이프·`spike_editor`/`spike_diff`를 한 번 돌려 막힘이 없는지 확인하는 편이 안전.
