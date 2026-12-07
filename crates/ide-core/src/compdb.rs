use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::build::{BuildSettings, VsInstall};
pub use crate::pch::PchRefresh;
use crate::solution::{ItemKind, Solution, SolutionProject};

pub const FILE_NAME: &str = "compile_commands.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdbSource {
    Existing(PathBuf),
    MsBuild,
    Vcxproj,
    Previous,
}

impl CdbSource {
    pub fn label(&self) -> &'static str {
        match self {
            CdbSource::Existing(_) => "이미 있던 compile_commands.json",
            CdbSource::MsBuild => "Visual Studio",
            CdbSource::Vcxproj => "대략(.vcxproj)",
            CdbSource::Previous => "지난번 컴파일 명령",
        }
    }
}

pub struct CdbRequest<'a> {
    pub root: &'a Path,
    pub solution: Option<&'a Solution>,
    pub vs: Option<&'a VsInstall>,
    pub settings: &'a BuildSettings,
    pub pch_clangd: Option<&'a Path>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdbReport {
    pub source: CdbSource,
    pub dir: PathBuf,
    pub file_count: usize,
    pub failed_projects: Vec<(String, String)>,
    pub stale_index: Vec<String>,
    pub pch_count: usize,
    pub unchanged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PchRole {
    Create(String),
    Use(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Entry {
    pub(crate) directory: String,
    pub(crate) file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) arguments: Option<Vec<String>>,
    #[serde(skip)]
    pub(crate) pch: Option<PchRole>,
}

pub(crate) const PCH_INCLUDE_FLAG: &str = "-include-pch";
pub(crate) const PCH_THROUGH_FLAG: &str = "-pch-through-header=";

impl Entry {
    pub(crate) fn flags_key(&self) -> String {
        match (&self.command, &self.arguments) {
            (Some(c), _) => c.replace(&self.file, ""),
            (None, Some(a)) => a
                .iter()
                .filter(|x| **x != self.file)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n"),
            (None, None) => String::new(),
        }
    }

    pub(crate) fn has_forced_include(&self) -> bool {
        let forced = |t: &str| {
            let t = t.trim_start_matches('"');
            t.starts_with("/FI") || t.starts_with("-FI") || t == "-include"
        };
        match (&self.command, &self.arguments) {
            (Some(c), _) => split_command_line(c).into_iter().any(forced),
            (None, Some(a)) => a.iter().any(|t| forced(t)),
            (None, None) => false,
        }
    }

    pub(crate) fn include_dirs(&self) -> Vec<PathBuf> {
        let tokens: Vec<String> = match (&self.command, &self.arguments) {
            (Some(c), _) => split_command_line(c)
                .into_iter()
                .map(|t| t.replace('"', ""))
                .collect(),
            (None, Some(a)) => a.clone(),
            (None, None) => Vec::new(),
        };
        let mut out = Vec::new();
        let mut it = tokens.iter();
        while let Some(t) = it.next() {
            let Some(rest) = t.strip_prefix("/I").or_else(|| t.strip_prefix("-I")) else {
                continue;
            };
            let value = if rest.is_empty() {
                match it.next() {
                    Some(v) => v.as_str(),
                    None => break,
                }
            } else {
                rest
            };
            let path = Path::new(value);
            out.push(if path.is_absolute() || looks_absolute_windows(value) {
                path.to_path_buf()
            } else {
                Path::new(&self.directory).join(value)
            });
        }
        out
    }

    pub(crate) fn add_pch(&mut self, pch: &Path, header: &str) {
        let pch = pch.to_string_lossy().into_owned();
        let through = format!("{PCH_THROUGH_FLAG}{header}");
        if let Some(c) = &mut self.command {
            let flags =
                format!(" -Xclang {PCH_INCLUDE_FLAG} -Xclang \"{pch}\" -Xclang \"{through}\"");
            let tail = format!(" \"{}\"", self.file);
            match c.rfind(&tail) {
                Some(i) => c.insert_str(i, &flags),
                None => c.push_str(&flags),
            }
        } else if let Some(a) = &mut self.arguments {
            let at = a
                .iter()
                .rposition(|x| x == "-c")
                .unwrap_or(a.len().saturating_sub(1));
            let flags = [
                "-Xclang".to_string(),
                PCH_INCLUDE_FLAG.to_string(),
                "-Xclang".to_string(),
                pch,
                "-Xclang".to_string(),
                through,
            ];
            a.splice(at..at, flags);
        }
    }
}

fn strip_pch_use<'a>(tokens: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let tokens: Vec<&str> = tokens.into_iter().collect();
    let bare = |t: &str| t.trim_matches('"').to_string();
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == "-Xclang"
            && let Some(next) = tokens.get(i + 1).map(|t| bare(t))
        {
            if next == PCH_INCLUDE_FLAG {
                i += 4;
                continue;
            }
            if next.starts_with(PCH_THROUGH_FLAG) {
                i += 2;
                continue;
            }
        }
        out.push(tokens[i]);
        i += 1;
    }
    out
}

fn pch_role(cmd: &str) -> Option<PchRole> {
    let mut role = None;
    for t in split_command_line(cmd) {
        let t = t.trim_start_matches('"');
        let Some(opt) = t.strip_prefix('/').or_else(|| t.strip_prefix('-')) else {
            continue;
        };
        let name = |rest: &str| {
            let n = rest.replace('"', "");
            (!n.is_empty()).then_some(n)
        };
        if let Some(rest) = opt.strip_prefix("Yc") {
            role = name(rest).map(PchRole::Create);
        } else if let Some(rest) = opt.strip_prefix("Yu") {
            role = name(rest).map(PchRole::Use);
        } else if opt.starts_with("Y-") {
            role = None;
        }
    }
    role
}

pub fn generate(req: &CdbRequest) -> io::Result<CdbReport> {
    let dir = work_dir(req.root).ok_or_else(|| io::Error::other("앱 데이터 폴더를 모름"))?;
    generate_into(req, dir)
}

pub(crate) fn generate_into(req: &CdbRequest, dir: PathBuf) -> io::Result<CdbReport> {
    std::fs::create_dir_all(&dir)?;

    if let Some(found) = find_existing(req.root) {
        let bytes = std::fs::read(req.root.join(&found))?;
        let entries: Vec<serde_json::Value> = serde_json::from_slice(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let (unchanged, stale_index) = write_file(&dir, &bytes)?;
        return Ok(CdbReport {
            source: CdbSource::Existing(found),
            dir,
            file_count: entries.len(),
            failed_projects: Vec::new(),
            stale_index,
            pch_count: 0,
            unchanged,
        });
    }

    let Some(solution) = req.solution else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "솔루션도 compile_commands.json도 없어요",
        ));
    };
    let configuration = req
        .settings
        .configuration
        .clone()
        .or_else(|| solution.configurations.first().cloned())
        .unwrap_or_else(|| "Debug|x64".to_string());

    let mut failed_first = Vec::new();
    if cfg!(windows)
        && let Some(vs) = req.vs
    {
        let (mut entries, failed) =
            from_msbuild(req.root, solution, vs, req.settings, &configuration);
        if !entries.is_empty() {
            let pch_count = crate::pch::apply(req.pch_clangd, &dir, &mut entries);
            let (unchanged, stale_index) = write_entries(&dir, &entries)?;
            return Ok(CdbReport {
                source: CdbSource::MsBuild,
                dir,
                file_count: entries.len(),
                failed_projects: failed,
                stale_index,
                pch_count,
                unchanged,
            });
        }
        failed_first = failed;
    }

    let (mut entries, failed) = from_vcxproj(req.root, solution, &configuration);
    if entries.is_empty() {
        let why = failed_first
            .iter()
            .chain(&failed)
            .map(|(name, why)| format!("{name}: {why}"))
            .next()
            .unwrap_or_else(|| "C/C++ 소스 파일이 없어요".to_string());
        return Err(io::Error::other(why));
    }
    let pch_count = crate::pch::apply(req.pch_clangd, &dir, &mut entries);
    let (unchanged, stale_index) = write_entries(&dir, &entries)?;
    Ok(CdbReport {
        source: CdbSource::Vcxproj,
        dir,
        file_count: entries.len(),
        failed_projects: failed,
        stale_index,
        pch_count,
        unchanged,
    })
}

pub fn refresh_pch_after_save(cdb_dir: &Path, pch_clangd: &Path, saved: &[PathBuf]) -> PchRefresh {
    crate::pch::refresh_for_saved(cdb_dir, pch_clangd, saved)
}

pub fn previous(root: &Path, pch_clangd: Option<&Path>) -> Option<CdbReport> {
    previous_in(root, work_dir(root)?, pch_clangd)
}

pub(crate) fn previous_in(
    root: &Path,
    dir: PathBuf,
    pch_clangd: Option<&Path>,
) -> Option<CdbReport> {
    if find_existing(root).is_some() {
        return None;
    }
    let bytes = std::fs::read(dir.join(FILE_NAME)).ok()?;
    let file_count = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes)
        .ok()?
        .len();
    if file_count == 0 {
        return None;
    }
    let pch_count = crate::pch::reusable_count(&dir, pch_clangd)?;
    Some(CdbReport {
        source: CdbSource::Previous,
        dir,
        file_count,
        failed_projects: Vec::new(),
        stale_index: Vec::new(),
        pch_count,
        unchanged: true,
    })
}

pub fn work_dir(root: &Path) -> Option<PathBuf> {
    let base = crate::recent::local_data_dir()?;
    Some(base.join("clangd").join(work_dir_name(root)))
}

fn work_dir_name(root: &Path) -> String {
    let name: String = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    let name = if name.is_empty() {
        "root".to_string()
    } else {
        name
    };
    format!(
        "{name}-{:08x}",
        fnv1a(crate::solution::path_key(root).as_bytes())
    )
}

pub(crate) fn fnv1a(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in bytes {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub fn affects_commands(path: &Path) -> bool {
    let key = crate::solution::path_key(path);
    if key == ".ide/build.json" || key.ends_with("/.ide/build.json") {
        return true;
    }
    if path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(FILE_NAME))
    {
        return true;
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "sln" | "slnx" | "vcxproj" | "props" | "targets"
    )
}

fn find_existing(root: &Path) -> Option<PathBuf> {
    if root.join(FILE_NAME).is_file() {
        return Some(PathBuf::from(FILE_NAME));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut subdirs = |dir: &Path, prefix: &Path, filter: &dyn Fn(&str) -> bool| {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for e in read.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir())
                && filter(&name.to_ascii_lowercase())
                && e.path().join(FILE_NAME).is_file()
            {
                candidates.push(prefix.join(&name).join(FILE_NAME));
            }
        }
    };
    subdirs(root, Path::new(""), &|n| {
        n.starts_with("build") || n.starts_with("cmake-build")
    });
    subdirs(&root.join("out/build"), Path::new("out/build"), &|_| true);
    candidates.into_iter().max_by_key(|p| {
        std::fs::metadata(root.join(p))
            .and_then(|m| m.modified())
            .ok()
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct IntellisenseInfo {
    groups: Vec<(Vec<String>, String)>,
    include_path: Vec<String>,
}

fn parse_intellisense(text: &str) -> IntellisenseInfo {
    let mut info = IntellisenseInfo::default();
    let mut files: Option<Vec<String>> = None;
    for raw in text.lines() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("******") else {
            continue;
        };
        let rest = rest.trim_start();
        if let Some(v) = rest.strip_prefix("Files=") {
            files = Some(split_list(v));
        } else if let Some(v) = rest.strip_prefix("CommandLine=") {
            if let Some(f) = files.take()
                && !f.is_empty()
            {
                info.groups.push((f, v.trim().to_string()));
            }
        } else if let Some(v) = rest.strip_prefix("IncludePath=") {
            info.include_path = split_list(v)
                .into_iter()
                .filter(|p| looks_absolute_windows(p))
                .collect();
        }
    }
    info
}

fn split_list(v: &str) -> Vec<String> {
    v.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn looks_absolute_windows(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || p.starts_with("\\\\")
}

fn split_command_line(cmd: &str) -> Vec<&str> {
    let bytes = cmd.as_bytes();
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut in_quote = false;
    let mut backslashes = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\\' => {
                backslashes += 1;
                start.get_or_insert(i);
                continue;
            }
            b'"' => {
                if backslashes.is_multiple_of(2) {
                    in_quote = !in_quote;
                }
                start.get_or_insert(i);
            }
            b' ' | b'\t' if !in_quote => {
                if let Some(s) = start.take() {
                    out.push(&cmd[s..i]);
                }
            }
            _ => {
                start.get_or_insert(i);
            }
        }
        backslashes = 0;
    }
    if let Some(s) = start {
        out.push(&cmd[s..]);
    }
    out
}

fn strip_pch_options(cmd: &str) -> String {
    split_command_line(cmd)
        .into_iter()
        .filter(|t| {
            let t = t.trim_start_matches('"');
            let opt = t.strip_prefix('/').or_else(|| t.strip_prefix('-'));
            !opt.is_some_and(|o| {
                o.starts_with("Yu")
                    || o.starts_with("Yc")
                    || o.starts_with("Yl")
                    || o.starts_with("Y-")
                    || o.starts_with("Fp")
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn intellisense_entries(info: &IntellisenseInfo, project_dir: &Path) -> Vec<Entry> {
    let system: String = info
        .include_path
        .iter()
        .map(|p| format!(" \"/imsvc{}\"", p.trim_end_matches('\\')))
        .collect();
    let dir = crate::build::windows_path(project_dir);
    let mut out = Vec::new();
    for (files, cmd) in &info.groups {
        let role = pch_role(cmd);
        let cmd = strip_pch_options(cmd);
        for f in files {
            let file = if looks_absolute_windows(f) {
                f.clone()
            } else {
                format!("{}\\{}", dir.trim_end_matches('\\'), f)
            };
            out.push(Entry {
                directory: dir.clone(),
                command: Some(format!("cl.exe {cmd}{system} \"{file}\"")),
                file,
                arguments: None,
                pch: role.clone(),
            });
        }
    }
    out
}

fn split_configuration(configuration: &str) -> (String, String) {
    let (c, p) = configuration
        .split_once('|')
        .unwrap_or((configuration, "x64"));
    let p = if p.eq_ignore_ascii_case("x86") {
        "Win32"
    } else {
        p
    };
    (c.to_string(), p.to_string())
}

fn intellisense_toolsets(
    root: &Path,
    vs: &VsInstall,
    settings: &BuildSettings,
    projects: &[&SolutionProject],
    configuration: &str,
) -> Vec<Option<String>> {
    let needs: Vec<bool> = projects
        .iter()
        .map(|p| {
            crate::build::project_toolset(&root.join(&p.path), &p.configuration_for(configuration))
                .is_some_and(|own| !vs.has_toolset(&own))
        })
        .collect();
    let replacement = settings.toolset_override.clone().or_else(|| {
        vs.toolsets
            .iter()
            .filter_map(|t| {
                t.strip_prefix('v')
                    .and_then(|n| n.parse::<u32>().ok())
                    .map(|n| (n, t))
            })
            .max()
            .map(|(_, t)| t.clone())
    });
    let everywhere = settings.toolset_override.is_some() && !needs.contains(&true);
    needs
        .into_iter()
        .map(|need| replacement.clone().filter(|_| need || everywhere))
        .collect()
}

fn intellisense_command(
    vs: &VsInstall,
    root: &Path,
    solution: &Solution,
    project: &SolutionProject,
    configuration: &str,
    toolset: Option<&str>,
) -> Vec<OsString> {
    use crate::build::windows_path;
    let (config, platform) = split_configuration(configuration);
    let sln_abs = root.join(&solution.path);
    let sln_dir = sln_abs.parent().unwrap_or(root);
    let mut args: Vec<OsString> = vec![
        vs.msbuild.clone().into_os_string(),
        windows_path(&root.join(&project.path)).into(),
        "/nologo".into(),
        "/nodeReuse:false".into(),
        "/v:minimal".into(),
        "/t:_PrintIntellisenseInfo".into(),
        format!("/p:Configuration={config}").into(),
        format!("/p:Platform={platform}").into(),
        format!(
            "/p:SolutionDir={}\\",
            windows_path(sln_dir).trim_end_matches('\\')
        )
        .into(),
        format!("/p:SolutionName={}", solution.name).into(),
        format!(
            "/p:SolutionFileName={}",
            sln_abs
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        )
        .into(),
        format!("/p:SolutionPath={}", windows_path(&sln_abs)).into(),
        "/p:SolutionExt=.sln".into(),
    ];
    if let Some(t) = toolset {
        args.push(format!("/p:PlatformToolset={t}").into());
    }
    args
}

fn from_msbuild(
    root: &Path,
    solution: &Solution,
    vs: &VsInstall,
    settings: &BuildSettings,
    configuration: &str,
) -> (Vec<Entry>, Vec<(String, String)>) {
    let projects: Vec<&SolutionProject> = solution
        .projects
        .iter()
        .filter(|p| p.loaded && is_vcxproj(&p.path))
        .collect();
    let toolsets = intellisense_toolsets(root, vs, settings, &projects, configuration);
    let jobs: Vec<(&SolutionProject, Option<String>)> =
        projects.iter().copied().zip(toolsets).collect();
    let results: Vec<(String, io::Result<String>, PathBuf)> = std::thread::scope(|s| {
        let mut out = Vec::new();
        for chunk in jobs.chunks(4) {
            let handles: Vec<_> = chunk
                .iter()
                .map(|(p, toolset)| {
                    let args = intellisense_command(
                        vs,
                        root,
                        solution,
                        p,
                        &p.configuration_for(configuration),
                        toolset.as_deref(),
                    );
                    let dir = root
                        .join(&p.path)
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| root.to_path_buf());
                    let name = p.name.clone();
                    s.spawn(move || (name, run_capture(root, &args), dir))
                })
                .collect();
            out.extend(handles.into_iter().filter_map(|h| h.join().ok()));
        }
        out
    });

    let mut entries = Vec::new();
    let mut failed = Vec::new();
    for (name, result, dir) in results {
        match result {
            Ok(text) => {
                let info = parse_intellisense(&text);
                let found = intellisense_entries(&info, &dir);
                if found.is_empty() {
                    failed.push((name, first_error_line(&text)));
                } else {
                    entries.extend(found);
                }
            }
            Err(e) => failed.push((name, e.to_string())),
        }
    }
    (entries, failed)
}

fn first_error_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| l.contains("error") || l.contains("오류"))
        .unwrap_or("컴파일 명령이 없어요")
        .chars()
        .take(200)
        .collect()
}

fn run_capture(root: &Path, args: &[OsString]) -> io::Result<String> {
    let (program, rest) = args
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "빈 명령"))?;
    let mut cmd = Command::new(program);
    cmd.args(rest)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::build::hide_window(&mut cmd);
    let out = cmd.output()?;
    let mut text = crate::build::decode_bytes(&out.stdout);
    text.push_str(&crate::build::decode_bytes(&out.stderr));
    Ok(text)
}

fn is_vcxproj(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vcxproj"))
}

#[derive(Debug, Default, PartialEq, Eq)]
struct VcxSettings {
    include_dirs: Vec<String>,
    defines: Vec<String>,
    forced_includes: Vec<String>,
    language_standard: Option<String>,
    unicode: bool,
    pch: PchSetting,
    item_pch: Vec<(String, PchSetting)>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct PchSetting {
    mode: Option<String>,
    file: Option<String>,
}

impl PchSetting {
    fn read(body: &str, configuration: &str) -> PchSetting {
        use crate::solution::attribute;
        let mut out = PchSetting::default();
        for (name, slot) in [
            ("PrecompiledHeader", &mut out.mode),
            ("PrecompiledHeaderFile", &mut out.file),
        ] {
            for (head, value) in blocks(body, name) {
                if condition_matches(attribute(head, "Condition").as_deref(), configuration) {
                    *slot = Some(value.trim().to_string());
                }
            }
        }
        out
    }

    fn over(&self, base: &PchSetting) -> PchSetting {
        PchSetting {
            mode: self.mode.clone().or_else(|| base.mode.clone()),
            file: self.file.clone().or_else(|| base.file.clone()),
        }
    }

    fn role(&self) -> Option<PchRole> {
        let file = self
            .file
            .clone()
            .filter(|f| !f.is_empty() && !f.contains("$(") && !f.contains("%("))
            .unwrap_or_else(|| "stdafx.h".to_string());
        match self.mode.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("use") => Some(PchRole::Use(file)),
            Some("create") => Some(PchRole::Create(file)),
            _ => None,
        }
    }
}

pub(crate) fn condition_matches(condition: Option<&str>, configuration: &str) -> bool {
    let Some(cond) = condition.map(str::trim).filter(|c| !c.is_empty()) else {
        return true;
    };
    let (op, negate) = if cond.contains("!=") {
        ("!=", true)
    } else if cond.contains("==") {
        ("==", false)
    } else {
        return true;
    };
    let Some((lhs, rhs)) = cond.split_once(op) else {
        return true;
    };
    if cond.contains(" and ") || cond.contains(" or ") || cond.contains(" And ") {
        return true;
    }
    let (config, platform) = configuration.split_once('|').unwrap_or((configuration, ""));
    let unquote = |s: &str| s.trim().trim_matches('\'').to_string();
    let lhs = unquote(lhs)
        .replace("$(Configuration)", config)
        .replace("$(Platform)", platform);
    let rhs = unquote(rhs);
    let equal = lhs.eq_ignore_ascii_case(&rhs)
        || (platform.eq_ignore_ascii_case("x86")
            && lhs.replace(platform, "Win32").eq_ignore_ascii_case(&rhs));
    equal != negate
}

pub(crate) fn blocks<'a>(xml: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        rest = &rest[i + open.len()..];
        if !rest.starts_with('>') && !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let head = &rest[..gt];
        if head.ends_with('/') {
            rest = &rest[gt + 1..];
            continue;
        }
        let body = &rest[gt + 1..];
        let Some(end) = body.find(&close) else { break };
        out.push((head, &body[..end]));
        rest = &body[end + close.len()..];
    }
    out
}

fn read_vcxproj_settings(xml: &str, configuration: &str) -> VcxSettings {
    use crate::build::element_values;
    use crate::solution::{attribute, unescape};
    let mut s = VcxSettings::default();
    for (head, body) in blocks(xml, "PropertyGroup") {
        if !condition_matches(attribute(head, "Condition").as_deref(), configuration) {
            continue;
        }
        for name in ["IncludePath", "ExternalIncludePath"] {
            for v in element_values(body, name) {
                s.include_dirs.extend(split_list(&unescape(&v)));
            }
        }
        for v in element_values(body, "CharacterSet") {
            s.unicode = v.eq_ignore_ascii_case("Unicode");
        }
    }
    for (head, body) in blocks(xml, "ItemDefinitionGroup") {
        if !condition_matches(attribute(head, "Condition").as_deref(), configuration) {
            continue;
        }
        for (_, cl) in blocks(body, "ClCompile") {
            for v in element_values(cl, "AdditionalIncludeDirectories") {
                s.include_dirs.extend(split_list(&unescape(&v)));
            }
            for v in element_values(cl, "PreprocessorDefinitions") {
                s.defines.extend(split_list(&unescape(&v)));
            }
            for v in element_values(cl, "ForcedIncludeFiles") {
                s.forced_includes.extend(split_list(&unescape(&v)));
            }
            for v in element_values(cl, "LanguageStandard") {
                if !v.is_empty() {
                    s.language_standard = Some(v);
                }
            }
            s.pch = PchSetting::read(cl, configuration).over(&s.pch);
        }
    }
    for (_, group) in blocks(xml, "ItemGroup") {
        for (head, body) in blocks(group, "ClCompile") {
            let Some(include) = attribute(head, "Include") else {
                continue;
            };
            let setting = PchSetting::read(body, configuration);
            if setting != PchSetting::default() {
                s.item_pch.push((unescape(&include), setting));
            }
        }
    }
    s
}

fn expand_vars(
    entry: &str,
    project_dir: &Path,
    sln_dir: &Path,
    vars: &[(&str, String)],
) -> Option<String> {
    let mut s = entry.trim().to_string();
    if s.is_empty() {
        return None;
    }
    let with_sep = |p: &Path| {
        let mut t = p.to_string_lossy().into_owned();
        if !t.ends_with('/') && !t.ends_with('\\') {
            t.push(std::path::MAIN_SEPARATOR);
        }
        t
    };
    let mut replace = |name: &str, value: &str| {
        while let Some(i) = s.to_ascii_lowercase().find(&name.to_ascii_lowercase()) {
            s.replace_range(i..i + name.len(), value);
        }
    };
    replace("$(ProjectDir)", &with_sep(project_dir));
    replace("$(MSBuildProjectDirectory)", &project_dir.to_string_lossy());
    replace("$(MSBuildThisFileDirectory)", &with_sep(project_dir));
    replace("$(SolutionDir)", &with_sep(sln_dir));
    for (name, value) in vars {
        replace(name, value);
    }
    if s.contains("$(") || s.contains("%(") {
        return None;
    }
    Some(s)
}

fn expand_dir(
    entry: &str,
    project_dir: &Path,
    sln_dir: &Path,
    vars: &[(&str, String)],
) -> Option<PathBuf> {
    let mut s = expand_vars(entry, project_dir, sln_dir, vars)?;
    if looks_absolute_windows(&s) {
        return cfg!(windows).then(|| crate::solution::normalize(Path::new(&s)));
    }
    if !cfg!(windows) {
        s = s.replace('\\', "/");
    }
    if Path::new(&s).is_absolute() {
        return Some(crate::solution::normalize(Path::new(&s)));
    }
    Some(crate::solution::join_entry(project_dir, &s))
}

fn resolve_forced_include(
    name: &str,
    source_dir: &Path,
    include_dirs: &[PathBuf],
    project_dir: &Path,
) -> String {
    if Path::new(name).is_absolute() {
        return name.to_string();
    }
    std::iter::once(source_dir)
        .chain(include_dirs.iter().map(PathBuf::as_path))
        .chain(std::iter::once(project_dir))
        .map(|d| crate::solution::join_entry(d, name))
        .find(|c| c.is_file())
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string())
}

fn std_flag(language_standard: Option<&str>) -> &'static str {
    match language_standard.map(str::to_ascii_lowercase).as_deref() {
        Some("stdcpp14") => "c++14",
        Some("stdcpp20") => "c++20",
        Some("stdcpp23") => "c++23",
        Some("stdcpplatest") => "c++2c",
        _ => "c++17",
    }
}

fn is_c_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("c"))
}

fn is_source_file(path: &Path) -> bool {
    const EXT: &[&str] = &["cpp", "cc", "cxx", "c", "c++"];
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| EXT.contains(&e.as_str()))
}

fn vcxproj_entries(
    root: &Path,
    solution: &Solution,
    project: &SolutionProject,
    settings: &VcxSettings,
    configuration: &str,
) -> Vec<Entry> {
    let project_dir = root
        .join(&project.path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf());
    let sln_dir = root
        .join(&solution.path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf());
    let (config, platform) = split_configuration(configuration);
    let vars = [
        ("$(Configuration)", config),
        ("$(Platform)", platform),
        ("$(ProjectName)", project.name.clone()),
        ("$(TargetName)", project.name.clone()),
        ("$(SolutionName)", solution.name.clone()),
    ];
    let mut flags: Vec<String> = Vec::new();
    let windows = cfg!(windows);
    let include_dirs: Vec<PathBuf> = settings
        .include_dirs
        .iter()
        .filter_map(|d| expand_dir(d, &project_dir, &sln_dir, &vars))
        .collect();
    for p in &include_dirs {
        let p = p.to_string_lossy();
        flags.push(if windows {
            format!("/I{p}")
        } else {
            format!("-I{p}")
        });
    }
    let forced: Vec<String> = settings
        .forced_includes
        .iter()
        .filter_map(|f| expand_vars(f, &project_dir, &sln_dir, &vars))
        .filter(|f| windows || !looks_absolute_windows(f))
        .map(|f| if windows { f } else { f.replace('\\', "/") })
        .collect();
    let mut forced_by_dir: std::collections::HashMap<PathBuf, Vec<String>> =
        std::collections::HashMap::new();
    let mut defines: Vec<&str> = settings
        .defines
        .iter()
        .map(String::as_str)
        .filter(|d| !d.contains("$(") && !d.contains("%("))
        .collect();
    if settings.unicode {
        defines.extend(["UNICODE", "_UNICODE"]);
    }
    for d in defines {
        flags.push(if windows {
            format!("/D{d}")
        } else {
            format!("-D{d}")
        });
    }

    project
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Source && is_source_file(&i.path))
        .map(|item| {
            let file = root.join(&item.path);
            let file_key = crate::solution::path_key(&file);
            let pch = settings
                .item_pch
                .iter()
                .find(|(include, _)| {
                    crate::solution::path_key(&crate::solution::join_entry(&project_dir, include))
                        == file_key
                })
                .map(|(_, s)| s.over(&settings.pch))
                .unwrap_or_else(|| settings.pch.clone())
                .role();
            let c = is_c_file(&file);
            let mut args: Vec<String> = if windows {
                let mut a = vec!["clang-cl".to_string()];
                a.push(if c { "/TC" } else { "/TP" }.to_string());
                if !c {
                    a.push(format!(
                        "/std:{}",
                        std_flag(settings.language_standard.as_deref())
                    ));
                }
                a
            } else {
                let mut a = vec![if c { "clang" } else { "clang++" }.to_string()];
                a.push("-x".into());
                a.push(if c { "c" } else { "c++" }.to_string());
                if !c {
                    a.push(format!(
                        "-std={}",
                        std_flag(settings.language_standard.as_deref())
                    ));
                }
                a.push("-fms-extensions".into());
                a
            };
            args.extend(flags.iter().cloned());
            let source_dir = file.parent().unwrap_or(&project_dir).to_path_buf();
            let resolved = forced_by_dir.entry(source_dir).or_insert_with_key(|dir| {
                forced
                    .iter()
                    .map(|f| resolve_forced_include(f, dir, &include_dirs, &project_dir))
                    .collect()
            });
            for f in resolved.iter() {
                if windows {
                    args.push(format!("/FI{f}"));
                } else {
                    args.push("-include".into());
                    args.push(f.clone());
                }
            }
            args.push("-c".into());
            args.push(file.to_string_lossy().into_owned());
            Entry {
                directory: project_dir.to_string_lossy().into_owned(),
                file: file.to_string_lossy().into_owned(),
                command: None,
                arguments: Some(args),
                pch,
            }
        })
        .collect()
}

fn from_vcxproj(
    root: &Path,
    solution: &Solution,
    configuration: &str,
) -> (Vec<Entry>, Vec<(String, String)>) {
    let mut entries = Vec::new();
    let mut failed = Vec::new();
    for project in solution.projects.iter().filter(|p| is_vcxproj(&p.path)) {
        if !project.loaded {
            failed.push((project.name.clone(), "프로젝트 파일을 읽지 못했어요".into()));
            continue;
        }
        match crate::text::load(&root.join(&project.path)) {
            Ok(decoded) => {
                let configuration = project.configuration_for(configuration);
                let settings = read_vcxproj_settings(&decoded.text, &configuration);
                entries.extend(vcxproj_entries(
                    root,
                    solution,
                    project,
                    &settings,
                    &configuration,
                ));
            }
            Err(e) => failed.push((project.name.clone(), e.to_string())),
        }
    }
    (entries, failed)
}

fn write_entries(dir: &Path, entries: &[Entry]) -> io::Result<(bool, Vec<String>)> {
    let json = serde_json::to_vec_pretty(entries).map_err(io::Error::other)?;
    write_file(dir, &json)
}

fn write_file(dir: &Path, bytes: &[u8]) -> io::Result<(bool, Vec<String>)> {
    let old = std::fs::read(dir.join(FILE_NAME)).ok();
    if old.as_deref() == Some(bytes) {
        return Ok((true, Vec::new()));
    }
    let changed = old
        .map(|old| changed_files(&old, bytes))
        .unwrap_or_default();
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.persist(dir.join(FILE_NAME)).map_err(|e| e.error)?;
    Ok((false, changed))
}

fn index_dir(dir: &Path) -> PathBuf {
    dir.join(".cache").join("clangd").join("index")
}

fn commands_by_file(bytes: &[u8]) -> std::collections::HashMap<String, serde_json::Value> {
    use serde_json::Value;
    let entries: Vec<Value> = serde_json::from_slice(bytes).unwrap_or_default();
    entries
        .into_iter()
        .filter_map(|mut entry| {
            let file = Path::new(entry.get("file")?.as_str()?);
            let dir = Path::new(entry.get("directory")?.as_str()?);
            let key = dir.join(file).to_string_lossy().into_owned();
            if let Some(Value::String(c)) = entry.get("command") {
                let c = strip_pch_use(split_command_line(c)).join(" ");
                entry["command"] = Value::String(c);
            }
            if let Some(Value::Array(a)) = entry.get("arguments") {
                let a: Vec<Value> = strip_pch_use(a.iter().filter_map(Value::as_str))
                    .into_iter()
                    .map(|t| Value::String(t.to_string()))
                    .collect();
                entry["arguments"] = Value::Array(a);
            }
            Some((key, entry))
        })
        .collect()
}

fn changed_files(old: &[u8], new: &[u8]) -> Vec<String> {
    let old = commands_by_file(old);
    let mut changed: Vec<String> = commands_by_file(new)
        .into_iter()
        .filter(|(file, entry)| old.get(file) != Some(entry))
        .filter_map(|(file, _)| {
            Path::new(&file)
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
        })
        .collect();
    changed.sort();
    changed.dedup();
    changed
}

pub fn forget_index(dir: &Path, files: &[String]) -> usize {
    if files.is_empty() {
        return 0;
    }
    let Ok(shards) = std::fs::read_dir(index_dir(dir)) else {
        return 0;
    };
    let mut removed = 0;
    for shard in shards.flatten() {
        let name = shard.file_name().to_string_lossy().to_lowercase();
        let Some((stem, hash)) = name
            .strip_suffix(".idx")
            .and_then(|rest| rest.rsplit_once('.'))
        else {
            continue;
        };
        if hash.len() == 16
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && files.binary_search_by(|f| f.as_str().cmp(stem)).is_ok()
            && std::fs::remove_file(shard.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/clangd")
            .join(name);
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn parses_msbuild_intellisense_output() {
        let info = parse_intellisense(&fixture("msbuild-intellisense.txt"));
        assert_eq!(info.groups.len(), 2);
        assert_eq!(info.groups[0].0.len(), 5);
        assert_eq!(info.groups[0].0[0], r"C:\work\gs\src\main.cpp");
        assert!(info.groups[0].1.starts_with("/c /I\"C:\\work\\gs\\src\""));
        assert!(info.groups[0].1.contains("/std:c++17"));
        assert_eq!(
            info.groups[1].0,
            vec![r"C:\work\gs\src\pch.cpp".to_string()]
        );
        assert!(info.include_path.iter().all(|p| looks_absolute_windows(p)));
        assert!(info.include_path.iter().any(|p| p.ends_with(r"\ucrt")));
    }

    #[test]
    fn builds_cl_commands_without_pch_options() {
        let info = parse_intellisense(&fixture("msbuild-intellisense.txt"));
        let entries = intellisense_entries(&info, Path::new(r"C:\work\gs"));
        assert_eq!(entries.len(), 6);
        let main = &entries[0];
        assert_eq!(main.file, r"C:\work\gs\src\main.cpp");
        let cmd = main.command.as_deref().unwrap();
        assert!(cmd.starts_with("cl.exe /c /I\"C:\\work\\gs\\src\""));
        assert!(cmd.contains(" \"/imsvc"));
        assert!(cmd.ends_with(" \"C:\\work\\gs\\src\\main.cpp\""));
        assert!(cmd.contains("/Fo\"GameServer\\x64\\Debug\\\\\" /external:W3"));
        let pch = entries[5].command.as_deref().unwrap();
        assert!(!pch.contains("/Yc"), "{pch}");
        assert!(!pch.contains("/Fp"), "{pch}");
        assert!(pch.contains("/FI\"pch.h\""), "강제 include는 남긴다: {pch}");
    }

    #[test]
    fn splits_windows_command_lines() {
        assert_eq!(
            split_command_line(r#"/c /I"C:\a b\c" /Fo"x\\" /D A"#),
            vec!["/c", r#"/I"C:\a b\c""#, r#"/Fo"x\\""#, "/D", "A"]
        );
        assert_eq!(
            split_command_line(r#"/D "S=\"x y\"" /W3"#),
            vec!["/D", r#""S=\"x y\"""#, "/W3"]
        );
        assert_eq!(
            strip_pch_options(r#"/Yu"pch.h" /Fp"a b.pch" -Yc /Y- /W3"#),
            "/W3"
        );
    }

    #[test]
    fn splits_configuration_and_maps_x86() {
        assert_eq!(
            split_configuration("Debug|x64"),
            ("Debug".into(), "x64".into())
        );
        assert_eq!(
            split_configuration("Release|x86"),
            ("Release".into(), "Win32".into())
        );
        assert_eq!(split_configuration("Debug"), ("Debug".into(), "x64".into()));
    }

    #[test]
    fn matches_simple_conditions() {
        let c = "'$(Configuration)|$(Platform)'=='Debug|x64'";
        assert!(condition_matches(Some(c), "Debug|x64"));
        assert!(!condition_matches(Some(c), "Release|x64"));
        assert!(condition_matches(Some(c), "debug|X64"));
        assert!(condition_matches(
            Some("'$(Configuration)'=='Debug'"),
            "Debug|x64"
        ));
        assert!(!condition_matches(
            Some("'$(Configuration)'!='Debug'"),
            "Debug|x64"
        ));
        assert!(condition_matches(
            Some("'$(Configuration)|$(Platform)'=='Debug|Win32'"),
            "Debug|x86"
        ));
        assert!(condition_matches(Some("Exists('a.props')"), "Debug|x64"));
        assert!(condition_matches(None, "Debug|x64"));
    }

    #[test]
    fn reads_sample_vcxproj_settings() {
        let xml = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../samples/game-server/GameServer.vcxproj"),
        )
        .unwrap();
        let s = read_vcxproj_settings(&xml, "Debug|x64");
        assert_eq!(
            s.include_dirs,
            vec!["$(ProjectDir)src", "%(AdditionalIncludeDirectories)"]
        );
        assert_eq!(
            s.defines,
            vec![
                "GAME_EXPORTS",
                "_DEBUG",
                "_CONSOLE",
                "%(PreprocessorDefinitions)"
            ]
        );
        assert_eq!(s.language_standard.as_deref(), Some("stdcpp17"));
        assert!(s.unicode);
        let r = read_vcxproj_settings(&xml, "Release|x64");
        assert!(r.defines.contains(&"NDEBUG".to_string()));
        assert!(!r.defines.contains(&"_DEBUG".to_string()));
    }

    #[test]
    fn reads_include_path_property_and_expands_macros() {
        let xml = r#"<Project>
  <PropertyGroup Condition="'$(Configuration)|$(Platform)'=='Debug|x64'">
    <IncludePath>$(SolutionDir)..\Libs\boost;$(IncludePath)</IncludePath>
  </PropertyGroup>
  <ItemDefinitionGroup>
    <ClCompile>
      <AdditionalIncludeDirectories>inc;$(ProjectDir)gen\$(Configuration);$(Unknown)\x</AdditionalIncludeDirectories>
    </ClCompile>
  </ItemDefinitionGroup>
</Project>"#;
        let s = read_vcxproj_settings(xml, "Debug|x64");
        assert_eq!(
            s.include_dirs,
            vec![
                r"$(SolutionDir)..\Libs\boost",
                "$(IncludePath)",
                "inc",
                r"$(ProjectDir)gen\$(Configuration)",
                r"$(Unknown)\x"
            ]
        );
        let (project_dir, sln_dir, want) = if cfg!(windows) {
            (
                Path::new(r"C:\w\gs\Server"),
                Path::new(r"C:\w\gs"),
                [
                    r"C:\w\Libs\boost",
                    r"C:\w\gs\Server\inc",
                    r"C:\w\gs\Server\gen\Debug",
                ],
            )
        } else {
            (
                Path::new("/w/gs/Server"),
                Path::new("/w/gs"),
                [
                    "/w/Libs/boost",
                    "/w/gs/Server/inc",
                    "/w/gs/Server/gen/Debug",
                ],
            )
        };
        let vars = [("$(Configuration)", "Debug".to_string())];
        let expanded: Vec<Option<PathBuf>> = s
            .include_dirs
            .iter()
            .map(|d| expand_dir(d, project_dir, sln_dir, &vars))
            .collect();
        assert_eq!(
            expanded,
            vec![
                Some(PathBuf::from(want[0])),
                None,
                Some(PathBuf::from(want[1])),
                Some(PathBuf::from(want[2])),
                None,
            ]
        );
    }

    #[test]
    fn affects_commands_files() {
        for p in [
            "GameServer.sln",
            "a/b.vcxproj",
            "x.props",
            ".ide/build.json",
            "build/compile_commands.json",
        ] {
            assert!(affects_commands(Path::new(p)), "{p}");
        }
        for p in ["a.cpp", "a.vcxproj.filters", ".ide/shadow.git/HEAD", "b.h"] {
            assert!(!affects_commands(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn work_dir_name_is_stable_and_safe() {
        let a = work_dir_name(Path::new("/w/My Game"));
        assert!(a.starts_with("My_Game-"), "{a}");
        assert_eq!(a, work_dir_name(Path::new("/w/My Game")));
        assert_ne!(a, work_dir_name(Path::new("/x/My Game")));
        assert_eq!(fnv1a(b""), 0x811c_9dc5);
        assert_eq!(fnv1a(b"a"), 0xe40c_292c);
    }

    #[test]
    fn generates_from_sample_vcxproj() {
        let app = tempfile::tempdir().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server");
        let root = crate::project::Project::open(&root)
            .unwrap()
            .root()
            .to_path_buf();
        let sln = crate::solution::load(&root, Path::new("GameServer.sln")).unwrap();
        let settings = BuildSettings::default();
        let report = generate_into(
            &CdbRequest {
                root: &root,
                solution: Some(&sln),
                vs: None,
                settings: &settings,
                pch_clangd: None,
            },
            app.path().join("w"),
        )
        .unwrap();
        assert_eq!(report.source, CdbSource::Vcxproj);
        assert_eq!(report.file_count, 5);
        assert!(report.dir.starts_with(app.path()));
        let json: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(report.dir.join(FILE_NAME)).unwrap()).unwrap();
        let first = &json[0];
        assert!(first["file"].as_str().unwrap().ends_with("main.cpp"));
        let args: Vec<&str> = first["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let src_dir = root.join("src").to_string_lossy().into_owned();
        if cfg!(windows) {
            assert!(args.contains(&format!("/I{src_dir}").as_str()), "{args:?}");
            assert!(args.contains(&"/DGAME_EXPORTS"), "{args:?}");
        } else {
            assert!(args.contains(&"-std=c++17"), "{args:?}");
            assert!(args.contains(&format!("-I{src_dir}").as_str()), "{args:?}");
            assert!(args.contains(&"-DGAME_EXPORTS"), "{args:?}");
            assert!(args.contains(&"-DUNICODE"), "{args:?}");
        }
    }

    #[test]
    fn uses_project_configuration_from_solution() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Tools/inc")).unwrap();
        std::fs::write(root.join("Tools/a.cpp"), "int a;\n").unwrap();
        std::fs::write(
            root.join("Tools/Tools.vcxproj"),
            r#"<Project>
  <ItemGroup Label="ProjectConfigurations">
    <ProjectConfiguration Include="ToolDebug|Win32"><Configuration>ToolDebug</Configuration><Platform>Win32</Platform></ProjectConfiguration>
  </ItemGroup>
  <ItemDefinitionGroup Condition="'$(Configuration)|$(Platform)'=='ToolDebug|Win32'">
    <ClCompile>
      <AdditionalIncludeDirectories>inc;%(AdditionalIncludeDirectories)</AdditionalIncludeDirectories>
      <PreprocessorDefinitions>TOOLS_ON;%(PreprocessorDefinitions)</PreprocessorDefinitions>
    </ClCompile>
  </ItemDefinitionGroup>
  <ItemGroup><ClCompile Include="a.cpp" /></ItemGroup>
</Project>
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("All.sln"),
            "Project(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"Tools\", \"Tools\\Tools.vcxproj\", \"{22222222-2222-2222-2222-222222222222}\"\nEndProject\nGlobal\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\n\t\tRelease|x64 = Release|x64\n\tEndGlobalSection\n\tGlobalSection(ProjectConfigurationPlatforms) = postSolution\n\t\t{22222222-2222-2222-2222-222222222222}.Release|x64.ActiveCfg = ToolDebug|Win32\n\tEndGlobalSection\nEndGlobal\n",
        )
        .unwrap();
        let root = crate::project::Project::open(root)
            .unwrap()
            .root()
            .to_path_buf();
        let sln = crate::solution::load(&root, Path::new("All.sln")).unwrap();
        let (entries, failed) = from_vcxproj(&root, &sln, "Release|x64");
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(entries.len(), 1);
        let args = entries[0].arguments.clone().unwrap();
        let inc = root
            .join("Tools")
            .join("inc")
            .to_string_lossy()
            .into_owned();
        let (i, d) = if cfg!(windows) {
            ("/I", "/D")
        } else {
            ("-I", "-D")
        };
        assert!(args.contains(&format!("{i}{inc}")), "{args:?}");
        assert!(args.contains(&format!("{d}TOOLS_ON")), "{args:?}");
    }

    #[test]
    fn passes_forced_include_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Game/src/net")).unwrap();
        std::fs::create_dir_all(root.join("Game/common")).unwrap();
        std::fs::write(root.join("Game/src/net/a.cpp"), "int a = PCH_VALUE;\n").unwrap();
        std::fs::write(root.join("Game/src/net/pch.h"), "#define PCH_VALUE 1\n").unwrap();
        std::fs::write(root.join("Game/common/force.h"), "\n").unwrap();
        std::fs::write(root.join("Game/top.h"), "\n").unwrap();
        std::fs::write(
            root.join("Game/Game.vcxproj"),
            r#"<Project>
  <ItemDefinitionGroup Condition="'$(Configuration)|$(Platform)'=='Debug|x64'">
    <ClCompile>
      <AdditionalIncludeDirectories>common;%(AdditionalIncludeDirectories)</AdditionalIncludeDirectories>
      <ForcedIncludeFiles>pch.h;force.h;$(ProjectDir)top.h;missing.h;%(ForcedIncludeFiles)</ForcedIncludeFiles>
    </ClCompile>
  </ItemDefinitionGroup>
  <ItemGroup><ClCompile Include="src\net\a.cpp" /></ItemGroup>
</Project>
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("Game.sln"),
            "Project(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"Game\", \"Game\\Game.vcxproj\", \"{33333333-3333-3333-3333-333333333333}\"\nEndProject\n",
        )
        .unwrap();
        let root = crate::project::Project::open(root)
            .unwrap()
            .root()
            .to_path_buf();
        let sln = crate::solution::load(&root, Path::new("Game.sln")).unwrap();
        let (entries, failed) = from_vcxproj(&root, &sln, "Debug|x64");
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(entries.len(), 1);
        let args = entries[0].arguments.clone().unwrap();
        let path = |p: &str| {
            crate::solution::join_entry(&root, p)
                .to_string_lossy()
                .into_owned()
        };
        let expected = [
            path("Game/src/net/pch.h"),
            path("Game/common/force.h"),
            path("Game/top.h"),
            "missing.h".to_string(),
        ];
        let forced: Vec<String> = if cfg!(windows) {
            args.iter()
                .filter_map(|a| a.strip_prefix("/FI").map(str::to_string))
                .collect()
        } else {
            args.windows(2)
                .filter(|w| w[0] == "-include")
                .map(|w| w[1].clone())
                .collect()
        };
        assert_eq!(forced, expected, "{args:?}");
        let c = args.iter().position(|a| a == "-c").unwrap();
        assert!(args[..c].iter().any(|a| a.ends_with("top.h")), "{args:?}");
    }

    #[test]
    fn pch_flags_do_not_count_as_command_changes() {
        let plain = br#"[{"directory":"/w","file":"/w/a.cpp","arguments":["clang++","-DX","-c","/w/a.cpp"]},
{"directory":"C:\\w","file":"C:\\w\\b.cpp","command":"cl.exe /DX \"C:\\w\\b.cpp\""}]"#;
        let with = br#"[{"directory":"/w","file":"/w/a.cpp","arguments":["clang++","-DX","-Xclang","-include-pch","-Xclang","/c/x.pch","-Xclang","-pch-through-header=pch.h","-c","/w/a.cpp"]},
{"directory":"C:\\w","file":"C:\\w\\b.cpp","command":"cl.exe /DX -Xclang -include-pch -Xclang \"C:\\c\\x.pch\" -Xclang \"-pch-through-header=pch.h\" \"C:\\w\\b.cpp\""}]"#;
        assert!(changed_files(plain, with).is_empty());
        assert!(changed_files(with, plain).is_empty());
        let other = br#"[{"directory":"/w","file":"/w/a.cpp","arguments":["clang++","-DY","-c","/w/a.cpp"]}]"#;
        assert_eq!(changed_files(with, other), vec!["a.cpp"]);
    }

    #[test]
    fn overrides_toolset_only_for_projects_missing_theirs() {
        let tmp = tempfile::tempdir().unwrap();
        let project = |name: &str, toolset: &str| {
            std::fs::write(
                tmp.path().join(format!("{name}.vcxproj")),
                format!("<Project><PropertyGroup><PlatformToolset>{toolset}</PlatformToolset></PropertyGroup></Project>"),
            )
            .unwrap();
            SolutionProject {
                name: name.into(),
                path: PathBuf::from(format!("{name}.vcxproj")),
                solution_folder: Vec::new(),
                items: Vec::new(),
                loaded: true,
                configuration_map: Vec::new(),
            }
        };
        let protocol = project("Protocol", "v142");
        let server = project("Server", "v141");
        let vs = VsInstall {
            name: "VS".into(),
            version: "17.0".into(),
            path: PathBuf::new(),
            msbuild: PathBuf::new(),
            toolsets: vec!["v142".into(), "v143".into()],
            prerelease: false,
        };
        let projects = [&protocol, &server];
        let cfg = "Release|x64";
        let auto =
            intellisense_toolsets(tmp.path(), &vs, &BuildSettings::default(), &projects, cfg);
        assert_eq!(auto, vec![None, Some("v143".to_string())]);

        let chosen = BuildSettings {
            toolset_override: Some("v142".into()),
            ..BuildSettings::default()
        };
        let picked = intellisense_toolsets(tmp.path(), &vs, &chosen, &projects, cfg);
        assert_eq!(picked, vec![None, Some("v142".to_string())]);

        let only_installed = [&protocol];
        assert_eq!(
            intellisense_toolsets(
                tmp.path(),
                &vs,
                &BuildSettings::default(),
                &only_installed,
                cfg
            ),
            vec![None]
        );
        assert_eq!(
            intellisense_toolsets(tmp.path(), &vs, &chosen, &only_installed, cfg),
            vec![Some("v142".to_string())]
        );
    }

    #[test]
    fn keeps_toolset_when_only_unselected_configuration_lacks_it() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("Core.vcxproj"),
            r#"<Project>
  <PropertyGroup Condition="'$(Configuration)|$(Platform)'=='UnityRelease|Win32'" Label="Configuration">
    <PlatformToolset>v141</PlatformToolset>
  </PropertyGroup>
  <PropertyGroup Condition="'$(Configuration)|$(Platform)'=='UnityRelease|x64'" Label="Configuration">
    <PlatformToolset>v142</PlatformToolset>
  </PropertyGroup>
</Project>"#,
        )
        .unwrap();
        let core = SolutionProject {
            name: "Core".into(),
            path: PathBuf::from("Core.vcxproj"),
            solution_folder: Vec::new(),
            items: Vec::new(),
            loaded: true,
            configuration_map: vec![
                ("UnityRelease|x64".into(), "UnityRelease|x64".into()),
                ("UnityRelease|x86".into(), "UnityRelease|Win32".into()),
            ],
        };
        let vs = VsInstall {
            name: "VS".into(),
            version: "17.14".into(),
            path: PathBuf::new(),
            msbuild: PathBuf::new(),
            toolsets: vec!["v142".into(), "v143".into()],
            prerelease: false,
        };
        let settings = BuildSettings::default();
        assert_eq!(
            intellisense_toolsets(tmp.path(), &vs, &settings, &[&core], "UnityRelease|x64"),
            vec![None]
        );
        assert_eq!(
            intellisense_toolsets(tmp.path(), &vs, &settings, &[&core], "UnityRelease|x86"),
            vec![Some("v143".to_string())]
        );
    }

    #[test]
    fn reads_vcxproj_pch_settings() {
        let xml = r#"<Project>
  <ItemDefinitionGroup Condition="'$(Configuration)|$(Platform)'=='Debug|x64'">
    <ClCompile>
      <PrecompiledHeader>Use</PrecompiledHeader>
      <PrecompiledHeaderFile>pch.h</PrecompiledHeaderFile>
    </ClCompile>
  </ItemDefinitionGroup>
  <ItemGroup>
    <ClCompile Include="pch.cpp">
      <PrecompiledHeader Condition="'$(Configuration)|$(Platform)'=='Debug|x64'">Create</PrecompiledHeader>
      <PrecompiledHeader Condition="'$(Configuration)|$(Platform)'=='Release|x64'">NotUsing</PrecompiledHeader>
    </ClCompile>
    <ClCompile Include="legacy\old.c">
      <PrecompiledHeader>NotUsing</PrecompiledHeader>
    </ClCompile>
    <ClCompile Include="a.cpp" />
  </ItemGroup>
</Project>"#;
        let s = read_vcxproj_settings(xml, "Debug|x64");
        assert_eq!(s.pch.role(), Some(PchRole::Use("pch.h".into())));
        let item = |name: &str| {
            s.item_pch
                .iter()
                .find(|(i, _)| i == name)
                .map(|(_, p)| p.over(&s.pch).role())
        };
        assert_eq!(item("pch.cpp"), Some(Some(PchRole::Create("pch.h".into()))));
        assert_eq!(item("legacy\\old.c"), Some(None));
        assert_eq!(item("a.cpp"), None);
        let release = read_vcxproj_settings(xml, "Release|x64");
        assert_eq!(release.pch.role(), None);
    }

    #[test]
    fn reads_pch_roles_from_cl_commands() {
        assert_eq!(
            pch_role(r#"/c /Yu"pch.h" /Fp"x.pch" /DX"#),
            Some(PchRole::Use("pch.h".into()))
        );
        assert_eq!(
            pch_role(r#"/c /Yc"stdafx.h" /DX"#),
            Some(PchRole::Create("stdafx.h".into()))
        );
        assert_eq!(pch_role("/c /Yu /DX"), None);
        assert_eq!(pch_role(r#"/c /Yu"pch.h" /Y-"#), None);
        assert_eq!(pch_role("/c /DX"), None);
    }

    #[test]
    #[ignore = "IDE_PCH_CLANGD에 PCH를 지원하는 clangd 경로가 있어야 한다"]
    fn emits_pch_with_patched_clangd_from_env() {
        let clangd = PathBuf::from(std::env::var("IDE_PCH_CLANGD").unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("Game/src")).unwrap();
        std::fs::write(
            root.join("Game/src/pch.h"),
            "#pragma once\n#include <vector>\nstruct PlayerInfo { int id; };\n",
        )
        .unwrap();
        std::fs::write(root.join("Game/src/pch.cpp"), "#include \"pch.h\"\n").unwrap();
        for name in ["a", "b"] {
            std::fs::write(
                root.join(format!("Game/src/{name}.cpp")),
                "#include \"pch.h\"\nint f(PlayerInfo p) { return p.id; }\n",
            )
            .unwrap();
        }
        std::fs::write(
            root.join("Game/Game.vcxproj"),
            r#"<Project>
  <ItemDefinitionGroup Condition="'$(Configuration)|$(Platform)'=='Debug|x64'">
    <ClCompile>
      <PrecompiledHeader>Use</PrecompiledHeader>
      <PrecompiledHeaderFile>pch.h</PrecompiledHeaderFile>
    </ClCompile>
  </ItemDefinitionGroup>
  <ItemGroup>
    <ClCompile Include="src\pch.cpp"><PrecompiledHeader>Create</PrecompiledHeader></ClCompile>
    <ClCompile Include="src\a.cpp" />
    <ClCompile Include="src\b.cpp" />
  </ItemGroup>
</Project>
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("Game.sln"),
            "Project(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"Game\", \"Game\\Game.vcxproj\", \"{44444444-4444-4444-4444-444444444444}\"\nEndProject\n",
        )
        .unwrap();
        let root = crate::project::Project::open(root)
            .unwrap()
            .root()
            .to_path_buf();
        let sln = crate::solution::load(&root, Path::new("Game.sln")).unwrap();
        let settings = BuildSettings::default();
        let dir = tmp.path().join("cdb");
        let req = CdbRequest {
            root: &root,
            solution: Some(&sln),
            vs: None,
            settings: &settings,
            pch_clangd: Some(&clangd),
        };
        let report = generate_into(&req, dir.clone()).unwrap();
        assert_eq!(report.pch_count, 1);
        let pch: Vec<PathBuf> = std::fs::read_dir(dir.join("pch"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "pch"))
            .collect();
        assert_eq!(pch.len(), 1, "{pch:?}");
        let json: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(dir.join(FILE_NAME)).unwrap()).unwrap();
        let uses_pch = |name: &str| {
            json.iter()
                .find(|e| e["file"].as_str().unwrap().ends_with(name))
                .unwrap()["arguments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == PCH_INCLUDE_FLAG)
        };
        assert!(uses_pch("a.cpp") && uses_pch("b.cpp"));
        assert!(!uses_pch("pch.cpp"));

        let built = std::fs::metadata(&pch[0]).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let again = generate_into(&req, dir.clone()).unwrap();
        assert_eq!(again.pch_count, 1);
        assert!(again.stale_index.is_empty(), "{:?}", again.stale_index);
        assert!(again.unchanged);
        let reused = previous_in(&root, dir.clone(), Some(&clangd)).unwrap();
        assert_eq!(reused.pch_count, 1);
        assert_eq!(
            std::fs::metadata(&pch[0]).unwrap().modified().unwrap(),
            built
        );

        std::fs::write(
            root.join("Game/src/pch.h"),
            "#pragma once\n#include <vector>\nstruct PlayerInfo { int id; int hp; };\n",
        )
        .unwrap();
        assert!(previous_in(&root, dir.clone(), Some(&clangd)).is_none());
        let changed = generate_into(&req, dir.clone()).unwrap();
        assert_eq!(changed.pch_count, 1);
        let rebuilt = std::fs::metadata(&pch[0]).unwrap().modified().unwrap();
        assert!(rebuilt > built);

        let saved_header = root.join("Game/src/pch.h");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(
            &saved_header,
            "#pragma once\n#include <vector>\nstruct PlayerInfo { int id; int hp; int mp; };\n",
        )
        .unwrap();
        assert!(previous_in(&root, dir.clone(), Some(&clangd)).is_none());
        assert_eq!(
            refresh_pch_after_save(&dir, &clangd, &[root.join("Game/src/a.cpp")]),
            PchRefresh::default()
        );
        assert_eq!(
            refresh_pch_after_save(&dir, &clangd, std::slice::from_ref(&saved_header)),
            PchRefresh {
                rebuilt: 1,
                failed: 0
            }
        );
        let after_save = std::fs::metadata(&pch[0]).unwrap().modified().unwrap();
        assert!(after_save > rebuilt);
        assert_eq!(
            previous_in(&root, dir.clone(), Some(&clangd))
                .unwrap()
                .pch_count,
            1
        );
        assert_eq!(
            refresh_pch_after_save(&dir, &clangd, std::slice::from_ref(&saved_header)),
            PchRefresh::default()
        );
        let leftovers: Vec<PathBuf> = std::fs::read_dir(dir.join("pch"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.to_string_lossy().ends_with(".new") || p.to_string_lossy().ends_with(".new.d")
            })
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        generate_into(&req, dir.clone()).unwrap();
        assert_eq!(
            std::fs::metadata(&pch[0]).unwrap().modified().unwrap(),
            after_save
        );

        let req_off = CdbRequest {
            pch_clangd: None,
            ..req
        };
        let off = generate_into(&req_off, dir.clone()).unwrap();
        assert_eq!(off.pch_count, 0);
        assert!(off.stale_index.is_empty(), "{:?}", off.stale_index);
        assert!(!dir.join("pch").join(pch[0].file_name().unwrap()).exists());
    }

    #[test]
    fn changed_commands_drop_their_clangd_index() {
        let dir = tempfile::tempdir().unwrap();
        let index = index_dir(dir.path());
        std::fs::create_dir_all(&index).unwrap();
        for name in [
            "a.cpp.0A88107055DFA5A2.idx",
            "b.cpp.1111111111111111.idx",
            "c.cpp.2222222222222222.idx",
            "a.cpp.notes",
        ] {
            std::fs::write(index.join(name), b"").unwrap();
        }
        let entry = |file: &str, flags: &str| {
            format!(
                r#"{{"directory":"/p","file":"{file}","arguments":["clang++",{flags}"-c","{file}"]}}"#
            )
        };
        let old = format!(
            "[{},{},{}]",
            entry("a.cpp", ""),
            entry("b.cpp", r#""-I/p/inc","#),
            entry("c.cpp", "")
        );
        assert_eq!(
            write_file(dir.path(), old.as_bytes()).unwrap(),
            (false, Vec::new())
        );

        let new = format!(
            "[{},{},{}]",
            entry("a.cpp", r#""-I/p/inc","#),
            entry("b.cpp", r#""-I/p/inc","#),
            entry("c.cpp", "")
        );
        let (unchanged, stale) = write_file(dir.path(), new.as_bytes()).unwrap();
        assert!(!unchanged);
        assert_eq!(stale, ["a.cpp"]);
        assert_eq!(std::fs::read_dir(&index).unwrap().count(), 4);
        assert_eq!(forget_index(dir.path(), &stale), 1);
        let mut left: Vec<String> = std::fs::read_dir(&index)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "a.cpp.notes",
                "b.cpp.1111111111111111.idx",
                "c.cpp.2222222222222222.idx"
            ]
        );
        let written = std::fs::metadata(dir.path().join(FILE_NAME))
            .unwrap()
            .modified()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(
            write_file(dir.path(), new.as_bytes()).unwrap(),
            (true, Vec::new())
        );
        assert_eq!(
            std::fs::metadata(dir.path().join(FILE_NAME))
                .unwrap()
                .modified()
                .unwrap(),
            written
        );
    }

    #[test]
    fn reuses_previous_commands_until_they_change() {
        let app = tempfile::tempdir().unwrap();
        let dir = app.path().join("w");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server");
        let root = crate::project::Project::open(&root)
            .unwrap()
            .root()
            .to_path_buf();
        assert!(previous_in(&root, dir.clone(), None).is_none());

        let sln = crate::solution::load(&root, Path::new("GameServer.sln")).unwrap();
        let debug = BuildSettings {
            configuration: Some("Debug|x64".into()),
            ..BuildSettings::default()
        };
        let req = CdbRequest {
            root: &root,
            solution: Some(&sln),
            vs: None,
            settings: &debug,
            pch_clangd: None,
        };
        let first = generate_into(&req, dir.clone()).unwrap();
        assert!(!first.unchanged);

        let reused = previous_in(&root, dir.clone(), None).unwrap();
        assert_eq!(reused.source, CdbSource::Previous);
        assert_eq!(reused.file_count, first.file_count);
        assert_eq!(reused.pch_count, 0);
        assert!(reused.unchanged && reused.stale_index.is_empty());

        let again = generate_into(&req, dir.clone()).unwrap();
        assert!(again.unchanged && again.stale_index.is_empty());

        let release = BuildSettings {
            configuration: Some("Release|x64".into()),
            ..BuildSettings::default()
        };
        let switched = generate_into(
            &CdbRequest {
                settings: &release,
                ..req
            },
            dir.clone(),
        )
        .unwrap();
        assert!(!switched.unchanged);
        assert!(!switched.stale_index.is_empty());

        std::fs::write(dir.join(FILE_NAME), "[]").unwrap();
        assert!(previous_in(&root, dir.clone(), None).is_none());
    }

    #[test]
    fn existing_compile_commands_wins() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("build-linux")).unwrap();
        std::fs::write(
            root.path().join("build-linux/compile_commands.json"),
            r#"[{"directory":"/w","file":"/w/a.cpp","command":"c++ a.cpp"}]"#,
        )
        .unwrap();
        assert_eq!(
            find_existing(root.path()),
            Some(PathBuf::from("build-linux/compile_commands.json"))
        );
        std::fs::write(root.path().join("compile_commands.json"), "[]").unwrap();
        assert_eq!(
            find_existing(root.path()),
            Some(PathBuf::from("compile_commands.json"))
        );
    }
}
