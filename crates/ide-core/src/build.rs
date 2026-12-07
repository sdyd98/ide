use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::solution::{Solution, SolutionProject};

pub const SETTINGS_FILE: &str = ".ide/build.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VsInstall {
    pub name: String,
    pub version: String,
    pub path: PathBuf,
    pub msbuild: PathBuf,
    pub toolsets: Vec<String>,
    pub prerelease: bool,
}

impl VsInstall {
    pub fn has_toolset(&self, toolset: &str) -> bool {
        self.toolsets
            .iter()
            .any(|have| have.eq_ignore_ascii_case(toolset))
    }
}

pub fn find_visual_studio() -> Vec<VsInstall> {
    let Some(vswhere) = vswhere_path() else {
        return Vec::new();
    };
    let mut command = Command::new(vswhere);
    command
        .args([
            "-all",
            "-prerelease",
            "-products",
            "*",
            "-format",
            "json",
            "-utf8",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut command);
    let Ok(output) = command.output() else {
        return Vec::new();
    };
    installs_from_json(&decode_bytes(&output.stdout))
}

#[cfg(windows)]
fn vswhere_path() -> Option<PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|dir| {
            PathBuf::from(dir)
                .join("Microsoft Visual Studio")
                .join("Installer")
                .join("vswhere.exe")
        })
        .find(|p| p.is_file())
}

#[cfg(not(windows))]
fn vswhere_path() -> Option<PathBuf> {
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VswhereEntry {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    installation_version: String,
    installation_path: PathBuf,
    #[serde(default)]
    is_prerelease: bool,
}

fn installs_from_json(json: &str) -> Vec<VsInstall> {
    let Ok(entries) = serde_json::from_str::<Vec<VswhereEntry>>(json) else {
        return Vec::new();
    };
    let mut installs: Vec<VsInstall> = entries
        .into_iter()
        .filter_map(|e| {
            let bin = e
                .installation_path
                .join("MSBuild")
                .join("Current")
                .join("Bin");
            let msbuild = [
                bin.join("amd64").join("MSBuild.exe"),
                bin.join("MSBuild.exe"),
            ]
            .into_iter()
            .find(|p| p.is_file())?;
            Some(VsInstall {
                name: e.display_name,
                version: e.installation_version,
                toolsets: installed_toolsets(&e.installation_path),
                path: e.installation_path,
                msbuild,
                prerelease: e.is_prerelease,
            })
        })
        .collect();
    installs.sort_by_key(|i| std::cmp::Reverse(version_key(&i.version)));
    installs
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

fn installed_toolsets(install: &Path) -> Vec<String> {
    let vc = install.join("MSBuild").join("Microsoft").join("VC");
    let mut found: Vec<String> = std::fs::read_dir(&vc)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|ver| {
            std::fs::read_dir(
                ver.path()
                    .join("Platforms")
                    .join("x64")
                    .join("PlatformToolsets"),
            )
            .into_iter()
            .flatten()
            .flatten()
            .filter(|t| t.path().join("Toolset.props").is_file())
            .map(|t| t.file_name().to_string_lossy().into_owned())
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolsetNeeds {
    by_configuration: Vec<(String, Vec<String>)>,
}

impl ToolsetNeeds {
    pub fn read(root: &Path, solution: &Solution) -> ToolsetNeeds {
        let projects: Vec<(&SolutionProject, String)> = solution
            .projects
            .iter()
            .filter(|p| p.loaded)
            .filter_map(|p| Some((p, crate::text::load(&root.join(&p.path)).ok()?.text)))
            .collect();
        let by_configuration = solution
            .configurations
            .iter()
            .map(|configuration| {
                let mut found: Vec<String> = projects
                    .iter()
                    .filter_map(|(p, xml)| {
                        toolset_in_project(xml, &p.configuration_for(configuration))
                    })
                    .collect();
                found.sort();
                found.dedup();
                (configuration.clone(), found)
            })
            .collect();
        ToolsetNeeds { by_configuration }
    }

    pub fn for_configuration(&self, configuration: &str) -> &[String] {
        self.by_configuration
            .iter()
            .find(|(c, _)| c.eq_ignore_ascii_case(configuration))
            .map(|(_, toolsets)| toolsets.as_slice())
            .unwrap_or_default()
    }
}

pub(crate) fn project_toolset(project: &Path, configuration: &str) -> Option<String> {
    toolset_in_project(&crate::text::load(project).ok()?.text, configuration)
}

fn toolset_in_project(xml: &str, configuration: &str) -> Option<String> {
    use crate::compdb::{blocks, condition_matches};
    use crate::solution::attribute;
    let mut found = None;
    for (group_head, group) in blocks(xml, "PropertyGroup") {
        if !condition_matches(attribute(group_head, "Condition").as_deref(), configuration) {
            continue;
        }
        for (head, value) in blocks(group, "PlatformToolset") {
            if condition_matches(attribute(head, "Condition").as_deref(), configuration) {
                let value = value.trim();
                found = (!value.is_empty() && !value.contains("$(")).then(|| value.to_string());
            }
        }
    }
    found
}

pub fn missing_toolsets(required: &[String], vs: &VsInstall) -> Vec<String> {
    required
        .iter()
        .filter(|t| !vs.has_toolset(t))
        .cloned()
        .collect()
}

pub(crate) fn element_values(xml: &str, name: &str) -> Vec<String> {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        rest = &rest[i + open.len()..];
        if !rest.starts_with('>') && !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        if rest[..gt].ends_with('/') {
            rest = &rest[gt + 1..];
            continue;
        }
        let body = &rest[gt + 1..];
        let Some(end) = body.find(&close) else { break };
        out.push(body[..end].trim().to_string());
        rest = &body[end..];
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildSettings {
    pub solution: Option<PathBuf>,
    pub configuration: Option<String>,
    pub toolset_override: Option<String>,
    pub extra_args: Vec<String>,
}

impl BuildSettings {
    pub fn load(root: &Path) -> io::Result<BuildSettings> {
        match std::fs::read(root.join(SETTINGS_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BuildSettings::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        let path = root.join(SETTINGS_FILE);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(path, json + "\n")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildAction {
    Build,
    Rebuild,
    Clean,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRequest {
    pub solution: PathBuf,
    pub configuration: String,
    pub action: BuildAction,
    pub project: Option<String>,
    pub toolset_override: Option<String>,
    pub extra_args: Vec<String>,
}

pub fn project_target(project: &SolutionProject) -> String {
    project
        .solution_folder
        .iter()
        .chain(std::iter::once(&project.name))
        .map(|part| {
            part.chars()
                .map(|c| {
                    if matches!(c, '.' | '%' | '$' | '@' | ';' | '\'') {
                        '_'
                    } else {
                        c
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\\")
}

pub fn msbuild_command(vs: &VsInstall, root: &Path, req: &BuildRequest) -> Vec<OsString> {
    let _ = root;
    let mut args: Vec<OsString> = vec![
        vs.msbuild.clone().into_os_string(),
        windows_path(&req.solution).into(),
        "/nologo".into(),
        "/m".into(),
        "/nodeReuse:false".into(),
        "/v:minimal".into(),
    ];
    let (configuration, platform) = match req.configuration.split_once('|') {
        Some((c, p)) => (c, Some(p)),
        None => (req.configuration.as_str(), None),
    };
    args.push(format!("/p:Configuration={configuration}").into());
    if let Some(platform) = platform {
        args.push(format!("/p:Platform={platform}").into());
    }
    let suffix = match req.action {
        BuildAction::Build => None,
        BuildAction::Rebuild => Some("Rebuild"),
        BuildAction::Clean => Some("Clean"),
    };
    match (&req.project, suffix) {
        (Some(project), Some(s)) => args.push(format!("/t:{project}:{s}").into()),
        (Some(project), None) => args.push(format!("/t:{project}").into()),
        (None, Some(s)) => args.push(format!("/t:{s}").into()),
        (None, None) => {}
    }
    if let Some(toolset) = &req.toolset_override {
        args.push(format!("/p:PlatformToolset={toolset}").into());
    }
    args.extend(req.extra_args.iter().map(OsString::from));
    args
}

pub(crate) fn windows_path(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: Option<String>,
    pub message: String,
    pub path: Option<PathBuf>,
    pub line: Option<u32>,
    pub col: Option<u32>,
    pub project: Option<String>,
}

const SEVERITY_WORDS: &[(&str, Severity)] = &[
    ("fatal error", Severity::Error),
    ("심각한 오류", Severity::Error),
    ("error", Severity::Error),
    ("오류", Severity::Error),
    ("warning", Severity::Warning),
    ("경고", Severity::Warning),
    ("note", Severity::Note),
    ("참고", Severity::Note),
];

const SOURCE_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "cxx", "c++", "h", "hh", "hpp", "hxx", "inl", "ipp", "ixx", "rc", "idl",
    "props", "targets", "vcxproj", "sln", "cmake", "txt",
];

pub fn parse_line(line: &str, root: &Path) -> Option<Diagnostic> {
    let line = line.trim_end_matches(['\r', '\n']);
    let (body, project) = split_project(line.trim());
    let (location, severity, code, message) = split_severity(body)?;
    let (path, line_no, col) = parse_location(location.trim(), root);
    Some(Diagnostic {
        severity,
        code,
        message: message.trim().to_string(),
        path,
        line: line_no,
        col,
        project,
    })
}

fn split_project(line: &str) -> (&str, Option<String>) {
    if let Some(stripped) = line.strip_suffix(']')
        && let Some(open) = stripped.rfind(" [")
    {
        let inside = &stripped[open + 2..];
        let lower = inside.to_ascii_lowercase();
        if [
            ".vcxproj",
            ".vcxitems",
            ".csproj",
            ".proj",
            ".sln",
            ".targets",
        ]
        .iter()
        .any(|ext| lower.ends_with(ext))
        {
            let name = file_name_of(inside);
            let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
            return (stripped[..open].trim_end(), Some(stem.to_string()));
        }
    }
    (line, None)
}

fn split_severity(body: &str) -> Option<(&str, Severity, Option<String>, &str)> {
    let mut starts = vec![0usize];
    let mut search = 0;
    while let Some(i) = body[search..].find(": ") {
        starts.push(search + i + 2);
        search += i + 2;
    }
    for start in starts {
        let rest = &body[start..];
        for (word, severity) in SEVERITY_WORDS {
            let Some(after) = strip_prefix_ignore_case(rest, word) else {
                continue;
            };
            let (code, message) = if let Some(msg) = after.strip_prefix(':') {
                (None, msg)
            } else if let Some(after_space) = after.strip_prefix(' ') {
                let token_end = after_space.find(':')?;
                let token = after_space[..token_end].trim();
                if token.is_empty()
                    || !token.chars().all(|c| c.is_ascii_alphanumeric())
                    || !token.chars().any(|c| c.is_ascii_digit())
                {
                    continue;
                }
                (Some(token.to_string()), &after_space[token_end + 1..])
            } else {
                continue;
            };
            let location = body[..start].trim_end().trim_end_matches(':').trim_end();
            return Some((location, *severity, code, message));
        }
    }
    None
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn parse_location(location: &str, root: &Path) -> (Option<PathBuf>, Option<u32>, Option<u32>) {
    if location.is_empty() {
        return (None, None, None);
    }
    if let Some(stripped) = location.strip_suffix(')')
        && let Some(open) = stripped.rfind('(')
    {
        let nums: Vec<Option<u32>> = stripped[open + 1..]
            .split(',')
            .map(|n| n.trim().parse().ok())
            .collect();
        if !nums.is_empty() && nums.iter().all(Option::is_some) {
            let file = stripped[..open].trim();
            return (
                Some(relativize(file, root)),
                nums.first().copied().flatten(),
                nums.get(1).copied().flatten(),
            );
        }
    }
    let parts: Vec<&str> = location.rsplitn(3, ':').collect();
    let numeric = |s: &str| s.parse::<u32>().ok();
    match parts.as_slice() {
        [c, l, file] if numeric(c).is_some() && numeric(l).is_some() && !file.is_empty() => {
            return (Some(relativize(file, root)), numeric(l), numeric(c));
        }
        [l, file] | [l, file, _] if numeric(l).is_some() && !file.is_empty() => {
            let file = location.rsplit_once(':').map(|(f, _)| f).unwrap_or(file);
            return (Some(relativize(file, root)), numeric(l), None);
        }
        _ => {}
    }
    let name = file_name_of(location);
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if SOURCE_EXTENSIONS.contains(&ext.as_str()) {
        (Some(relativize(location, root)), None, None)
    } else {
        (None, None, None)
    }
}

fn file_name_of(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn relativize(file: &str, root: &Path) -> PathBuf {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_lowercase();
    let root_str = root.to_string_lossy();
    let root_norm = norm(&root_str);
    let file_unified = file.replace('\\', "/");
    let file_norm = file_unified.to_lowercase();
    if !root_norm.is_empty()
        && file_norm.len() > root_norm.len()
        && file_norm.starts_with(&root_norm)
        && file_norm.as_bytes()[root_norm.len()] == b'/'
    {
        let rest = &file_unified[root_norm.len() + 1..];
        return rest.split('/').filter(|s| !s.is_empty()).collect();
    }
    PathBuf::from(file)
}

#[derive(Debug)]
pub struct OutputParser {
    root: PathBuf,
    pending: Option<(Option<PathBuf>, Option<u32>, Option<u32>)>,
}

impl OutputParser {
    pub fn new(root: &Path) -> OutputParser {
        OutputParser {
            root: root.to_path_buf(),
            pending: None,
        }
    }

    pub fn push(&mut self, line: &str) -> Option<Diagnostic> {
        let trimmed = line.trim();
        if let Some((path, l, c)) = self.pending.take()
            && !trimmed.is_empty()
            && parse_line(trimmed, &self.root).is_none()
        {
            return Some(Diagnostic {
                severity: Severity::Note,
                code: None,
                message: split_project(trimmed).0.to_string(),
                path,
                line: l,
                col: c,
                project: split_project(trimmed).1,
            });
        }
        if let Some(d) = parse_line(trimmed, &self.root) {
            return Some(d);
        }
        if line.starts_with(' ')
            && let Some(location) = trimmed.strip_suffix(':')
        {
            let (path, l, c) = parse_location(location, &self.root);
            if path.is_some() && l.is_some() {
                self.pending = Some((path, l, c));
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildEvent {
    Line(String),
    Diagnostic(Diagnostic),
    Finished(BuildOutcome),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildOutcome {
    pub success: bool,
    pub cancelled: bool,
    pub exit_code: Option<i32>,
    pub errors: usize,
    pub warnings: usize,
    pub duration: Duration,
}

#[derive(Debug, Clone)]
pub struct BuildHandle {
    pid: u32,
    running: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

impl BuildHandle {
    pub fn cancel(&self) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        kill_tree(self.pid);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    let mut command = Command::new("taskkill");
    command
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut command);
    let _ = command.status();
}

#[cfg(not(windows))]
fn kill_tree(pid: u32) {
    let _ = Command::new("kill")
        .args(["-TERM", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(windows)]
pub(crate) fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_window(_command: &mut Command) {}

pub fn start(
    root: &Path,
    command: Vec<OsString>,
    mut on_event: impl FnMut(BuildEvent) + Send + 'static,
) -> io::Result<BuildHandle> {
    let Some((program, args)) = command.split_first() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "빈 명령"));
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let started = Instant::now();
    let mut child = cmd.spawn()?;
    let handle = BuildHandle {
        pid: child.id(),
        running: Arc::new(AtomicBool::new(true)),
        cancelled: Arc::new(AtomicBool::new(false)),
    };

    let (tx, rx) = mpsc::channel::<String>();
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|stream| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = decode_bytes(&buf);
                        if tx
                            .send(text.trim_end_matches(['\r', '\n']).to_string())
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        })
    })
    .collect();
    drop(tx);

    let root = root.to_path_buf();
    let worker = handle.clone();
    std::thread::spawn(move || {
        let mut parser = OutputParser::new(&root);
        let mut seen: HashSet<Diagnostic> = HashSet::new();
        let (mut errors, mut warnings) = (0, 0);
        for line in rx {
            if let Some(d) = parser.push(&line)
                && seen.insert(d.clone())
            {
                match d.severity {
                    Severity::Error => errors += 1,
                    Severity::Warning => warnings += 1,
                    Severity::Note => {}
                }
                on_event(BuildEvent::Line(line));
                on_event(BuildEvent::Diagnostic(d));
                continue;
            }
            on_event(BuildEvent::Line(line));
        }
        for r in readers {
            let _ = r.join();
        }
        let status = child.wait().ok();
        let cancelled = worker.cancelled.load(Ordering::SeqCst);
        let exit_code = status.and_then(|s| s.code());
        let success = !cancelled && status.is_some_and(|s| s.success()) && errors == 0;
        worker.running.store(false, Ordering::SeqCst);
        on_event(BuildEvent::Finished(BuildOutcome {
            success,
            cancelled,
            exit_code,
            errors,
            warnings,
            duration: started.elapsed(),
        }));
    });
    Ok(handle)
}

pub(crate) fn decode_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.trim_start_matches('\u{feff}').to_string(),
        Err(_) => encoding_rs::EUC_KR
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(r"C:\work\gs")
    }

    fn fixture(name: &str) -> String {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/build-logs")
            .join(name);
        String::from_utf8(std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn parses_msvc_korean_error_with_project() {
        let d = parse_line(
            r"C:\work\gs\src\main.cpp(15,10): error C4430: 형식 지정자가 없습니다. int로 가정합니다. [C:\work\gs\GameServer.vcxproj]",
            &root(),
        )
        .unwrap();
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(d.code.as_deref(), Some("C4430"));
        assert_eq!(d.path, Some(PathBuf::from("src").join("main.cpp")));
        assert_eq!((d.line, d.col), (Some(15), Some(10)));
        assert_eq!(d.project.as_deref(), Some("GameServer"));
        assert_eq!(d.message, "형식 지정자가 없습니다. int로 가정합니다.");
    }

    #[test]
    fn parses_other_msvc_shapes() {
        let r = root();
        let d = parse_line(
            r"C:\Program Files\Microsoft Visual Studio\18\Insiders\MSBuild\Microsoft\VC\v180\Microsoft.CppBuild.targets(473,5): error MSB8020: 도구를 찾을 수 없습니다. [C:\work\gs\GameServer.vcxproj]",
            &r,
        )
        .unwrap();
        assert_eq!(d.code.as_deref(), Some("MSB8020"));
        assert!(
            d.path
                .unwrap()
                .to_string_lossy()
                .ends_with("Microsoft.CppBuild.targets")
        );
        let d = parse_line(
            r"C:\work\gs\src\a.cpp(7): warning C4244: conversion from 'double' to 'int'",
            &r,
        )
        .unwrap();
        assert_eq!(
            (d.severity, d.line, d.col),
            (Severity::Warning, Some(7), None)
        );
        let d = parse_line(
            r"src\a.cpp(3,1,3,9): error C2065: 'x': undeclared identifier",
            &r,
        )
        .unwrap();
        assert_eq!((d.line, d.col), (Some(3), Some(1)));
        assert_eq!(d.message, "'x': undeclared identifier");
        let d = parse_line(
            r"C:\work\gs\src\a.cpp : fatal error C1083: 포함 파일을 열 수 없습니다. 'x.h'",
            &r,
        )
        .unwrap();
        assert_eq!(d.path, Some(PathBuf::from("src").join("a.cpp")));
        assert_eq!(d.line, None);
        let d = parse_line(r"LINK : fatal error LNK1104: 'x.lib' 파일을 열 수 없습니다. [C:\work\gs\GameServer.vcxproj]", &r).unwrap();
        assert_eq!(
            (d.severity, d.code.as_deref(), d.path.as_ref()),
            (Severity::Error, Some("LNK1104"), None)
        );
        let d = parse_line(r#"Session.obj : error LNK2019: "void __cdecl f(void)" 외부 기호를 확인할 수 없습니다."#, &r).unwrap();
        assert_eq!(d.code.as_deref(), Some("LNK2019"));
        assert_eq!(d.path, None);
        let d = parse_line("MSBUILD : error MSB1009: 프로젝트 파일이 없습니다.", &r).unwrap();
        assert_eq!(d.code.as_deref(), Some("MSB1009"));
        let d = parse_line(
            r"src\a.cpp(2): 오류 C2065: 'y': 선언되지 않은 식별자입니다.",
            &r,
        )
        .unwrap();
        assert_eq!(d.severity, Severity::Error);
        let d = parse_line(
            r"src\a.cpp(2): 경고 C4101: 'z': 참조되지 않은 지역 변수입니다.",
            &r,
        )
        .unwrap();
        assert_eq!(d.severity, Severity::Warning);
        let d = parse_line(r"src\a.h(12,7): note: 'X' 선언을 참조하십시오.", &r).unwrap();
        assert_eq!((d.severity, d.code), (Severity::Note, None));
    }

    #[test]
    fn parses_gcc_and_clang() {
        let r = PathBuf::from("/home/build/gs");
        let d = parse_line(
            "/home/build/gs/src/net/Session.cpp:42:15: error: 'foo' was not declared in this scope",
            &r,
        )
        .unwrap();
        assert_eq!(d.path, Some(PathBuf::from("src/net/Session.cpp")));
        assert_eq!((d.line, d.col), (Some(42), Some(15)));
        assert_eq!(d.message, "'foo' was not declared in this scope");
        let d = parse_line(
            "src/a.cpp:3: warning: unused variable 'x' [-Wunused-variable]",
            &r,
        )
        .unwrap();
        assert_eq!(
            (d.severity, d.line, d.col),
            (Severity::Warning, Some(3), None)
        );
        let d = parse_line("src/a.h:9:1: note: declared here", &r).unwrap();
        assert_eq!(d.severity, Severity::Note);
        let d = parse_line("/usr/bin/ld: error: undefined reference to 'Foo()'", &r);
        assert!(d.is_some_and(|d| d.severity == Severity::Error));
    }

    #[test]
    fn ignores_ordinary_output() {
        let r = root();
        for line in [
            "  main.cpp",
            "  (소스 파일 'src/main.cpp'을(를) 컴파일하는 중)",
            "  GameServer.vcxproj -> C:\\work\\gs\\x64\\Debug\\GameServer.exe",
            "Build succeeded.",
            "    0 Warning(s)",
            "    0 Error(s)",
            "  코드를 생성하고 있습니다...",
            "",
            "  'Session::handler_' error handling note",
        ] {
            assert_eq!(parse_line(line, &r), None, "{line}");
        }
    }

    #[test]
    fn reads_real_msbuild_logs() {
        let r = root();
        let missing = fixture("msbuild-ko-v143-missing.log");
        let diags: Vec<Diagnostic> = missing.lines().filter_map(|l| parse_line(l, &r)).collect();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code.as_deref(), Some("MSB8020"));
        assert_eq!(diags[0].project.as_deref(), Some("GameServer"));

        let log = fixture("msbuild-ko-v145.log");
        let mut parser = OutputParser::new(&r);
        let mut seen = HashSet::new();
        let mut errors = 0;
        let mut notes_with_message = 0;
        for line in log.lines() {
            if let Some(d) = parser.push(line)
                && seen.insert(d.clone())
            {
                match d.severity {
                    Severity::Error => {
                        errors += 1;
                        assert!(d.path.is_some() && d.line.is_some(), "{d:?}");
                    }
                    Severity::Note => {
                        assert!(!d.message.is_empty());
                        notes_with_message += 1;
                    }
                    Severity::Warning => {}
                }
            }
        }
        assert!(errors >= 5, "errors={errors}");
        assert!(seen.iter().any(|d| d.code.as_deref() == Some("C4819")
            && d.path == Some(PathBuf::from("src").join("main.cpp"))
            && d.line == Some(1)));
        assert!(notes_with_message >= 1);
        assert!(
            seen.iter()
                .any(|d| d.severity == Severity::Note && d.message.contains("선언을 참조하십시오"))
        );
    }

    #[test]
    fn builds_msbuild_command() {
        let vs = VsInstall {
            name: "VS".into(),
            version: "18.0".into(),
            path: PathBuf::from(r"C:\VS"),
            msbuild: PathBuf::from(r"C:\VS\MSBuild\Current\Bin\amd64\MSBuild.exe"),
            toolsets: vec!["v145".into()],
            prerelease: true,
        };
        let req = BuildRequest {
            solution: PathBuf::from("sub/Game.sln"),
            configuration: "Release|x64".into(),
            action: BuildAction::Build,
            project: None,
            toolset_override: None,
            extra_args: vec![],
        };
        let s = |v: Vec<OsString>| -> Vec<String> {
            v.into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            s(msbuild_command(&vs, &root(), &req))[1..],
            [
                r"sub\Game.sln",
                "/nologo",
                "/m",
                "/nodeReuse:false",
                "/v:minimal",
                "/p:Configuration=Release",
                "/p:Platform=x64"
            ]
        );
        let req2 = BuildRequest {
            action: BuildAction::Rebuild,
            project: Some(r"Libs\Core_Net".into()),
            toolset_override: Some("v145".into()),
            extra_args: vec!["/p:ExternalCompilerOptions=/utf-8".into()],
            ..req.clone()
        };
        let args = s(msbuild_command(&vs, &root(), &req2));
        assert!(args.contains(&r"/t:Libs\Core_Net:Rebuild".to_string()));
        assert!(args.contains(&"/p:PlatformToolset=v145".to_string()));
        assert_eq!(args.last().unwrap(), "/p:ExternalCompilerOptions=/utf-8");
        let clean = BuildRequest {
            action: BuildAction::Clean,
            ..req
        };
        assert!(s(msbuild_command(&vs, &root(), &clean)).contains(&"/t:Clean".to_string()));

        let project = SolutionProject {
            name: "Core.Net".into(),
            path: PathBuf::from("Libs/Core/Core.vcxproj"),
            solution_folder: vec!["Libs".into()],
            items: vec![],
            loaded: true,
            configuration_map: Vec::new(),
        };
        assert_eq!(project_target(&project), r"Libs\Core_Net");
    }

    #[test]
    fn toolsets_required_and_missing() {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server");
        let solution = crate::solution::load(&sample, Path::new("GameServer.sln")).unwrap();
        let needs = ToolsetNeeds::read(&sample, &solution);
        let required = needs.for_configuration("release|X64").to_vec();
        assert_eq!(required, vec!["v143"]);
        assert!(needs.for_configuration("Profile|x64").is_empty());
        let vs = VsInstall {
            name: String::new(),
            version: String::new(),
            path: PathBuf::new(),
            msbuild: PathBuf::new(),
            toolsets: vec!["v145".into()],
            prerelease: false,
        };
        assert_eq!(missing_toolsets(&required, &vs), vec!["v143"]);
        let vs2 = VsInstall {
            toolsets: vec!["V143".into(), "v145".into()],
            ..vs
        };
        assert!(missing_toolsets(&required, &vs2).is_empty());
        assert_eq!(
            element_values(
                "<PlatformToolsetVersion>1</PlatformToolsetVersion><PlatformToolset Condition=\"x\">v145</PlatformToolset><PlatformToolset/>",
                "PlatformToolset"
            ),
            vec!["v145"]
        );
    }

    #[test]
    fn reads_toolset_of_selected_configuration_only() {
        let xml = r#"<Project>
  <PropertyGroup Label="Globals"><PlatformToolset>v140</PlatformToolset></PropertyGroup>
  <PropertyGroup Condition="'$(Configuration)|$(Platform)'=='UnityRelease|Win32'" Label="Configuration">
    <PlatformToolset>v141</PlatformToolset>
  </PropertyGroup>
  <PropertyGroup Condition="'$(Configuration)|$(Platform)'=='UnityRelease|x64'" Label="Configuration">
    <PlatformToolset>v142</PlatformToolset>
  </PropertyGroup>
  <PropertyGroup Condition="'$(Configuration)|$(Platform)'=='Tool|x64'" Label="Configuration">
    <PlatformToolset>$(DefaultPlatformToolset)</PlatformToolset>
  </PropertyGroup>
  <PropertyGroup>
    <PlatformToolset Condition="'$(Configuration)'=='Old'">v120</PlatformToolset>
  </PropertyGroup>
</Project>"#;
        assert_eq!(
            toolset_in_project(xml, "UnityRelease|x64").as_deref(),
            Some("v142")
        );
        assert_eq!(
            toolset_in_project(xml, "UnityRelease|Win32").as_deref(),
            Some("v141")
        );
        assert_eq!(
            toolset_in_project(xml, "UnityRelease|x86").as_deref(),
            Some("v141")
        );
        assert_eq!(toolset_in_project(xml, "Tool|x64"), None);
        assert_eq!(toolset_in_project(xml, "Old|x64").as_deref(), Some("v120"));
        assert_eq!(
            toolset_in_project(xml, "Debug|x64").as_deref(),
            Some("v140")
        );

        let joined = r#"<Project>
  <PropertyGroup Condition="'$(Configuration)'=='UnityRelease' and '$(Platform)'=='x64'">
    <PlatformToolset>v142</PlatformToolset>
  </PropertyGroup>
  <PropertyGroup Condition="'$(Configuration)'=='UnityRelease' and '$(Platform)'=='Win32'">
    <PlatformToolset>v141</PlatformToolset>
  </PropertyGroup>
</Project>"#;
        assert_eq!(
            toolset_in_project(joined, "UnityRelease|x64").as_deref(),
            Some("v142")
        );
        assert_eq!(
            toolset_in_project(joined, "UnityRelease|Win32").as_deref(),
            Some("v141")
        );
        assert_eq!(toolset_in_project(joined, "Debug|x64"), None);

        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("Core.vcxproj"), xml).unwrap();
        let solution = Solution {
            path: PathBuf::from("Server.sln"),
            name: "Server".into(),
            projects: vec![SolutionProject {
                name: "Core".into(),
                path: PathBuf::from("Core.vcxproj"),
                solution_folder: Vec::new(),
                items: Vec::new(),
                loaded: true,
                configuration_map: vec![
                    ("UnityRelease|x64".into(), "UnityRelease|x64".into()),
                    ("UnityRelease|x86".into(), "UnityRelease|Win32".into()),
                ],
            }],
            configurations: vec!["UnityRelease|x64".into(), "UnityRelease|x86".into()],
        };
        let needs = ToolsetNeeds::read(tmp.path(), &solution);
        assert_eq!(needs.for_configuration("UnityRelease|x64"), ["v142"]);
        assert_eq!(needs.for_configuration("UnityRelease|x86"), ["v141"]);
        let vs2019 = VsInstall {
            name: String::new(),
            version: String::new(),
            path: PathBuf::new(),
            msbuild: PathBuf::new(),
            toolsets: vec!["v142".into()],
            prerelease: false,
        };
        assert!(missing_toolsets(needs.for_configuration("UnityRelease|x64"), &vs2019).is_empty());
        assert_eq!(
            missing_toolsets(needs.for_configuration("UnityRelease|x86"), &vs2019),
            ["v141"]
        );
    }

    #[test]
    fn reads_vswhere_json_with_fake_install() {
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("VS18");
        let bin = install.join("MSBuild/Current/Bin/amd64");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("MSBuild.exe"), "").unwrap();
        for t in ["v145", "ClangCL"] {
            let d = install
                .join("MSBuild/Microsoft/VC/v180/Platforms/x64/PlatformToolsets")
                .join(t);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("Toolset.props"), "").unwrap();
        }
        std::fs::create_dir_all(
            install.join("MSBuild/Microsoft/VC/v180/Platforms/x64/PlatformToolsets/v143"),
        )
        .unwrap();
        let editor_only = dir.path().join("VS17");
        std::fs::create_dir_all(&editor_only).unwrap();
        let json = serde_json::json!([
            {"displayName": "Visual Studio Community 2022", "installationVersion": "17.14.1", "installationPath": editor_only, "isPrerelease": false},
            {"displayName": "Visual Studio Community 2026", "installationVersion": "18.0.11111.16", "installationPath": install, "isPrerelease": true}
        ])
        .to_string();
        let installs = installs_from_json(&json);
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0].name, "Visual Studio Community 2026");
        assert!(installs[0].prerelease);
        assert_eq!(installs[0].toolsets, vec!["ClangCL", "v145"]);
        assert!(installs[0].msbuild.ends_with("amd64/MSBuild.exe"));
        assert!(installs_from_json("not json").is_empty());
    }

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            BuildSettings::load(dir.path()).unwrap(),
            BuildSettings::default()
        );
        let s = BuildSettings {
            solution: Some(PathBuf::from("Game.sln")),
            configuration: Some("Debug|x64".into()),
            toolset_override: Some("v145".into()),
            extra_args: vec!["/p:X=1".into()],
        };
        s.save(dir.path()).unwrap();
        assert_eq!(BuildSettings::load(dir.path()).unwrap(), s);
        std::fs::write(
            dir.path().join(SETTINGS_FILE),
            r#"{"configuration":"Release|x64","future":1}"#,
        )
        .unwrap();
        assert_eq!(
            BuildSettings::load(dir.path())
                .unwrap()
                .configuration
                .as_deref(),
            Some("Release|x64")
        );
    }

    fn run_collect(command: Vec<OsString>) -> Vec<BuildEvent> {
        let (tx, rx) = mpsc::channel();
        let dir = tempfile::tempdir().unwrap();
        start(dir.path(), command, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        let mut events = Vec::new();
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(20)) {
            let done = matches!(e, BuildEvent::Finished(_));
            events.push(e);
            if done {
                break;
            }
        }
        events
    }

    fn shell(script: &str) -> Vec<OsString> {
        if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), script.into()]
        } else {
            vec!["sh".into(), "-c".into(), script.into()]
        }
    }

    #[test]
    fn runs_command_and_collects_diagnostics() {
        let script = if cfg!(windows) {
            "echo src\\a.cpp(3,1): error C2065: 'x': undeclared&& echo src\\a.cpp(3,1): error C2065: 'x': undeclared&& echo src\\a.cpp(4): warning C4101: 'y': unused&& echo done&& exit /b 1"
        } else {
            "echo \"src/a.cpp(3,1): error C2065: 'x': undeclared\"; echo \"src/a.cpp(3,1): error C2065: 'x': undeclared\" 1>&2; echo \"src/a.cpp(4): warning C4101: 'y': unused\"; echo done; exit 1"
        };
        let events = run_collect(shell(script));
        let lines = events
            .iter()
            .filter(|e| matches!(e, BuildEvent::Line(_)))
            .count();
        assert_eq!(lines, 4);
        let diags: Vec<&Diagnostic> = events
            .iter()
            .filter_map(|e| match e {
                BuildEvent::Diagnostic(d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(diags.len(), 2, "같은 오류는 한 번만");
        let Some(BuildEvent::Finished(outcome)) = events.last() else {
            panic!("Finished 없음: {events:?}");
        };
        assert_eq!((outcome.errors, outcome.warnings), (1, 1));
        assert!(!outcome.success && !outcome.cancelled);
        assert_eq!(outcome.exit_code, Some(1));
    }

    #[test]
    fn successful_command_is_success() {
        let events = run_collect(shell("echo hello"));
        let Some(BuildEvent::Finished(outcome)) = events.last() else {
            panic!("{events:?}");
        };
        assert!(outcome.success);
        assert_eq!(events[0], BuildEvent::Line("hello".into()));
    }

    #[test]
    fn cancel_stops_child_processes() {
        let script = if cfg!(windows) {
            "ping -n 30 127.0.0.1 >nul"
        } else {
            "sleep 30 & sleep 30; wait"
        };
        let (tx, rx) = mpsc::channel();
        let dir = tempfile::tempdir().unwrap();
        let handle = start(dir.path(), shell(script), move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        assert!(handle.is_running());
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        handle.cancel();
        let outcome = loop {
            match rx
                .recv_timeout(Duration::from_secs(10))
                .expect("멈춘 뒤 Finished가 와야 한다")
            {
                BuildEvent::Finished(o) => break o,
                _ => continue,
            }
        };
        assert!(outcome.cancelled && !outcome.success);
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert!(!handle.is_running());
    }

    #[test]
    #[ignore]
    fn real_build_from_env() {
        let Ok(root) = std::env::var("IDE_BUILD_ROOT") else {
            println!("IDE_BUILD_ROOT 없음");
            return;
        };
        let root = PathBuf::from(root);
        let t = Instant::now();
        let installs = find_visual_studio();
        println!("Visual Studio {}개 ({:?})", installs.len(), t.elapsed());
        for vs in &installs {
            println!(
                "  {} {} 미리보기={} 도구 집합={:?}",
                vs.name, vs.version, vs.prerelease, vs.toolsets
            );
        }
        let Some(vs) = installs.first() else { return };
        let sln = crate::solution::find_solutions(&root)
            .into_iter()
            .next()
            .unwrap();
        let solution = crate::solution::load(&root, &sln).unwrap();
        let configuration = solution
            .configurations
            .first()
            .cloned()
            .unwrap_or_else(|| "Debug|x64".into());
        let required = ToolsetNeeds::read(&root, &solution)
            .for_configuration(&configuration)
            .to_vec();
        let missing = missing_toolsets(&required, vs);
        println!("프로젝트 도구 집합 {required:?}, 없는 것 {missing:?}");
        let toolset_override = (!missing.is_empty())
            .then(|| {
                vs.toolsets
                    .iter()
                    .rev()
                    .find(|t| t.starts_with('v'))
                    .cloned()
            })
            .flatten();
        let req = BuildRequest {
            solution: sln,
            configuration,
            action: BuildAction::Rebuild,
            project: None,
            toolset_override,
            extra_args: std::env::var("IDE_BUILD_ARGS")
                .map(|a| a.split_whitespace().map(String::from).collect())
                .unwrap_or_default(),
        };
        let command = msbuild_command(vs, &root, &req);
        println!("명령: {:?}", command.iter().skip(1).collect::<Vec<_>>());
        let (tx, rx) = mpsc::channel();
        start(&root, command, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        let mut lines = 0;
        for e in rx {
            match e {
                BuildEvent::Line(_) => lines += 1,
                BuildEvent::Diagnostic(d) => {
                    if d.severity == Severity::Error {
                        println!(
                            "  {:?} {:?}({:?},{:?}) {:?}",
                            d.code, d.path, d.line, d.col, d.project
                        );
                    }
                }
                BuildEvent::Finished(o) => {
                    println!("끝: {o:?}, 출력 {lines}줄");
                    break;
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn decodes_cp949_output() {
        let events = run_collect(shell(r"printf 'a.cpp(1): \277\300\267\371 C1: x\n'"));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, BuildEvent::Diagnostic(d) if d.severity == Severity::Error)),
            "{events:?}"
        );
    }
}
