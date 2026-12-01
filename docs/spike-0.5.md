# 0.5단계 스파이크 결과 (macOS)

- 날짜: 2026-12-01 · 작성: Claude
- 환경: macOS (Apple Silicon), `gpui-kit` 0.12.0, Rust 1.100.1, 디버그 빌드(의존성은 opt-level 2)
- 시험 대상: `samples/game-server` (사용자 요청으로 만든 작은 샘플 게임 서버, `samples/game-server/README.md`)
- 시험 프로그램: `crates/ide-app/examples/spike_editor.rs`, `spike_diff.rs` (1단계에서 지운다)

---

## 결과

| 항목 | 결과 | 어떻게 확인했나 |
| :-- | :-- | :-- |
| C++ 색 입히기 | **라이브러리 기본 "cpp"는 불완전.** tree-sitter-cpp 규칙만 넣고, 그 규칙이 물려받는 C 기본 규칙(주석, 문자열, 기본 키워드)을 빠뜨렸다. **C 규칙 + C++ 규칙을 합쳐 "cpp"로 다시 등록하면 정상.** | 같은 파일을 기본(`--stock`)과 합친 규칙으로 열어 화면 비교 |
| CP949 + CRLF 파일 | `encoding_rs`(WHATWG EUC-KR = CP949)로 바꾸면 한글이 깨지지 않음 | `src/legacy/OldItem.cpp` |
| UTF-8 BOM + CRLF 파일 | BOM을 떼면 정상 | `src/legacy/Config.h` |
| CRLF를 그대로 넣기 | 화면에 이상한 문자는 안 보임. 줄 끝 입력 동작은 자동 입력 도구 문제로 확인 못 함 | `--raw` |
| 10만 줄 / 4.7MB 파일 | 읽기+변환 19.5ms, 에디터 상태 생성 1.7ms, **첫 화면까지 640ms(디버그)**, 메모리 약 290MB. 맨 끝 이동과 강조 정상 | `make_large_file.py` 결과 파일 |
| 영문 입력 | 정상 | System Events `keystroke` |
| **한글 조합 입력 (2벌식)** | **정상.** 키 코드로 입력기를 거쳐 "한큭"을 쳐서 받침까지 조합·확정되는 것 확인 | System Events `key code` (입력기 경유) |
| 비교 화면 | 좌우(split)·한 줄(unified), 단어 단위 강조, C++ 색, 묶음(hunk) 머리, +/- 수 표시 | `spike_diff` |
| **줄 아래 지시 메모** | **지원.** `annotations` + `on_add_annotation`: 줄에 마우스를 올리면 + 버튼, 누르면 그 줄 바로 아래에 메모가 붙음. 여러 줄 선택 범위도 받음 | `spike_diff`에서 + 클릭 |
| 매크로(`DECLARE_PACKET` 등) | 화면 강조는 함수 호출처럼 보이고 깨지지 않음. 심볼 색인에서 놓치는지는 4단계에서 확인 | `PacketHandler.cpp`, `Packets.h` |

**큰 파일 release 빌드:** 읽기+변환 4.0ms, 상태 생성 1.6ms, 첫 화면까지 691ms. 디버그와 거의 같다 → 시간 대부분이 라이브러리 안(줄 배치·강조 준비)에서 쓰인다. 목표(< 100ms)와 차이가 커서 1단계에서 원인을 나눠 재고, 큰 파일은 강조를 늦게 켜는 방식 등을 검토한다.

## 결정 (docs/decisions.md에도 기록)

1. **에디터는 `gpui-component` Editor를 쓴다.** 직접 만들지 않는다. 한글 조합, 큰 파일, C++ 강조(규칙 보강 후) 모두 됨.
2. **비교 화면은 `gpui-component` Diff를 쓰고, 지시 UI는 줄 사이 인라인(GitHub PR 리뷰 방식)으로 한다.** 오른쪽 패널 방식은 쓰지 않는다. 지시 기록 도구 창은 목록·상태 보기용으로 남긴다.
3. **C++ 강조는 앱 시작 때 C + C++ 규칙을 합쳐 다시 등록한다.**
4. **줄바꿈: 읽을 때 LF로 바꾸고, 원래 줄바꿈(CRLF/LF)을 기억했다가 저장할 때 되돌린다.** (`ide-core`, 1단계)
5. **인코딩 감지 순서: UTF-8 BOM → UTF-8 → CP949.** 저장할 때 원래 인코딩으로 쓴다. (`ide-core`, 1단계)

## 코드 색: Visual Assist (사용자 결정, 스파이크 뒤 추가)

- 사용자 요청: "원하는 테마는 Visual Assist 색감".
- Visual Assist 공식 문서에는 기본 색 값이 숫자로 없다. Visual Assist를 본뜬 공개 Qt Creator 테마(github.com/artem-ogre/visual-assist-theme-qtcreator)의 값을 쓰고, 바탕·줄 번호는 Visual Studio 다크 값을 썼다. 색 표는 `crates/ide-app/src/theme.rs`의 `visual_assist_dark`.
- tree-sitter 규칙을 보강해 Visual Assist처럼 보이게 했다 (`crates/ide-app/src/syntax.rs`): 전처리 지시어 회색, 매크로(정의와 대문자 호출) 보라, 기본 타입(`void`, `int`) 파랑. 화면으로 확인함.
- 한계: tree-sitter는 의미 분석이 없어 매개변수·지역 변수·멤버 변수를 Visual Assist만큼 나눠 칠하지 못한다. `std::` 같은 네임스페이스도 일부 흰색. clangd 의미 토큰(6단계)으로 보강 가능.
- 화면 틀(툴바, 도구 창)은 Rider 다크 그대로 둔다. Visual Studio 다크와 색 차이가 거의 없다.

## 확인 못 한 것

- **Windows 전부** (GPUI 창, 글꼴 폴백, 한글 입력기, 파이프 연결).
- 한글 조합 중 밑줄(조합 표시)이 보이는지: 자동 입력은 조합이 너무 빨리 끝나 화면으로는 못 봤다. → 사용자가 직접 쳐 보기.
- 도구 창 크기 조절(`DockArea` vs `h_resizable`): 1단계 시작 때 결정.
- 입력 지연 수치(키 입력 → 화면): 계측 방법을 1단계에서 넣는다.
- 첫 화면 640ms의 원인 분리(강조 계산 vs 줄 배치). 큰 파일은 강조를 늦게 켜는 방식도 1단계에서 검토.
