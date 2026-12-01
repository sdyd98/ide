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
    match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let s = std::os::unix::net::UnixStream::connect(path)?;
            s.set_read_timeout(Some(IO_TIMEOUT))?;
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
    pub fn prompt(&self, pane_id: &str, text: &str) -> Result<()> {
        let _ = (pane_id, text);
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    /// herdr 화면에서 그 에이전트 패인으로 이동 (`agent.focus`).
    pub fn focus(&self, pane_id: &str) -> Result<()> {
        let _ = pane_id;
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }
}

impl AgentStatus {
    /// 지금 지시를 보내도 되는 상태 (idle 또는 done).
    pub fn is_ready(self) -> bool {
        matches!(self, AgentStatus::Idle | AgentStatus::Done)
    }
}

/// 에이전트 상태 감시. 바뀔 때마다 전체 목록을 넘긴다. drop하면 멈춘다. (docs/stage3-contract.md 3-1)
pub struct AgentWatcher {
    _private: (),
}

impl AgentWatcher {
    /// `on_change`는 감시 스레드에서 불린다. 연결이 끊기면 다시 찾아 붙는다.
    pub fn start(
        on_change: impl Fn(std::result::Result<Vec<AgentInfo>, String>) + Send + 'static,
    ) -> AgentWatcher {
        let _ = on_change;
        todo!("3단계: Claude 구현 중 (stage3-engine)")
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
}
