# 솔루션으로 열기 — 약속 (엔진 ↔ 화면)

- 날짜: 2026-12-02. 작성: Claude. 엔진 `sln-open-engine`, 화면 `sln-open-ui` (엔진 브랜치에서 시작).
- 사용자 요청: "솔루션 파일을 선택하면 알아서 세팅되게" → "지금 바로 진행".
- 지금: 폴더를 열면 그 폴더 **바로 안**의 `.sln`만 찾고, 여러 개면 이름순 첫 번째를 쓴다. 고를 방법이 없고, 고른 것(`.ide/build.json`의 `solution`)도 화면이 쓰지 않는다.

## 1. 동작

### 1-1. 여는 방법

| 방법 | macOS | Windows |
| :-- | :-- | :-- |
| ⌘O / Ctrl+O "열기…" | 한 창에서 폴더 또는 `.sln` | 파일 창 (`.sln`). Windows 열기 창은 파일과 폴더를 한 창에서 못 고른다 |
| "폴더 열기…" (단축키 없음) | 폴더 창 | 폴더 창 |
| 명령줄 인자 | 폴더 또는 `.sln` | 같음 |
| 창에 끌어 놓기 | 폴더 또는 `.sln` | 같음 |
| 인자 없이 켜기 | 최근 목록 맨 위가 아직 있으면 다시 연다. 없으면 빈 화면 | 같음 |

- "폴더 열기…"는 명령 찾기(⇧⇧/명령 팔레트가 있으면 거기)와 빈 화면 버튼에 둔다.
- `.sln`도 폴더도 아닌 것을 고르면 상태 줄에 "폴더나 솔루션(.sln)을 골라 주세요".

### 1-2. 무엇을 정하나 (엔진 `plan_open` 한 번)

`.sln`을 고르면:
1. **시작 폴더(루트)를 정한다.** 솔루션 폴더에서 시작해, 솔루션이 참조하는 프로젝트 파일과 그 안의 파일이 모두 들어갈 때까지 위로 올라간다.
   - 예: `repo/Server/Game.sln`이 `..\Libs\Net\Net.vcxproj`를 참조하면 루트는 `repo`.
   - 올라가는 한계: git 저장소 맨 위, 홈 폴더 바로 아래, 드라이브 맨 위 직전. 한계 밖에 남은 파일 수는 `outside_files`로 알려 준다 (화면이 안내).
2. 그 솔루션을 고른 것으로 기억한다 (`.ide/build.json`의 `solution`, 화면이 저장).
3. 나머지는 지금과 같다: 솔루션 트리, 빌드 구성, 도구 집합 확인, 참조 찾기 "내 코드" 범위, 빌드 대상.

폴더를 고르면:
1. 루트는 그 폴더.
2. 솔루션을 **하위 3단계 폴더까지** 찾는다. `.gitignore`된 곳, 숨김 폴더, 빌드 출력(`x64`, `Debug`, `bin`, `obj` 등), 라이브러리 폴더(`ThirdParty` 등)는 건너뛴다.
3. 열 솔루션: 기억한 것(`.ide/build.json`) → 루트 바로 안의 것 → 얕은 것부터 이름순 첫 번째. 하나도 없으면 지금처럼 폴더만.

### 1-3. 솔루션 바꾸기

- 솔루션을 2개 이상 찾았으면 제목 줄의 솔루션 이름에 ▾를 붙이고, 누르면 목록 + "다른 솔루션 열기…".
- 같은 루트 안 솔루션으로 바꾸면 `.ide/build.json`에 저장하고 솔루션만 다시 읽는다 (프로젝트는 그대로).
- "다른 솔루션 열기…"는 1-1의 열기와 같다.

### 1-4. 최근 목록

- 열 때마다 앱 데이터 폴더의 `recent.json`에 (루트, 솔루션)을 맨 앞에 넣는다. 같은 루트는 하나만, 최대 10개.
- 앱 데이터 폴더: macOS `~/Library/Application Support/ide`, Windows `%APPDATA%\ide`, 그 밖 `$XDG_CONFIG_HOME/ide` 또는 `~/.config/ide`. **환경변수 `IDE_APP_DATA_DIR`가 있으면 그 폴더** (시험·자동 확인용, 사용자 목록을 건드리지 않게).
- 보이는 곳: 빈 화면(최근 목록 + "열기…", "폴더 열기…" 버튼), 제목 줄 프로젝트 이름을 누르면 나오는 메뉴(Rider의 프로젝트 위젯처럼 최근 프로젝트).
- 표시 이름: 솔루션이 있으면 솔루션 이름, 없으면 폴더 이름. 아래에 루트 경로를 흐리게.
- 없어진 폴더는 목록에서 흐리게, 누르면 "폴더가 없어요" 안내 후 목록에서 뺀다.

## 2. 엔진 (`ide-core`)

```rust
// solution.rs
/// `.sln` 확장자 (대소문자 무시).
pub fn is_solution_file(path: &Path) -> bool;

/// 폴더를 열 때 솔루션을 찾는 깊이 (루트 아래 폴더 단계).
pub const SOLUTION_SEARCH_DEPTH: usize = 3;

/// 루트 아래 솔루션들 (루트 기준). 얕은 것 먼저, 같은 깊이는 이름순(대소문자 무시).
/// 건너뛰는 곳: .gitignore, 숨김 폴더, 빌드 출력 폴더, 라이브러리 폴더.
pub fn find_solutions_deep(root: &Path) -> Vec<PathBuf>;

/// 열 솔루션: 기억한 것(목록에 있을 때) → 루트 바로 안 → 목록 첫 번째.
pub fn pick_solution(found: &[PathBuf], saved: Option<&Path>) -> Option<PathBuf>;

/// 열기 계획. 블로킹 I/O라 백그라운드에서 부른다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPlan {
    /// 프로젝트 루트 (실제 경로, Windows `\\?\` 없음). `Project::open`에 그대로 넘긴다.
    pub root: PathBuf,
    /// 루트 안에서 찾은 솔루션들 (루트 기준). 고른 솔루션은 항상 들어 있다.
    pub solutions: Vec<PathBuf>,
    /// 열 솔루션 (루트 기준). `None`이면 폴더만.
    pub solution: Option<PathBuf>,
    /// 사용자가 `.sln`을 직접 골랐으면 true (화면이 `.ide/build.json`에 저장).
    pub chosen_by_user: bool,
    /// 솔루션이 참조하지만 루트 밖이라 탐색·변경 보기에서 빠지는 파일 수.
    pub outside_files: usize,
}

/// 폴더 또는 `.sln` 경로로 열기 계획을 세운다. 둘 다 아니면 `InvalidInput`.
pub fn plan_open(path: &Path) -> io::Result<OpenPlan>;
```

```rust
// recent.rs (새 모듈)
pub const RECENT_FILE: &str = "recent.json";

/// 앱 데이터 폴더 (1-4). `IDE_APP_DATA_DIR`가 먼저.
pub fn app_data_dir() -> Option<PathBuf>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    /// 루트 (절대 경로).
    pub root: PathBuf,
    /// 루트 기준 솔루션.
    pub solution: Option<PathBuf>,
    /// 연 시각 (유닉스 초).
    pub opened_at: u64,
}

impl RecentEntry {
    /// 솔루션 이름 또는 폴더 이름.
    pub fn display_name(&self) -> String;
    /// 루트 폴더가 아직 있나.
    pub fn exists(&self) -> bool;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentList {
    pub entries: Vec<RecentEntry>,
}

impl RecentList {
    pub const MAX: usize = 10;
    /// 앱 데이터 폴더에서 읽는다. 없거나 깨졌으면 빈 목록.
    pub fn load() -> RecentList;
    pub fn load_from(path: &Path) -> RecentList;
    pub fn save(&self) -> io::Result<()>;
    pub fn save_to(&self, path: &Path) -> io::Result<()>;
    /// 맨 앞에 넣는다 (같은 루트는 빼고, 최대 MAX).
    pub fn touch(&mut self, root: &Path, solution: Option<&Path>);
    pub fn remove(&mut self, root: &Path);
    /// 루트가 아직 있는 첫 항목.
    pub fn last_existing(&self) -> Option<&RecentEntry>;
}
```

- 기존 `find_solutions`(루트 바로 안만)는 남겨 둔다. 화면은 `plan_open`의 `solutions`/`solution`을 쓴다.
- `BuildSettings.solution`(이미 있음)이 "기억한 솔루션"이다.

## 3. 화면 (`ide-app`)

1. ⌘O/Ctrl+O: macOS `files: true, directories: true`, Windows `files: true, directories: false`. 고른 경로로 `plan_open`(백그라운드).
2. "폴더 열기…" 동작 추가 (단축키 없음, `directories: true`).
3. 명령줄 인자와 창에 끌어 놓기(`ExternalPaths`)도 `plan_open`으로.
4. 계획을 받으면: `Project::open(plan.root)` → `chosen_by_user`면 `BuildSettings.solution` 저장 → 솔루션 읽기는 `find_solutions(...).first()` 대신 `plan.solution` → `RecentList` 갱신·저장.
   - 파일을 다시 읽을 때(솔루션 파일이 바뀜)도 고른 솔루션을 그대로 쓴다.
   - `outside_files > 0`: 상태 줄 "솔루션 파일 N개가 열린 폴더 밖에 있어 탐색·변경 보기에서 빠져요".
5. 제목 줄 솔루션 ▾ 목록 (1-3), 프로젝트 이름 메뉴의 최근 목록 (1-4).
6. 빈 화면: 최근 목록 + "열기…", "폴더 열기…" 버튼.
7. 인자 없이 켜면 `RecentList::load().last_existing()`을 연다.

## 4. 시험 자료

`fixtures/solution-nested/`:

```
Server/Game.sln          → Game\Game.vcxproj, ..\Libs\Net\Net.vcxproj
Server/Game/Game.vcxproj → main.cpp
Libs/Net/Net.vcxproj     → Socket.cpp, Socket.h
Tools/Tools.sln          → Packer\Packer.vcxproj
Tools/Packer/…
ThirdParty/zlib/zlib.sln (찾기에서 빠져야 함)
```

- `Server/Game.sln`을 고르면 루트 = `solution-nested`, 솔루션 = `Server/Game.sln`.
- `Tools/Tools.sln`을 고르면 루트 = `Tools`.
- `solution-nested` 폴더를 열면 솔루션 목록 = `Server/Game.sln`, `Tools/Tools.sln`, 연 것 = `Server/Game.sln`.

## 5. 완료 기준

- 엔진: 위 시험 + git 저장소 경계·홈 폴더 경계에서 멈추기, 최근 목록 저장·읽기·순서·최대 개수. macOS·Windows 검사 통과.
- 화면 (macOS 실제 창, `IDE_APP_DATA_DIR`를 임시 폴더로):
  1. `samples/game-server/GameServer.sln`을 ⌘O로 열면 트리·빌드 구성이 바로 잡힌다.
  2. `fixtures/solution-nested/Server/Game.sln`을 열면 루트가 `solution-nested`이고 `Libs/Net` 파일이 트리·심볼 찾기에 나온다.
  3. `solution-nested` 폴더를 열면 제목 줄 ▾에 솔루션 2개, `Tools.sln`으로 바꾸고 다시 열면 `Tools.sln`이 열린다.
  4. 인자 없이 다시 켜면 마지막 솔루션이 열린다.
- Windows: Ctrl+O 파일 창에서 `.sln` 고르기, "폴더 열기…" (winbox를 쓸 수 있을 때).

## 6. 이번에 안 하는 것

- Finder·탐색기에서 `.sln`을 더블클릭하거나 "연결 프로그램"으로 열기: 앱 묶음·파일 연결 등록이 필요하고, macOS는 GPUI의 Apple Event 처리를 봐야 한다 (5단계 확인 중 본 macOS 강제 종료와 같은 곳).
- 새 솔루션 형식 `.slnx` (Visual Studio 2026 기본): 필요하면 다음에.
- clangd용 `compile_commands.json` 만들기: 6단계에서 이 솔루션을 그대로 쓴다.
