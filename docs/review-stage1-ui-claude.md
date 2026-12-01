# 1단계 화면 검토 (Claude)

- 검토 대상: `stage1-ui` 브랜치 `0c082c3` (엔진 `stage1-engine` 합친 상태)
- 방법: 실제 창을 띄워 직접 눌러 봄 (`cargo run -p ide-app -- samples/game-server`), 코드 읽기
- 날짜: 2026-12-01

---

## 1. [치명] 키를 누르면 앱이 꺼짐 — 고쳐야 함

- **위치:** `crates/ide-app/src/main.rs` 166~175행 (`observe_keystrokes`)
- **재현:** 창에서 ⇧⌘T를 누르면 바로 종료 (exit 134). 이 관찰자는 모든 키 입력마다 불리므로, 편집기에 글자를 치는 것만으로도 꺼질 수 있다.
- **로그:**
  ```
  panicked at gpui-pre-0.3.15/src/app/entity_map.rs:192:36:
  cannot update ide::Workbench while it is already being updated
    12: <ide::Workbench>::new::{closure#8}  at ./crates/ide-app/src/main.rs:173:31
    13: Context<ide::Workbench>::observe_keystrokes::<...>
  ```
- **원인:** `cx.observe_keystrokes`는 이미 `Workbench`를 빌린 상태로 콜백에 `&mut Workbench`를 넘겨준다. 그런데 콜백 안에서 `this_weak.update(cx, ...)`로 같은 `Workbench`를 한 번 더 빌리려 해서 GPUI가 멈춘다.
- **고치는 법:** 첫 번째 인자를 그대로 쓴다.
  ```rust
  let window_handle = window.window_handle();
  subscriptions.push(cx.observe_keystrokes(move |this, _, win, _| {
      if win.window_handle() != window_handle {
          return;
      }
      this.double_shift.on_keystroke();
  }));
  ```
  Claude가 이 수정을 임시로 넣어 빌드해 보니 충돌이 사라지고 아래 2번 기능이 모두 동작했다 (임시 수정은 되돌려 둠. 작업 폴더 변경 없음).
- **재발 방지 제안:** `observe_keystrokes`, `subscribe`, `observe` 콜백 안에서는 첫 인자(`this`)를 쓰고 `WeakEntity::update`로 자기 자신을 다시 빌리지 않는다. `AGENTS.md`에 한 줄 추가를 제안.
- 참고: 화면 작업 때 창을 직접 띄우지 못해(샌드박스) 이 충돌이 테스트에서 안 잡혔다. 화면을 바꾼 뒤에는 Claude 쪽에서 실제 창 확인을 맡을 수 있다.

## 2. 실제 창에서 확인한 것 (1번 임시 수정 상태)

| 기능 | 결과 |
| :-- | :-- |
| 시작 인자로 프로젝트 열기, 툴바 프로젝트 위젯, 상태바 경로 | 정상 |
| 프로젝트 트리 펼치기 (한 단계씩), 빌드 폴더 숨김 | 정상 |
| CP949 + CRLF 파일 열기 | 정상. 한글 깨짐 없음, 상태바 `CRLF CP949`, 첫 화면 42ms |
| `.h` 파일 C++ 강조 (`class GAME_API PacketHandler`) | 정상 |
| 빠른 파일 열기 ⇧⌘T, 퍼지 검색 강조, Enter로 열기 | 정상 |
| 자동 다시 읽기 (밖에서 줄 추가) | 정상. 열린 탭에 바로 반영 |
| 편집 → 탭에 저장 안 됨 표시 → ⌘S 저장 | 정상. **CP949·CRLF 그대로 저장**, 바이트로 확인 |
| herdr 에이전트 창 | 정상 |

## 3. 작은 것

- **줄 자동 접기(soft wrap)가 켜져 있음.** 긴 줄이 다음 줄로 넘어간다 (예: `OldItem.cpp` 3행). Rider 기본은 꺼짐이고, 줄 번호와 실제 줄이 어긋나 보여 코드 검토에 불편하다. 기본값을 끄는 것을 제안 (사용자 확인 필요 없음, Rider 기본값 따르기).
- **자동 입력 도구 메모:** macOS 한글 입력기가 켜진 상태에서 System Events `keystroke "t" using {command down, shift down}`처럼 글자로 보낸 단축키는 먹지 않고, `key code 17 using {...}`처럼 키 코드로 보내면 먹는다. 실제 키보드는 키 코드로 오므로 사용자에게는 문제없다. 자동 화면 시험을 만들 때 참고.
- 이전에 꺼진 기록 때문에 macOS "예기치 않게 종료" 안내가 창 위에 한 번 떴다 (앱 문제 아님).

## 4. 확인 못 한 것

- 탭 닫기, 여러 탭 전환, ⇧ 두 번(어디서나 검색), ⌘,(최근 파일), ⌥⌘L(탐색기), 큰 파일 열기, 도구 창 크기 조절 드래그.
- Windows 전부.
