//! 컴파일 명령 만들기 (`compile_commands.json`) — 6단계, `docs/stage6-contract.md` 3-1.
//!
//! clangd가 파일마다 어떤 include 경로·`#define`·C++ 버전으로 읽을지 알려 준다. 순서:
//! 1. 이미 있는 `compile_commands.json` (루트, `build*/`·`cmake-build*/`·`out/build/*/` 아래).
//! 2. Windows + Visual Studio: 프로젝트마다 MSBuild `/t:_PrintIntellisenseInfo` (IntelliSense와 같은 값).
//! 3. 그 밖: `.vcxproj`를 직접 읽어 대략 만든다.
//!
//!
//! 2·3번은 프로젝트마다 `.sln`이 지정한 구성으로 읽는다 ([`SolutionProject::configuration_for`]). 솔루션에서
//! "Release|x64"를 골라도 같은 이름의 구성이 없는 프로젝트는 다른 구성(플랫폼까지)을 쓰기 때문이다.
//!
//! 결과는 프로젝트 밖 앱 데이터의 clangd 작업 폴더에 쓴다 ([`work_dir`]). 블로킹이므로 화면은 백그라운드에서 부른다.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::build::{BuildSettings, VsInstall};
use crate::solution::{ItemKind, Solution, SolutionProject};

/// clangd 작업 폴더 안 파일 이름.
pub const FILE_NAME: &str = "compile_commands.json";

/// 컴파일 명령을 어디서 얻었는지.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdbSource {
    /// 이미 있던 compile_commands.json (루트 기준 경로). CMake 등.
    Existing(PathBuf),
    /// MSBuild `_PrintIntellisenseInfo` (Windows, Visual Studio 있음).
    MsBuild,
    /// `.vcxproj`를 직접 읽어 대략 만듦 (Visual Studio 없음, macOS).
    Vcxproj,
}

impl CdbSource {
    /// 상태 줄 말풍선용.
    pub fn label(&self) -> &'static str {
        match self {
            CdbSource::Existing(_) => "이미 있던 compile_commands.json",
            CdbSource::MsBuild => "Visual Studio",
            CdbSource::Vcxproj => "대략(.vcxproj)",
        }
    }
}

pub struct CdbRequest<'a> {
    pub root: &'a Path,
    /// 솔루션이 없으면 1번(이미 있는 파일)만 본다.
    pub solution: Option<&'a Solution>,
    pub vs: Option<&'a VsInstall>,
    /// 구성("Debug|x64"), 도구 집합 대신 쓰기.
    pub settings: &'a BuildSettings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdbReport {
    pub source: CdbSource,
    /// compile_commands.json을 쓴 폴더 = clangd 작업 폴더 (프로젝트 밖).
    pub dir: PathBuf,
    /// 명령이 있는 소스 파일 수.
    pub file_count: usize,
    /// 명령을 못 뽑은 프로젝트 (이름, 한 줄 이유). 나머지 프로젝트로는 계속한다.
    pub failed_projects: Vec<(String, String)>,
    /// 지난번과 명령이 달라진 파일 이름 (소문자). clangd를 띄우기 바로 전에 [`forget_index`]로
    /// 이 파일들의 색인 조각을 지운다 (돌고 있는 clangd가 다시 쓰지 않게, 멈춘 뒤에).
    pub stale_index: Vec<String>,
}

/// compile_commands.json 한 줄.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Entry {
    directory: String,
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<Vec<String>>,
}

/// 만들기 (블로킹, MSBuild면 프로젝트당 0.3~1초). 모듈 설명의 순서대로 처음 되는 것을 쓴다.
/// 하나도 못 만들면 Err.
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
        let stale_index = write_file(&dir, &bytes)?;
        return Ok(CdbReport {
            source: CdbSource::Existing(found),
            dir,
            file_count: entries.len(),
            failed_projects: Vec::new(),
            stale_index,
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
        let (entries, failed) = from_msbuild(req.root, solution, vs, req.settings, &configuration);
        if !entries.is_empty() {
            let stale_index = write_entries(&dir, &entries)?;
            return Ok(CdbReport {
                source: CdbSource::MsBuild,
                dir,
                file_count: entries.len(),
                failed_projects: failed,
                stale_index,
            });
        }
        failed_first = failed;
    }

    let (entries, failed) = from_vcxproj(req.root, solution, &configuration);
    if entries.is_empty() {
        let why = failed_first
            .iter()
            .chain(&failed)
            .map(|(name, why)| format!("{name}: {why}"))
            .next()
            .unwrap_or_else(|| "C/C++ 소스 파일이 없어요".to_string());
        return Err(io::Error::other(why));
    }
    let stale_index = write_entries(&dir, &entries)?;
    Ok(CdbReport {
        source: CdbSource::Vcxproj,
        dir,
        file_count: entries.len(),
        failed_projects: failed,
        stale_index,
    })
}

/// 이 프로젝트의 clangd 작업 폴더: `<앱 로컬 데이터>/clangd/<루트 폴더 이름>-<해시 8자>`
/// ([`crate::recent::local_data_dir`]). 그 폴더를 모르면 None.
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

/// 32비트 FNV-1a (Rust 버전이 바뀌어도 같은 값이어야 해서 표준 해시를 쓰지 않는다).
fn fnv1a(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in bytes {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// 바뀌면 컴파일 명령을 다시 만들어야 하는 파일인지 (루트 기준 경로).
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

// ───────────────────────────── 1. 이미 있는 파일 ─────────────────────────────

/// 루트, `build*/`·`cmake-build*/` 한 단계 아래, `out/build/*/` (Visual Studio CMake) 순. 루트 기준 경로.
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
    // 여럿이면 가장 최근 것.
    candidates.into_iter().max_by_key(|p| {
        std::fs::metadata(root.join(p))
            .and_then(|m| m.modified())
            .ok()
    })
}

// ───────────────────────────── 2. MSBuild ─────────────────────────────

/// MSBuild `_PrintIntellisenseInfo` 출력에서 읽은 것.
#[derive(Debug, Default, PartialEq, Eq)]
struct IntellisenseInfo {
    /// (파일들, 그 파일들의 cl.exe 옵션). 파일별 설정이 다르면 묶음이 여럿.
    groups: Vec<(Vec<String>, String)>,
    /// Visual Studio·Windows SDK 헤더 폴더 (`IncludePath`, 절대 경로만).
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

/// cl.exe 옵션 문자열을 낱말로 (따옴표 안 공백은 그대로, 따옴표 문자도 남긴다).
/// `\"`는 글자 따옴표, `\\"`는 역슬래시 + 따옴표 닫기 (Windows 명령줄 규칙).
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

/// 미리 컴파일된 헤더 옵션(`/Yu /Yc /Yl /Y- /Fp`)을 뺀다. clangd가 MSVC pch 파일을 못 읽는다.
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
            });
        }
    }
    out
}

/// 구성 "Debug|x64" → (Configuration, Platform). 솔루션 플랫폼 x86은 프로젝트에서 Win32.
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

/// 도구 집합: 설정한 것 → 프로젝트 것이 이 Visual Studio에 없으면 가장 새것 → 그대로.
fn intellisense_toolset(
    root: &Path,
    solution: &Solution,
    vs: &VsInstall,
    settings: &BuildSettings,
) -> Option<String> {
    if let Some(t) = &settings.toolset_override {
        return Some(t.clone());
    }
    let required = crate::build::required_toolsets(root, solution);
    if crate::build::missing_toolsets(&required, vs).is_empty() {
        return None;
    }
    vs.toolsets
        .iter()
        .filter_map(|t| {
            t.strip_prefix('v')
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| (n, t))
        })
        .max()
        .map(|(_, t)| t.clone())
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
    let toolset = intellisense_toolset(root, solution, vs, settings);
    let projects: Vec<&SolutionProject> = solution
        .projects
        .iter()
        .filter(|p| p.loaded && is_vcxproj(&p.path))
        .collect();
    // 프로젝트마다 MSBuild를 따로 띄운다. 4개씩 동시에.
    let results: Vec<(String, io::Result<String>, PathBuf)> = std::thread::scope(|s| {
        let mut out = Vec::new();
        for chunk in projects.chunks(4) {
            let handles: Vec<_> = chunk
                .iter()
                .map(|p| {
                    // 솔루션 구성이 아니라 `.sln`이 이 프로젝트에 지정한 구성으로 묻는다.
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

// ───────────────────────────── 3. .vcxproj 대략 ─────────────────────────────

/// `.vcxproj`에서 읽은 컴파일 설정 (구성에 맞는 것만).
#[derive(Debug, Default, PartialEq, Eq)]
struct VcxSettings {
    include_dirs: Vec<String>,
    defines: Vec<String>,
    /// `LanguageStandard` 값 ("stdcpp17").
    language_standard: Option<String>,
    unicode: bool,
}

/// `Condition`이 이 구성에 맞는지. 단순한 `'..'=='..'`·`!=`만 따지고, 모르는 꼴(`Exists(..)` 등)은 맞다고 본다.
fn condition_matches(condition: Option<&str>, configuration: &str) -> bool {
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

/// `<Tag ...>본문</Tag>` 묶음들 (여는 태그, 본문). 같은 이름이 안에 겹치지 않는다고 본다.
fn blocks<'a>(xml: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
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
            for v in element_values(cl, "LanguageStandard") {
                if !v.is_empty() {
                    s.language_standard = Some(v);
                }
            }
        }
    }
    s
}

/// 경로 매크로를 풀어 절대 경로로. 모르는 매크로가 남거나 이 OS에서 쓸 수 없는 경로면 None.
fn expand_dir(
    entry: &str,
    project_dir: &Path,
    sln_dir: &Path,
    vars: &[(&str, String)],
) -> Option<PathBuf> {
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
    if looks_absolute_windows(&s) {
        // Windows 절대 경로: Windows에서만 쓸 수 있다.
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

fn std_flag(language_standard: Option<&str>) -> &'static str {
    match language_standard.map(str::to_ascii_lowercase).as_deref() {
        Some("stdcpp14") => "c++14",
        Some("stdcpp20") => "c++20",
        Some("stdcpp23") => "c++23",
        Some("stdcpplatest") => "c++2c",
        // 적지 않았으면 MSVC 기본은 C++14지만, 대략 읽기에서는 넉넉하게 C++17로 읽는다.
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
    for d in &settings.include_dirs {
        if let Some(p) = expand_dir(d, &project_dir, &sln_dir, &vars) {
            let p = p.to_string_lossy().into_owned();
            flags.push(if windows {
                format!("/I{p}")
            } else {
                format!("-I{p}")
            });
        }
    }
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
                // MSVC 확장(`__declspec`, `__forceinline` 등)을 받아 준다.
                a.push("-fms-extensions".into());
                a
            };
            args.extend(flags.iter().cloned());
            args.push("-c".into());
            args.push(file.to_string_lossy().into_owned());
            Entry {
                directory: project_dir.to_string_lossy().into_owned(),
                file: file.to_string_lossy().into_owned(),
                command: None,
                arguments: Some(args),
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

// ───────────────────────────── 쓰기 ─────────────────────────────

fn write_entries(dir: &Path, entries: &[Entry]) -> io::Result<Vec<String>> {
    let json = serde_json::to_vec_pretty(entries).map_err(io::Error::other)?;
    write_file(dir, &json)
}

/// 임시 파일에 쓰고 바꿔치기 (clangd가 반쯤 쓴 파일을 읽지 않게).
/// 지난번 파일과 견줘 명령이 달라진 파일 이름을 돌려준다 ([`changed_files`]).
fn write_file(dir: &Path, bytes: &[u8]) -> io::Result<Vec<String>> {
    let changed = std::fs::read(dir.join(FILE_NAME))
        .map(|old| changed_files(&old, bytes))
        .unwrap_or_default();
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.persist(dir.join(FILE_NAME)).map_err(|e| e.error)?;
    Ok(changed)
}

/// 컴파일 명령 폴더 안에서 clangd가 배경 색인을 저장하는 곳.
fn index_dir(dir: &Path) -> PathBuf {
    dir.join(".cache").join("clangd").join("index")
}

/// 파일(절대 경로) → 그 파일의 명령 한 줄. 읽지 못하면 빈 목록.
fn commands_by_file(bytes: &[u8]) -> std::collections::HashMap<String, serde_json::Value> {
    let entries: Vec<serde_json::Value> = serde_json::from_slice(bytes).unwrap_or_default();
    entries
        .into_iter()
        .filter_map(|entry| {
            let file = Path::new(entry.get("file")?.as_str()?);
            let dir = Path::new(entry.get("directory")?.as_str()?);
            let key = dir.join(file).to_string_lossy().into_owned();
            Some((key, entry))
        })
        .collect()
}

/// 지난번과 명령이 달라진(새로 생긴) 파일 이름 (소문자, 이름순, 중복 없음).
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

/// 이 파일들(이름, 소문자, 이름순)의 clangd 색인 조각을 지운다. 지운 조각 수를 돌려준다.
/// clangd가 멈춰 있을 때 부른다 (돌고 있으면 다시 써 버릴 수 있다).
///
/// clangd는 파일 내용이 그대로면 명령이 바뀌어도 다시 색인하지 않아, 틀린 명령(include 경로 없음 등)으로
/// 만든 색인이 남는다 (실제 clangd로 확인). 조각이 없으면 clangd가 다음에 띄울 때 그 파일을 다시 색인한다.
/// 조각 이름은 `<파일 이름>.<경로 해시>.idx`인데 해시는 clangd 판마다 다를 수 있어 파일 이름으로만 고른다.
/// 그래서 다른 폴더의 같은 이름 파일 조각도 지워질 수 있다 (다시 색인될 뿐 틀리지 않는다).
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
        // `<파일 이름>.<16자리 해시>.idx`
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
        // 상대 경로(`Include\um`)는 뺀다.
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
        // `/Fo"..\\"`의 `\\"`는 따옴표를 닫는다 → 뒤 옵션이 한 낱말로 붙지 않는다.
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
        // 솔루션 "Release|x64"에서 Tools 프로젝트는 같은 이름의 구성이 없어 `.sln`이 "ToolDebug|Win32"를
        // 지정한다. 그 구성의 include 경로·define이 명령에 들어가야 한다 (전에는 하나도 안 들어갔다).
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
        // 처음 쓸 때(지난 파일 없음)는 바뀐 것이 없다.
        assert!(write_file(dir.path(), old.as_bytes()).unwrap().is_empty());

        // a.cpp만 명령이 바뀜(include 경로가 생김), b·c는 그대로.
        let new = format!(
            "[{},{},{}]",
            entry("a.cpp", r#""-I/p/inc","#),
            entry("b.cpp", r#""-I/p/inc","#),
            entry("c.cpp", "")
        );
        let stale = write_file(dir.path(), new.as_bytes()).unwrap();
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
        // 같은 내용을 다시 쓰면 바뀐 것이 없다.
        assert!(write_file(dir.path(), new.as_bytes()).unwrap().is_empty());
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
