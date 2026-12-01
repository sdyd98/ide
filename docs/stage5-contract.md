# 5단계 약속: 빌드

사용자 결정 (2026-12-02): "진행하자". Windows 빌드(5-1)를 먼저 만든다. macOS 원격 빌드(5-2)는 Linux 서버 정보를 받은 뒤 같은 틀로 붙인다.
계획: `docs/plan.md` 3-5, 6장 5단계. 완료 기준: **검토 → 지시 → 빌드 확인이 한 화면에서 된다.**

---

## 1. 역할과 브랜치

| 누가 | 무엇 | 브랜치 |
| :-- | :-- | :-- |
| Claude | `ide-core::build` (Visual Studio 찾기, MSBuild 실행·취소, 출력 읽기, 오류 읽기, 설정 저장) | `stage5-engine` (`.worktrees/build`) |
| Antigravity | `crates/ide-app` (아래 4장). Rider 화면 맞추기(`rider-ui`)를 끝낸 뒤 시작 | `stage5-ui` |

## 2. 확인한 것 (winbox, 2026-12-02)

- `vswhere`로 "Visual Studio Community 2026"(미리보기판 Insiders)과 `MSBuild.exe`를 찾았다. **미리보기판은 `-prerelease`를 줘야 보인다.**
- 설치된 플랫폼 도구 집합은 `v145`뿐. 사용자 프로젝트 6개는 모두 `v143`(VS 2022)으로 설정돼 있다.
- 샘플 솔루션을 그대로 빌드하면 `error MSB8020: Visual Studio 2022에 대한 빌드 도구(플랫폼 도구 집합 = 'v143')를 찾을 수 없습니다.` 로 멈춘다.
- `/p:PlatformToolset=v145`를 주면 컴파일이 돈다. 오류·경고는 한글로 나온다 (`path(15,10): error C4430: 형식 지정자가 없습니다...`). 로그 파일은 UTF-8이었다.
- 샘플은 한글 주석이 든 UTF-8(BOM 없음) 파일이라 `/utf-8` 없이 빌드하면 `C4819` 경고 뒤에 엉뚱한 구문 오류가 난다. 빌드 도구 문제가 아니라 샘플 설정 문제다.

## 3. 엔진 API (Claude, `ide-core::build`)

```rust
/// 이 PC에 설치된 Visual Studio.
pub struct VsInstall {
    pub name: String,           // "Visual Studio Community 2026"
    pub version: String,        // installationVersion
    pub path: PathBuf,          // 설치 폴더
    pub msbuild: PathBuf,       // ...\MSBuild\Current\Bin\amd64\MSBuild.exe (없으면 Bin\MSBuild.exe)
    pub toolsets: Vec<String>,  // 설치된 x64 플랫폼 도구 집합 ("v143", "v145"), 이름순
    pub prerelease: bool,
}
/// `vswhere -all -prerelease -products * -format json`으로 찾는다. 새 버전 먼저.
/// Windows가 아니거나 vswhere가 없으면 빈 목록. 블로킹(프로세스 실행).
pub fn find_visual_studio() -> Vec<VsInstall>;

/// 솔루션 프로젝트들이 쓰는 `PlatformToolset` (중복 없이, 이름순).
pub fn required_toolsets(root: &Path, solution: &Solution) -> Vec<String>;

/// 프로젝트가 쓰는 도구 집합 중 이 Visual Studio에 없는 것.
pub fn missing_toolsets(required: &[String], vs: &VsInstall) -> Vec<String>;

/// 빌드 설정 (`.ide/build.json`). 사용자가 고른 것을 기억한다.
#[derive(Serialize, Deserialize, Default)]
pub struct BuildSettings {
    pub solution: Option<PathBuf>,         // 여러 개일 때 고른 것
    pub configuration: Option<String>,     // "Debug|x64"
    pub toolset_override: Option<String>,  // 프로젝트 도구 집합이 없을 때 대신 쓸 것 ("v145")
    pub extra_args: Vec<String>,           // MSBuild에 더 줄 인자 (예: "/p:ExternalCompilerOptions=/utf-8")
}
impl BuildSettings {
    pub fn load(root: &Path) -> io::Result<BuildSettings>; // 없으면 기본값
    pub fn save(&self, root: &Path) -> io::Result<()>;
}

pub enum BuildAction { Build, Rebuild, Clean }

pub struct BuildRequest {
    pub solution: PathBuf,              // 루트 기준 .sln
    pub configuration: String,          // "Debug|x64" (솔루션 구성)
    pub action: BuildAction,
    pub project: Option<String>,        // 이 프로젝트만 (솔루션 안 이름). None이면 솔루션 전체
    pub toolset_override: Option<String>,
    pub extra_args: Vec<String>,
}

/// MSBuild 명령 (실행 파일 + 인자). 실행하지 않는다. 화면에 보여 줄 수 있고, LLM에게 같은 명령을 알려 줄 수 있다.
/// `/nologo /m /nodeReuse:false /v:minimal /p:Configuration=.. /p:Platform=..`, 프로젝트 하나면 `/t:<이름>[:Rebuild|:Clean]`.
pub fn msbuild_command(vs: &VsInstall, root: &Path, req: &BuildRequest) -> Vec<OsString>;

pub enum Severity { Error, Warning, Note }

pub struct Diagnostic {
    pub severity: Severity,
    pub code: Option<String>,     // "C2065", "MSB8020", "LNK2019"
    pub message: String,
    pub path: Option<PathBuf>,    // 루트 안이면 루트 기준 상대 경로, 밖이면 절대 경로. 링커 오류 등은 None
    pub line: Option<u32>,        // 1부터
    pub col: Option<u32>,         // 1부터
    pub project: Option<String>,  // 줄 끝 `[...\X.vcxproj]`의 X
}

/// 빌드 출력 한 줄을 읽는다. MSVC·MSBuild·링커(`file(l,c): error C1234: ..`, `LINK : fatal error LNK1104: ..`),
/// gcc/clang(`file:l:c: error: ..`). 한글(`오류`, `경고`)과 영어 모두.
pub fn parse_line(line: &str, root: &Path) -> Option<Diagnostic>;

pub enum BuildEvent {
    Line(String),              // 출력 한 줄 (UTF-8, 안 되면 CP949로 읽은 것)
    Diagnostic(Diagnostic),    // 같은 것(파일·줄·열·코드·메시지)은 한 번만
    Finished(BuildOutcome),
}

pub struct BuildOutcome {
    pub success: bool,          // 종료 코드 0이고 오류 0
    pub cancelled: bool,
    pub exit_code: Option<i32>,
    pub errors: usize,
    pub warnings: usize,
    pub duration: Duration,
}

/// 명령을 `root`에서 백그라운드 스레드로 돌린다. 이벤트는 그 스레드에서 `on_event`로 온다 (마지막은 항상 Finished).
pub fn start(
    root: &Path,
    command: Vec<OsString>,
    on_event: impl FnMut(BuildEvent) + Send + 'static,
) -> io::Result<BuildHandle>;

pub struct BuildHandle { .. }
impl BuildHandle {
    /// 빌드를 멈춘다 (자식 프로세스까지: Windows `taskkill /T /F`, 그 밖은 프로세스 그룹). 바로 돌아온다.
    pub fn cancel(&self);
    pub fn is_running(&self) -> bool;
}
```

- 언어는 강제하지 않는다 (사용자 Visual Studio가 한글이면 한글 오류가 그대로 보이는 게 낫다). 대신 둘 다 읽는다.
- `/m`이라 여러 프로젝트 출력이 섞여 나온다. 프로젝트는 줄 끝 `[...vcxproj]`로 가른다.
- MSBuild가 끝에 오류를 한 번 더 요약해 찍어도 같은 오류는 한 번만 센다.
- macOS에서는 `find_visual_studio()`가 빈 목록이고, `start`·`parse_line`은 그대로 쓴다 (5-2 원격 빌드와 테스트용).

## 4. 화면 할 일 (Antigravity, `stage5-ui`)

1. **빌드 실행**: 제목 줄의 빌드 구성 고르기(Rider 화면 맞추기 D) 옆 빌드 버튼을 켠다. 빌드 중에는 멈춤 버튼으로 바뀐다. 명령: 솔루션 빌드, 현재 프로젝트 빌드, 다시 빌드, 정리, 빌드 멈춤.
2. **도구 집합이 없을 때**: 빌드 전에 `missing_toolsets`가 있으면 "프로젝트는 v143을 쓰는데 이 PC에는 v145만 있어요. [v145로 빌드] [설치 방법]". 고르면 `BuildSettings.toolset_override`에 저장하고 다음부터 묻지 않는다 (설정에서 되돌리기). Visual Studio가 아예 없으면 "Visual Studio(또는 Build Tools)를 찾지 못했어요".
3. **빌드 창** (아래 도구 창, 왼쪽 아래 막대의 빌드 아이콘): 위에 결과 요약(성공/실패, 오류·경고 수, 걸린 시간), 아래에 두 탭 "문제"(파일별로 묶은 오류·경고, 오류 먼저) / "출력"(원문). 항목을 누르거나 Enter → 그 파일·줄·열로 이동 (뒤로/앞으로 기록).
4. **편집기 표시**: 오류·경고가 있는 줄에 거터 표시와 밑줄(오류 빨강, 경고 노랑), 마우스를 올리면 메시지. 파일을 고쳐 저장해도 다음 빌드 전까지는 그대로 둔다 (줄은 편집에 따라 움직이게).
5. **상태바**: 빌드 중 "빌드 중… 경과 시간", 끝나면 "빌드 성공 12초" 또는 "오류 3 · 경고 5" (누르면 빌드 창).
6. **지시로 보내기**: 문제 탭에서 오류를 골라(여러 개) "에이전트에게 고치라고 보내기" → 3단계 지시 기록에 오류 위치·메시지를 넣어 보낸다. "검토 → 지시 → 빌드 확인이 한 화면에서" 완료 기준의 핵심.
7. **빌드 전 저장**: 빌드를 누르면 저장 안 한 파일을 먼저 저장한다.
8. 블로킹 금지: `find_visual_studio`, `start`(프로세스 시작)는 백그라운드. 이벤트는 받아서 UI 스레드로 넘긴다 (출력이 많으면 묶어서 50ms마다 그리기).

### 단축키 (사용자 Rider 키 구성, macOS는 Ctrl→⌘, Alt→⌥)

| 동작 | Windows | macOS |
| :-- | :-- | :-- |
| 솔루션 빌드 | Ctrl+Shift+B | ⇧⌘B |
| 현재 프로젝트 빌드 | Ctrl+B | ⌘B |
| 빌드 창 | Alt+0 | ⌥0 |
| 문제 창 | Alt+6 | ⌥6 |
| 다음 / 이전 오류 | Alt+PageDown / Alt+PageUp | ⌥PageDown / ⌥PageUp |

## 5. 5-2 macOS 원격 빌드 (나중)

- `.ide/scripts/remote-build.sh`(rsync로 동기화 → ssh로 `cmake --build`)와 서버 경로 → 맥 경로 매핑 설정 (`plan.md` 3-5). IDE 빌드 버튼과 맥에서 도는 LLM이 같은 스크립트를 쓴다.
- 필요한 정보: Linux 서버 주소·사용자, 서버의 작업 폴더, CMake 빌드 폴더와 구성. 받으면 이 문서에 덧붙인다.
- 엔진의 `start`·`parse_line`(gcc/clang 형식)·`Diagnostic`을 그대로 쓴다.

## 6. 완료 기준 (Windows)

1. 샘플 솔루션(`samples/game-server` 복사본)에서 빌드 버튼 → Visual Studio 자동 인식 → v143 없음 안내 → v145로 빌드 → 문제 창에 한글 오류·경고, 누르면 그 줄로 이동.
2. 빌드 중 멈춤이 바로 된다 (MSBuild·cl.exe 프로세스가 남지 않음).
3. 오류를 지시로 보내 에이전트가 고치고, 다시 빌드해 성공까지 한 화면에서.
4. 사용자 프로젝트 빌드는 사용자 확인 뒤에 한다 (빌드 결과물이 사용자 폴더에 생기므로).

성능: 빌드 출력 수천 줄에서도 화면이 멈추지 않는다 (줄 단위 처리, 그리기는 묶어서).
