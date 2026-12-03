//! clangd 연결 — 6단계, `docs/stage6-contract.md` 3-2, 3-3.
//!
//! - 찾기·받기: [`find`], [`download`], 설정 [`ClangdSettings`].
//! - 실행·질문: [`Clangd`]. clangd를 자식 프로세스로 띄우고 LSP(JSON-RPC, 표준 입출력)로 묻는다.
//!   답은 4단계 모양(`Lookup`, `Usages`)과 [`Calls`]로 바꿔 준다.
//!
//! 스레드: 프로세스마다 쓰기·읽기·오류 출력 스레드 하나씩. 이 스레드들은 `Weak`만 들고 있어서,
//! 화면이 마지막 [`Clangd`]를 버리면 프로세스도 끝난다.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::compdb::CdbReport;
use crate::symbols::{
    Lookup, Symbol, SymbolIndex, SymbolKind, Usage, UsageKind, UsageScope, Usages,
    describe_positions, is_cpp_file,
};

// ───────────────────────────── 설정 ─────────────────────────────

/// 앱 데이터 폴더 안 설정 파일 이름.
pub const SETTINGS_FILE: &str = "clangd.json";

/// 앱 데이터의 `clangd.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClangdSettings {
    /// 끄면 clangd를 띄우지 않는다. 기본 켬.
    pub disabled: bool,
    /// 직접 고른 clangd 실행 파일.
    pub path: Option<PathBuf>,
}

impl ClangdSettings {
    /// 없거나 깨졌으면 기본값 (블로킹, 작은 파일).
    pub fn load() -> ClangdSettings {
        crate::recent::app_data_dir()
            .and_then(|d| std::fs::read(d.join(SETTINGS_FILE)).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = crate::recent::app_data_dir()
            .ok_or_else(|| io::Error::other("앱 데이터 폴더를 모름"))?;
        std::fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(dir.join(SETTINGS_FILE), json + "\n")
    }
}

// ───────────────────────────── 찾기·받기 ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClangdBinary {
    pub path: PathBuf,
    /// 예: "23.1.0".
    pub version: String,
}

/// 이보다 오래된 clangd는 쓰지 않는다 (UTF-8 위치, 호출 관계).
pub const MIN_MAJOR: u32 = 15;

/// "clangd 받기"로 받는 버전.
pub const DOWNLOAD_VERSION: &str = "23.1.0";
/// 받을 파일 크기 (MB, 안내 문구용).
pub const DOWNLOAD_MB: u32 = 30;
const DOWNLOAD_BYTES: u64 = 29_690_805;
const DOWNLOAD_SHA256: &str = "23412a240756a162e7b98a282f36aa2a23a88db5ce16a0cbc4fef7253768c810";

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "clangd.exe"
    } else {
        "clangd"
    }
}

/// 설정한 경로 → 앱이 받아 둔 것 → `PATH` 순으로 찾는다 (블로킹, `--version`을 돌림).
pub fn find(settings: &ClangdSettings) -> Option<ClangdBinary> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.extend(settings.path.clone());
    candidates.extend(downloaded_path());
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|d| d.join(exe_name())));
    }
    if cfg!(windows) {
        candidates.push(PathBuf::from(r"C:\Program Files\LLVM\bin\clangd.exe"));
    } else {
        candidates.push(PathBuf::from("/usr/bin/clangd"));
        candidates.push(PathBuf::from("/opt/homebrew/opt/llvm/bin/clangd"));
    }
    candidates
        .into_iter()
        .filter(|p| p.is_file())
        .find_map(|p| probe(&p))
}

fn probe(path: &Path) -> Option<ClangdBinary> {
    let mut cmd = Command::new(path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::build::hide_window(&mut cmd);
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = parse_version(&text)?;
    let major: u32 = version.split('.').next()?.parse().ok()?;
    (major >= MIN_MAJOR).then(|| ClangdBinary {
        path: path.to_path_buf(),
        version,
    })
}

/// "clangd version 23.1.0 (...)", "Apple clangd version 21.0.0 (...)" → 버전.
fn parse_version(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let i = line.find("clangd version ")?;
        let v: String = line[i + "clangd version ".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        (!v.is_empty()).then_some(v)
    })
}

/// 이 OS에서 "clangd 받기"를 할 수 있는지 (Windows만).
pub fn can_download() -> bool {
    cfg!(windows)
}

fn download_dir() -> Option<PathBuf> {
    crate::recent::local_data_dir().map(|d| d.join("clangd-bin"))
}

fn downloaded_path() -> Option<PathBuf> {
    download_dir().map(|d| {
        d.join(format!("clangd_{DOWNLOAD_VERSION}"))
            .join("bin")
            .join(exe_name())
    })
}

/// 공식 배포본(github.com/clangd/clangd)을 받아 앱 로컬 데이터에 푼다 (블로킹).
/// `progress(받은 바이트, 전체 바이트)`. SHA-256이 다르면 지우고 Err. 시스템 `curl.exe`·`tar.exe`·`certutil`을 쓴다.
pub fn download(mut progress: impl FnMut(u64, u64)) -> io::Result<ClangdBinary> {
    if !can_download() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "macOS는 Xcode 명령줄 도구의 clangd를 써요 (xcode-select --install)",
        ));
    }
    let dir = download_dir().ok_or_else(|| io::Error::other("앱 데이터 폴더를 모름"))?;
    std::fs::create_dir_all(&dir)?;
    let zip = dir.join(format!("clangd-windows-{DOWNLOAD_VERSION}.zip"));
    let url = format!(
        "https://github.com/clangd/clangd/releases/download/{v}/clangd-windows-{v}.zip",
        v = DOWNLOAD_VERSION
    );
    let mut cmd = Command::new("curl.exe");
    cmd.arg("-L")
        .arg("-s")
        .arg("-f")
        .arg("-o")
        .arg(&zip)
        .arg(&url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::build::hide_window(&mut cmd);
    let mut child = cmd.spawn()?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let got = std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
        progress(got.min(DOWNLOAD_BYTES), DOWNLOAD_BYTES);
        std::thread::sleep(Duration::from_millis(200));
    };
    if !status.success() {
        let _ = std::fs::remove_file(&zip);
        return Err(io::Error::other(format!(
            "받지 못했어요 (curl 종료 코드 {:?})",
            status.code()
        )));
    }
    progress(DOWNLOAD_BYTES, DOWNLOAD_BYTES);
    let hash = sha256_of(&zip)?;
    if !hash.eq_ignore_ascii_case(DOWNLOAD_SHA256) {
        let _ = std::fs::remove_file(&zip);
        return Err(io::Error::other(
            "받은 파일이 공식 배포본과 달라요 (SHA-256)",
        ));
    }
    let mut tar = Command::new("tar.exe");
    tar.arg("-xf").arg(&zip).arg("-C").arg(&dir);
    crate::build::hide_window(&mut tar);
    let ok = tar.status()?.success();
    let _ = std::fs::remove_file(&zip);
    if !ok {
        return Err(io::Error::other("압축을 풀지 못했어요"));
    }
    let path = downloaded_path().ok_or_else(|| io::Error::other("앱 데이터 폴더를 모름"))?;
    probe(&path).ok_or_else(|| io::Error::other("받은 clangd를 실행하지 못했어요"))
}

/// Windows `certutil -hashfile <파일> SHA256` 출력에서 64자리 16진수를 찾는다.
fn sha256_of(path: &Path) -> io::Result<String> {
    let mut cmd = Command::new("certutil");
    cmd.arg("-hashfile").arg(path).arg("SHA256");
    crate::build::hide_window(&mut cmd);
    let out = cmd.output()?;
    let text = crate::build::decode_bytes(&out.stdout);
    parse_certutil_hash(&text).ok_or_else(|| io::Error::other("SHA-256을 계산하지 못했어요"))
}

fn parse_certutil_hash(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let compact: String = l.chars().filter(|c| !c.is_whitespace()).collect();
        (compact.len() == 64 && compact.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| compact.to_ascii_lowercase())
    })
}

// ───────────────────────────── 공개 타입 ─────────────────────────────

#[derive(Debug, Clone)]
pub struct ClangdConfig {
    pub binary: ClangdBinary,
    pub root: PathBuf,
    pub cdb: CdbReport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClangdEvent {
    /// initialize가 끝나 질문을 받을 수 있음.
    Ready,
    /// 배경 색인 진행 (끝난 파일 수, 전체).
    Indexing { done: u32, total: u32 },
    /// 배경 색인 끝. 이제 참조·호출 관계가 프로젝트 전체를 본다.
    Indexed,
    /// 연(또는 미리 연) 파일의 첫 분석이 끝남.
    FileReady { path: PathBuf },
    /// 못 찾은 include 이름들. 바뀔 때만 온다 (다 찾게 되면 빈 목록).
    MissingIncludes {
        path: PathBuf,
        includes: Vec<String>,
    },
    /// clangd가 죽음. 곧 다시 띄우거나(`restarting`) 포기했다.
    Crashed { message: String, restarting: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    /// clangd가 모르는 파일 (안 열었음, C/C++ 아님).
    Unknown,
    /// 여는 중 / 분석 중.
    Parsing,
    /// 첫 분석 끝. 질문하면 바로 답한다.
    Ready,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClangdStatus {
    pub running: bool,
    /// Ready 받음.
    pub ready: bool,
    /// Indexed 받음.
    pub indexed: bool,
    pub progress: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AskError::NotReady => write!(f, "clangd가 아직 준비되지 않았어요"),
            AskError::Timeout => write!(f, "clangd 답이 늦어요"),
            AskError::Failed(m) => write!(f, "clangd 오류: {m}"),
            AskError::Stopped => write!(f, "정밀 탐색이 꺼져 있어요"),
        }
    }
}

impl std::error::Error for AskError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallDir {
    /// 부르는 곳 (이 함수를 부르는 함수들).
    Incoming,
    /// 부르는 대상 (이 함수가 부르는 함수들).
    Outgoing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEdge {
    /// Incoming: 부르는 함수, Outgoing: 불리는 함수. 위치는 그 함수 이름.
    pub other: Symbol,
    /// 호출 위치들. Incoming은 `other` 안, Outgoing은 대상 함수 안. kind = Call.
    pub sites: Vec<Usage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calls {
    pub target: Symbol,
    pub dir: CallDir,
    /// Incoming은 파일·줄 순, Outgoing은 대상 함수 안 첫 호출 순.
    pub edges: Vec<CallEdge>,
}

// ───────────────────────────── 내부 상태 ─────────────────────────────

/// 화면에 안 열린 채 미리 열어 두는 파일 수.
const MAX_PREFETCH: usize = 8;
/// clangd가 죽고 다시 띄우기까지.
const RESTART_DELAY: Duration = Duration::from_secs(2);
/// 이 시간 안에 이 횟수보다 많이 죽으면 포기한다.
const CRASH_WINDOW: Duration = Duration::from_secs(60);
const MAX_CRASHES: usize = 3;
/// initialize 뒤 이 시간 안에 배경 색인이 시작하지 않으면 색인이 이미 다 돼 있다고 본다.
const INDEX_START_GRACE: Duration = Duration::from_secs(5);
/// clangd 배경 색인 진행 토큰.
const INDEX_TOKEN: &str = "backgroundIndexProgress";

type EventFn = Box<dyn FnMut(ClangdEvent) + Send>;

/// clangd 연결. 복제해도 같은 프로세스를 가리킨다. 여러 스레드에서 같이 써도 된다.
#[derive(Clone)]
pub struct Clangd {
    inner: Arc<Inner>,
}

struct Inner {
    root: PathBuf,
    binary: ClangdBinary,
    state: Mutex<State>,
    cond: Condvar,
    on_event: Mutex<EventFn>,
}

struct State {
    cdb_dir: PathBuf,
    proc: Option<Proc>,
    /// 프로세스를 띄우거나 멈출 때마다 늘어난다. 옛 프로세스에서 늦게 온 것을 버린다.
    generation: u64,
    ready: bool,
    indexed: bool,
    index_began: bool,
    progress: Option<(u32, u32)>,
    stopped: bool,
    gave_up: bool,
    next_id: i64,
    /// 요청 번호 → 답 (아직이면 None).
    pending: HashMap<i64, Option<Result<Value, String>>>,
    /// 연 파일 (절대 경로).
    docs: HashMap<PathBuf, Doc>,
    tick: u64,
    missing: HashMap<PathBuf, Vec<String>>,
    crashes: Vec<Instant>,
}

struct Doc {
    version: i64,
    text: Arc<str>,
    /// 화면 탭이 연 파일. false면 미리 연 파일.
    editor: bool,
    ready: bool,
    used: u64,
}

struct Proc {
    tx: mpsc::Sender<Vec<u8>>,
    child: Arc<Mutex<Child>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl Proc {
    /// 표준 입력을 닫고 잠깐 기다린 뒤 그래도 살아 있으면 끝낸다. 프로세스가 남지 않는다.
    fn shutdown(self, grace: Duration) {
        let _ = self
            .tx
            .send(encode_message(&json!({"jsonrpc": "2.0", "method": "exit"})));
        drop(self.tx);
        let deadline = Instant::now() + grace;
        let mut child = lock(&self.child);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let proc = self
            .state
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .proc
            .take();
        // 화면 스레드에서 마지막 핸들을 버려도 멈추지 않게 따로 끝낸다.
        if let Some(p) = proc {
            std::thread::spawn(move || p.shutdown(Duration::from_millis(500)));
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new(cdb_dir: PathBuf) -> State {
        State {
            cdb_dir,
            proc: None,
            generation: 0,
            ready: false,
            indexed: false,
            index_began: false,
            progress: None,
            stopped: false,
            gave_up: false,
            next_id: 1,
            pending: HashMap::new(),
            docs: HashMap::new(),
            tick: 0,
            missing: HashMap::new(),
            crashes: Vec::new(),
        }
    }

    fn send(&self, msg: &Value) {
        if let Some(p) = &self.proc {
            let _ = p.tx.send(encode_message(msg));
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn did_open(&self, abs: &Path, doc: &Doc) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {
                "uri": path_to_uri(abs),
                "languageId": "cpp",
                "version": doc.version,
                "text": &*doc.text,
            }}),
        );
    }

    /// 미리 연 파일이 너무 많으면 오래 안 쓴 것부터 닫는다.
    fn evict_prefetched(&mut self) {
        loop {
            let prefetched: Vec<(&PathBuf, u64)> = self
                .docs
                .iter()
                .filter(|(_, d)| !d.editor)
                .map(|(p, d)| (p, d.used))
                .collect();
            if prefetched.len() <= MAX_PREFETCH {
                return;
            }
            let Some(oldest) = prefetched
                .iter()
                .min_by_key(|(_, used)| *used)
                .map(|(p, _)| (*p).clone())
            else {
                return;
            };
            self.docs.remove(&oldest);
            self.missing.remove(&oldest);
            if self.ready {
                self.notify(
                    "textDocument/didClose",
                    json!({"textDocument": {"uri": path_to_uri(&oldest)}}),
                );
            }
        }
    }
}

/// compile_commands.json에서 디스크에 있는 첫 파일 (절대 경로). 생성 파일(`*.pb.cc` 등)은
/// 아직 없을 수 있어 건너뛴다. 블로킹 (작은 파일 읽기).
fn first_cdb_file(cdb_dir: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(cdb_dir.join("compile_commands.json")).ok()?;
    let entries: Vec<Value> = serde_json::from_slice(&bytes).ok()?;
    entries.iter().find_map(|entry| {
        let dir = Path::new(entry.get("directory")?.as_str()?);
        let file = dir.join(entry.get("file")?.as_str()?);
        file.is_file().then_some(file)
    })
}

fn clangd_args(cdb_dir: &Path) -> Vec<String> {
    let jobs = std::thread::available_parallelism()
        .map(|n| n.get() / 2)
        .unwrap_or(2)
        .max(2);
    vec![
        "--background-index".into(),
        format!("--compile-commands-dir={}", cdb_dir.display()),
        format!("-j={jobs}"),
        "--pch-storage=memory".into(),
        "--header-insertion=never".into(),
        "--limit-references=0".into(),
        "--log=error".into(),
    ]
}

// ───────────────────────────── 실행 ─────────────────────────────

impl Clangd {
    /// clangd를 띄우고 initialize를 보낸다. 바로 돌아온다. 이벤트는 엔진 스레드에서 `on_event`로 온다.
    pub fn start(
        cfg: ClangdConfig,
        on_event: impl FnMut(ClangdEvent) + Send + 'static,
    ) -> io::Result<Clangd> {
        // 명령이 바뀐 파일의 지난 색인은 버린다 (clangd가 스스로 다시 색인하지 않음, `compdb::forget_index`).
        crate::compdb::forget_index(&cfg.cdb.dir, &cfg.cdb.stale_index);
        let clangd = Clangd {
            inner: Arc::new(Inner {
                root: cfg.root,
                binary: cfg.binary,
                state: Mutex::new(State::new(cfg.cdb.dir)),
                cond: Condvar::new(),
                on_event: Mutex::new(Box::new(on_event)),
            }),
        };
        clangd.spawn_process()?;
        Ok(clangd)
    }

    /// 멈춘다. 프로세스가 남지 않는다. 이후 질문은 Stopped.
    pub fn stop(&self) {
        let proc = {
            let mut st = self.state();
            st.stopped = true;
            st.generation += 1;
            st.ready = false;
            st.pending.clear();
            st.docs.clear();
            st.missing.clear();
            st.proc.take()
        };
        self.inner.cond.notify_all();
        if let Some(p) = proc {
            p.shutdown(Duration::from_secs(1));
        }
    }

    /// 컴파일 명령을 다시 만든 뒤 부른다. clangd를 다시 띄우고 열린 파일을 다시 보낸다.
    pub fn restart(&self, cdb: CdbReport) {
        let old = {
            let mut st = self.state();
            st.cdb_dir = cdb.dir.clone();
            st.stopped = false;
            st.gave_up = false;
            st.crashes.clear();
            st.generation += 1;
            st.proc.take()
        };
        if let Some(p) = old {
            p.shutdown(Duration::from_secs(1));
        }
        // 지난 clangd가 멈춘 뒤에 지워야 다시 쓰이지 않는다.
        crate::compdb::forget_index(&cdb.dir, &cdb.stale_index);
        if let Err(e) = self.spawn_process() {
            self.give_up(format!("clangd를 다시 띄우지 못했어요: {e}"));
        }
    }

    pub fn status(&self) -> ClangdStatus {
        let st = self.state();
        ClangdStatus {
            running: st.proc.is_some() && !st.stopped,
            ready: st.ready,
            indexed: st.indexed,
            progress: st.progress,
        }
    }

    pub fn file_state(&self, path: &Path) -> FileState {
        let abs = self.abs(path);
        let st = self.state();
        match st.docs.get(&abs) {
            Some(d) if d.ready => FileState::Ready,
            Some(_) => FileState::Parsing,
            None => FileState::Unknown,
        }
    }

    // ── 파일 동기화 ──

    /// 탭을 열 때, 편집 뒤(화면이 300ms 묶어서). 전체 텍스트. 이미 열려 있으면 바뀐 것으로 보낸다.
    pub fn did_change(&self, path: &Path, text: &str) {
        if !is_cpp_file(path) {
            return;
        }
        let abs = self.abs(path);
        let mut st = self.state();
        st.tick += 1;
        let tick = st.tick;
        let ready = st.ready;
        if let Some(doc) = st.docs.get_mut(&abs) {
            doc.editor = true;
            doc.used = tick;
            if *doc.text == *text {
                return;
            }
            doc.version += 1;
            doc.text = Arc::from(text);
            let (version, text) = (doc.version, doc.text.clone());
            if ready {
                st.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {"uri": path_to_uri(&abs), "version": version},
                        "contentChanges": [{"text": &*text}],
                    }),
                );
            }
        } else {
            let doc = Doc {
                version: 1,
                text: Arc::from(text),
                editor: true,
                ready: false,
                used: tick,
            };
            if ready {
                st.did_open(&abs, &doc);
            }
            st.docs.insert(abs, doc);
        }
    }

    /// 탭을 닫을 때.
    pub fn did_close(&self, path: &Path) {
        let abs = self.abs(path);
        let mut st = self.state();
        if st.docs.get(&abs).is_some_and(|d| d.editor) {
            st.docs.remove(&abs);
            st.missing.remove(&abs);
            if st.ready {
                st.notify(
                    "textDocument/didClose",
                    json!({"textDocument": {"uri": path_to_uri(&abs)}}),
                );
            }
        }
    }

    /// 곧 갈 만한 파일들. 화면에 안 열린 것만 디스크 내용으로 연다 (백그라운드 스레드에서 읽음).
    pub fn prefetch(&self, paths: &[PathBuf]) {
        let paths: Vec<PathBuf> = {
            let mut st = self.state();
            st.tick += 1;
            let tick = st.tick;
            paths
                .iter()
                .filter(|p| is_cpp_file(p))
                .map(|p| self.abs(p))
                .filter(|abs| match st.docs.get_mut(abs) {
                    Some(d) => {
                        d.used = tick;
                        false
                    }
                    None => true,
                })
                .take(MAX_PREFETCH)
                .collect()
        };
        if paths.is_empty() {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        std::thread::spawn(move || {
            for abs in paths {
                let Some(this) = upgrade(&weak) else { return };
                this.open_from_disk(&abs);
            }
        });
    }

    /// 디스크 내용으로 연다 (이미 열려 있으면 그대로). 블로킹 (파일 읽기).
    fn open_from_disk(&self, abs: &Path) -> bool {
        if self.state().docs.contains_key(abs) {
            return true;
        }
        let Ok(decoded) = crate::text::load(abs) else {
            return false;
        };
        let mut st = self.state();
        if st.docs.contains_key(abs) {
            return true;
        }
        st.tick += 1;
        let doc = Doc {
            version: 1,
            text: Arc::from(decoded.text.as_str()),
            editor: false,
            ready: false,
            used: st.tick,
        };
        if st.ready {
            st.did_open(abs, &doc);
        }
        st.docs.insert(abs.to_path_buf(), doc);
        st.evict_prefetched();
        true
    }

    // ── 내부: 프로세스 ──

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.inner.state)
    }

    fn emit(&self, events: Vec<ClangdEvent>) {
        if events.is_empty() {
            return;
        }
        let mut f = lock(&self.inner.on_event);
        for e in events {
            f(e);
        }
    }

    fn abs(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.inner.root.join(path)
        }
    }

    /// 루트 안이면 루트 기준, 밖이면 절대 경로.
    fn rel(&self, abs: &Path) -> PathBuf {
        relativize(&self.inner.root, abs)
    }

    /// clangd가 준 경로를 우리가 연 파일 키와 같은 꼴로 (Windows 드라이브 글자 대소문자 등).
    fn key(&self, abs: &Path) -> PathBuf {
        self.abs(&self.rel(abs))
    }

    fn spawn_process(&self) -> io::Result<()> {
        let (generation, cdb_dir) = {
            let mut st = self.state();
            st.generation += 1;
            st.ready = false;
            st.indexed = false;
            st.index_began = false;
            st.progress = None;
            st.pending.clear();
            for d in st.docs.values_mut() {
                d.ready = false;
            }
            (st.generation, st.cdb_dir.clone())
        };
        self.inner.cond.notify_all();

        let mut cmd = Command::new(&self.inner.binary.path);
        cmd.args(clangd_args(&cdb_dir))
            .current_dir(&self.inner.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::build::hide_window(&mut cmd);
        let mut child = cmd.spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("stdin 없음"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("stdout 없음"))?;
        let stderr = child.stderr.take();

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for msg in rx {
                if stdin.write_all(&msg).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(stderr) = stderr {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    let mut t = lock(&tail);
                    if t.len() >= 20 {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            });
        }
        {
            let mut st = self.state();
            if st.generation != generation {
                // 그 사이 멈춤·재시작이 들어옴.
                drop(st);
                Proc {
                    tx,
                    child: Arc::new(Mutex::new(child)),
                    stderr_tail,
                }
                .shutdown(Duration::ZERO);
                return Ok(());
            }
            st.proc = Some(Proc {
                tx,
                child: Arc::new(Mutex::new(child)),
                stderr_tail,
            });
        }

        let weak = Arc::downgrade(&self.inner);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let msg = read_message(&mut reader);
                let Some(this) = upgrade(&weak) else { return };
                match msg {
                    Ok(Some(msg)) => this.handle_message(generation, msg),
                    Ok(None) | Err(_) => {
                        this.on_exit(generation);
                        return;
                    }
                }
            }
        });
        let weak = Arc::downgrade(&self.inner);
        std::thread::spawn(move || {
            if let Some(this) = upgrade(&weak) {
                this.initialize(generation);
            }
        });
        Ok(())
    }

    fn initialize(&self, generation: u64) {
        let root_uri = path_to_uri(&self.inner.root);
        let params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{"uri": root_uri, "name": "root"}],
            "capabilities": {
                "general": {"positionEncodings": ["utf-8"]},
                "window": {"workDoneProgress": true},
                "textDocument": {
                    "synchronization": {"didSave": false},
                    "publishDiagnostics": {},
                    "definition": {"linkSupport": false},
                    "references": {},
                    "callHierarchy": {},
                },
                // 예전 clangd용 확장 이름.
                "offsetEncoding": ["utf-8"],
            },
        });
        let id = {
            let mut st = self.state();
            if st.generation != generation {
                return;
            }
            let id = st.next_id;
            st.next_id += 1;
            st.pending.insert(id, None);
            st.send(&json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": params}));
            id
        };
        let result =
            match self.wait_response(id, generation, Instant::now() + Duration::from_secs(60)) {
                Ok(r) => r,
                Err(AskError::NotReady | AskError::Stopped) => return,
                Err(e) => {
                    self.give_up(format!("clangd가 시작하지 못했어요: {e}"));
                    return;
                }
            };
        let encoding = result
            .pointer("/capabilities/positionEncoding")
            .or_else(|| result.get("offsetEncoding"))
            .and_then(Value::as_str);
        if encoding != Some("utf-8") {
            self.give_up("이 clangd는 UTF-8 위치를 지원하지 않아요".to_string());
            return;
        }
        {
            let mut st = self.state();
            if st.generation != generation {
                return;
            }
            st.notify("initialized", json!({}));
            for (abs, doc) in &st.docs {
                st.did_open(abs, doc);
            }
            st.ready = true;
        }
        self.inner.cond.notify_all();
        self.emit(vec![ClangdEvent::Ready]);

        // 열린 파일이 하나도 없으면 clangd가 컴파일 명령을 읽지 않아 배경 색인이 시작되지 않는다
        // (실제 프로젝트에서 확인). 첫 파일을 미리 열어 바로 색인을 시작하게 한다. 이 스레드에서 읽는다.
        let (nothing_open, cdb_dir) = {
            let st = self.state();
            (st.docs.is_empty(), st.cdb_dir.clone())
        };
        if nothing_open && let Some(abs) = first_cdb_file(&cdb_dir) {
            self.open_from_disk(&self.key(&abs));
        }

        let weak = Arc::downgrade(&self.inner);
        std::thread::spawn(move || {
            std::thread::sleep(INDEX_START_GRACE);
            let Some(this) = upgrade(&weak) else { return };
            let fire = {
                let mut st = this.state();
                let fire = st.generation == generation && !st.index_began && !st.indexed;
                if fire {
                    st.indexed = true;
                }
                fire
            };
            if fire {
                this.emit(vec![ClangdEvent::Indexed]);
            }
        });
    }

    fn give_up(&self, message: String) {
        let proc = {
            let mut st = self.state();
            st.gave_up = true;
            st.ready = false;
            st.generation += 1;
            st.pending.clear();
            st.proc.take()
        };
        self.inner.cond.notify_all();
        if let Some(p) = proc {
            p.shutdown(Duration::ZERO);
        }
        self.emit(vec![ClangdEvent::Crashed {
            message,
            restarting: false,
        }]);
    }

    fn on_exit(&self, generation: u64) {
        let (message, restarting) = {
            let mut st = self.state();
            if st.generation != generation || st.stopped || st.gave_up {
                return;
            }
            let tail: Vec<String> = st
                .proc
                .take()
                .map(|p| {
                    let t = lock(&p.stderr_tail).iter().cloned().collect();
                    p.shutdown(Duration::ZERO);
                    t
                })
                .unwrap_or_default();
            st.ready = false;
            st.pending.clear();
            let now = Instant::now();
            st.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            st.crashes.push(now);
            let restarting = st.crashes.len() <= MAX_CRASHES;
            if !restarting {
                st.gave_up = true;
            }
            let message = tail
                .iter()
                .rev()
                .take(3)
                .rev()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let message = if message.is_empty() {
                "clangd가 끝났어요".to_string()
            } else {
                message
            };
            (message, restarting)
        };
        self.inner.cond.notify_all();
        self.emit(vec![ClangdEvent::Crashed {
            message,
            restarting,
        }]);
        if restarting {
            let weak = Arc::downgrade(&self.inner);
            std::thread::spawn(move || {
                std::thread::sleep(RESTART_DELAY);
                let Some(this) = upgrade(&weak) else { return };
                {
                    let st = this.state();
                    if st.generation != generation || st.stopped || st.gave_up {
                        return;
                    }
                }
                if let Err(e) = this.spawn_process() {
                    this.give_up(format!("clangd를 다시 띄우지 못했어요: {e}"));
                }
            });
        }
    }

    fn handle_message(&self, generation: u64, msg: Value) {
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").cloned();
        let mut events = Vec::new();
        {
            let mut st = self.state();
            if st.generation != generation {
                return;
            }
            match (method, id) {
                // clangd → 우리 요청 (진행 토큰 만들기, 설정 묻기 등): 빈 답.
                (Some(m), Some(id)) => {
                    let result = if m == "workspace/configuration" {
                        let n = msg
                            .pointer("/params/items")
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; n])
                    } else {
                        Value::Null
                    };
                    st.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
                (None, Some(id)) => {
                    if let Some(id) = id.as_i64()
                        && let Some(slot) = st.pending.get_mut(&id)
                    {
                        *slot = Some(match msg.get("error") {
                            Some(e) => Err(e
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("알 수 없는 오류")
                                .to_string()),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        });
                    }
                }
                (Some("$/progress"), None) => {
                    if let Some(params) = msg.get("params") {
                        self.on_progress(&mut st, params, &mut events);
                    }
                }
                (Some("textDocument/publishDiagnostics"), None) => {
                    if let Some(params) = msg.get("params") {
                        self.on_diagnostics(&mut st, params, &mut events);
                    }
                }
                _ => {}
            }
        }
        self.inner.cond.notify_all();
        self.emit(events);
    }

    fn on_progress(&self, st: &mut State, params: &Value, events: &mut Vec<ClangdEvent>) {
        let token = match params.get("token") {
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => return,
        };
        if token != INDEX_TOKEN {
            return;
        }
        let value = params.get("value").cloned().unwrap_or(Value::Null);
        match value.get("kind").and_then(Value::as_str) {
            Some("begin") => {
                // 기다림이 지나 끝난 것으로 쳤더라도, 색인이 시작되면 다시 진행 중으로 본다.
                st.index_began = true;
                st.indexed = false;
                st.progress = Some((0, 0));
                events.push(ClangdEvent::Indexing { done: 0, total: 0 });
            }
            Some("report") => {
                if let Some((done, total)) = value
                    .get("message")
                    .and_then(Value::as_str)
                    .and_then(parse_progress_message)
                    && st.progress != Some((done, total))
                {
                    st.progress = Some((done, total));
                    events.push(ClangdEvent::Indexing { done, total });
                }
            }
            Some("end") => {
                st.progress = None;
                st.indexed = true;
                events.push(ClangdEvent::Indexed);
            }
            _ => {}
        }
    }

    fn on_diagnostics(&self, st: &mut State, params: &Value, events: &mut Vec<ClangdEvent>) {
        let Some(abs) = params
            .get("uri")
            .and_then(Value::as_str)
            .and_then(uri_to_path)
        else {
            return;
        };
        let rel = self.rel(&abs);
        let abs = self.key(&abs);
        let Some(doc) = st.docs.get_mut(&abs) else {
            return;
        };
        if !doc.ready {
            doc.ready = true;
            events.push(ClangdEvent::FileReady { path: rel.clone() });
        }
        let includes = missing_includes(params.get("diagnostics"));
        let before = st.missing.get(&abs).cloned().unwrap_or_default();
        if before != includes {
            if includes.is_empty() {
                st.missing.remove(&abs);
            } else {
                st.missing.insert(abs, includes.clone());
            }
            events.push(ClangdEvent::MissingIncludes {
                path: rel,
                includes,
            });
        }
    }

    // ── 내부: 질문 ──

    fn wait_ready(&self, deadline: Instant) -> Result<(), AskError> {
        let mut st = self.state();
        loop {
            if st.stopped || st.gave_up {
                return Err(AskError::Stopped);
            }
            if st.ready {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(AskError::NotReady);
            }
            st = self
                .inner
                .cond
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn request(&self, method: &str, params: Value, deadline: Instant) -> Result<Value, AskError> {
        let (id, generation) = {
            let mut st = self.state();
            if st.stopped || st.gave_up {
                return Err(AskError::Stopped);
            }
            if !st.ready {
                return Err(AskError::NotReady);
            }
            let id = st.next_id;
            st.next_id += 1;
            st.pending.insert(id, None);
            st.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
            (id, st.generation)
        };
        self.wait_response(id, generation, deadline)
    }

    fn wait_response(
        &self,
        id: i64,
        generation: u64,
        deadline: Instant,
    ) -> Result<Value, AskError> {
        let mut st = self.state();
        loop {
            if st.generation != generation {
                return Err(if st.stopped || st.gave_up {
                    AskError::Stopped
                } else {
                    AskError::NotReady
                });
            }
            if matches!(st.pending.get(&id), Some(Some(_))) {
                let answer = st.pending.remove(&id).flatten().unwrap_or(Ok(Value::Null));
                return answer.map_err(AskError::Failed);
            }
            let now = Instant::now();
            if now >= deadline {
                st.pending.remove(&id);
                st.notify("$/cancelRequest", json!({"id": id}));
                return Err(AskError::Timeout);
            }
            st = self
                .inner
                .cond
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// 준비를 기다리고, 파일이 안 열렸으면 디스크 내용으로 연 뒤 묻는다.
    fn ask_at(
        &self,
        path: &Path,
        method: &str,
        line: u32,
        col: u32,
        extra: Value,
        deadline: Instant,
    ) -> Result<Value, AskError> {
        self.wait_ready(deadline)?;
        let abs = self.abs(path);
        if !self.open_from_disk(&abs) {
            return Err(AskError::Failed(format!(
                "파일을 읽지 못했어요: {}",
                abs.display()
            )));
        }
        let mut params = json!({
            "textDocument": {"uri": path_to_uri(&abs)},
            "position": {"line": line.saturating_sub(1), "character": col},
        });
        if let (Some(p), Value::Object(extra)) = (params.as_object_mut(), extra) {
            p.extend(extra);
        }
        self.request(method, params, deadline)
    }

    // ── 질문 (블로킹, timeout까지) ──

    /// 정의로 이동. 4단계 `lookup`을 먼저 하고 targets만 clangd 답으로 바꾼다.
    /// clangd가 아무것도 못 찾으면 Ok(None) → 화면은 지금 엔진 답을 쓴다.
    pub fn lookup(
        &self,
        index: &SymbolIndex,
        path: &Path,
        file_text: &str,
        line: u32,
        col: u32,
        timeout: Duration,
    ) -> Result<Option<Lookup>, AskError> {
        let deadline = Instant::now() + timeout;
        let engine = index.lookup(path, file_text, line, col);
        let answer = self.ask_at(
            path,
            "textDocument/definition",
            line,
            col,
            Value::Null,
            deadline,
        )?;
        let locations = parse_locations(&answer);
        if locations.is_empty() {
            return Ok(None);
        }
        let name = engine
            .as_ref()
            .map(|l| l.name.clone())
            .or_else(|| identifier_at(file_text, line, col))
            .unwrap_or_default();
        let cursor_rel = self.rel(&self.abs(path));
        let mut texts = Texts::new(self);
        let mut targets: Vec<Symbol> = Vec::new();
        let mut on_self = false;
        for loc in &locations {
            let rel = self.rel(&loc.abs);
            if rel == cursor_rel
                && loc.line == line
                && loc.col <= col
                && col <= loc.end_col.max(loc.col + 1)
            {
                on_self = true;
            }
            let sym = self.symbol_for_location(index, &mut texts, loc, &name, engine.as_ref());
            if !targets
                .iter()
                .any(|t| t.path == sym.path && t.line == sym.line && t.col == sym.col)
            {
                targets.push(sym);
            }
        }
        // 배경 색인 전에는 clangd가 다른 파일의 정의를 몰라 선언만 줄 수 있다.
        // 지금 엔진이 같은 이름의 정의를 알면 지금 엔진 답을 쓰게 한다.
        if !self.state().indexed
            && !targets.iter().any(|t| t.is_definition)
            && engine.as_ref().is_some_and(|e| {
                e.targets.iter().any(|et| {
                    et.is_definition
                        && targets
                            .iter()
                            .any(|t| t.qualified_name() == et.qualified_name())
                })
            })
        {
            return Ok(None);
        }
        let mut here = engine.as_ref().and_then(|l| l.here.clone());
        if on_self && here.is_none() {
            here = targets
                .iter()
                .find(|t| t.path == cursor_rel && t.line == line)
                .cloned();
        }
        Ok(Some(Lookup {
            name,
            targets,
            on_declaration: on_self || engine.as_ref().is_some_and(|l| l.on_declaration),
            here,
            ambiguous: false,
        }))
    }

    /// 참조 찾기. 위치는 커서 자리 또는 심볼 이름 자리. `target`은 결과의 `Usages.target`에 그대로.
    #[allow(clippy::too_many_arguments)]
    pub fn usages(
        &self,
        index: &SymbolIndex,
        target: &Symbol,
        path: &Path,
        line: u32,
        col: u32,
        scope: UsageScope,
        timeout: Duration,
    ) -> Result<Usages, AskError> {
        let deadline = Instant::now() + timeout;
        let answer = self.ask_at(
            path,
            "textDocument/references",
            line,
            col,
            json!({"context": {"includeDeclaration": true}}),
            deadline,
        )?;
        let locations = parse_locations(&answer);
        let mut texts = Texts::new(self);
        let items = self.usages_from(index, &mut texts, &locations, &target.name, scope, None);
        Ok(Usages {
            target: target.clone(),
            items,
            hidden_other_class: 0,
        })
    }

    /// 부르는 곳 / 부르는 대상. 함수가 아닌 자리면 Ok(None).
    #[allow(clippy::too_many_arguments)]
    pub fn calls(
        &self,
        index: &SymbolIndex,
        path: &Path,
        line: u32,
        col: u32,
        dir: CallDir,
        scope: UsageScope,
        timeout: Duration,
    ) -> Result<Option<Calls>, AskError> {
        let deadline = Instant::now() + timeout;
        let prepared = self.ask_at(
            path,
            "textDocument/prepareCallHierarchy",
            line,
            col,
            Value::Null,
            deadline,
        )?;
        let Some(item) = prepared.as_array().and_then(|a| a.first()).cloned() else {
            return Ok(None);
        };
        let target = self.symbol_from_item(index, &item);
        let (method, key) = match dir {
            CallDir::Incoming => ("callHierarchy/incomingCalls", "from"),
            CallDir::Outgoing => ("callHierarchy/outgoingCalls", "to"),
        };
        let answer = self.request(method, json!({"item": item}), deadline)?;
        let mut texts = Texts::new(self);
        let target_file = item_file(&item);
        let mut edges = Vec::new();
        for call in answer.as_array().into_iter().flatten() {
            let Some(other_item) = call.get(key) else {
                continue;
            };
            let other = self.symbol_from_item(index, other_item);
            if scope == UsageScope::Project && self.is_library(index, &other.path) {
                continue;
            }
            // 호출 위치가 있는 파일: Incoming은 부르는 함수 파일, Outgoing은 대상 함수 파일.
            let sites_file = match dir {
                CallDir::Incoming => item_file(other_item),
                CallDir::Outgoing => target_file.clone(),
            };
            let Some(sites_file) = sites_file else {
                continue;
            };
            let locations: Vec<Location> = call
                .get("fromRanges")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|r| location_from_range(&sites_file, r))
                .collect();
            let (name, container) = match dir {
                CallDir::Incoming => (target.name.clone(), other.qualified_name()),
                CallDir::Outgoing => (other.name.clone(), target.qualified_name()),
            };
            let mut sites = self.usages_from(
                index,
                &mut texts,
                &locations,
                &name,
                UsageScope::All,
                Some(container),
            );
            for s in &mut sites {
                s.kind = UsageKind::Call;
            }
            edges.push(CallEdge { other, sites });
        }
        match dir {
            CallDir::Incoming => edges.sort_by(|a, b| {
                a.other
                    .path
                    .cmp(&b.other.path)
                    .then(a.other.line.cmp(&b.other.line))
            }),
            CallDir::Outgoing => edges.sort_by_key(|e| {
                e.sites
                    .first()
                    .map(|s| (s.line, s.col))
                    .unwrap_or((u32::MAX, 0))
            }),
        }
        Ok(Some(Calls { target, dir, edges }))
    }

    // ── 내부: 답 바꾸기 ──

    fn is_library(&self, index: &SymbolIndex, rel: &Path) -> bool {
        rel.is_absolute() || index.is_library(rel)
    }

    /// clangd 위치들 → 4단계 `Usage`. 이름·종류·속한 함수는 그 파일을 파싱해 채운다.
    fn usages_from(
        &self,
        index: &SymbolIndex,
        texts: &mut Texts,
        locations: &[Location],
        name: &str,
        scope: UsageScope,
        container: Option<String>,
    ) -> Vec<Usage> {
        let rules = index.rules();
        let mut by_file: Vec<(PathBuf, Vec<&Location>)> = Vec::new();
        for loc in locations {
            let rel = self.rel(&loc.abs);
            if scope == UsageScope::Project && self.is_library(index, &rel) {
                continue;
            }
            match by_file.iter_mut().find(|(p, _)| *p == rel) {
                Some((_, v)) => v.push(loc),
                None => by_file.push((rel, vec![loc])),
            }
        }
        let mut out = Vec::new();
        for (rel, locs) in by_file {
            let text = texts.get(&self.abs(&rel));
            let lines: Vec<&str> = text
                .as_deref()
                .map_or(Vec::new(), |t| t.split('\n').collect());
            let positions: Vec<(u32, u32)> = locs
                .iter()
                .map(|l| {
                    let line_text = lines.get(l.line as usize - 1).copied().unwrap_or("");
                    (l.line, fix_col(line_text, l.col, name))
                })
                .collect();
            let described = match &text {
                Some(t) => describe_positions(&rel, t, &rules, &positions),
                None => positions.iter().map(|_| (UsageKind::Other, None)).collect(),
            };
            for ((loc, (line, col)), (kind, found_container)) in
                locs.iter().zip(positions).zip(described)
            {
                let len = if loc.end_line == loc.line && loc.end_col > loc.col {
                    loc.end_col - loc.col
                } else {
                    name.len() as u32
                };
                out.push(Usage {
                    path: rel.clone(),
                    line,
                    col,
                    len,
                    kind,
                    sure: true,
                    line_text: lines
                        .get(line as usize - 1)
                        .map(|l| l.trim().to_string())
                        .unwrap_or_default(),
                    container: container.clone().or(found_container),
                });
            }
        }
        out.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then(a.line.cmp(&b.line))
                .then(a.col.cmp(&b.col))
        });
        out.dedup_by(|a, b| a.path == b.path && a.line == b.line && a.col == b.col);
        out
    }

    fn symbol_for_location(
        &self,
        index: &SymbolIndex,
        texts: &mut Texts,
        loc: &Location,
        name_hint: &str,
        engine: Option<&Lookup>,
    ) -> Symbol {
        let rel = self.rel(&loc.abs);
        if let Some(found) = engine.and_then(|l| {
            l.targets
                .iter()
                .chain(l.here.iter())
                .find(|s| s.path == rel && s.line == loc.line && s.col == loc.col)
        }) {
            return found.clone();
        }
        if let Some(found) = index.symbol_at(&rel, loc.line, loc.col) {
            return found;
        }
        let text = texts.get(&self.key(&loc.abs));
        let line_text = text
            .as_deref()
            .and_then(|t| t.split('\n').nth(loc.line as usize - 1))
            .unwrap_or("");
        let name = identifier_in_line(line_text, loc.col).unwrap_or_else(|| name_hint.to_string());
        let (kind, container) = text
            .as_deref()
            .map(|t| {
                describe_positions(&rel, t, &index.rules(), &[(loc.line, loc.col)])
                    .into_iter()
                    .next()
                    .unwrap_or((UsageKind::Other, None))
            })
            .unwrap_or((UsageKind::Other, None));
        let after = line_text
            .get(loc.col as usize + name.len()..)
            .unwrap_or("")
            .trim_start();
        let symbol_kind = engine
            .and_then(|l| l.targets.first().map(|t| t.kind))
            .unwrap_or(if after.starts_with('(') {
                SymbolKind::Function
            } else if container.is_some() {
                SymbolKind::Local
            } else {
                SymbolKind::Variable
            });
        Symbol {
            name,
            scope: if symbol_kind == SymbolKind::Local {
                container
            } else {
                None
            },
            kind: symbol_kind,
            path: rel,
            line: loc.line,
            col: loc.col,
            end_line: loc.line,
            is_definition: kind != UsageKind::Declaration,
            from_macro: false,
        }
    }

    fn symbol_from_item(&self, index: &SymbolIndex, item: &Value) -> Symbol {
        let abs = item_file(item).unwrap_or_default();
        let rel = self.rel(&abs);
        let start = item
            .pointer("/selectionRange/start")
            .or_else(|| item.pointer("/range/start"));
        let line = start
            .and_then(|s| s.get("line"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32
            + 1;
        let col = start
            .and_then(|s| s.get("character"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        if let Some(found) = index.symbol_at(&rel, line, col) {
            return found;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let detail = item.get("detail").and_then(Value::as_str).unwrap_or("");
        let scope = detail
            .rsplit_once("::")
            .map(|(s, _)| s.to_string())
            .filter(|s| !s.is_empty());
        // LSP SymbolKind: 5 클래스, 6 메서드, 9 생성자, 12 함수, 23 구조체.
        let kind = match item.get("kind").and_then(Value::as_u64) {
            Some(6 | 9) => SymbolKind::Method,
            Some(5) => SymbolKind::Class,
            Some(23) => SymbolKind::Struct,
            _ if scope.is_some() => SymbolKind::Method,
            _ => SymbolKind::Function,
        };
        let end_line = item
            .pointer("/range/end/line")
            .and_then(Value::as_u64)
            .map_or(line, |l| l as u32 + 1);
        Symbol {
            name,
            scope,
            kind,
            path: rel,
            line,
            col,
            end_line,
            is_definition: true,
            from_macro: false,
        }
    }
}

fn upgrade(weak: &Weak<Inner>) -> Option<Clangd> {
    weak.upgrade().map(|inner| Clangd { inner })
}

/// 파일 텍스트 (열린 탭이면 clangd에 보낸 텍스트, 아니면 디스크). 한 번의 질문 안에서만 쓰는 캐시.
struct Texts<'a> {
    clangd: &'a Clangd,
    cache: HashMap<PathBuf, Option<Arc<str>>>,
}

impl<'a> Texts<'a> {
    fn new(clangd: &'a Clangd) -> Texts<'a> {
        Texts {
            clangd,
            cache: HashMap::new(),
        }
    }

    fn get(&mut self, abs: &Path) -> Option<Arc<str>> {
        if let Some(t) = self.cache.get(abs) {
            return t.clone();
        }
        let open = self.clangd.state().docs.get(abs).map(|d| d.text.clone());
        let text = open.or_else(|| {
            crate::text::load(abs)
                .ok()
                .map(|d| Arc::from(d.text.as_str()))
        });
        self.cache.insert(abs.to_path_buf(), text.clone());
        text
    }
}

// ───────────────────────────── LSP 틀 ─────────────────────────────

fn encode_message(msg: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(msg).unwrap_or_default();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend(body);
    out
}

/// 메시지 하나. 끝(EOF)이면 Ok(None).
fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse().ok();
        }
    }
    let mut body = vec![0u8; length.unwrap_or(0)];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

// ───────────────────────────── URI·위치 ─────────────────────────────

fn path_to_uri(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        let keep =
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b':');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            decoded.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8(decoded).ok()?;
    if cfg!(windows) {
        let s = if !s.starts_with('/') {
            // file://server/share → \\server\share
            format!("//{s}")
        } else if s.len() >= 3 && s.as_bytes()[2] == b':' {
            // /C:/x → C:/x
            s[1..].to_string()
        } else {
            s
        };
        Some(PathBuf::from(s.replace('/', "\\")))
    } else {
        Some(PathBuf::from(s))
    }
}

fn relativize(root: &Path, abs: &Path) -> PathBuf {
    if let Ok(rel) = abs.strip_prefix(root) {
        return rel.to_path_buf();
    }
    // 대소문자·구분자만 다른 경우 (Windows 드라이브 글자 등).
    let root_key = crate::solution::path_key(root);
    let abs_key = crate::solution::path_key(abs);
    let root_key = root_key.trim_end_matches('/');
    if let Some(rest) = abs_key.strip_prefix(root_key)
        && rest.starts_with('/')
    {
        let n = root.components().count();
        return abs.components().skip(n).collect();
    }
    abs.to_path_buf()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Location {
    abs: PathBuf,
    /// 1부터.
    line: u32,
    /// 0부터, UTF-8 바이트.
    col: u32,
    end_line: u32,
    end_col: u32,
}

fn location_from_range(abs: &Path, range: &Value) -> Option<Location> {
    let n = |p: &str| range.pointer(p).and_then(Value::as_u64).map(|v| v as u32);
    Some(Location {
        abs: abs.to_path_buf(),
        line: n("/start/line")? + 1,
        col: n("/start/character")?,
        end_line: n("/end/line")? + 1,
        end_col: n("/end/character")?,
    })
}

/// `Location`, `Location[]`, `LocationLink[]`, null.
fn parse_locations(v: &Value) -> Vec<Location> {
    let one = |l: &Value| -> Option<Location> {
        let (uri, range) = match l.get("targetUri") {
            Some(u) => (u, l.get("targetSelectionRange")?),
            None => (l.get("uri")?, l.get("range")?),
        };
        location_from_range(&uri_to_path(uri.as_str()?)?, range)
    };
    match v {
        Value::Array(a) => a.iter().filter_map(one).collect(),
        Value::Object(_) => one(v).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn item_file(item: &Value) -> Option<PathBuf> {
    item.get("uri")
        .and_then(Value::as_str)
        .and_then(uri_to_path)
}

/// "12/59" → (12, 59).
fn parse_progress_message(m: &str) -> Option<(u32, u32)> {
    let (a, b) = m.trim().split_once('/')?;
    let done = a.trim().parse().ok()?;
    let total = b
        .trim()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((done, total))
}

/// 진단 중 "'Login.pb.h' file not found" 의 이름들 (정렬, 중복 없음).
fn missing_includes(diagnostics: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = diagnostics
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| d.get("code").and_then(Value::as_str) == Some("pp_file_not_found"))
        .filter_map(|d| {
            let m = d.get("message")?.as_str()?;
            let start = m.find('\'')? + 1;
            let end = start + m[start..].find('\'')?;
            Some(m[start..end].to_string())
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 그 줄 `col`(UTF-8 바이트)에서 시작하는 이름. `~Foo` 같은 소멸자는 `~`를 포함한다.
fn identifier_in_line(line: &str, col: u32) -> Option<String> {
    let bytes = line.as_bytes();
    let start = col as usize;
    if start >= bytes.len() {
        return None;
    }
    let mut end = start;
    if bytes[end] == b'~' {
        end += 1;
    }
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    (end > start).then(|| line[start..end].to_string())
}

/// 커서가 걸친 이름 (줄 1부터).
fn identifier_at(text: &str, line: u32, col: u32) -> Option<String> {
    let l = text.split('\n').nth(line.checked_sub(1)? as usize)?;
    let bytes = l.as_bytes();
    let mut start = (col as usize).min(bytes.len());
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    identifier_in_line(l, start as u32)
}

/// clangd 열이 우리 텍스트와 어긋나면(예: CP949 파일에서 한글이 앞에 있는 줄) 가장 가까운 같은 이름으로 맞춘다.
fn fix_col(line: &str, col: u32, name: &str) -> u32 {
    if name.is_empty()
        || line
            .get(col as usize..)
            .is_some_and(|r| r.starts_with(name))
    {
        return col;
    }
    let bytes = line.as_bytes();
    line.match_indices(name)
        .map(|(i, _)| i)
        .filter(|&i| {
            let before_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let after = i + name.len();
            let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
            before_ok && after_ok
        })
        .min_by_key(|&i| (i as i64 - col as i64).abs())
        .map_or(col, |i| i as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_messages_both_ways() {
        let a = json!({"jsonrpc": "2.0", "id": 1, "result": {"한글": "값"}});
        let b = json!({"jsonrpc": "2.0", "method": "x"});
        let mut bytes = encode_message(&a);
        bytes.extend(b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\n");
        bytes.extend(encode_message(&b));
        let mut reader = io::Cursor::new(bytes);
        assert_eq!(read_message(&mut reader).unwrap(), Some(a));
        assert_eq!(read_message(&mut reader).unwrap(), Some(b));
        assert_eq!(read_message(&mut reader).unwrap(), None);
    }

    #[test]
    #[cfg(not(windows))]
    fn converts_unix_paths_and_uris() {
        let p = Path::new("/Users/me/게임 서버/a+b.cpp");
        let uri = path_to_uri(p);
        assert_eq!(
            uri,
            "file:///Users/me/%EA%B2%8C%EC%9E%84%20%EC%84%9C%EB%B2%84/a%2Bb.cpp"
        );
        assert_eq!(uri_to_path(&uri).unwrap(), p);
        assert_eq!(uri_to_path("file:///a/b%20c").unwrap(), Path::new("/a/b c"));
    }

    #[test]
    #[cfg(windows)]
    fn converts_windows_paths_and_uris() {
        let p = Path::new(r"C:\work\게임 서버\a.cpp");
        let uri = path_to_uri(p);
        assert_eq!(
            uri,
            "file:///C:/work/%EA%B2%8C%EC%9E%84%20%EC%84%9C%EB%B2%84/a.cpp"
        );
        assert_eq!(uri_to_path(&uri).unwrap(), p);
        assert_eq!(
            uri_to_path("file:///c%3A/x/y.h").unwrap(),
            Path::new(r"c:\x\y.h")
        );
        assert_eq!(
            uri_to_path("file://server/share/a.h").unwrap(),
            Path::new(r"\\server\share\a.h")
        );
    }

    #[test]
    fn relativizes_inside_root_only() {
        let root = if cfg!(windows) {
            PathBuf::from(r"C:\w\gs")
        } else {
            PathBuf::from("/w/gs")
        };
        assert_eq!(
            relativize(&root, &root.join("src").join("a.cpp")),
            Path::new("src").join("a.cpp")
        );
        let outside = if cfg!(windows) {
            PathBuf::from(r"C:\w\gs2\a.cpp")
        } else {
            PathBuf::from("/w/gs2/a.cpp")
        };
        assert_eq!(relativize(&root, &outside), outside);
    }

    #[test]
    #[cfg(windows)]
    fn relativizes_ignoring_drive_case() {
        assert_eq!(
            relativize(Path::new(r"C:\w\gs"), Path::new(r"c:\w\GS\src\a.cpp")),
            Path::new(r"src\a.cpp")
        );
    }

    #[test]
    fn parses_versions() {
        assert_eq!(
            parse_version(
                "clangd version 23.1.0 (https://github.com/llvm/llvm-project abc)\nFeatures: x"
            ),
            Some("23.1.0".into())
        );
        assert_eq!(
            parse_version("Apple clangd version 21.0.0 (clang-2100.1.1.101)"),
            Some("21.0.0".into())
        );
        assert_eq!(parse_version("nothing"), None);
    }

    #[test]
    fn parses_certutil_output() {
        let ko = "SHA256의 C:\\x.zip 해시:\r\n23412a240756a162e7b98a282f36aa2a23a88db5ce16a0cbc4fef7253768c810\r\nCertUtil: -hashfile 명령이 성공적으로 완료되었습니다.\r\n";
        assert_eq!(parse_certutil_hash(ko).as_deref(), Some(DOWNLOAD_SHA256));
        // 예전 Windows는 두 자리마다 띄운다.
        let spaced = "SHA256 hash of x:\n23 41 2a 24 07 56 a1 62 e7 b9 8a 28 2f 36 aa 2a 23 a8 8d b5 ce 16 a0 cb c4 fe f7 25 37 68 c8 10\n";
        assert_eq!(
            parse_certutil_hash(spaced).as_deref(),
            Some(DOWNLOAD_SHA256)
        );
    }

    #[test]
    fn parses_locations_and_links() {
        let uri = path_to_uri(&std::env::temp_dir().join("a.cpp"));
        let range =
            json!({"start": {"line": 4, "character": 2}, "end": {"line": 4, "character": 6}});
        let loc = json!({"uri": uri, "range": range});
        let parsed = parse_locations(&loc);
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            (parsed[0].line, parsed[0].col, parsed[0].end_col),
            (5, 2, 6)
        );
        assert_eq!(parse_locations(&json!([loc, loc])).len(), 2);
        let link = json!([{"targetUri": uri, "targetRange": range, "targetSelectionRange": range}]);
        assert_eq!(parse_locations(&link).len(), 1);
        assert!(parse_locations(&Value::Null).is_empty());
    }

    #[test]
    fn parses_progress_and_missing_includes() {
        assert_eq!(parse_progress_message("12/59"), Some((12, 59)));
        assert_eq!(parse_progress_message(" 3/7 (x)"), Some((3, 7)));
        assert_eq!(parse_progress_message("indexing"), None);
        let diags = json!([
            {"code": "pp_file_not_found", "message": "'Login.pb.h' file not found"},
            {"code": "pp_file_not_found", "message": "'Login.pb.h' file not found"},
            {"code": "undeclared_var_use", "message": "use of undeclared identifier 'x'"},
            {"code": "pp_file_not_found", "message": "'a/B.h' file not found"},
        ]);
        assert_eq!(missing_includes(Some(&diags)), vec!["Login.pb.h", "a/B.h"]);
        assert!(missing_includes(None).is_empty());
    }

    #[test]
    fn first_cdb_file_joins_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(first_cdb_file(dir.path()), None);
        let base = dir.path().join("src");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("b.cpp"), "int b;").unwrap();
        std::fs::write(base.join("c.cpp"), "int c;").unwrap();
        // a.pb.cc는 아직 생성되지 않은 파일: 건너뛴다.
        let cdb = json!([
            {"directory": base.to_string_lossy(), "file": "a.pb.cc", "command": "cl a.pb.cc"},
            {"directory": base.to_string_lossy(), "file": "b.cpp", "command": "cl b.cpp"},
            {"directory": base.to_string_lossy(), "file": "c.cpp", "command": "cl c.cpp"},
        ]);
        std::fs::write(dir.path().join("compile_commands.json"), cdb.to_string()).unwrap();
        assert_eq!(first_cdb_file(dir.path()), Some(base.join("b.cpp")));
        std::fs::write(dir.path().join("compile_commands.json"), "[]").unwrap();
        assert_eq!(first_cdb_file(dir.path()), None);
    }

    #[test]
    fn finds_identifiers_and_fixes_columns() {
        assert_eq!(
            identifier_in_line("  player->Update(dt);", 10).as_deref(),
            Some("Update")
        );
        assert_eq!(
            identifier_in_line("Foo::~Foo() {}", 5).as_deref(),
            Some("~Foo")
        );
        assert_eq!(
            identifier_at("a\n  player->Update(dt);", 2, 13).as_deref(),
            Some("Update")
        );
        // 한글 주석 때문에 clangd 열(CP949 바이트)이 우리 열(UTF-8)보다 작게 온 경우.
        let line = "/* 한글 */ Send(x); Send2();";
        let ours = line.find("Send(").unwrap() as u32;
        assert_eq!(fix_col(line, ours - 2, "Send"), ours);
        assert_eq!(fix_col(line, ours, "Send"), ours);
        assert_eq!(fix_col("abc", 1, "zz"), 1);
    }

    #[test]
    fn clangd_args_keep_index_out_of_project() {
        let args = clangd_args(Path::new("/cache/clangd/gs-1234"));
        assert!(args.contains(&"--background-index".to_string()));
        assert!(args.contains(&"--compile-commands-dir=/cache/clangd/gs-1234".to_string()));
        assert!(args.contains(&"--limit-references=0".to_string()));
    }

    // ── 실제 clangd 시험 (clangd가 있을 때: cargo test -p ide-core -- --ignored clangd) ──

    use crate::build::BuildSettings;
    use crate::compdb::{CdbRequest, generate_into};
    use crate::project::Project;
    use crate::symbols::MacroRules;

    struct Live {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        index: SymbolIndex,
        clangd: Clangd,
        events: mpsc::Receiver<ClangdEvent>,
    }

    /// 샘플 복사본 + 대략 컴파일 명령(.vcxproj) + 색인 + clangd.
    fn live_sample() -> Live {
        let binary = find(&ClangdSettings::default()).expect("clangd가 없어요");
        let tmp = tempfile::tempdir().unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server");
        let copy = tmp.path().join("game-server");
        copy_dir(&src, &copy);
        let project = Project::open(&copy).unwrap();
        let root = project.root().to_path_buf();
        let sln = crate::solution::load(&root, Path::new("GameServer.sln")).unwrap();
        let settings = BuildSettings::default();
        // Windows는 Visual Studio가 있으면 MSBuild 명령, 아니면(macOS 등) .vcxproj 대략.
        let vs = crate::build::find_visual_studio().into_iter().next();
        let cdb = generate_into(
            &CdbRequest {
                root: &root,
                solution: Some(&sln),
                vs: vs.as_ref(),
                settings: &settings,
            },
            tmp.path().join("work"),
        )
        .unwrap();
        if cfg!(windows) && vs.is_some() {
            assert_eq!(cdb.source, crate::compdb::CdbSource::MsBuild, "{cdb:?}");
        }
        assert_eq!(cdb.file_count, 5, "{cdb:?}");
        let index = SymbolIndex::new(&project, MacroRules::default());
        index.set_solution(Some(&sln));
        index.build(|_, _| {});
        let (tx, events) = mpsc::channel();
        let tx = Mutex::new(tx);
        let clangd = Clangd::start(
            ClangdConfig {
                binary,
                root: root.clone(),
                cdb,
            },
            move |e| {
                let _ = lock(&tx).send(e);
            },
        )
        .unwrap();
        Live {
            _tmp: tmp,
            root,
            index,
            clangd,
            events,
        }
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let name = e.file_name();
            if name == ".ide" {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                copy_dir(&p, &to.join(&name));
            } else {
                std::fs::copy(&p, to.join(&name)).unwrap();
            }
        }
    }

    fn wait_for(
        events: &mpsc::Receiver<ClangdEvent>,
        what: impl Fn(&ClangdEvent) -> bool,
    ) -> Vec<ClangdEvent> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            if let Ok(e) = events.recv_timeout(Duration::from_millis(100)) {
                let hit = what(&e);
                seen.push(e);
                if hit {
                    return seen;
                }
            }
        }
        panic!("기다린 이벤트가 오지 않음: {seen:?}");
    }

    fn pos_of(text: &str, needle: &str) -> (u32, u32) {
        let at = text.find(needle).unwrap_or_else(|| panic!("{needle} 없음"));
        let line = text[..at].matches('\n').count() as u32 + 1;
        let col = (at - text[..at].rfind('\n').map_or(0, |i| i + 1)) as u32;
        (line, col)
    }

    #[test]
    #[ignore]
    fn clangd_live_sample_navigation() {
        let live = live_sample();
        wait_for(&live.events, |e| *e == ClangdEvent::Ready);
        let handler = Path::new("src/net/PacketHandler.cpp");
        let text = crate::text::load(&live.root.join(handler)).unwrap().text;
        live.clangd.did_change(handler, &text);
        wait_for(
            &live.events,
            |e| matches!(e, ClangdEvent::FileReady { path } if path == handler),
        );
        assert_eq!(live.clangd.file_state(handler), FileState::Ready);
        let deadline = Instant::now() + Duration::from_secs(60);
        while !live.clangd.status().indexed {
            assert!(Instant::now() < deadline, "색인이 끝나지 않음");
            std::thread::sleep(Duration::from_millis(50));
        }

        // `player->Update(deltaTime)`: 지금 엔진은 auto*라 확실하지 않음. clangd는 Player::Update로.
        let (line, col) = pos_of(&text, "Update(deltaTime);\n    }");
        let lookup = live
            .clangd
            .lookup(
                &live.index,
                handler,
                &text,
                line,
                col,
                Duration::from_secs(10),
            )
            .unwrap()
            .unwrap();
        assert!(!lookup.ambiguous);
        let t = &lookup.targets[0];
        assert_eq!(t.path, Path::new("src/game/Player.cpp"), "{lookup:?}");
        assert_eq!(t.qualified_name(), "Player::Update");

        // 참조: Player::Update의 호출이 PacketHandler.cpp에서 확실한 호출로 나온다.
        let usages = live
            .clangd
            .usages(
                &live.index,
                t,
                handler,
                line,
                col,
                UsageScope::Project,
                Duration::from_secs(20),
            )
            .unwrap();
        let call = usages
            .items
            .iter()
            .find(|u| u.path == handler && u.line == line)
            .unwrap_or_else(|| panic!("{usages:?}"));
        assert_eq!(call.kind, UsageKind::Call);
        assert!(call.sure);
        assert_eq!(call.container.as_deref(), Some("PacketHandler::Update"));
        assert_eq!(call.col, col);
        assert_eq!(call.len, "Update".len() as u32);
        assert!(
            usages
                .items
                .iter()
                .any(|u| u.path == Path::new("src/game/Player.h")
                    && u.kind == UsageKind::Declaration)
        );
        assert!(
            usages
                .items
                .iter()
                .any(|u| u.path == Path::new("src/game/Player.cpp")
                    && u.kind == UsageKind::Definition)
        );

        // 정의 위에서 F12 → 선언으로 (Player.cpp 정의 → Player.h).
        let player_cpp = Path::new("src/game/Player.cpp");
        let ptext = crate::text::load(&live.root.join(player_cpp)).unwrap().text;
        let (dl, dc) = pos_of(&ptext, "Update(float deltaTime) {");
        let back = live
            .clangd
            .lookup(
                &live.index,
                player_cpp,
                &ptext,
                dl,
                dc + 1,
                Duration::from_secs(10),
            )
            .unwrap()
            .unwrap();
        assert!(
            back.targets
                .iter()
                .any(|s| s.path == Path::new("src/game/Player.h")),
            "{back:?}"
        );

        // 부르는 곳: PacketHandler::Update. 부르는 대상(PacketHandler::OnLogin): Send, Id, AttachPlayer...
        let incoming = live
            .clangd
            .calls(
                &live.index,
                handler,
                line,
                col,
                CallDir::Incoming,
                UsageScope::Project,
                Duration::from_secs(20),
            )
            .unwrap()
            .unwrap();
        assert_eq!(incoming.target.qualified_name(), "Player::Update");
        let caller = incoming
            .edges
            .iter()
            .find(|e| e.other.qualified_name() == "PacketHandler::Update")
            .unwrap_or_else(|| panic!("{incoming:?}"));
        assert_eq!(caller.sites.len(), 1);
        assert_eq!(caller.sites[0].line, line);
        assert_eq!(caller.sites[0].kind, UsageKind::Call);

        let (ol, oc) = pos_of(&text, "OnLogin(const CS_Login& packet) {");
        let outgoing = live
            .clangd
            .calls(
                &live.index,
                handler,
                ol,
                oc,
                CallDir::Outgoing,
                UsageScope::Project,
                Duration::from_secs(20),
            )
            .unwrap()
            .unwrap();
        let names: Vec<String> = outgoing
            .edges
            .iter()
            .map(|e| e.other.qualified_name())
            .collect();
        assert!(
            names.contains(&"PacketHandler::Send".to_string()),
            "{names:?}"
        );
        assert!(
            names.contains(&"Session::AttachPlayer".to_string()),
            "{names:?}"
        );
        assert!(
            names.iter().all(|n| !n.starts_with("std::")),
            "내 코드만: {names:?}"
        );

        live.clangd.stop();
        assert_eq!(
            live.clangd.lookup(
                &live.index,
                handler,
                &text,
                line,
                col,
                Duration::from_secs(1)
            ),
            Err(AskError::Stopped)
        );
    }

    #[test]
    #[ignore]
    fn clangd_live_restarts_after_kill_and_reports_missing_include() {
        let live = live_sample();
        wait_for(&live.events, |e| *e == ClangdEvent::Ready);
        // 없는 생성 헤더를 include한 편집 (저장 안 함).
        let main = Path::new("src/main.cpp");
        let text = crate::text::load(&live.root.join(main)).unwrap().text;
        let edited = format!("#include \"proto/Login.pb.h\"\n{text}");
        live.clangd.did_change(main, &edited);
        let seen = wait_for(&live.events, |e| {
            matches!(e, ClangdEvent::MissingIncludes { .. })
        });
        assert!(seen.contains(&ClangdEvent::MissingIncludes {
            path: main.to_path_buf(),
            includes: vec!["proto/Login.pb.h".to_string()],
        }));
        live.clangd.did_change(main, &text);
        wait_for(&live.events, |e| {
            *e == ClangdEvent::MissingIncludes {
                path: main.to_path_buf(),
                includes: vec![],
            }
        });

        // 프로세스를 죽이면 다시 뜨고 열린 파일을 다시 보낸다.
        {
            let st = live.clangd.state();
            let p = st.proc.as_ref().unwrap();
            lock(&p.child).kill().unwrap();
        }
        wait_for(&live.events, |e| {
            matches!(
                e,
                ClangdEvent::Crashed {
                    restarting: true,
                    ..
                }
            )
        });
        wait_for(&live.events, |e| *e == ClangdEvent::Ready);
        wait_for(
            &live.events,
            |e| matches!(e, ClangdEvent::FileReady { path } if path == main),
        );
        assert!(live.clangd.status().running);

        // 멈추면 프로세스가 남지 않는다.
        let child = live.clangd.state().proc.as_ref().unwrap().child.clone();
        live.clangd.stop();
        assert!(lock(&child).try_wait().unwrap().is_some());
        assert!(!live.clangd.status().running);
    }

    /// 실제 프로젝트: 화면과 같은 길(컴파일 명령 만들기 → clangd → 참조 찾기)로 clangd 시험 답과 견준다.
    /// 처음 열기와 다시 열기(디스크 색인) 시간도 잰다. 이름은 출력하지 않는다.
    /// `IDE_PERF_ROOT=<폴더> IDE_CLANGD_ANSWERS=<clangd-answers.json> cargo test -p ide-core --release clangd_live_compare -- --ignored --nocapture`
    /// 답 파일은 `tools/spike/lsp_bench.py`가 만든다 (0부터 센 줄·열, 루트 기준 경로).
    #[test]
    #[ignore]
    fn clangd_live_compare_from_env() {
        use std::collections::HashSet;
        let (Ok(root), Ok(answers)) = (
            std::env::var("IDE_PERF_ROOT"),
            std::env::var("IDE_CLANGD_ANSWERS"),
        ) else {
            println!("IDE_PERF_ROOT / IDE_CLANGD_ANSWERS 없음");
            return;
        };
        let answers: Value = serde_json::from_slice(&std::fs::read(answers).unwrap()).unwrap();
        let binary = find(&ClangdSettings::load()).expect("clangd가 없어요");
        let project = Project::open(Path::new(&root)).unwrap();
        let root = project.root().to_path_buf();
        let (rules, _) = MacroRules::load(&project).unwrap();
        let index = SymbolIndex::new(&project, rules);
        let sln = crate::solution::find_solutions(&root)
            .first()
            .map(|s| crate::solution::load(&root, s).unwrap());
        index.set_solution(sln.as_ref());
        index.build(|_, _| {});
        let vs = crate::build::find_visual_studio().into_iter().next();
        let work = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let cdb = generate_into(
            &CdbRequest {
                root: &root,
                solution: sln.as_ref(),
                vs: vs.as_ref(),
                settings: &BuildSettings::default(),
            },
            work.path().join("cdb"),
        )
        .unwrap();
        println!(
            "clangd {}, 컴파일 명령 {:?} 파일 {}개 (못 뽑은 프로젝트 {}), {:.1}초",
            binary.version,
            cdb.source,
            cdb.file_count,
            cdb.failed_projects.len(),
            t.elapsed().as_secs_f64()
        );

        let start = || {
            let (tx, events) = mpsc::channel();
            let tx = Mutex::new(tx);
            let clangd = Clangd::start(
                ClangdConfig {
                    binary: binary.clone(),
                    root: root.clone(),
                    cdb: cdb.clone(),
                },
                move |e| {
                    let _ = lock(&tx).send(e);
                },
            )
            .unwrap();
            (clangd, events)
        };
        // 이벤트 순서와 시간 (파일 이름은 출력하지 않음). 색인이 시작해 끝나거나, 90초 동안 시작하지 않을 때까지.
        let open = |label: &str| {
            let t = Instant::now();
            let (clangd, events) = start();
            let mut timeline: Vec<String> = Vec::new();
            let (mut began, mut last_progress) = (false, None);
            let deadline = t + Duration::from_secs(600);
            loop {
                assert!(Instant::now() < deadline, "색인이 끝나지 않음");
                let e = match events.recv_timeout(Duration::from_millis(50)) {
                    Ok(e) => e,
                    Err(_) if !began && t.elapsed() > Duration::from_secs(90) => break,
                    Err(_) => continue,
                };
                let at = t.elapsed().as_secs_f64();
                match e {
                    ClangdEvent::Indexing { done, total } => {
                        if !began {
                            timeline.push(format!("색인 시작 {at:.2}"));
                        }
                        began = true;
                        last_progress = Some((done, total));
                    }
                    ClangdEvent::Indexed => {
                        timeline.push(format!("색인 끝 {at:.2} {last_progress:?}"));
                        if began {
                            break;
                        }
                    }
                    ClangdEvent::Ready => timeline.push(format!("준비 {at:.2}")),
                    ClangdEvent::FileReady { .. } => timeline.push(format!("파일 준비 {at:.2}")),
                    ClangdEvent::MissingIncludes { includes, .. } => {
                        timeline.push(format!("없는 include {}개 {at:.2}", includes.len()))
                    }
                    ClangdEvent::Crashed { .. } => timeline.push(format!("죽음 {at:.2}")),
                }
            }
            println!("{label}: {}", timeline.join(", "));
            (clangd, events)
        };
        let (first, _events) = open("처음 열기");
        first.stop();
        let (clangd, _events) = open("다시 열기 (디스크 색인)");

        let rel = |s: &str| -> PathBuf { s.split(['\\', '/']).collect() };
        let key = |p: &Path, line: u32| -> (String, u32) {
            (p.to_string_lossy().replace('\\', "/").to_lowercase(), line)
        };
        let (mut same, mut missed, mut extra, mut unsure, mut failed) = (0, 0, 0, 0, 0);
        let (mut engine_missed, mut engine_missed_found) = (0, 0);
        let mut times = Vec::new();
        for m in answers["methods"].as_array().unwrap() {
            let path = rel(m["file"].as_str().unwrap());
            let line = m["line"].as_u64().unwrap() as u32 + 1;
            let col = m["col"].as_u64().unwrap() as u32;
            let text = crate::text::load(&root.join(&path)).unwrap().text;
            let target = index
                .lookup(&path, &text, line, col)
                .and_then(|l| l.here.or_else(|| l.targets.first().cloned()))
                .or_else(|| {
                    clangd
                        .lookup(&index, &path, &text, line, col, Duration::from_secs(30))
                        .ok()
                        .flatten()
                        .and_then(|l| l.targets.first().cloned())
                });
            let Some(target) = target else {
                failed += 1;
                continue;
            };
            let truth: HashSet<(String, u32)> = m["refs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    key(
                        &rel(r[0].as_str().unwrap()),
                        r[1].as_u64().unwrap() as u32 + 1,
                    )
                })
                .filter(|(p, _)| !index.is_library(Path::new(p)))
                .collect();
            let is_ref =
                |u: &&Usage| !matches!(u.kind, UsageKind::Definition | UsageKind::Declaration);
            // 4단계 엔진(화면 기본: 내 코드, 확실한 것)이 놓치는 줄.
            let engine: HashSet<(String, u32)> = index
                .usages_in(&target, UsageScope::Project)
                .items
                .iter()
                .filter(|u| u.sure)
                .filter(is_ref)
                .map(|u| key(&u.path, u.line))
                .collect();
            let t = Instant::now();
            let Ok(usages) = clangd.usages(
                &index,
                &target,
                &path,
                line,
                col,
                UsageScope::Project,
                Duration::from_secs(30),
            ) else {
                failed += 1;
                continue;
            };
            times.push(t.elapsed());
            unsure += usages.items.iter().filter(|u| !u.sure).count();
            // 시험 답의 줄은 종류와 상관없이 나오면 된다 (기반 클래스의 가상 함수 선언은 "선언"으로 나옴).
            // 더 나온 줄은 대상 자신의 선언·정의를 빼고 센다.
            let ours: HashSet<(String, u32)> =
                usages.items.iter().map(|u| key(&u.path, u.line)).collect();
            let ours_refs: HashSet<(String, u32)> = usages
                .items
                .iter()
                .filter(is_ref)
                .map(|u| key(&u.path, u.line))
                .collect();
            same += ours.intersection(&truth).count();
            missed += truth.difference(&ours).count();
            extra += ours_refs.difference(&truth).count();
            // 자세히 (이름이 나옴, 로컬에서만): 놓친 줄이 clangd 날 답에는 있었는지.
            if std::env::var("IDE_COMPARE_DETAIL").is_ok() && truth.difference(&ours).count() > 0 {
                let raw: HashSet<(String, u32)> = clangd
                    .ask_at(
                        &path,
                        "textDocument/references",
                        line,
                        col,
                        json!({"context": {"includeDeclaration": true}}),
                        Instant::now() + Duration::from_secs(30),
                    )
                    .map(|a| parse_locations(&a))
                    .unwrap_or_default()
                    .iter()
                    .map(|l| key(&clangd.rel(&l.abs), l.line))
                    .collect();
                println!("  대상 {} 놓침:", target.qualified_name());
                for k in truth.difference(&ours) {
                    println!("    {}:{} 날 답에 {}", k.0, k.1, raw.contains(k));
                }
            }
            let gap: HashSet<_> = truth.difference(&engine).collect();
            engine_missed += gap.len();
            engine_missed_found += gap.iter().filter(|k| ours.contains(**k)).count();
        }
        clangd.stop();
        times.sort();
        let ms = |d: Option<&Duration>| d.map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        println!(
            "참조 찾기(clangd 연결, 내 코드): 대상 {}개 (못 물은 대상 {failed}), clangd 시험 답과 같은 줄 {same}, 놓친 줄 {missed}, 더 나온 줄 {extra}, 확실하지 않음 {unsure}",
            times.len()
        );
        println!(
            "4단계 엔진이 놓치던 줄 {engine_missed}개 중 {engine_missed_found}개가 나옴. 응답 중간 {:.1}ms, 최대 {:.1}ms",
            ms(times.get(times.len() / 2)),
            ms(times.last())
        );
    }

    /// Windows: 공식 배포본 받기 (약 30MB, 인터넷 필요). 따로 돌린다:
    /// `cargo test -p ide-core -- --ignored clangd_download --test-threads=1`
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn clangd_download_official_release() {
        let tmp = tempfile::tempdir().unwrap();
        // SAFETY: 이 시험은 혼자 돌린다 (위 명령).
        unsafe { std::env::set_var("IDE_APP_DATA_DIR", tmp.path()) };
        let mut last = (0, 0);
        let bin = download(|got, total| last = (got, total)).unwrap();
        assert_eq!(last, (DOWNLOAD_BYTES, DOWNLOAD_BYTES));
        assert_eq!(bin.version, DOWNLOAD_VERSION);
        assert!(bin.path.starts_with(tmp.path()));
        assert_eq!(find(&ClangdSettings::default()).unwrap().path, bin.path);
        // 받은 압축 파일은 지운다.
        assert!(
            !tmp.path()
                .join("clangd-bin")
                .join(format!("clangd-windows-{DOWNLOAD_VERSION}.zip"))
                .exists()
        );
        unsafe { std::env::remove_var("IDE_APP_DATA_DIR") };
    }
}
