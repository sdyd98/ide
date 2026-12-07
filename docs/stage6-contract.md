# 6단계 약속: 정밀 탐색 (clangd 연결)

- 작성: Claude (엔진 담당) / 합의: Antigravity (화면 담당) / 2026-12-02
- 사용자 결정 (2026-12-02): 6단계는 clangd 연결(선택 아님). 지금 엔진이 먼저 답하고 clangd가 준비되면 정확한 답으로 바꾼다. 근거는 `docs/spike-clangd.md`.
- 6단계 목표 (plan 6장): **참조·호출 관계·정의로 이동이 clangd만큼 정확하고, 파일을 열자마자 답이 나온다.**
- 이번 약속은 **6-1 clangd 연결**이다. 프로젝트 규칙으로 호출 관계 더하기(패킷 핸들러 등록 등)는 **6-2**(5장)로 나눈다.
- 코드 위치: `crates/ide-core/src/compdb.rs`, `crates/ide-core/src/clangd.rs`. 바꿀 때는 이 문서를 먼저 고치고 상대에게 알린다.

---

## 1. 담당과 브랜치

| 영역 | 담당 | 브랜치 / 작업 폴더 |
| :-- | :-- | :-- |
| `ide-core` 엔진 (`compdb`, `clangd`) | Claude | `stage6-engine` / `~/ai-project/ide/.worktrees/engine` |
| `ide-app` 화면 (4장) | Antigravity | `stage6-ui` / `~/ai-project/ide` |

`herdr-client`는 이번 단계에서 고치지 않는다. 새 외부 크레이트는 넣지 않는다 (LSP는 `serde_json`으로 직접, 받기는 시스템 `curl`·`tar`).

## 2. 설계 결정

- **두 엔진을 같이 쓴다.** 지금 엔진(`symbols`)은 그대로 두고, clangd 답이 오면 바꿔 넣는다.
  - 정의로 이동(F12): 이 파일이 clangd에서 준비됐으면 clangd에 묻고 **최대 300ms** 기다린다. 늦거나 준비 전이면 지금 엔진 답으로 바로 간다 (이미 이동한 뒤에 바꾸지 않는다).
  - 배경 색인이 끝나기 전에는 clangd가 다른 파일의 정의를 몰라 선언(헤더)만 줄 수 있다. 그때 지금 엔진이 같은 이름의 정의를 알면 엔진은 `Ok(None)`을 돌려 지금 엔진 답을 쓰게 한다.
  - 참조 찾기·부르는 곳·부르는 대상: 지금 엔진 답을 먼저 보여 주고, clangd 답이 오면 **통째로 바꾼다** (섞지 않는다). 바뀐 목록에 "정확" 표시.
  - 심볼 검색(어디서나 검색, 심볼로 이동)·구조 창·헤더↔소스·"바뀐 함수" 칩은 지금 엔진 그대로.
- **컴파일 명령 (compile_commands.json) 만드는 순서** (`compdb::generate`):
  1. 이미 있는 `compile_commands.json` (루트, `build*/` 한 단계 아래, CMake 등). 그대로 옮겨 쓴다.
  2. Windows + Visual Studio: 프로젝트마다 MSBuild `/t:_PrintIntellisenseInfo` (Visual Studio IntelliSense와 같은 값). 빌드 설정(`.ide/build.json`)의 구성·도구 집합 대신 쓰기를 따른다. 미리 컴파일된 헤더 옵션(`/Yu /Yc /Fp`)은 뺀다 (clangd는 외부 PCH를 쓰지 않고 무시한다. 2026-12-04 Apple clangd 21에서 `-include-pch`만 주면 PCH 내용이 안 보이고, 없는 PCH 파일을 줘도 오류 없음을 확인). 시험에서 프로젝트 6개 2초.
  3. 그 밖(Visual Studio 없음, macOS): `.vcxproj`를 직접 읽어 **대략** 만든다 (구성에 맞는 include 경로·`#define`·C++ 버전·강제 include(`ForcedIncludeFiles`, 소스 폴더 → include 경로 → 프로젝트 폴더 순으로 찾음), `$(ProjectDir)` 같은 기본 변수만 풀고 모르는 변수가 든 경로는 버린다). Windows 전용 헤더는 없으니 그 헤더를 쓰는 파일은 답이 덜 정확하다.
- **clangd 작업 폴더는 프로젝트 밖** (앱 로컬 데이터 아래 `clangd/<루트 폴더 이름>-<해시 8자>/`. Windows `%LOCALAPPDATA%\ide`, macOS `~/Library/Application Support/ide`). 여기에 만든 `compile_commands.json`을 두고 `--compile-commands-dir`로 넘긴다. clangd 색인(`.cache/clangd/index`)도 여기 생기므로 사용자 저장소를 더럽히지 않는다. 두 번째 열기부터 색인 약 1초.
- **clangd 찾기·받기:** 설정한 경로 → 고친 clangd(앱 로컬 데이터의 `clangd-pch/`, `docs/clangd-pch.md`) → 앱이 받아 둔 것 → `PATH`(macOS는 Xcode 명령줄 도구의 `/usr/bin/clangd` 포함) 순. 버전 15 미만은 쓰지 않는다 (UTF-8 위치, 호출 관계).
  - Windows에서 없으면 화면이 "clangd 받기"를 보여 주고, 누르면 공식 배포본(github.com/clangd/clangd 23.1.0, 약 30MB, SHA-256 확인)을 앱 로컬 데이터의 `clangd-bin/`에 받는다. 시스템 `curl.exe`·`tar.exe`(Windows 10 이상 기본) 사용. **누르기 전에는 받지 않는다.**
  - macOS는 받지 않고 "Xcode 명령줄 도구를 설치하세요 (`xcode-select --install`)"로 안내한다.
  - clangd는 Apache 2.0 + LLVM 예외라 같이 받아 써도 된다. 앱에 넣어 배포하지는 않는다.
- **clangd 실행 옵션:** `--background-index --compile-commands-dir=<작업 폴더> -j=<코어 수의 절반, 최소 2> --pch-storage=memory --header-insertion=never --log=error` (+ 고친 clangd면 `--background-index-pch`, `docs/clangd-pch.md`). 위치는 UTF-8(`positionEncoding: utf-8`)로 주고받는다 → 우리 열(UTF-8 바이트)과 같다.
- **파일 동기화:** 화면에 열린 C/C++ 탭은 화면 버퍼 그대로 clangd에 보낸다 (저장 안 한 편집 포함, 전체 텍스트, 편집 후 300ms 묶어서). 탭을 닫으면 닫는다.
- **미리 열기 (첫 분석 약 3초 줄이기):** 화면은 다음에 갈 만한 파일을 `prefetch`로 알려 준다 (지금 파일의 헤더↔소스 짝, 참조 결과의 위쪽 파일들). 엔진은 화면에 안 열린 파일을 **최대 8개** 디스크 내용으로 열어 두고, 넘으면 오래된 것부터 닫는다.
- **처음 묻는 파일:** 질문 위치 파일이 아직 안 열렸으면 엔진이 디스크 내용으로 열고 분석을 기다린다 (그동안 화면은 지금 엔진 답을 보여 주고 있다).
- **결과 모양은 4단계 그대로** (`Lookup`, `Usages`, `Usage`). 이름·종류는 우리 색인에서, 줄 미리보기·속한 함수·호출/정의/선언 구분은 그 줄을 읽어서 채운다. clangd 답은 모두 `sure = true`, `hidden_other_class = 0`.
  - 참조 범위는 4단계와 같다: 기본 "내 코드만"(`UsageScope::Project`, 라이브러리 파일 뺌), "라이브러리 포함"이면 전부.
  - 프로젝트 밖(시스템 헤더, 루트 밖 라이브러리)의 위치는 **절대 경로**로 준다. 화면은 `root.join(path)`로 그대로 열면 된다.
- **clangd 진단(빨간 줄)은 화면에 보여 주지 않는다** (빌드 오류는 5단계 MSBuild 결과). 엔진은 파일 준비 신호와 **못 찾은 include**만 쓴다 → 생성 파일(`*.pb.h` 등)이 없으면 화면이 "생성 단계를 한 번 돌려 주세요" 안내.
- **죽으면 다시 띄운다.** 2초 뒤 자동 재시작, 1분 안에 3번 넘게 죽으면 멈추고 알린다. 그동안 지금 엔진.
- **컴파일 명령이 바뀌면 다시 만들고 clangd를 다시 띄운다** (`.sln`, `.vcxproj`, `.props`, `.ide/build.json`, 옮겨 온 `compile_commands.json`). 색인이 디스크에 있어 1초 안팎.
- **메모리:** 사용자 프로젝트 시험에서 약 0.5GB. 설정에서 끌 수 있다 (끄면 지금 엔진만).

## 3. 엔진이 주는 것

모든 블로킹 함수는 화면이 백그라운드에서 부른다. 줄은 1부터, 열(`col`)은 0부터 **그 줄 안의 UTF-8 바이트**(4단계와 같음). 경로는 루트 기준 상대 경로, 루트 밖이면 절대 경로.

### 3-1. `ide-core::compdb` (컴파일 명령)

```rust
pub enum CdbSource {   // label(): "이미 있던 compile_commands.json" / "Visual Studio" / "대략(.vcxproj)"
    /// 이미 있던 compile_commands.json (루트 기준 경로). CMake 등.
    Existing(PathBuf),
    /// MSBuild `_PrintIntellisenseInfo` (Windows, Visual Studio 있음).
    MsBuild,
    /// `.vcxproj`를 직접 읽어 대략 만듦 (Visual Studio 없음, macOS).
    Vcxproj,
}

pub struct CdbRequest<'a> {
    pub root: &'a Path,
    pub solution: Option<&'a Solution>,      // 솔루션이 없으면 1번(이미 있는 파일)만 본다
    pub vs: Option<&'a VsInstall>,
    pub settings: &'a BuildSettings,          // configuration("Debug|x64"), toolset_override
}

pub struct CdbReport {
    pub source: CdbSource,
    /// compile_commands.json을 쓴 폴더 = clangd 작업 폴더 (프로젝트 밖).
    pub dir: PathBuf,
    /// 명령이 있는 소스 파일 수.
    pub file_count: usize,
    /// 명령을 못 뽑은 프로젝트 (이름, 한 줄 이유). 나머지 프로젝트로는 계속한다.
    pub failed_projects: Vec<(String, String)>,
}

/// 만들기 (블로킹, MSBuild면 프로젝트당 0.3~1초). 2장의 순서대로 처음 되는 것을 쓴다.
/// 하나도 못 만들면 Err.
pub fn generate(req: &CdbRequest) -> io::Result<CdbReport>;

/// 이 프로젝트의 clangd 작업 폴더. 앱 데이터 폴더를 모르면 None.
pub fn work_dir(root: &Path) -> Option<PathBuf>;

/// 바뀌면 컴파일 명령을 다시 만들어야 하는 파일인지 (루트 기준 경로).
pub fn affects_commands(path: &Path) -> bool;
```

### 3-2. `ide-core::clangd` (찾기·받기)

```rust
/// 앱 데이터의 `clangd.json`.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ClangdSettings {
    /// 끄면 clangd를 띄우지 않는다. 기본 켬.
    pub disabled: bool,
    /// 직접 고른 clangd 실행 파일.
    pub path: Option<PathBuf>,
}
impl ClangdSettings {
    pub fn load() -> ClangdSettings;              // 없거나 깨졌으면 기본값
    pub fn save(&self) -> io::Result<()>;
}

pub struct ClangdBinary { pub path: PathBuf, pub version: String }   // version 예: "23.1.0"

/// 2장 순서로 찾는다 (블로킹, `--version`을 한 번 돌림).
pub fn find(settings: &ClangdSettings) -> Option<ClangdBinary>;
/// 이 OS에서 "clangd 받기"를 할 수 있는지 (Windows만 true).
pub fn can_download() -> bool;
/// 받을 파일 크기 (MB, 안내 문구용).
pub const DOWNLOAD_MB: u32;
/// 공식 배포본을 받아 앱 데이터에 푼다 (블로킹). progress(받은 바이트, 전체 바이트).
/// SHA-256이 다르면 지우고 Err.
pub fn download(progress: impl FnMut(u64, u64)) -> io::Result<ClangdBinary>;
```

### 3-3. `ide-core::clangd` (실행·질문)

```rust
pub struct ClangdConfig {
    pub binary: ClangdBinary,
    pub root: PathBuf,
    pub cdb: CdbReport,
}

pub enum ClangdEvent {
    /// initialize가 끝나 질문을 받을 수 있음.
    Ready,
    /// 배경 색인 진행 (끝난 파일 수, 전체). 두 번째 열기부터는 바로 Indexed가 올 수 있다.
    Indexing { done: u32, total: u32 },
    /// 배경 색인 끝. 이제 참조·호출 관계가 프로젝트 전체를 본다.
    Indexed,
    /// 연(또는 미리 연) 파일의 분석이 끝남. 편집 뒤 다시 분석해도 한 번만 보낸다 (처음 준비될 때).
    FileReady { path: PathBuf },
    /// 못 찾은 include가 있음 (파일, include 이름들). 예: "Login.pb.h". 이름이 바뀔 때만 다시 보낸다.
    /// 다 찾게 되면 빈 목록으로 한 번 보낸다 (화면은 띠를 내린다).
    MissingIncludes { path: PathBuf, includes: Vec<String> },
    /// clangd가 죽음. 엔진이 곧 다시 띄운다 (`restarting = true`) 또는 포기했다 (`false`).
    Crashed { message: String, restarting: bool },
}

pub enum FileState {
    /// clangd가 모르는 파일 (안 열었음, C/C++ 아님, 컴파일 명령 없음).
    Unknown,
    /// 여는 중 / 분석 중.
    Parsing,
    /// 첫 분석 끝. 질문하면 바로 답한다.
    Ready,
}

pub struct ClangdStatus {
    pub running: bool,
    pub ready: bool,                 // Ready 받음
    pub indexed: bool,               // Indexed 받음
    pub progress: Option<(u32, u32)>,
}

pub enum AskError {
    /// 아직 initialize 전, 또는 재시작 중.
    NotReady,
    /// 기다리는 시간 안에 답이 없음 (질문은 취소됨).
    Timeout,
    /// clangd가 오류로 답함.
    Failed(String),
    /// 멈췄거나 끈 상태.
    Stopped,
}

pub enum CallDir {
    /// 부르는 곳 (이 함수를 부르는 함수들).
    Incoming,
    /// 부르는 대상 (이 함수가 부르는 함수들).
    Outgoing,
}

pub struct CallEdge {
    /// Incoming: 부르는 함수, Outgoing: 불리는 함수. 위치는 그 함수 이름.
    pub other: Symbol,
    /// 호출 위치들. Incoming은 `other` 안, Outgoing은 대상 함수 안. kind = Call.
    pub sites: Vec<Usage>,
}

pub struct Calls {
    pub target: Symbol,
    pub dir: CallDir,
    /// Incoming은 파일·줄 순, Outgoing은 대상 함수 안 첫 호출 순.
    pub edges: Vec<CallEdge>,
}

pub struct Clangd { .. }   // Clone (같은 프로세스를 가리킴). 여러 스레드에서 같이 써도 된다.
impl Clangd {
    /// clangd를 띄우고 initialize를 보낸다. 바로 돌아온다. 이벤트는 엔진 스레드에서 `on_event`로 온다.
    pub fn start(
        cfg: ClangdConfig,
        on_event: impl FnMut(ClangdEvent) + Send + 'static,
    ) -> io::Result<Clangd>;
    /// 멈춘다 (프로젝트 닫기, 설정에서 끄기). 프로세스가 남지 않는다. 이후 질문은 Stopped.
    pub fn stop(&self);
    /// 컴파일 명령을 다시 만든 뒤 부른다. clangd를 다시 띄우고 열린 파일을 다시 보낸다.
    pub fn restart(&self, cdb: CdbReport);
    pub fn status(&self) -> ClangdStatus;
    pub fn file_state(&self, path: &Path) -> FileState;

    // --- 파일 동기화 (블로킹 아님) ---
    /// 탭을 열 때, 편집 뒤(화면이 300ms 묶어서). 전체 텍스트. 이미 열려 있으면 바뀐 것으로 보낸다.
    pub fn did_change(&self, path: &Path, text: &str);
    /// 탭을 닫을 때. (미리 연 파일은 엔진이 알아서 닫는다)
    pub fn did_close(&self, path: &Path);
    /// 곧 갈 만한 파일들. 화면에 안 열린 것만 디스크 내용으로 연다 (최대 8개, 오래된 것부터 닫음).
    pub fn prefetch(&self, paths: &[PathBuf]);

    // --- 질문 (블로킹, timeout까지) ---
    // 위치 파일이 안 열렸으면 디스크 내용으로 열고 분석을 기다린다 (그 시간도 timeout에 든다).

    /// 정의로 이동. `index`와 `file_text`로 4단계 `lookup`을 먼저 하고 targets만 clangd 답으로 바꾼다.
    /// clangd가 아무것도 못 찾으면 Ok(None) → 화면은 지금 엔진 답을 쓴다.
    /// `ambiguous`는 false. `on_declaration`·`here`는 지금 엔진 값.
    pub fn lookup(
        &self, index: &SymbolIndex, path: &Path, file_text: &str, line: u32, col: u32,
        timeout: Duration,
    ) -> Result<Option<Lookup>, AskError>;

    /// 참조 찾기. 위치는 커서 자리 또는 심볼 이름 자리 (`Symbol`의 path·line·col).
    /// `target`은 결과의 `Usages.target`에 그대로 들어간다.
    pub fn usages(
        &self, index: &SymbolIndex, target: &Symbol, path: &Path, line: u32, col: u32,
        scope: UsageScope, timeout: Duration,
    ) -> Result<Usages, AskError>;

    /// 부르는 곳 / 부르는 대상. 함수가 아닌 자리면 Ok(None).
    pub fn calls(
        &self, index: &SymbolIndex, path: &Path, line: u32, col: u32, dir: CallDir,
        scope: UsageScope, timeout: Duration,
    ) -> Result<Option<Calls>, AskError>;
}
```

- 줄 미리보기는 열린 탭이면 clangd에 보낸 텍스트, 아니면 디스크(`text::load`)에서 읽는다.
- 권하는 timeout: F12 300ms, 참조·호출 관계 15초 (첫 분석 3초 + 처음 색인 중이면 더).
- 질문은 여러 개 동시에 해도 된다. 같은 종류 질문을 새로 하면 화면은 이전 답을 버리면 된다 (엔진은 취소하지 않고 답을 그대로 돌려준다).

## 4. 화면이 할 것 (`ide-app`, 6단계)

1. **시작·멈춤 흐름** (모두 백그라운드):
   - 프로젝트(솔루션)를 열면 → `ClangdSettings::load` → 꺼져 있지 않으면 `clangd::find` → `compdb::generate` → `Clangd::start`.
   - clangd가 없으면 상태 줄에 "정밀 탐색 꺼짐: clangd 없음" + Windows는 `[clangd 받기 (약 N MB)]`, macOS는 설치 안내. 받기는 진행률 표시 뒤 바로 시작.
   - `compdb::generate`가 Err면 "컴파일 명령을 만들지 못했어요: …"를 알림 영역에, 지금 엔진만 쓴다. `failed_projects`가 있으면 프로젝트 이름을 알림에 (나머지로는 계속).
   - 파일 감시에서 `compdb::affects_commands`인 파일이 바뀌거나 빌드 구성을 바꾸면 → 다시 `generate` → `Clangd::restart`.
   - 프로젝트를 닫거나 바꾸면 `stop`.
2. **상태 줄:** 지금 상태 하나만 짧게. "정밀 탐색 준비 중" (Ready 전) → "색인 중 37%" (`Indexing`) → "정밀 탐색" (`Indexed`, 눌러도 아무것도 안 함) / "정밀 탐색 꺼짐" (멈춤·없음·끔, 누르면 이유와 `[다시 시작]`). 마우스를 올리면 clangd 버전, 컴파일 명령 출처(`CdbSource`: "이미 있던 compile_commands.json" / "Visual Studio" / "대략(.vcxproj)"), 파일 수.
3. **파일 동기화:** C/C++ 탭을 열 때 `did_change(path, text)`, 편집 뒤 300ms 묶어서 `did_change`, 탭 닫을 때 `did_close`. 탭을 열거나 바꿀 때 `prefetch(헤더↔소스 짝)`.
4. **정의로 이동 (F12, 가운데 클릭):** `file_state == Ready`면 `Clangd::lookup(.., 300ms)`. `Ok(Some)`이면 그 답으로, 아니면(None, Timeout, NotReady 등) 지금 엔진 `lookup`으로. 결과 처리(바로 이동, 여러 개면 목록, 반대쪽 없으면 참조 찾기)는 4단계 그대로.
5. **참조 찾기·부르는 곳:** 지금 엔진 답을 바로 보여 주고, 동시에 `Clangd::usages`/`calls(Incoming)`를 15초로 부른다. 답이 오면 찾기 창 목록을 통째로 바꾸고 머리에 "정확" 칩을 붙인다. 그 사이엔 "clangd 확인 중…" 작은 표시. 실패·시간 초과면 표시만 지우고 지금 엔진 답을 둔다. 사용자가 그 사이 다른 찾기를 시작했으면 늦게 온 답은 버린다. 범위 버튼("라이브러리 포함")을 바꾸면 둘 다 다시 묻는다.
   - clangd 답에는 "확실하지 않음"·"다른 클래스라 뺌" 묶음이 없다 (모두 확실).
   - 결과 위쪽 파일 몇 개를 `prefetch`.
6. **부르는 대상 (새):** 부르는 곳 창에 "부르는 곳 / 부르는 대상" 전환을 둔다. 부르는 대상은 clangd만 답한다 (준비 전이면 "정밀 탐색이 준비되면 보여요"). 항목 = 불리는 함수, 펼치면 호출 줄들, 누르면 그 호출 줄로 이동. 단축키와 명령 이름은 사용자 Rider 키 구성에서 확인해 정한다 (없으면 명령 목록에만).
7. **생성 파일 안내:** `MissingIncludes`를 받으면 그 파일 편집기 위에 한 줄 띠 "이 파일이 쓰는 헤더를 못 찾았어요: Login.pb.h — 생성 단계(빌드)를 한 번 돌리면 정확해져요" + `[솔루션 빌드]` `[닫기]`. 닫으면 그 파일·그 이름 묶음에는 다시 안 띄운다.
8. **죽음:** `Crashed { restarting: true }`는 상태 줄만 "정밀 탐색 다시 시작 중", `false`면 "정밀 탐색 꺼짐" + 알림에 메시지.
9. **설정:** 명령 목록에 "정밀 탐색 켜기/끄기", "clangd 경로 지정…", "정밀 탐색 다시 시작". 끄면 `stop`하고 `ClangdSettings.disabled = true` 저장.
10. **블로킹 금지:** `find`, `download`, `generate`, `start`, `stop`, `restart`, `lookup`, `usages`, `calls`는 모두 백그라운드 (`stop`·`restart`는 프로세스가 끝나기를 최대 1초 기다린다). `did_change`·`did_close`·`prefetch`·`file_state`·`status`는 UI 스레드에서 불러도 된다 (바로 돌아옴). 마지막 `Clangd`를 버리면 프로세스는 따로 끝난다.
11. **`on_event` 안에서 `Clangd` 메서드를 부르지 않는다.** 이벤트는 채널로 화면에 넘기고(5단계 `BuildEvent`처럼 50ms 묶음), 처리는 그 뒤에 한다.

## 5. 6-2 프로젝트 규칙으로 호출 관계 더하기 (뺌, 2026-12-08)

2026-12-08 사용자 결정으로 만들지 않는다(`decisions.md`). 아래는 처음 생각한 것으로 남긴다.

clangd 호출 관계는 `RegisterHandler(PKT_LOGIN, &PacketHandler::OnLogin)`처럼 함수를 값으로 넘겨 등록하는 곳을 "호출"로 보지 않는다. 6-1이 끝나면 `.ide/calls.txt` 같은 규칙(등록 매크로·함수 → 디스패치 함수에서 핸들러로 가는 연결)을 더해 "부르는 곳"에 "등록으로 불림" 묶음을 보여 준다. 사용자 코드의 실제 등록 모양을 보고 약속을 따로 쓴다.

## 6. 완료 기준과 시험

- `samples/game-server` 복사본에서 (macOS: Apple clangd + 대략 명령, Windows: 받은 clangd + Visual Studio 명령):
  - 지금 엔진이 "확실하지 않음"으로 두는 호출이 clangd 답에서는 확실한 참조로 나온다. 샘플의 `auto* player = session_.GetPlayer(); player->Update(..)`(`PacketHandler::Update`)를 쓴다.
  - F12, 참조 찾기, 부르는 곳, 부르는 대상이 clangd 답으로 바뀌고 "정확" 표시.
  - clangd를 끄거나 없을 때도 4단계와 똑같이 동작한다.
  - clangd 프로세스를 강제로 끝내면 다시 뜨고, 그 사이에도 탐색이 멈추지 않는다.
  - 프로젝트를 닫으면 clangd 프로세스가 남지 않는다.
- 사용자 프로젝트 (winbox, 사용자 확인 뒤): 다시 열 때 "정밀 탐색"까지 2초 안. 스파이크에서 놓쳤던 참조(27줄)가 나온다.
- 성능: 파일을 연 직후에도 F12·참조 찾기가 지금 엔진으로 바로 답한다 (UI 멈춤 없음). clangd 답은 준비된 파일에서 F12 < 300ms, 참조 < 1초.
- 엔진 시험: LSP 틀(메시지 자르기·잇기), URI ↔ 경로(한글·공백·Windows 드라이브), UTF-8 위치, `_PrintIntellisenseInfo` 출력 읽기(`fixtures/clangd/`), `.vcxproj` 대략 읽기. 실제 clangd 시험은 `#[ignore]`로 두고 clangd가 있을 때 돌린다 (`cargo test -p ide-core -- --ignored clangd`).
- macOS와 Windows(winbox) 둘 다에서 `cargo test --workspace` 통과.
