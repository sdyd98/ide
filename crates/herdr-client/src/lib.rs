//! herdr 소켓 API용 최소 클라이언트.
//!
//! 프로토콜(herdr 0.9.5, protocol 22에서 확인): 줄 단위 JSON.
//! 요청: `{"id": "...", "method": "agent.list", "params": {}}`.
//! 응답: `{"id": "...", "result": {...}}` 또는 `{"id": "...", "error": {...}}`.
//!
//! 연결 방식:
//! - macOS/Linux: Unix 도메인 소켓. 경로는 `HERDR_SOCKET_PATH`.
//! - Windows: 이름 있는 파이프 `\\.\pipe\<HERDR_SOCKET_PATH>` (herdr 자체 통합 스크립트와 같은 규칙).
//!
//! 연결 대상 찾기 순서 ([`discover`]):
//! 1. 환경변수 `HERDR_SOCKET_PATH` (herdr 안에서 실행했을 때)
//! 2. `herdr status` 출력의 `socket:` 줄. IDE를 Finder/Dock에서 실행하면 PATH에
//!    Homebrew 경로가 없으므로 알려진 설치 경로도 차례로 시도한다.
//! 3. (macOS/Linux) 기본 소켓 파일 `$XDG_CONFIG_HOME/herdr/herdr.sock`, `~/.config/herdr/herdr.sock`
//!
//! 찾기에는 프로세스 실행이 들어갈 수 있으므로, 호출하는 쪽은 찾은 [`Client`]를 재사용하고
//! 연결이 실패했을 때만 다시 찾는다.
//!
//! 요청마다 연결을 새로 연다. 단순하고, herdr가 재시작돼도 그대로 동작한다.
//! 연결을 계속 유지해야 하는 이벤트 구독은 3단계에서 만든다.
//!
//! Windows 한계: 동기 파이프(`std::fs::File`)에는 읽기 타임아웃이 없다. 서버가 응답 없이 멈추면
//! 요청 스레드가 기다린 채로 남는다. 3단계에서 이벤트 구독을 만들 때 overlapped(비동기) 파이프로 바꾼다.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use serde_json::{Value, json};

const SOCKET_ENV: &str = "HERDR_SOCKET_PATH";
const BIN_ENV: &str = "HERDR_BIN_PATH";
#[cfg(unix)]
const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// herdr 서버가 기다리는 곳.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// Unix 도메인 소켓 경로 (macOS/Linux).
    Unix(PathBuf),
    /// Windows 파이프 전체 경로. 예: `\\.\pipe\herdr.sock`.
    Pipe(String),
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Endpoint::Unix(p) => write!(f, "{}", p.display()),
            Endpoint::Pipe(p) => f.write_str(p),
        }
    }
}

impl Endpoint {
    /// herdr가 알려 준 값(환경변수 또는 `herdr status`)을 이 OS에 맞는 연결 대상으로 바꾼다.
    pub fn from_reported(value: &str) -> Self {
        if cfg!(windows) {
            Endpoint::Pipe(pipe_path(value))
        } else {
            Endpoint::Unix(PathBuf::from(value))
        }
    }
}

/// `herdr.sock` -> `\\.\pipe\herdr.sock`. 이미 파이프 전체 경로면 그대로 둔다.
///
/// `\\?\pipe\` 접두어나 대문자(`\\.\PIPE\`)도 전체 경로로 본다. 앞뒤 공백은 지운다.
pub fn pipe_path(name: &str) -> String {
    let name = name.trim();
    let is_full = [r"\\.\pipe\", r"\\?\pipe\"].iter().any(|prefix| {
        name.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    });
    if is_full {
        name.to_string()
    } else {
        format!(r"\\.\pipe\{name}")
    }
}

/// `herdr status` 출력의 `server:` 구역에서 `socket:` 값을 읽는다.
pub fn parse_status_socket(status_output: &str) -> Option<String> {
    let mut in_server = false;
    for line in status_output.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            in_server = line.trim_end() == "server:";
            continue;
        }
        if in_server && let Some(rest) = line.trim().strip_prefix("socket:") {
            let v = rest.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[derive(Debug)]
pub enum Error {
    /// herdr 위치를 못 찾음 (환경변수 없음, `herdr status` 실패 또는 socket 줄 없음).
    NotFound(String),
    Io(std::io::Error),
    /// 서버가 응답 줄 없이 연결을 닫음.
    NoReply,
    Json(serde_json::Error),
    /// 서버가 `error`를 돌려줌.
    Server {
        code: Option<String>,
        message: String,
    },
    /// 응답에 `result`도 `error`도 없거나, `result` 모양이 예상과 다름.
    BadReply(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(why) => write!(f, "herdr를 찾지 못함: {why}"),
            Error::Io(e) => write!(f, "herdr 연결 실패: {e}"),
            Error::NoReply => f.write_str("herdr가 응답 없이 연결을 닫음"),
            Error::Json(e) => write!(f, "herdr 응답이 올바른 JSON이 아님: {e}"),
            Error::Server { code, message } => match code {
                Some(c) => write!(f, "herdr 오류 {c}: {message}"),
                None => write!(f, "herdr 오류: {message}"),
            },
            Error::BadReply(why) => write!(f, "예상과 다른 herdr 응답: {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// `herdr status`를 실행해 볼 후보. 앞에서부터 시도한다.
fn herdr_bin_candidates() -> Vec<PathBuf> {
    let mut bins: Vec<PathBuf> = Vec::new();
    if let Some(b) = non_empty_env(BIN_ENV) {
        bins.push(b.into());
    }
    bins.push("herdr".into());
    if cfg!(unix) {
        bins.push("/opt/homebrew/bin/herdr".into());
        bins.push("/usr/local/bin/herdr".into());
        if let Some(home) = non_empty_env("HOME") {
            bins.push(PathBuf::from(&home).join(".local/bin/herdr"));
            bins.push(PathBuf::from(&home).join(".cargo/bin/herdr"));
        }
    }
    bins
}

/// macOS/Linux 기본 소켓 파일 후보.
fn default_socket_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if cfg!(unix) {
        if let Some(xdg) = non_empty_env("XDG_CONFIG_HOME") {
            paths.push(PathBuf::from(xdg).join("herdr/herdr.sock"));
        }
        if let Some(home) = non_empty_env("HOME") {
            paths.push(PathBuf::from(home).join(".config/herdr/herdr.sock"));
        }
    }
    paths
}

/// `herdr status`를 실행한다. Windows에서는 콘솔 창이 깜빡이지 않게 한다.
fn run_status(bin: &PathBuf) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new(bin);
    cmd.arg("status");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
}

/// herdr 연결 대상을 찾는다. 순서는 모듈 설명 참고.
pub fn discover() -> Result<Endpoint> {
    if let Some(v) = non_empty_env(SOCKET_ENV) {
        return Ok(Endpoint::from_reported(&v));
    }

    let mut tried = Vec::new();
    for bin in herdr_bin_candidates() {
        match run_status(&bin) {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if let Some(socket) = parse_status_socket(&stdout) {
                    return Ok(Endpoint::from_reported(&socket));
                }
                let stderr = String::from_utf8_lossy(&out.stderr);
                tried.push(format!(
                    "`{} status` (종료 코드 {:?})에 소켓 정보 없음: {}",
                    bin.display(),
                    out.status.code(),
                    stderr.trim()
                ));
                // 실행은 됐으니 다른 설치본을 더 찾지 않는다.
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => tried.push(format!("`{} status` 실행 실패: {e}", bin.display())),
        }
    }

    if let Some(path) = default_socket_candidates().into_iter().find(|p| p.exists()) {
        return Ok(Endpoint::Unix(path));
    }

    if tried.is_empty() {
        tried.push("herdr 실행 파일을 찾지 못함".into());
    }
    Err(Error::NotFound(tried.join("; ")))
}

/// herdr가 알려 주는 에이전트 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Idle,
    Working,
    /// 사용자를 기다리는 중(승인이나 답변). 화면에서 가장 눈에 띄게 보여 준다.
    Blocked,
    Done,
    #[serde(other)]
    Unknown,
}

/// `agent.list`의 에이전트 하나. 모르는 필드는 무시해서 herdr가 새 버전이 돼도 읽힌다.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentInfo {
    pub pane_id: String,
    #[serde(default)]
    pub agent: Option<String>,
    pub agent_status: AgentStatus,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub terminal_title_stripped: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub focused: bool,
}

#[derive(Deserialize)]
struct AgentList {
    agents: Vec<AgentInfo>,
}

/// 응답 줄에서 `result`를 꺼낸다. `error`면 [`Error::Server`]로 바꾼다.
pub fn parse_reply(line: &str) -> Result<Value> {
    let mut v: Value = serde_json::from_str(line)?;
    // `"error": null`은 오류가 아니다.
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let code = err.get("code").and_then(Value::as_str).map(str::to_string);
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Err(Error::Server { code, message });
    }
    v.get_mut("result")
        .map(Value::take)
        .ok_or_else(|| Error::BadReply("`result`와 `error` 필드가 모두 없음".into()))
}

/// `agent.list`의 `result`를 읽는다.
pub fn parse_agent_list(result: Value) -> Result<Vec<AgentInfo>> {
    let list: AgentList =
        serde_json::from_value(result).map_err(|e| Error::BadReply(format!("agent.list: {e}")))?;
    Ok(list.agents)
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn connect(endpoint: &Endpoint) -> Result<Box<dyn Stream>> {
    connect_with_read_timeout(endpoint, IO_TIMEOUT_OR_NONE)
}

#[cfg(unix)]
const IO_TIMEOUT_OR_NONE: Option<std::time::Duration> = Some(IO_TIMEOUT);
#[cfg(not(unix))]
const IO_TIMEOUT_OR_NONE: Option<std::time::Duration> = None;

/// 읽기 제한 시간을 정해 연결한다 (Unix만. Windows 동기 파이프는 제한 시간이 없다).
fn connect_with_read_timeout(
    endpoint: &Endpoint,
    read_timeout: Option<std::time::Duration>,
) -> Result<Box<dyn Stream>> {
    let _ = &read_timeout;
    match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let s = std::os::unix::net::UnixStream::connect(path)?;
            s.set_read_timeout(read_timeout)?;
            s.set_write_timeout(Some(IO_TIMEOUT))?;
            Ok(Box::new(s))
        }
        #[cfg(windows)]
        Endpoint::Pipe(path) => {
            // 클라이언트 쪽에서는 이름 있는 파이프를 파일처럼 연다.
            // 다른 클라이언트와 순간적으로 겹치면 ERROR_PIPE_BUSY(231)가 나므로 잠깐 기다렸다 다시 연다.
            const ERROR_PIPE_BUSY: i32 = 231;
            const TRIES: u32 = 5;
            let mut attempt = 1;
            loop {
                match std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path)
                {
                    Ok(f) => return Ok(Box::new(f)),
                    Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < TRIES => {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        attempt += 1;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        #[allow(unreachable_patterns)]
        other => Err(Error::NotFound(format!("{other}는 이 OS에서 쓸 수 없음"))),
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// herdr 연결 대상 하나에 묶인 클라이언트.
#[derive(Debug, Clone)]
pub struct Client {
    endpoint: Endpoint,
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Self {
        Self { endpoint }
    }

    /// [`discover`]로 연결 대상을 찾는다.
    pub fn discover() -> Result<Self> {
        discover().map(Self::new)
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// 요청 하나를 보내고 `result`를 돌려준다.
    pub fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = format!("ide:{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
        let mut line =
            serde_json::to_string(&json!({ "id": id, "method": method, "params": params }))?;
        line.push('\n');

        let mut stream = connect(&self.endpoint)?;
        stream.write_all(line.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut reply = String::new();
        if reader.read_line(&mut reply)? == 0 {
            return Err(Error::NoReply);
        }
        parse_reply(reply.trim_end())
    }

    pub fn list_agents(&self) -> Result<Vec<AgentInfo>> {
        parse_agent_list(self.request("agent.list", json!({}))?)
    }

    /// 에이전트에 한 줄 지시를 보낸다 (herdr `agent.prompt`). `blocked`면 herdr가 거절한다.
    /// 줄바꿈이 들어 있으면 터미널 입력창에서 중간에 제출될 수 있으므로 한 줄로 바꿔 보낸다.
    pub fn prompt(&self, pane_id: &str, text: &str) -> Result<()> {
        let one_line = text.replace(['\r', '\n'], " ");
        self.request(
            "agent.prompt",
            json!({ "target": pane_id, "text": one_line }),
        )?;
        Ok(())
    }

    /// herdr 화면에서 그 에이전트 패인으로 이동 (`agent.focus`).
    pub fn focus(&self, pane_id: &str) -> Result<()> {
        self.request("agent.focus", json!({ "target": pane_id }))?;
        Ok(())
    }

    /// 이벤트 구독 연결을 연다. 첫 줄(구독 시작 응답)은 여기서 읽고 확인한다.
    fn subscribe(
        &self,
        subscriptions: Value,
        read_timeout: Option<std::time::Duration>,
    ) -> Result<BufReader<Box<dyn Stream>>> {
        let id = format!("ide:{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
        let mut line = serde_json::to_string(&json!({
            "id": id,
            "method": "events.subscribe",
            "params": { "subscriptions": subscriptions },
        }))?;
        line.push('\n');
        let mut stream = connect_with_read_timeout(&self.endpoint, read_timeout)?;
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut reply = String::new();
        // 구독 시작 응답은 바로 온다. (읽기 제한 시간 안에 안 오면 연결 실패로 본다.)
        loop {
            match reader.read_line(&mut reply) {
                Ok(0) => return Err(Error::NoReply),
                Ok(_) => break,
                Err(e) if is_timeout(&e) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        parse_reply(reply.trim_end())?;
        Ok(reader)
    }
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

impl AgentStatus {
    /// 지금 지시를 보내도 되는 상태 (idle 또는 done).
    pub fn is_ready(self) -> bool {
        matches!(self, AgentStatus::Idle | AgentStatus::Done)
    }
}

/// 에이전트 상태 감시 (docs/stage3-contract.md 3-1). 바뀔 때마다 전체 목록을 넘긴다. drop하면 멈춘다.
///
/// herdr 이벤트(`pane.agent_status_changed` 등)는 "목록을 다시 읽을 때"라는 신호로만 쓰고,
/// 실제 상태는 `agent.list`로 다시 읽는다 (herdr 상태 값이 가끔 늦거나 틀리기 때문).
/// 이벤트가 끊겨도 [`FALLBACK_REFRESH`]마다 한 번 다시 읽는다.
///
/// 스레드 두 개: 이벤트 구독 스레드와 주기적으로 다시 읽는 스레드.
/// Windows 동기 파이프는 읽기 제한 시간이 없어서, 구독 스레드는 다음 이벤트가 올 때까지 멈춰 있다가 끝난다.
pub struct AgentWatcher {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// 이벤트가 없어도 이 간격마다 목록을 다시 읽는다.
pub const FALLBACK_REFRESH: std::time::Duration = std::time::Duration::from_secs(10);
/// 구독 연결의 읽기 제한 시간 (멈춤 신호를 확인하는 간격).
const WATCH_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);
/// 연결이 안 될 때 다시 시도하는 간격.
const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

type OnChange = dyn Fn(std::result::Result<Vec<AgentInfo>, String>) + Send + Sync;

/// 두 스레드가 같이 쓰는 상태: 마지막으로 넘긴 목록 (같으면 다시 넘기지 않음).
struct WatchShared {
    on_change: Box<OnChange>,
    last: std::sync::Mutex<Option<std::result::Result<Vec<AgentInfo>, String>>>,
    /// 고정 연결 대상 (테스트용). None이면 매번 [`discover`].
    endpoint: Option<Endpoint>,
}

impl WatchShared {
    fn client(&self) -> Result<Client> {
        match &self.endpoint {
            Some(e) => Ok(Client::new(e.clone())),
            None => Client::discover(),
        }
    }

    /// 목록을 다시 읽어서 바뀌었으면 넘긴다. 읽은 목록을 돌려준다.
    fn refresh(&self) -> Option<Vec<AgentInfo>> {
        let result = self
            .client()
            .and_then(|c| c.list_agents())
            .map_err(|e| e.to_string());
        let agents = result.as_ref().ok().cloned();
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        if last.as_ref() != Some(&result) {
            *last = Some(result.clone());
            drop(last);
            (self.on_change)(result);
        }
        agents
    }
}

impl AgentWatcher {
    /// `on_change`는 감시 스레드에서 불린다. 연결이 끊기면 다시 찾아 붙는다.
    pub fn start(
        on_change: impl Fn(std::result::Result<Vec<AgentInfo>, String>) + Send + Sync + 'static,
    ) -> AgentWatcher {
        Self::start_inner(None, on_change)
    }

    /// 연결 대상을 고정해서 시작한다.
    pub fn start_at(
        endpoint: Endpoint,
        on_change: impl Fn(std::result::Result<Vec<AgentInfo>, String>) + Send + Sync + 'static,
    ) -> AgentWatcher {
        Self::start_inner(Some(endpoint), on_change)
    }

    fn start_inner(
        endpoint: Option<Endpoint>,
        on_change: impl Fn(std::result::Result<Vec<AgentInfo>, String>) + Send + Sync + 'static,
    ) -> AgentWatcher {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(WatchShared {
            on_change: Box::new(on_change),
            last: std::sync::Mutex::new(None),
            endpoint,
        });

        // 주기적으로 다시 읽는 스레드.
        {
            let stop = stop.clone();
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("herdr-agent-poll".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        shared.refresh();
                        sleep_unless_stopped(&stop, FALLBACK_REFRESH);
                    }
                })
                .expect("감시 스레드를 만들지 못함");
        }

        // 이벤트 구독 스레드.
        {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("herdr-agent-events".into())
                .spawn(move || watch_events(&shared, &stop))
                .expect("감시 스레드를 만들지 못함");
        }

        AgentWatcher { stop }
    }
}

impl Drop for AgentWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn sleep_unless_stopped(stop: &std::sync::atomic::AtomicBool, total: std::time::Duration) {
    let step = std::time::Duration::from_millis(100);
    let mut waited = std::time::Duration::ZERO;
    while waited < total && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(step);
        waited += step;
    }
}

/// 구독할 이벤트: 패인이 생기고 사라지고 에이전트가 잡히는 것 + 패인마다 상태 변화.
fn subscriptions_for(agents: &[AgentInfo]) -> Value {
    let mut subs = vec![
        json!({ "type": "pane.created" }),
        json!({ "type": "pane.closed" }),
        json!({ "type": "pane.agent_detected" }),
    ];
    for a in agents {
        subs.push(json!({ "type": "pane.agent_status_changed", "pane_id": a.pane_id }));
    }
    Value::Array(subs)
}

/// 이벤트 한 줄이 패인 구성(생김·사라짐·에이전트 잡힘)을 바꾸는가. 그러면 구독을 다시 만든다.
fn changes_pane_set(event_line: &str) -> bool {
    serde_json::from_str::<Value>(event_line)
        .ok()
        .and_then(|v| v.get("event").and_then(Value::as_str).map(str::to_owned))
        .is_some_and(|e| {
            matches!(
                e.as_str(),
                "pane.created" | "pane.closed" | "pane.agent_detected"
            )
        })
}

fn watch_events(shared: &WatchShared, stop: &std::sync::atomic::AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let Some(agents) = shared.refresh() else {
            sleep_unless_stopped(stop, RETRY_DELAY);
            continue;
        };
        let reader = shared
            .client()
            .and_then(|c| c.subscribe(subscriptions_for(&agents), Some(WATCH_READ_TIMEOUT)));
        let mut reader = match reader {
            Ok(r) => r,
            Err(_) => {
                sleep_unless_stopped(stop, RETRY_DELAY);
                continue;
            }
        };
        let mut line = String::new();
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break, // herdr가 연결을 닫음: 다시 붙는다.
                Ok(_) => {
                    if changes_pane_set(&line) {
                        // 바깥 반복에서 목록을 다시 읽고 새 패인 구성으로 다시 구독한다.
                        break;
                    }
                    shared.refresh();
                }
                Err(e) if is_timeout(&e) => continue,
                Err(_) => break,
            }
        }
        sleep_unless_stopped(stop, std::time::Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT_LIST: &str = include_str!("../../../fixtures/herdr/agent_list.json");
    const STATUS: &str = include_str!("../../../fixtures/herdr/status.txt");

    #[test]
    fn parses_agent_list_fixture() {
        let result = parse_reply(AGENT_LIST).unwrap();
        let agents = parse_agent_list(result).unwrap();
        assert_eq!(agents.len(), 3);
        assert_eq!(agents[0].pane_id, "w1:p1");
        assert_eq!(agents[0].agent.as_deref(), Some("claude"));
        assert_eq!(agents[0].agent_status, AgentStatus::Working);
        assert_eq!(agents[1].agent_status, AgentStatus::Blocked);
        // 이 클라이언트가 아직 모르는 상태 값이 와도 읽기가 깨지면 안 된다.
        assert_eq!(agents[2].agent_status, AgentStatus::Unknown);
        assert!(agents[2].cwd.is_none());
    }

    #[test]
    fn server_error_becomes_error() {
        let e = parse_reply(
            r#"{"id":"x","error":{"code":"agent_not_found","message":"no such agent"}}"#,
        )
        .unwrap_err();
        match e {
            Error::Server { code, message } => {
                assert_eq!(code.as_deref(), Some("agent_not_found"));
                assert_eq!(message, "no such agent");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn reply_without_result_is_rejected() {
        assert!(matches!(
            parse_reply(r#"{"id":"x"}"#),
            Err(Error::BadReply(_))
        ));
    }

    #[test]
    fn reads_socket_from_status_output() {
        assert_eq!(
            parse_status_socket(STATUS).as_deref(),
            Some("/home/dev/.config/herdr/herdr.sock")
        );
    }

    #[test]
    fn status_without_server_socket_gives_none() {
        assert_eq!(parse_status_socket("client:\n  version: 0.9.5\n"), None);
        // `server:`가 아닌 구역의 `socket:`은 무시한다.
        assert_eq!(parse_status_socket("client:\n  socket: /tmp/x\n"), None);
    }

    #[test]
    fn windows_pipe_path() {
        assert_eq!(pipe_path("herdr.sock"), r"\\.\pipe\herdr.sock");
        assert_eq!(pipe_path(" herdr.sock "), r"\\.\pipe\herdr.sock");
        assert_eq!(pipe_path(r"\\.\pipe\herdr.sock"), r"\\.\pipe\herdr.sock");
        assert_eq!(pipe_path(r"\\.\PIPE\herdr.sock"), r"\\.\PIPE\herdr.sock");
        assert_eq!(pipe_path(r"\\?\pipe\herdr.sock"), r"\\?\pipe\herdr.sock");
        // 여러 바이트 문자(한글)가 와도 접두어 검사가 깨지지 않아야 한다.
        assert_eq!(pipe_path("허드르"), r"\\.\pipe\허드르");
    }

    #[test]
    fn null_error_with_result_is_success() {
        let v = parse_reply(r#"{"id":"x","error":null,"result":{"agents":[]}}"#).unwrap();
        assert!(parse_agent_list(v).unwrap().is_empty());
    }

    /// 임시 Unix 소켓 서버로 실제 송수신(줄 단위 프레이밍, 응답 없는 종료, 오류 응답)을 검사한다.
    #[cfg(unix)]
    mod round_trip {
        use super::*;
        use std::os::unix::net::UnixListener;
        use std::sync::atomic::AtomicU32;
        use std::thread::JoinHandle;

        static SEQ: AtomicU32 = AtomicU32::new(0);

        /// 요청 한 줄을 받고 `reply`를 돌려주는 서버를 띄운다. `reply`가 None이면 응답 없이 닫는다.
        /// 서버 스레드는 받은 요청 줄을 돌려준다.
        fn serve_once(reply: Option<&'static str>) -> (Client, JoinHandle<String>) {
            let path = std::env::temp_dir().join(format!(
                "herdr-client-test-{}-{}.sock",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_file(&path);
            let listener = UnixListener::bind(&path).unwrap();
            let cleanup = path.clone();
            let handle = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut req = String::new();
                reader.read_line(&mut req).unwrap();
                if let Some(r) = reply {
                    let mut s = reader.into_inner();
                    s.write_all(r.as_bytes()).unwrap();
                    s.write_all(b"\n").unwrap();
                }
                let _ = std::fs::remove_file(cleanup);
                req
            });
            (Client::new(Endpoint::Unix(path)), handle)
        }

        #[test]
        fn request_and_reply() {
            let (client, server) = serve_once(Some(AGENT_LIST.trim_end()));
            assert_eq!(client.list_agents().unwrap().len(), 3);
            let req: Value = serde_json::from_str(server.join().unwrap().trim_end()).unwrap();
            assert_eq!(req["method"], "agent.list");
            assert!(req["id"].as_str().unwrap().starts_with("ide:"));
        }

        #[test]
        fn closed_without_reply() {
            let (client, server) = serve_once(None);
            assert!(matches!(client.list_agents(), Err(Error::NoReply)));
            server.join().unwrap();
        }

        #[test]
        fn server_error_reply() {
            let (client, server) = serve_once(Some(
                r#"{"id":"x","error":{"code":"boom","message":"failed"}}"#,
            ));
            assert!(matches!(client.list_agents(), Err(Error::Server { .. })));
            server.join().unwrap();
        }
    }

    /// 연결을 여러 번 받는 가짜 herdr 서버로 보내기·이동·상태 감시를 검사한다.
    #[cfg(unix)]
    mod fake_herdr {
        use super::*;
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::sync::atomic::AtomicU32;
        use std::sync::{Arc, Mutex, mpsc};
        use std::time::Duration;

        static SEQ: AtomicU32 = AtomicU32::new(0);

        #[derive(Default)]
        struct State {
            /// agent.list에 돌려줄 에이전트들.
            agents: Vec<Value>,
            /// 받은 요청들 (method, params).
            requests: Vec<(String, Value)>,
            /// 열려 있는 구독 연결들.
            subscribers: Vec<UnixStream>,
        }

        struct Fake {
            endpoint: Endpoint,
            state: Arc<Mutex<State>>,
        }

        fn agent(pane: &str, status: &str) -> Value {
            json!({ "pane_id": pane, "agent": "claude", "agent_status": status, "cwd": "/home/dev/game-server" })
        }

        fn start() -> Fake {
            let path = std::env::temp_dir().join(format!(
                "herdr-fake-{}-{}.sock",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_file(&path);
            let listener = UnixListener::bind(&path).unwrap();
            let state = Arc::new(Mutex::new(State::default()));
            let st = state.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    let st = st.clone();
                    std::thread::spawn(move || {
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let req: Value = serde_json::from_str(line.trim_end()).unwrap();
                        let id = req["id"].clone();
                        let method = req["method"].as_str().unwrap_or("").to_string();
                        let mut s = st.lock().unwrap();
                        s.requests.push((method.clone(), req["params"].clone()));
                        let mut out = stream;
                        let reply = match method.as_str() {
                            "agent.list" => json!({ "id": id, "result": { "agents": s.agents } }),
                            "events.subscribe" => {
                                json!({ "id": id, "result": { "type": "subscription_started" } })
                            }
                            _ => json!({ "id": id, "result": { "type": "ok" } }),
                        };
                        out.write_all(format!("{reply}\n").as_bytes()).unwrap();
                        if method == "events.subscribe" {
                            s.subscribers.push(out);
                        }
                    });
                }
            });
            Fake {
                endpoint: Endpoint::Unix(path),
                state,
            }
        }

        impl Fake {
            fn push_event(&self, event: &str, data: Value) {
                let mut s = self.state.lock().unwrap();
                let line = format!("{}\n", json!({ "event": event, "data": data }));
                s.subscribers
                    .retain_mut(|sub| sub.write_all(line.as_bytes()).is_ok());
            }

            fn subscribe_requests(&self) -> Vec<Value> {
                let s = self.state.lock().unwrap();
                s.requests
                    .iter()
                    .filter(|(m, _)| m == "events.subscribe")
                    .map(|(_, p)| p.clone())
                    .collect()
            }

            fn wait_until(&self, what: impl Fn(&State) -> bool) {
                for _ in 0..100 {
                    if what(&self.state.lock().unwrap()) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                panic!("가짜 서버에서 기다리던 일이 일어나지 않음");
            }
        }

        type Seen = std::result::Result<Vec<AgentInfo>, String>;

        fn next_list(rx: &mpsc::Receiver<Seen>) -> Vec<AgentInfo> {
            rx.recv_timeout(Duration::from_secs(5))
                .expect("목록이 오지 않음")
                .expect("목록 대신 오류가 옴")
        }

        #[test]
        fn prompt_sends_one_line_and_focus_targets_pane() {
            let fake = start();
            let client = Client::new(fake.endpoint.clone());
            client.prompt("w1:p1", "첫 줄\n둘째 줄").unwrap();
            client.focus("w1:p1").unwrap();
            let s = fake.state.lock().unwrap();
            assert_eq!(s.requests[0].0, "agent.prompt");
            assert_eq!(s.requests[0].1["target"], "w1:p1");
            assert_eq!(s.requests[0].1["text"], "첫 줄 둘째 줄");
            assert_eq!(s.requests[1].0, "agent.focus");
            assert_eq!(s.requests[1].1["target"], "w1:p1");
        }

        #[test]
        fn watcher_reports_initial_list_and_status_changes() {
            let fake = start();
            fake.state.lock().unwrap().agents = vec![agent("w1:p1", "working")];
            let (tx, rx) = mpsc::channel();
            let watcher = AgentWatcher::start_at(fake.endpoint.clone(), move |r| {
                let _ = tx.send(r);
            });

            let first = next_list(&rx);
            assert_eq!(first[0].agent_status, AgentStatus::Working);
            fake.wait_until(|s| !s.subscribers.is_empty());
            // 그 패인의 상태 변화를 구독했다.
            let subs = fake.subscribe_requests();
            assert!(
                subs[0]["subscriptions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| {
                        v["type"] == "pane.agent_status_changed" && v["pane_id"] == "w1:p1"
                    })
            );

            // 상태가 바뀌고 이벤트가 오면 새 목록이 온다.
            fake.state.lock().unwrap().agents = vec![agent("w1:p1", "idle")];
            fake.push_event(
                "pane.agent_status_changed",
                json!({ "pane_id": "w1:p1", "workspace_id": "w1", "agent_status": "idle" }),
            );
            let second = next_list(&rx);
            assert!(second[0].agent_status.is_ready());
            drop(watcher);
        }

        #[test]
        fn watcher_resubscribes_when_a_pane_appears() {
            let fake = start();
            fake.state.lock().unwrap().agents = vec![agent("w1:p1", "idle")];
            let (tx, rx) = mpsc::channel();
            let _watcher = AgentWatcher::start_at(fake.endpoint.clone(), move |r| {
                let _ = tx.send(r);
            });
            next_list(&rx);
            fake.wait_until(|s| !s.subscribers.is_empty());

            fake.state.lock().unwrap().agents =
                vec![agent("w1:p1", "idle"), agent("w2:p1", "working")];
            fake.push_event("pane.created", json!({ "pane": { "pane_id": "w2:p1" } }));
            let list = next_list(&rx);
            assert_eq!(list.len(), 2);
            // 새 패인까지 넣어 다시 구독했다.
            fake.wait_until(|s| {
                s.requests
                    .iter()
                    .filter(|(m, _)| m == "events.subscribe")
                    .any(|(_, p)| p.to_string().contains("w2:p1"))
            });
        }

        #[test]
        fn watcher_reports_error_when_herdr_is_gone() {
            let gone = Endpoint::Unix(std::env::temp_dir().join("herdr-없는-소켓.sock"));
            let (tx, rx) = mpsc::channel();
            let _watcher = AgentWatcher::start_at(gone, move |r| {
                let _ = tx.send(r);
            });
            let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(first.is_err());
        }
    }
}
