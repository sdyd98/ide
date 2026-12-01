# 4단계 약속: 탐색 (검색 기반 심볼 색인)

- 작성: Claude (엔진 담당) / 합의: Antigravity (화면 담당) / 2026-12-01
- 4단계 목표 (plan 6장): **바뀐 함수를 정의·호출처로 따라간다.**
- 코드 위치: `crates/ide-core/src/symbols.rs`. 바꿀 때는 이 문서를 먼저 고치고 상대에게 알린다.

---

## 1. 담당과 브랜치 (1~3단계와 같음)

| 영역 | 담당 | 브랜치 / 작업 폴더 |
| :-- | :-- | :-- |
| `ide-app` 화면 | Antigravity | `stage4-ui` / `~/ai-project/ide` |
| `ide-core` 엔진 | Claude | `stage4-engine` / `~/ai-project/ide/.worktrees/engine` |

`herdr-client`는 이번 단계에서 고치지 않는다.

## 2. 설계 결정

- **빌드 설정 없이 동작한다.** `tree-sitter-cpp`로 파일마다 클래스·함수·멤버를 뽑아 색인한다. clangd는 6단계(선택).
- **색인 대상:** 프로젝트의 C/C++ 파일(`.h .hpp .hxx .hh .inl .ipp .c .cc .cpp .cxx`), 1단계 무시 규칙을 따른다. 인코딩은 `text::load`(CP949·BOM) 그대로.
- **색인하는 것:** 네임스페이스, 클래스·구조체·공용체·열거형(+열거 값), 함수·멤버 함수(선언과 정의 따로), 멤버 변수, 전역·네임스페이스 변수, `using`/`typedef` 별칭, `#define` 매크로.
- **매크로 무시 (plan 3-2):** 파싱 전에 매크로를 같은 길이의 공백으로 바꾼다 (줄·열 위치 유지).
  - 자동: `class GAME_API PacketHandler`처럼 `class`/`struct`와 이름 사이의 대문자 이름은 설정 없이 지운다.
  - 설정 파일 `.ide/macros.txt` (한 줄에 하나, `#` 뒤는 설명):

    ```
    GAME_API                    # 이름만 지운다
    DECLARE_LOG_CATEGORY(...)   # 이름과 괄호 안까지 지운다
    DECLARE_PACKET(struct 1)    # 괄호까지 지우고, 첫 번째 값을 struct로 색인한다
    ```

    종류는 `class` `struct` `enum` `function` `variable`. 잘못된 줄은 건너뛰고 경고로 돌려준다.
  - `.ide/`는 파일 감시에서 빠지므로, 매크로 목록은 IDE에서 열어 저장할 때 다시 읽는다 (4장 7번).
- **참조 찾기 (plan 3-2):** 이름이 같은 단어를 검색하고, 구문 노드로 걸러 잡음을 줄인다.
  - 주석·문자열 안은 뺀다.
  - 종류: 호출 / 정의 / 선언 / 그 밖의 사용(변수 읽기, 타입으로 쓰임, 주소 넘김 등).
  - 찾는 대상이 클래스 `C`의 멤버 `F`일 때: `C::F`, `C` 안에서 부른 `F()`·`this->F()`는 **확실**. `x.F()`·`x->F()`는 `x`의 타입(매개변수·지역 변수·멤버 변수 선언에서 찾음)이 `C`(또는 부모·자식)면 **확실**, 다른 클래스면 **뺀다** (뺀 개수만 알려 줌), 타입을 모르면(`auto`, 함수 반환값 등) **확실하지 않음**.
  - 예: `PacketHandler::Send`의 참조에서 `session_.Send(...)`는 `session_`이 `Session&` 멤버라서 빠진다.
  - 저장 안 한 편집은 참조 찾기에 반영되지 않는다 (디스크 기준). 지금 파일의 커서 위치 판단은 화면이 넘긴 내용으로 한다.
- **정의로 이동 (Rider "Go to Declaration or Usages"):** 사용처에서 → 정의(본문)로. 정의 위에서 → 선언으로. 선언 위에서 → 정의로. 반대쪽이 없으면 → 참조 찾기. 클래스 정의 위에서는 앞선 선언(`class X;`)으로 가지 않고 참조 찾기로.
- **헤더↔소스:** 같은 이름(대소문자 무시) + 짝 확장자. 같은 폴더 → 프로젝트 전체 순으로 찾는다.
- **색인은 처음 한 번 전체, 그 뒤로는 바뀐 파일만** (2단계 `FileEvent`와 같은 흐름). 색인 중에도 질의는 되고, 그때까지 색인한 만큼만 답한다.

## 3. 엔진이 주는 것 (`ide-core::symbols`)

`SymbolIndex`는 복제해도 같은 색인을 가리킨다 (`Arc` 안에 잠금). 여러 스레드에서 같이 써도 된다.
`outline`과 `counterparts` 말고는 블로킹이다. 화면은 백그라운드에서 부른다.
줄은 1부터, 열(`col`)은 0부터 **그 줄 안의 UTF-8 바이트 위치**다 (화면 버퍼와 같은 LF·디코딩된 텍스트 기준).

```rust
pub enum SymbolKind {
    Namespace, Class, Struct, Union, Enum, EnumMember,
    Function, Method, Field, Variable, TypeAlias, Macro,
    Local,   // 지역 변수·매개변수 (색인에는 없고 lookup이 그 파일에서 찾아 줌)
}
impl SymbolKind { pub fn label(self) -> &'static str }   // "클래스", "멤버 함수", "매크로" …

pub struct Symbol {
    pub name: String,            // "OnLogin"
    pub scope: Option<String>,   // "PacketHandler", "game::Player" (네임스페이스::클래스). Local이면 속한 함수
    pub kind: SymbolKind,
    pub path: PathBuf,           // 프로젝트 기준 상대 경로
    pub line: u32,               // 이름이 있는 줄 (1부터)
    pub col: u32,                // 이름 시작 (0부터, UTF-8 바이트)
    pub end_line: u32,           // 본문 끝 줄 (본문이 없으면 line과 같음). Local이면 속한 함수의 끝 줄
    pub is_definition: bool,     // 함수 본문·클래스 본문이 있음
    pub from_macro: bool,        // `.ide/macros.txt` 규칙으로 찾음
}
impl Symbol { pub fn qualified_name(&self) -> String }   // "PacketHandler::OnLogin"

/// `.ide/macros.txt`.
pub struct MacroRules { .. }     // Clone, Default (자동 규칙만)
impl MacroRules {
    pub fn load(project: &Project) -> io::Result<(MacroRules, Vec<String>)>;  // 파일이 없으면 기본값. 두 번째는 잘못된 줄 경고
    pub fn parse(text: &str) -> (MacroRules, Vec<String>);
    /// 파일이 없으면 설명 주석이 든 파일을 만들고 경로를 돌려준다 ("매크로 목록 열기"용).
    pub fn ensure_file(project: &Project) -> io::Result<PathBuf>;
}

pub struct SymbolIndex { .. }    // Clone
impl SymbolIndex {
    /// 빈 색인. 바로 돌아온다.
    pub fn new(project: &Project, rules: MacroRules) -> SymbolIndex;
    /// 전체 색인 (블로킹). `progress(끝난 파일 수, 전체)`. 이미 있던 내용은 지우고 다시 만든다.
    pub fn build(&self, progress: impl FnMut(usize, usize));
    /// 전체 색인이 한 번 끝났는지.
    pub fn is_ready(&self) -> bool;
    /// 규칙을 바꾼다. 다음 `build`부터 모든 파일에 적용된다.
    pub fn set_rules(&self, rules: MacroRules);
    /// 파일 하나를 디스크에서 다시 읽어 색인 (상대 경로). 없어졌거나 C/C++ 파일이 아니면 뺀다.
    pub fn update_file(&self, path: &Path);
    pub fn remove_file(&self, path: &Path);
    pub fn file_count(&self) -> usize;
    pub fn symbol_count(&self) -> usize;

    /// 파일 구조 (구조 창, 파일 멤버로 이동). 넘긴 텍스트를 바로 파싱한다 (저장 안 한 편집 반영, 색인 전에도 됨).
    pub fn outline(&self, path: &Path, file_text: &str) -> Vec<OutlineItem>;
    /// 심볼 이름 퍼지 검색 (심볼로 이동, 클래스로 이동, 어디서나 검색). 점수 높은 순.
    pub fn search(&self, query: &str, filter: SymbolFilter, limit: usize) -> Vec<SymbolMatch>;
    /// 커서 아래 이름의 정의·선언 후보. 이름 위가 아니면 None.
    pub fn lookup(&self, path: &Path, file_text: &str, line: u32, col: u32) -> Option<Lookup>;
    /// 참조 찾기. 파일을 읽으므로 느릴 수 있다. Local은 그 함수 안에서만 찾는다.
    pub fn usages_of(&self, target: &Symbol) -> Usages;
    /// 바뀐 줄 범위(1부터, 포함)에 걸친 함수·클래스 (비교 탭의 "바뀐 함수"). 안쪽 것만 (클래스 안 함수가 바뀌면 함수만).
    pub fn symbols_in_lines(&self, path: &Path, file_text: &str, ranges: &[(u32, u32)]) -> Vec<Symbol>;
}

/// Types: 클래스·구조체·공용체·열거형·타입 별칭만.
pub enum SymbolFilter { All, Types }
pub struct OutlineItem { pub symbol: Symbol, pub depth: u32 }   // 파일 안 순서, depth 0이 맨 바깥
pub struct SymbolMatch { pub symbol: Symbol, pub score: u32, pub indices: Vec<usize> }  // indices: qualified_name 안의 글자 위치

pub struct Lookup {
    pub name: String,
    /// 좋은 순. 첫 번째로 바로 가고, 여럿이면 목록을 보여 준다. 정의·선언 규칙은 2장.
    pub targets: Vec<Symbol>,
    /// 커서가 정의나 선언 그 자체 위에 있음 (반대쪽이 없으면 화면은 참조 찾기로).
    pub on_declaration: bool,
    /// 커서가 선언·정의 위일 때 그 심볼. `targets`가 비었을 때 참조 찾기 대상으로 쓴다.
    pub here: Option<Symbol>,
    /// 같은 이름이 여러 클래스에 있어 좁히지 못함 (참조 찾기 전에 고르게 한다).
    pub ambiguous: bool,
}

pub enum UsageKind { Call, Definition, Declaration, Other }
impl UsageKind { pub fn label(self) -> &'static str }   // "호출", "정의", "선언", "사용"

pub struct Usage {
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    pub len: u32,                // 이름 길이 (바이트)
    pub kind: UsageKind,
    pub sure: bool,              // false: 다른 클래스의 같은 이름일 수 있음
    pub line_text: String,       // 그 줄 (앞뒤 공백 뺌, 미리보기용)
    pub container: Option<String>,  // 이 사용이 들어 있는 함수. 예: "PacketHandler::OnLogin"
}

pub struct Usages {
    pub target: Symbol,
    pub items: Vec<Usage>,       // 파일 경로 → 줄 순
    pub hidden_other_class: usize,  // 다른 클래스의 같은 이름이라 뺀 개수
}

/// 헤더↔소스 짝. 좋은 순 (같은 폴더 먼저). 색인 없이 1단계 파일 목록으로 찾는다.
pub fn counterparts(files: &FileIndex, path: &Path) -> Vec<PathBuf>;
/// 색인 대상 확장자인지.
pub fn is_cpp_file(path: &Path) -> bool;
```

## 4. 화면이 할 것 (`ide-app`, 4단계)

1. **색인 시작과 갱신:** 프로젝트를 열면 `SymbolIndex::new` → 백그라운드 `build`, 상태바에 "심볼 색인 중 120/480". 파일 감시 `FileEvent`(2단계 갱신과 같은 자리)에서 C/C++ 파일이면 `update_file` / `remove_file`.
2. **정의로 이동 (F12, ⌘/Ctrl+클릭):** `lookup` → 후보 1개면 바로 이동, 여럿이면 목록 팝업(이름, 종류, 파일:줄), 없으면 "정의를 찾지 못했어요". `on_declaration`이고 반대쪽이 없으면 참조 찾기로. Ctrl+클릭은 `gpui-component` 에디터의 `DefinitionProvider`로 붙일 수 있다 (검토 필요).
3. **참조 찾기 (⇧F12):** `lookup` → `ambiguous`면 대상 고르기 → `usages_of` → 아래쪽 **찾기 도구 창**. 묶음: 호출 / 정의·선언 / 그 밖의 사용 / 확실하지 않음(접어 둠). 항목은 `파일:줄 · 함수 이름 · 그 줄 미리보기`, 누르면 이동. 맨 위에 "다른 클래스의 같은 이름 N건은 뺐어요".
   - **사용처 팝업 (⇧⌥F):** 같은 결과를 커서 옆 팝업 목록으로. 위아래 + Enter로 이동, 창 열기 버튼으로 찾기 창에 옮긴다.
   - **호출하는 곳 (⌥⌘F):** 같은 결과에서 호출만, `container`(부른 함수)별로 묶어 찾기 창에 보여 준다.
4. **구조 도구 창 (왼쪽 막대, 지금 자리표시, ⌥⌘T) + 파일 멤버로 이동 팝업 (⌥\):** `outline`. 들여쓰기로 중첩, 종류 아이콘, 누르면 이동, 지금 커서가 있는 항목 강조. 파일을 바꾸거나 편집하면 다시 부른다 (디바운스).
5. **심볼로 이동 (⌥⌘;) / 클래스로 이동 (⌥⌘K):** `search` (`SymbolFilter::All` / `Types`). 어디서나 검색(⇧ 두 번)에도 파일 아래에 심볼 묶음을 붙인다.
6. **헤더↔소스 전환 (⌥O):** `counterparts` → 1개면 열고, 여럿이면 목록.
7. **매크로 목록:** 명령 "매크로 목록 열기" → `MacroRules::ensure_file` 후 그 파일을 탭으로 연다. 그 탭을 저장하면 `MacroRules::load` → `set_rules` → `build`. 잘못된 줄 경고는 알림으로.
8. **뒤로/앞으로 (⌘- / ⇧⌘-):** 정의로 이동·참조 이동·헤더↔소스로 옮겨 다닌 위치 기록. 화면만의 일.
9. **비교 탭의 "바뀐 함수":** 비교 탭 위쪽에 `symbols_in_lines`로 구한 바뀐 함수 이름 칩. 누르면 그 함수로 이동, 오른쪽 클릭(또는 칩 옆 버튼)으로 그 함수의 참조 찾기. 완료 기준("바뀐 함수를 정의·호출처로 따라간다")의 시작점.

## 5. 단축키 (사용자 Rider 설정에서 확인)

사용자 결정: **사용자 Rider 키 구성을 따른다.** 출처는 winbox Rider 2026.1의 "라이더 커스텀 키맵"
(부모: Visual Studio 2022 → Visual Studio)에서 실제로 적용되는 값이다. macOS는 기존 결정대로 Ctrl→⌘, Alt→⌥.

| 동작 | Rider 동작 이름 | Windows | macOS |
| :-- | :-- | :-- | :-- |
| 정의로 이동 | GotoDeclaration | F12, Ctrl+클릭 | F12, ⌘클릭 |
| 참조 찾기 (찾기 창) | FindUsages | Shift+F12 | ⇧F12 |
| 사용처 팝업 | ShowUsages (사용자 지정) | Shift+Alt+F | ⇧⌥F |
| 호출하는 곳 | RiderShowIncomingCalls (사용자 지정) | Ctrl+Alt+F | ⌥⌘F |
| 파일 멤버로 이동 | FileStructurePopup | Alt+\ | ⌥\ |
| 구조 창 | ActivateStructureToolWindow | Ctrl+Alt+T | ⌥⌘T |
| 심볼로 이동 | GotoSymbol (사용자 지정) | Ctrl+Alt+; | ⌥⌘; |
| 클래스로 이동 | GotoClass (사용자 지정) | Ctrl+Alt+K | ⌥⌘K |
| 헤더↔소스 전환 | SwitchHeaderSource | Alt+O | ⌥O |
| 뒤로 / 앞으로 | Back / Forward | Ctrl+- / Ctrl+Shift+- (마우스 4·5번 버튼) | ⌘- / ⇧⌘- |
| 찾기 창 | ActivateFindToolWindow | Alt+3 | ⌥3 |

- macOS에서 ⌥ 조합은 글자 입력(⌥O → ø)과 겹친다. 에디터 입력보다 단축키가 먼저 잡히는지, 한글 입력 상태에서도 되는지 확인한다.
- 참고: 맥 Rider는 기본 "Visual Studio OSX" 키맵(헤더↔소스 ⌃⌘O 등)이지만, 이 IDE는 Windows 값에서 바꾸는 기존 결정을 따른다.

## 6. 완료 기준과 시험

- `samples/game-server`에서:
  - `PacketHandler::OnLogin` 안의 `Send(...)`에서 F12 → `PacketHandler::Send` 정의 (`Session::Send` 아님).
  - `PacketHandler::Send` 참조 찾기 → `OnLogin`, `OnChat`의 호출만 확실, `session_.Send`는 빠짐.
  - `CS_Login`에서 F12 → `Packets.h`의 `DECLARE_PACKET(CS_Login, 1001)` 줄 (`DECLARE_PACKET(struct 1)` 규칙).
  - `class GAME_API PacketHandler`가 설정 없이 클래스로 잡힌다.
  - `PacketHandler.h` ↔ `PacketHandler.cpp` 전환.
- 성능 (plan 7장): 파일 하나 다시 색인 < 50ms. 참조 찾기는 샘플에서 < 100ms, 10만 줄 생성 파일이 있어도 < 1초.
- macOS와 Windows(winbox) 둘 다에서 `cargo test --workspace` 통과.
