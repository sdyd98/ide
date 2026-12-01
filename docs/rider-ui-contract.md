# Rider 화면 맞추기 약속

사용자 결정 (2026-12-02): 편집기 느낌, 전체 틀, 프로젝트 창, 제목 줄 네 가지를 사용자 Rider에 맞춘다.
근거 자료: `docs/rider-ui-compare.md` (차이 목록), winbox Rider 설정·테마 파일, 같은 PC에서 Rider와 IDE를 나란히 찍은 화면.

---

## 1. 역할과 브랜치

| 누가 | 무엇 | 브랜치 |
| :-- | :-- | :-- |
| Claude | `ide-core::solution` (솔루션·프로젝트·필터 읽기, git 브랜치 읽기) | `rider-ui-engine` (`.worktrees/engine`) |
| Antigravity | `crates/ide-app` 전부 (아래 3장 A~E), 글꼴 파일 넣기 | `rider-ui` (main 체크아웃) |

- 엔진이 끝나기 전에는 `ide-core::solution`의 뼈대(이 문서 4장 타입, 본문 `todo!()`)로 화면을 먼저 만든다. 엔진이 끝나면 `rider-ui`에 합친다.
- Claude가 winbox에서 Rider와 나란히 찍어 맞았는지 확인한다 (6장).

## 2. 기준 값

### 2-1. 사용자 Rider 설정 (winbox `%APPDATA%\JetBrains\Rider2026.1`)

| 항목 | 값 | 출처 |
| :-- | :-- | :-- |
| UI 테마 | Islands Dark | `options/laf.xml` |
| 코드 색 구성표 | Visual Assist Dark ("Rider UI Theme Pack" 원본 그대로, 사용자는 글꼴만 바꿈) | `options/colors.scheme.xml`, `colors/_@user_Visual Assist Dark.icls` |
| 편집기 글꼴 | JetBrains Mono, 크기 17, 줄 간격 1.2 | 구성표 안 `<font>`, `LINE_SPACING` |
| 한글 대체 글꼴 | netmarble (없으면 시스템 한글 글꼴) | `options/editor-font.xml` |
| 함수 구분선 | 켜짐 | `options/editor.xml` `SHOW_METHOD_SEPARATORS` |

### 2-2. Islands Dark 화면 색·모양 (Rider 설치본 `ManyIslandsDark.theme.json`)

| 이름 | 값 | 쓰는 곳 |
| :-- | :-- | :-- |
| 바탕 (섬 사이 틈, 제목 줄, 상태바, 도구 막대) | `#26282C` | `MainWindow`, `MainToolbar`, `StatusBar`, `ToolWindow.Stripe` |
| 섬 바탕 (도구 창, 탭 줄) | `#191A1C` | `ToolWindow.background`, `EditorTabs.background` |
| 편집기 바탕 | `#1E1E1E` | 코드 색 구성표 `TEXT` |
| 글자 | `#D1D3D9` | `*.foreground` |
| 흐린 글자 (상태바, 위치 경로) | `#9FA2A8` | `StatusBar.Widget.foreground` |
| 구분선 | `#33353B` | `*.separatorColor` |
| 선택 (포커스 있음 / 없음) | `#2A4371` / `#33353B` | `*.selectionBackground` / `selectionInactiveBackground` |
| 마우스 올림 | `#FFFFFF17` | `*.hoverBackground` 계열 |
| 활성 탭 | 바탕 `#233558`, 테두리 `#2E4D89`, 둥글기 4 | `EditorTabs.underlinedTabBackground` 등 |
| 비활성 창의 활성 탭 | 바탕 `#26282C`, 테두리 `#40434A` | `EditorTabs.inactiveUnderlined*` |
| 안 고른 탭 글자 | 불투명도 0.75 | `EditorTabs.unselectedAlpha` |
| 도구 막대 고른 버튼 | 바탕 `#3871E1`, 글자 `#FFFFFF` | `ToolWindow.Button.selected*` |
| 섬 둥글기 | 20 (촘촘 모드 16) | `Island.arc` |
| 버튼·입력칸 둥글기 | 8 | `Component.arc`, `Button.arc` |

### 2-3. 화면에서 잰 값 (winbox 1920×1080, 배율 100%)

| 항목 | Rider |
| :-- | :-- |
| 제목 줄 높이 | 34 |
| 탭 줄 높이 | 31 |
| 상태바 높이 | 약 24 |
| 왼쪽 도구 막대 폭 | 35 |
| 섬과 섬 사이 틈 | 3 (`#26282C`) |
| 편집기 줄 높이 | 29 (JetBrains Mono 17 × 줄 간격 1.2) |
| 트리 줄 높이 | 22 |
| 현재 줄 | 바탕 `#0F0F0F` (바탕보다 어두움) |
| 함수 구분선 / 오른쪽 여백선 | 1px `#4D4D4D`, 여백선은 120열 |

### 2-4. 코드 색 (Visual Assist Dark 원본, IDE와 다른 것만)

| 항목 | 값 |
| :-- | :-- |
| 줄 번호 | `#2B91AF` |
| 현재 줄 | `#0F0F0F` |
| 선택 | `#245B82` |
| 들여쓰기 안내선 | `#464646` |
| 커서 아래 같은 이름 | 바탕 `#3C4248` |
| 찾은 글자 | 바탕 `#636668` |
| 접힌 글자 테두리 | `#A9A9A9` |
| 열거값 | `#B9771E` |
| 네임스페이스 | `#B8D7A3` |

나머지(클래스 `#FFD700`, 함수 `#FF8000`, 변수 `#BDB76B`, 매크로 `#BD63C5`, 키워드 `#569CD6`, 문자열 `#D69D85`, 숫자 `#B5CEA8`, 주석 `#57A64A`, 괄호·구두점 `#B4B4B4`, 기본 글자 `#DCDCDC`)는 지금 IDE와 같다.

## 3. 화면 할 일 (Antigravity)

### A. 편집기 느낌
1. 편집기 글꼴을 JetBrains Mono 17, 줄 간격 1.2로. **글꼴 파일을 앱에 넣는다** (JetBrains Mono, SIL OFL 1.1. 라이선스 파일도 같이). 맥에는 Nerd Font 판만 있고, Windows에는 Rider 안에만 있어서 시스템 글꼴로는 안 된다.
2. 한글은 netmarble이 있으면 쓰고, 없으면 시스템 한글 글꼴 (macOS Apple SD Gothic Neo, Windows 맑은 고딕).
3. 2-4의 색을 그대로 (줄 번호, 현재 줄, 선택, 커서 아래 같은 이름, 찾은 글자).
4. 함수 구분선: 함수 정의 사이에 1px `#4D4D4D` 가로줄 (엔진 `outline`의 함수 범위 사용).
5. 들여쓰기 안내선 `#464646`, 오른쪽 여백선 120열.
6. 파일을 열면 `#include` 묶음을 접어서 `#include ...` 상자로 보여 준다 (펼치기 가능).

### B. 전체 틀 (Islands Dark)
1. 바탕 `#26282C` 위에 도구 창·편집기를 둥근 섬(둥글기 16~20)으로, 섬 사이 틈 3.
2. 탭: 파일 종류 아이콘(헤더 `.h` 보라, 소스 `.cpp` 등), 활성 탭은 둥근 상자(바탕 `#233558`, 테두리 `#2E4D89`), 안 고른 탭 글자 0.75.
3. 상태바 왼쪽에 위치 경로: `프로젝트 › 폴더 › 파일 › 클래스 › 함수` (솔루션이 있으면 `솔루션 › 프로젝트 › 필터…`). 항목을 누르면 그곳으로 이동. 오른쪽은 지금처럼 줄:열 · 줄바꿈 · 인코딩.
4. 도구 막대 고른 버튼은 파란 바탕 `#3871E1`.
5. 크기는 2-3 값에 맞춘다.

### C. 프로젝트 창
1. 위에 "솔루션 / 파일" 두 탭. 프로젝트 폴더에 `.sln`이 있으면 솔루션 탭이 기본, 없으면 파일 탭만.
2. 솔루션 탭: `솔루션 이름 · N 프로젝트` → 프로젝트(C++ 프로젝트 아이콘) → 필터 폴더 → 파일. `ide-core::solution::Solution::tree()`를 그대로 그린다.
3. 파일 종류별 아이콘(헤더·소스·기타), 고른 줄은 둥근 상자(`#33353B`, 포커스 있으면 `#2A4371`).
4. 열린 파일 따라가기, 파일 열기, 우클릭 메뉴는 파일 탭과 똑같이.

### D. 제목 줄
1. 왼쪽부터: 프로젝트 칩, git 브랜치(`ide-core::solution::current_branch`, 없으면 숨김), 뒤로/앞으로.
2. 오른쪽: 빌드 구성 고르기(`Solution::configurations`, 예 `Release | x64`)와 실행 대상(프로젝트 이름) 자리. 실제 빌드·실행은 5단계라 지금은 고르기만 하고 버튼은 비활성.
3. "검토 후 변경 N개"는 지금 자리 그대로 둔다 (IDE 고유 기능).

### E. 같이 고칠 것
1. **Windows에서 창을 최대화하면 맨 위에 빈 띠(약 24px)가 생긴다.** 제목 줄이 화면 맨 위에 붙어야 한다.
2. **마지막 탭을 닫으면 창을 한 번 누르기 전까지 단축키가 안 먹는다** (맥에서 ⌥⌘W 뒤 ⌥⌘L 무반응 확인). 탭을 닫으면 포커스를 작업 창에 돌려준다.

### F. 참조 찾기 범위 (사용자 결정 2026-12-02: "기본은 내 코드만")
1. `⇧F12`·`⌥⌘F`·`⇧⌥F`는 `SymbolIndex::usages_in(target, UsageScope::Project)`를 쓴다 (`usages_of`는 라이브러리까지 전부).
2. 찾기 창 머리에 "라이브러리 포함" 토글. 켜면 `UsageScope::All`로 다시 찾는다. 창을 닫아도 마지막 선택을 기억한다.
3. 내 코드만 찾았고 `library_files_mentioning(target) > 0`이면 안내: "라이브러리 파일 N개에도 같은 이름이 있어요 [포함해서 찾기]".
4. 솔루션을 읽으면(백그라운드) `SymbolIndex::set_solution(Some(&solution))`, 솔루션이 없으면 `None`. 솔루션 파일이 바뀌어 다시 읽을 때도 다시 부른다.
5. 정의로 이동(F12)과 심볼 검색은 범위와 상관없이 라이브러리까지 본다 (boost 함수로 들어가는 것은 그대로).

## 4. 엔진 API (Claude, `ide-core::solution`)

```rust
/// 프로젝트 폴더에서 찾은 솔루션 (`.sln`).
pub struct Solution {
    pub path: PathBuf,                // 프로젝트 루트 기준 `.sln` 경로
    pub name: String,                 // 파일 이름에서 확장자 뺀 것
    pub projects: Vec<SolutionProject>,
    pub configurations: Vec<String>,  // "Debug|x64" 등 (SolutionConfigurationPlatforms 순서)
}

pub struct SolutionProject {
    pub name: String,
    pub path: PathBuf,                // 프로젝트 루트 기준 `.vcxproj` 경로
    pub solution_folder: Vec<String>, // 솔루션 폴더 안에 있으면 그 경로 (NestedProjects)
    pub items: Vec<ProjectItem>,      // ClCompile, ClInclude, None, Text 등
    pub loaded: bool,                 // `.vcxproj`를 못 읽으면 false (트리에 "(읽지 못함)")
}

pub struct ProjectItem {
    pub path: PathBuf,                // 프로젝트 루트 기준 파일 경로 (정규화, `\` → `/`)
    pub filter: Option<String>,       // `.filters`의 필터 경로 ("Source Files\\net")
    pub kind: ItemKind,               // Source, Header, Other
}

pub enum SolutionNode {
    Folder { name: String, children: Vec<SolutionNode> },      // 솔루션 폴더 또는 필터
    Project { name: String, path: PathBuf, loaded: bool, children: Vec<SolutionNode> },
    File { name: String, path: PathBuf, kind: ItemKind },
}

/// 루트에서 `.sln`을 찾는다 (루트 바로 아래, 이름순). 없으면 빈 목록.
pub fn find_solutions(root: &Path) -> Vec<PathBuf>;
/// `.sln`과 그 안의 `.vcxproj`·`.filters`를 읽는다. 블로킹 I/O라 백그라운드에서 부른다.
pub fn load(root: &Path, sln: &Path) -> io::Result<Solution>;
impl Solution {
    /// 화면에 그릴 트리: 솔루션 폴더 → 프로젝트 → 필터 → 파일. 각 단계는 폴더 먼저, 이름순.
    pub fn tree(&self) -> Vec<SolutionNode>;
    /// 파일이 속한 프로젝트와 필터 경로 (상태바 위치 경로, 열린 파일 따라가기용).
    pub fn locate(&self, path: &Path) -> Option<(&SolutionProject, Option<&str>)>;
}
/// git 브랜치 이름. 루트에서 위로 올라가며 `.git`(폴더 또는 worktree 파일)을 찾아 `HEAD`를 읽는다.
/// 분리된 HEAD면 짧은 커밋 해시. git 명령을 부르지 않는다.
pub fn current_branch(root: &Path) -> Option<String>;
```

- `.sln`은 UTF-8(BOM 포함)과 UTF-16을 읽는다. 파일 경로는 Windows 구분자 `\`를 `/`로 바꾸고, 대소문자가 다른 실제 파일이 있으면 실제 이름을 쓴다.
- `.slnx`(새 XML 형식)는 이번에 넣지 않는다. 사용자 솔루션은 `.sln`이다.

### 4-1. 참조 찾기 범위 (`ide-core::symbols`)

```rust
pub enum UsageScope { Project /* 기본: 내 코드만 */, All /* 라이브러리까지 */ }
impl SymbolIndex {
    pub fn usages_in(&self, target: &Symbol, scope: UsageScope) -> Usages;
    /// 솔루션 기준으로 내 코드 범위를 정한다. None이면 폴더 이름(ThirdParty, external, vendor 등)으로.
    pub fn set_solution(&self, solution: Option<&Solution>);
    pub fn is_library(&self, path: &Path) -> bool;
    /// 같은 이름이 나오는 라이브러리 파일 수 (단어 목록만 봐서 바로 돌아온다).
    pub fn library_files_mentioning(&self, target: &Symbol) -> usize;
}
```

- 라이브러리: 솔루션이 있으면 프로젝트에 적힌 파일도, 루트가 아닌 프로젝트 폴더 안도 아닌 파일. 루트에 바로 있는 프로젝트가 있으면 그 밖은 폴더 이름으로 가른다. 솔루션이 없으면 경로에 `ThirdParty`·`third_party`·`3rdparty`·`external`·`extern`·`vendor`·`deps`·`packages` 등이 있는 파일.
- 사용자 프로젝트(winbox, 파일 5,866개 중 라이브러리 5,742개) 속도(release): 내 코드만 참조 찾기 중간 0.3~2.8ms, 최대 21ms. 라이브러리까지면 최대 1.2초 (boost 함수).
- `.filters`가 없으면 필터 없이 프로젝트 바로 아래에 파일을 둔다.
- 성능: 프로젝트 6개, 파일 수천 개에서 `load` 100ms 안.

## 5. 지금 IDE에서 바꾸지 않는 것
- 코드 색 구성표 자체(이미 같은 Visual Assist Dark 계열), 단축키(`docs/rider-keymap-check.md`로 맞춤), "검토 후 변경"과 지시·에이전트 창 같은 IDE 고유 기능.

## 6. 확인 방법
- Claude가 winbox 오른쪽 모니터에 IDE를 띄워 왼쪽 모니터의 Rider와 같은 배율로 찍고, 2-3 값(높이·폭·줄 높이·색)을 픽셀로 잰다.
- 맥에서도 실제 창으로 같은 화면을 확인한다 (글꼴은 맥 배율에 맞게 같은 pt).
- `samples/game-server`의 `GameServer.sln`으로 솔루션 탭을 확인하고, 사용자 프로젝트처럼 프로젝트가 여럿인 경우는 테스트용 샘플(`fixtures/`)로 확인한다.
