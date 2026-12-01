# 1단계 약속: 화면(`ide-app`) ↔ 엔진(`ide-core`)

- 작성: Claude (엔진 담당) / 합의: Antigravity (화면 담당) / 2026-12-01
- 1단계 목표 (plan 6장): 게임 서버 코드를 깨짐 없이 빠르게 훑어본다. 파일 트리, 파일 열기, C++ 강조, 빠른 파일 열기, 인코딩·줄바꿈, 자동 리로드, 감시 제외.
- 코드 위치: `crates/ide-core/src/{text,project,watch}.rs`. 타입과 함수 모양은 이 문서와 같다. 바꿀 때는 이 문서를 먼저 고치고 상대에게 알린다.

---

## 1. 담당

| 영역 | 담당 | 브랜치 / 작업 폴더 |
| :-- | :-- | :-- |
| `ide-app` 화면 | Antigravity | `stage1-ui` / 저장소 폴더 그대로 (`~/ai-project/ide`) |
| `ide-core`, `herdr-client` 엔진 | Claude | `stage1-engine` / `~/ai-project/ide/.worktrees/engine` (git worktree) |

- 상대 크레이트는 고치지 않는다. 필요한 변경은 `docs/handoff.md`에 요청으로 남긴다.
- 끝나면 각자 브랜치를 상대가 검토하고, 사용자 확인 후 `main`에 합친다.

## 2. 엔진이 주는 것 (`ide-core`)

모든 함수는 **블로킹**이다. 화면은 반드시 백그라운드 실행기에서 부른다.

### 2-1. `text`: 파일 읽기·저장 (인코딩, 줄바꿈)

```rust
pub enum Encoding { Utf8, Utf8Bom, Utf16Le, Utf16Be, Cp949 }
impl Encoding { pub fn label(self) -> &'static str }   // 상태바: "UTF-8", "UTF-8 BOM", "UTF-16 LE", "UTF-16 BE", "CP949"

pub enum LineEnding { Lf, Crlf, Mixed }
impl LineEnding { pub fn label(self) -> &'static str }  // 상태바: "LF", "CRLF", "혼합"

/// 읽은 파일의 형식. 저장할 때 그대로 돌려준다 (안에 원래 줄바꿈 정보가 들어 있다).
pub struct TextFormat { .. }
impl TextFormat {
    pub fn encoding(&self) -> Encoding;
    pub fn line_ending(&self) -> LineEnding;
    /// 변환 중 깨진 글자가 생긴 파일. 화면은 읽기 전용으로 열고 상태바에 알린다.
    pub fn is_lossy(&self) -> bool;
}

pub struct Decoded {
    /// 줄바꿈은 항상 LF. 에디터에 그대로 넣는다.
    pub text: String,
    pub format: TextFormat,
}

pub fn decode(bytes: &[u8]) -> Decoded;
pub fn load(path: &Path) -> io::Result<Decoded>;

/// 원래 인코딩과 줄바꿈으로 되돌려 쓴다. 혼합 줄바꿈은 고치지 않은 줄의 원래 줄바꿈을 지킨다.
/// 원래 인코딩으로 쓸 수 없는 글자(예: CP949에 없는 글자)가 있으면 Err.
pub fn encode(text: &str, format: &TextFormat) -> Result<Vec<u8>, EncodeError>;
/// 임시 파일에 쓰고 바꿔치기한다 (도중에 꺼져도 원본이 반쯤 쓰이지 않게).
pub fn save(path: &Path, text: &str, format: &TextFormat) -> Result<(), SaveError>;
```

### 2-2. `project`: 프로젝트 폴더, 파일 트리, 빠른 파일 열기

```rust
pub struct Project { .. }   // Clone 가능 (안은 Arc)
impl Project {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Project>;
    pub fn root(&self) -> &Path;
    pub fn name(&self) -> String;                       // 폴더 이름 (툴바 프로젝트 위젯)
    /// 한 단계만. 폴더 먼저, 이름순(대소문자 무시). 무시 규칙 적용.
    pub fn list_dir(&self, dir: &Path) -> io::Result<Vec<DirEntry>>;
    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool;
    /// 전체 파일 목록. 큰 프로젝트에서 오래 걸릴 수 있다.
    pub fn scan_files(&self) -> FileIndex;
}

pub struct DirEntry { pub path: PathBuf, pub name: String, pub is_dir: bool }

pub struct FileIndex { .. }
impl FileIndex {
    pub fn len(&self) -> usize;
    pub fn paths(&self) -> &[PathBuf];                     // (엔진 구현 때 추가) 상대 경로 전체, 이름순
    /// 퍼지 검색. 점수 높은 순. 빈 검색어면 앞에서부터 `limit`개.
    pub fn search(&self, query: &str, limit: usize) -> Vec<FileMatch>;
}
pub struct FileMatch {
    pub path: PathBuf,       // 프로젝트 기준 상대 경로
    pub score: u32,
    pub indices: Vec<usize>, // 강조할 글자 위치 (상대 경로 문자열의 char 인덱스)
}
```

무시 규칙: `.gitignore` + 항상 무시(`.git`, `.ide`, `.vs`, `x64`, `x86`, `Debug`, `Release`, `build`, `out`, `obj`, `target`, `node_modules`). 나중에 `.ide/` 설정으로 바꿀 수 있게 한다.

### 2-3. `watch`: 파일 감시

```rust
pub enum FileEvent { Changed(PathBuf), Created(PathBuf), Removed(PathBuf) }   // 이름 바꾸기는 Removed + Created
// 주의: 임시 파일에 쓰고 바꿔치기하는 저장은 열린 파일에 Changed 대신 Created로 올 수 있다. 열린 파일이면 둘 다 다시 읽는다.

pub struct ProjectWatcher { .. }   // drop하면 감시가 멈춘다
impl ProjectWatcher {
    /// 100ms 안에 생긴 변화를 묶어서 한 번에 넘긴다. 무시 규칙에 걸린 경로는 빠진다.
    /// `on_events`는 감시 스레드에서 불린다. 화면은 채널로 받아 UI 스레드로 넘긴다.
    pub fn start(project: &Project, on_events: impl Fn(Vec<FileEvent>) + Send + 'static) -> Result<ProjectWatcher, WatchError>;
}
```

## 3. 화면이 할 것 (`ide-app`, 1단계)

1. **먼저 할 구조 작업 (UI 검토 4번):** 도구 창 크기 조절(`h_resizable`/`v_resizable` 권장), `AgentsPanel` 별도 Entity, `keymap.rs`(안내 문구와 실제 단축키를 한 표에서. plan 3-8 표).
2. 프로젝트 열기(폴더 고르기) → 툴바 프로젝트 위젯에 이름.
3. 프로젝트 창: `list_dir`로 펼칠 때마다 한 단계씩 읽는 트리. ⌥⌘L / Ctrl+Alt+L.
4. 탭 + 에디터(`gpui-component` Editor, `syntax::register_cpp()` 이미 됨). 열 때 `load`, 저장 때 `save`. `is_lossy`면 읽기 전용 + 알림.
5. 상태바: 인코딩, 줄바꿈, 줄:열.
6. 빠른 파일 열기 팝업: ⇧⌘T / Ctrl+Shift+T, 어디서나 검색(⇧ 두 번)은 1단계에선 파일만. `scan_files` 결과를 들고 `search`.
7. 자동 리로드: `FileEvent::Changed`가 열린 탭이고 저장 안 한 편집이 없으면 조용히 다시 읽기(스크롤·커서 유지). 편집 중이면 탭에 "밖에서 바뀜" 표시만.
8. 트리 갱신: `Created`/`Removed`.
9. 큰 파일: 1MB 이상이면 강조·접기를 늦게 켜거나 끄는 방식 시험 (spike 691ms 문제).

## 4. 테스트 샘플

- `samples/game-server` (CP949·BOM·CRLF 파일 포함).
- 엔진 단위 테스트용 바이트 샘플은 `fixtures/text/`에 추가한다 (UTF-16 LE BOM, 혼합 줄바꿈, CP949로 못 쓰는 글자 등).
