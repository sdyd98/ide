# 2단계 약속: 바뀐 부분 보기

- 작성: Claude (엔진 담당) / 합의: Antigravity (화면 담당) / 2026-12-01
- 2단계 목표 (plan 6장): **LLM이 바꾼 것만 골라 보고, 빌드 파일 누락 경고를 받는다.** 변경 목록 + 비교 화면 + 검토 기준점 + 공백 무시 + 빌드 파일 짝 검사.
- 코드 위치: `crates/ide-core/src/{review,buildfiles}.rs`. 바꿀 때는 이 문서를 먼저 고치고 상대에게 알린다.

---

## 1. 담당과 브랜치 (1단계와 같음)

| 영역 | 담당 | 브랜치 / 작업 폴더 |
| :-- | :-- | :-- |
| `ide-app` 화면 | Antigravity | `stage2-ui` / `~/ai-project/ide` |
| `ide-core` 엔진 | Claude | `stage2-engine` / `~/ai-project/ide/.worktrees/engine` |

## 2. 설계 결정: 검토 기준점은 "그림자 저장소"에 둔다

- 프로젝트 안 `.ide/shadow.git`에 IDE 전용 git 저장소를 만들고, 작업 폴더는 프로젝트 폴더를 그대로 쓴다 (`git --git-dir=.ide/shadow.git --work-tree=<프로젝트>`).
- **이유:** (1) 사용자의 실제 저장소(git이든 SVN이든 Perforce든)를 전혀 건드리지 않는다. 숨은 ref도, staging area도 안 바뀐다. (2) 게임 회사에서 흔한 SVN·Perforce 프로젝트에서도 똑같이 동작한다. (3) 인덱스가 계속 남아 있어서 두 번째부터는 바뀐 파일만 다시 읽는다 (빠름).
- 기준점 = 그 시점 작업 폴더의 git tree. `refs/ide/baseline`이 현재 기준점, `refs/ide/reviewed/<시각>`에 지난 기준점을 최근 20개까지 남긴다.
- 무시: 프로젝트의 `.gitignore`(git이 알아서 읽음) + `ALWAYS_IGNORED` + 5MB 넘는 파일 (그림자 저장소의 `info/exclude`에 적는다).
- 프로젝트가 git 저장소면 그 저장소의 `.git/info/exclude`에 `.ide/`를 한 번 넣는다 (팀 `.gitignore`는 안 건드림).
- 필요한 것: `git` 실행 파일 (macOS 기본 포함, Windows는 Git for Windows).
- **속도 (엔진 구현 후 잰 값, 파일 13,195개 / 202MB, release):** 처음 열기(전체 기준점 찍기) 9.0초, 바뀐 것 없을 때 목록 92ms, 파일 하나 고친 뒤 목록 116ms, 패치 하나 11ms, 검토 완료 183ms. 그림자 저장소 크기 86MB.
  → **화면은 처음 열 때 "처음 기준점을 찍는 중" 같은 진행 표시를 보여야 한다** (프로젝트당 한 번).

## 3. 엔진이 주는 것 (`ide-core`)

모든 함수는 블로킹이다. 화면은 백그라운드에서 부른다.

### 3-1. `review`

```rust
pub struct ReviewRepo { .. }   // Clone 가능
impl ReviewRepo {
    /// `.ide/shadow.git`을 열거나 만든다. 처음 만들 때는 지금 상태를 기준점으로 잡는다.
    pub fn open(project: &Project) -> Result<ReviewRepo, ReviewError>;
    pub fn baseline(&self) -> Result<Baseline, ReviewError>;
    /// "검토 완료": 지금 상태를 새 기준점으로.
    pub fn mark_reviewed(&self) -> Result<Baseline, ReviewError>;
    /// 기준점 이후 바뀐 파일. 지금 상태를 찍어서 비교한다.
    pub fn changes(&self) -> Result<ChangeSet, ReviewError>;
    /// 파일 하나의 패치. `gpui-component`의 `DiffFile::parse`에 그대로 넣는다.
    /// 파일 인코딩(CP949 등)에 맞춰 글자로 바꿔 준다.
    pub fn file_patch(&self, changes: &ChangeSet, path: &Path, options: DiffOptions) -> Result<FilePatch, ReviewError>;
}

pub struct Baseline { pub tree: String, pub created_at: std::time::SystemTime }

pub struct ChangeSet {
    pub baseline: Baseline,
    pub current_tree: String,
    pub files: Vec<FileChange>,       // 경로 이름순
}

pub struct FileChange {
    pub path: PathBuf,                // 프로젝트 기준 상대 경로 (바뀐 뒤 이름)
    pub old_path: Option<PathBuf>,    // 이름이 바뀌었으면 원래 이름
    pub status: ChangeStatus,
    pub additions: u32,               // 추가된 줄 수 (바이너리는 0)
    pub deletions: u32,
    pub binary: bool,
}

pub enum ChangeStatus { Added, Modified, Deleted, Renamed }
impl ChangeStatus { pub fn label(self) -> &'static str }   // "추가", "수정", "삭제", "이름 바뀜"

#[derive(Default, Clone, Copy)]
pub struct DiffOptions {
    pub ignore_whitespace: bool,      // 공백 차이 무시
    pub ignore_line_endings: bool,    // CRLF/LF 차이 무시
}

pub struct FilePatch {
    pub patch: String,                // unified diff (git 형식). 줄바꿈은 LF
    pub encoding: Encoding,
    pub binary: bool,                 // true면 patch는 비어 있다. 화면은 "바이너리 파일" 표시
}

pub enum ReviewError { GitMissing, Git(String), Io(io::Error) }   // Display는 한국어
```

### 3-2. `buildfiles`: 빌드 파일 짝 검사 (plan 3-6)

```rust
/// 기준점 이후 추가·삭제·이름 바뀐 C++ 파일이 Windows(.vcxproj, .vcxproj.filters)와
/// Linux(CMakeLists.txt) 빌드 파일 양쪽에 반영됐는지 본다.
pub fn check(project: &Project, changes: &ChangeSet) -> Vec<BuildFileIssue>;

pub struct BuildFileIssue {
    pub source: PathBuf,              // 문제의 C++ 파일 (상대 경로)
    pub build_file: PathBuf,          // 어느 빌드 파일 (상대 경로)
    pub kind: IssueKind,
}
pub enum IssueKind {
    Missing,       // 새 파일인데 이 빌드 파일에 없음
    StillListed,   // 지운 파일인데 이 빌드 파일에 아직 있음
}
impl BuildFileIssue { pub fn message(&self) -> String }   // 예: "GameServer.vcxproj에 없음"
```

- 어느 빌드 파일을 볼지: 그 C++ 파일의 가장 가까운 상위 폴더에 있는 `.vcxproj`(+같은 이름 `.filters`)와 `CMakeLists.txt`.
- `file(GLOB ...)`을 쓰는 `CMakeLists.txt`는 그 폴더 아래 전부 포함으로 본다.
- 한쪽 플랫폼 전용 파일 예외: `.ide/build-pairs-ignore.txt`에 한 줄에 하나씩 glob (`**/Iocp*.cpp`, `**/*_linux.cpp` 등). 처음에는 비어 있음.

## 4. 화면이 할 것 (`ide-app`, 2단계)

1. **변경 도구 창** (왼쪽 막대 "변경"): 바뀐 파일 목록 (상태 아이콘 추가/수정/삭제/이름 바뀜, 경로, +/− 줄 수). 빌드 파일 문제가 있는 파일에는 경고 표시와 메시지.
2. 파일을 누르면 **비교 탭**(가운데 탭 영역)을 연다. `gpui-component` `Diff`, 기본 좌우(split), 한 줄(unified) 전환. C++ 강조(`syntax::register_cpp()`로 이미 됨).
3. 비교 탭에서 줄을 누르면 그 파일을 편집 탭으로 열고 그 줄로 이동.
4. **"검토 완료" 버튼** (변경 도구 창 위): `mark_reviewed` → 목록 비우기.
5. **공백 무시 / 줄바꿈 무시 토글** (변경 도구 창 또는 비교 탭 위). 기본값: 공백 무시 끔, 줄바꿈 무시 켬.
6. **자동 갱신**: `FileEvent`가 오면 300ms 모아서 백그라운드에서 `changes()` 다시 부르기. 열린 비교 탭도 갱신.
7. **툴바 또는 상태바 표시**: "검토 후 변경 N개".
8. 아래 "문제" 도구 창에 빌드 파일 문제 목록 (누르면 해당 빌드 파일 열기).
9. 3단계(지시 메모)를 위해 비교 탭의 줄 메모(`annotations`, `on_add_annotation`) 자리는 비워 두기만 한다.

## 5. 테스트 샘플

- `samples/game-server` + 엔진 테스트는 임시 폴더에 복사해서 쓴다 (샘플 폴더에 `.ide/`가 생기지 않게).
- 저장소 `.gitignore`에 `.ide/`를 넣는다 (샘플을 IDE로 열면 `samples/game-server/.ide/`가 생기므로).
