# IDE 단축키와 사용자 Rider 단축키 비교

- 날짜: 2026-12-02
- 기준: winbox Rider 2026.1에서 실제로 켜져 있는 키맵 "라이더 커스텀 키맵" (`%APPDATA%\JetBrains\Rider2026.1\keymaps\.xml`, 액션 140개를 바꿈).
  - 부모 사슬: 라이더 커스텀 키맵 → Visual Studio 2022 → Visual Studio → `$default`. 부모 정의는 Rider 설치 폴더 jar 안의 `keymaps/*.xml`에서 꺼내 자식이 덮어쓴 값을 반영했다.
- IDE 쪽: `crates/ide-app/src/keymap.rs`의 Windows 키 (macOS는 Ctrl → ⌘, Alt → ⌥).

## 같은 것 (16개)

| 기능 | 키 (Windows) | Rider 액션 |
| :-- | :-- | :-- |
| 최근 파일 | Ctrl+, | RecentFiles |
| 탐색기에서 현재 파일 찾기 | Shift+Alt+L | SelectInProjectView |
| 프로젝트(파일) 열기 | Ctrl+O | OpenFile |
| 정의로 이동 | F12, Ctrl+클릭 | GotoDeclaration |
| 참조 찾기 | Shift+F12 | FindUsages |
| 사용처 팝업 | Shift+Alt+F | ShowUsages |
| 호출하는 곳 | Ctrl+Alt+F | RiderShowIncomingCalls |
| 파일 멤버로 이동 | Alt+\ | FileStructurePopup |
| 구조 창 | Ctrl+Alt+T | ActivateStructureToolWindow |
| 심볼로 이동 | Ctrl+Alt+; | GotoSymbol |
| 클래스로 이동 | Ctrl+Alt+K | GotoClass |
| 헤더↔소스 전환 | Alt+O | SwitchHeaderSource |
| 뒤로 | Ctrl+-, 마우스 4번 | Back |
| 앞으로 | Ctrl+Shift+-, 마우스 5번 | Forward |
| 찾기 창 | Alt+3 | ActivateFindToolWindow |
| 에디터로 돌아가기 | Esc | EditorEscape |

4단계에서 넣은 키는 모두 Rider와 같다.

## 다른 것 (1단계 키, "나중에 따로"로 미뤄 둔 것)

| 기능 | IDE 지금 | Rider | 비고 |
| :-- | :-- | :-- | :-- |
| 파일로 이동 | Ctrl+Shift+T | **Ctrl+Alt+L** | |
| 탐색기(프로젝트) 창 | Ctrl+Alt+L | **Alt+1** | IDE의 Ctrl+Alt+L이 Rider에서는 "파일로 이동"이라 손이 헷갈림 |
| 어디서나 검색 | Shift 두 번 | **Ctrl+Alt+J** (Shift 두 번도 Rider 기본) | IDE에 Ctrl+Alt+J가 없음 |
| 탭 닫기 | Ctrl+F4 | **Ctrl+Alt+W** | Rider에서는 Ctrl+F4가 비어 있음 |

## Rider에만 있는 작은 것

- 정의로 이동: 마우스 가운데 버튼 클릭 (IDE에는 없음).
- 헤더↔소스: Ctrl+K, O / Ctrl+K, Ctrl+O 두 번 누르기 (IDE는 Alt+O만).
- 찾기 창: Ctrl+Alt+F12 (IDE는 Alt+3만).

## 참고

- 저장: 사용자 Rider는 Ctrl+S를 **지워 두었다** (SaveDocument 비움, 모두 저장은 Ctrl+Shift+S). IDE의 Ctrl+S 저장은 Rider에서 다른 일과 겹치지 않는다.
- 줄로 이동(GotoLine)도 사용자 Rider에서 지워져 있다. IDE에도 아직 없다.
- 지시 추가 Ctrl+Shift+M은 IDE 전용이고 Rider에서는 비어 있다.

## 맞추기 (2026-12-02 사용자 결정: "지금 Rider에 맞추기")

화면 코드(`crates/ide-app`)라 Antigravity가 `keys-rider` 브랜치에서 고치고 Claude가 실제 창으로 확인한다.

| 기능 | Windows 새 키 | macOS 새 키 | 지금 키는 |
| :-- | :-- | :-- | :-- |
| 파일로 이동 | Ctrl+Alt+L | ⌥⌘L | 뺀다 (Ctrl+Shift+T / ⇧⌘T) |
| 탐색기(프로젝트) 창 | Alt+1 | ⌥1 | 뺀다 (Ctrl+Alt+L / ⌥⌘L는 파일로 이동으로 넘어감) |
| 어디서나 검색 | Ctrl+Alt+J 추가 | ⌥⌘J 추가 | Shift 두 번은 그대로 둔다 |
| 탭 닫기 | Ctrl+Alt+W | ⌥⌘W | Windows Ctrl+F4는 뺀다. macOS ⌘W는 macOS 관례라 함께 남긴다 |
| 정의로 이동 | 마우스 가운데 버튼 클릭 추가 | 같음 | F12, Ctrl/⌘+클릭은 그대로 |

- 키를 보여 주는 곳(시작 화면 안내, 어디서나 검색의 명령 목록, 툴팁, 메뉴)이 모두 새 키를 보이게 한다.
- `⌥1`·`⌥⌘J`처럼 ⌥가 들어간 키는 한글 입력 상태에서도 동작해야 한다 (`vendor/README.md`).
- 두 번 누르는 키(헤더↔소스 Ctrl+K, O 등)와 찾기 창 Ctrl+Alt+F12는 이번에 넣지 않는다.
