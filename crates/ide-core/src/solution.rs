use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Solution {
    pub path: PathBuf,
    pub name: String,
    pub projects: Vec<SolutionProject>,
    pub configurations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolutionProject {
    pub name: String,
    pub path: PathBuf,
    pub solution_folder: Vec<String>,
    pub items: Vec<ProjectItem>,
    pub loaded: bool,
    pub configuration_map: Vec<(String, String)>,
}

impl SolutionProject {
    pub fn configuration_for(&self, solution_configuration: &str) -> String {
        self.configuration_map
            .iter()
            .find(|(sln, _)| sln.eq_ignore_ascii_case(solution_configuration))
            .map(|(_, project)| project.clone())
            .unwrap_or_else(|| solution_configuration.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectItem {
    pub path: PathBuf,
    pub filter: Option<String>,
    pub kind: ItemKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Source,
    Header,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolutionNode {
    Folder {
        name: String,
        children: Vec<SolutionNode>,
    },
    Project {
        name: String,
        path: PathBuf,
        loaded: bool,
        children: Vec<SolutionNode>,
    },
    File {
        name: String,
        path: PathBuf,
        kind: ItemKind,
    },
}

const SOLUTION_FOLDER_TYPE: &str = "2150E333-8FDC-42A3-9474-1A3956D46DE8";

const ITEM_ELEMENTS: &[&str] = &[
    "ClCompile",
    "ClInclude",
    "None",
    "Text",
    "CustomBuild",
    "ResourceCompile",
    "Image",
    "Natvis",
    "Xml",
    "Midl",
    "MASM",
    "FxCompile",
    "CopyFileToFolders",
    "Manifest",
    "Font",
    "Media",
    "CudaCompile",
];

const SOURCE_EXTENSIONS: &[&str] = &["cpp", "cc", "cxx", "c", "c++", "ixx", "cppm"];
const HEADER_EXTENSIONS: &[&str] = &["h", "hpp", "hxx", "hh", "inl", "ipp", "tpp"];

pub fn find_solutions(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| PathBuf::from(e.file_name()))
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("sln"))
        })
        .collect();
    found.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    found
}

pub fn last_vs_configuration(root: &Path, solution: &Solution) -> Option<String> {
    use std::io::Read;
    let sln = root.join(&solution.path);
    let dir = sln.parent()?.join(".vs").join(sln.file_stem()?);
    let suo = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path().join(".suo"))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .max()?
        .1;
    let mut file = cfb::open(&suo).ok()?;
    let mut streams: Vec<PathBuf> = file
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_path_buf())
        .collect();
    streams.sort_by_key(|p| !p.ends_with("SolutionConfiguration"));
    streams.into_iter().find_map(|path| {
        let mut bytes = Vec::new();
        file.open_stream(&path).ok()?.read_to_end(&mut bytes).ok()?;
        active_configuration(&bytes, &solution.configurations)
    })
}

fn active_configuration(stream: &[u8], configurations: &[String]) -> Option<String> {
    const KEY: &str = "activecfg";
    (0..2)
        .filter_map(|shift| {
            let units: Vec<u16> = stream
                .get(shift..)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let text = String::from_utf16_lossy(&units).to_ascii_lowercase();
            let rest = &text[text.find(KEY)? + KEY.len()..];
            configurations
                .iter()
                .filter_map(|c| {
                    let at = rest.find(&c.to_ascii_lowercase())?;
                    Some((at, std::cmp::Reverse(c.len()), c))
                })
                .min()
                .map(|(at, _, c)| (at, c.clone()))
        })
        .min()
        .map(|(_, c)| c)
}

pub fn load(root: &Path, sln: &Path) -> io::Result<Solution> {
    let mut cases = CaseResolver::new(root);
    let sln_rel = cases.resolve(&normalize(sln));
    let decoded = text::load(&root.join(&sln_rel))?;
    let parsed = parse_sln(&decoded.text);
    let sln_dir = sln_rel.parent().map(Path::to_path_buf).unwrap_or_default();

    let mut projects = Vec::new();
    for p in &parsed.projects {
        if p.is_folder {
            continue;
        }
        let rel = cases.resolve(&join_entry(&sln_dir, &p.path));
        let solution_folder = folder_chain(&parsed, &p.guid);
        let (items, loaded) = match load_vcxproj(root, &rel, &sln_dir, &mut cases) {
            Some(items) => (items, true),
            None => (Vec::new(), false),
        };
        projects.push(SolutionProject {
            name: p.name.clone(),
            path: rel,
            solution_folder,
            items,
            loaded,
            configuration_map: parsed
                .project_configs
                .get(&p.guid)
                .cloned()
                .unwrap_or_default(),
        });
    }

    let name = sln_rel
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Solution {
        path: sln_rel,
        name,
        projects,
        configurations: parsed.configurations,
    })
}

impl Solution {
    pub fn tree(&self) -> Vec<SolutionNode> {
        let mut top = Builder::default();
        for project in &self.projects {
            let mut inner = Builder::default();
            for item in &project.items {
                let filter_parts: Vec<&str> = item
                    .filter
                    .as_deref()
                    .map(|f| f.split(['\\', '/']).filter(|s| !s.is_empty()).collect())
                    .unwrap_or_default();
                let name = item
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                inner
                    .folder_mut(&filter_parts)
                    .files
                    .push(SolutionNode::File {
                        name,
                        path: item.path.clone(),
                        kind: item.kind,
                    });
            }
            let folder: Vec<&str> = project.solution_folder.iter().map(String::as_str).collect();
            top.folder_mut(&folder)
                .projects
                .push(SolutionNode::Project {
                    name: project.name.clone(),
                    path: project.path.clone(),
                    loaded: project.loaded,
                    children: inner.finish(),
                });
        }
        top.finish()
    }

    pub fn locate(&self, path: &Path) -> Option<(&SolutionProject, Option<&str>)> {
        let key = path_key(&normalize(path));
        self.projects.iter().find_map(|project| {
            project
                .items
                .iter()
                .find(|item| path_key(&item.path) == key)
                .map(|item| (project, item.filter.as_deref()))
        })
    }
}

pub fn current_branch(root: &Path) -> Option<String> {
    let start = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut dir = Some(start.as_path());
    while let Some(d) = dir {
        let dot_git = d.join(".git");
        if let Some(git_dir) = git_dir_of(&dot_git) {
            let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
            let head = head.trim();
            if let Some(reference) = head.strip_prefix("ref:") {
                let reference = reference.trim();
                return Some(
                    reference
                        .strip_prefix("refs/heads/")
                        .unwrap_or(reference)
                        .to_string(),
                );
            }
            if head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(head[..7].to_string());
            }
            return None;
        }
        dir = d.parent();
    }
    None
}

fn git_dir_of(dot_git: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(dot_git).ok()?;
    if meta.is_dir() {
        return Some(dot_git.to_path_buf());
    }
    let content = std::fs::read_to_string(dot_git).ok()?;
    let target = content
        .lines()
        .find_map(|l| l.trim().strip_prefix("gitdir:"))?
        .trim();
    let target = PathBuf::from(target);
    let resolved = if target.is_absolute() {
        target
    } else {
        dot_git.parent()?.join(target)
    };
    resolved.is_dir().then_some(resolved)
}

struct SlnProject {
    is_folder: bool,
    name: String,
    path: String,
    guid: String,
}

struct ParsedSln {
    projects: Vec<SlnProject>,
    configurations: Vec<String>,
    nested: HashMap<String, String>,
    project_configs: HashMap<String, Vec<(String, String)>>,
}

fn parse_sln(text: &str) -> ParsedSln {
    let mut projects = Vec::new();
    let mut configurations = Vec::new();
    let mut nested = HashMap::new();
    let mut project_configs: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut section: Option<String> = None;

    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Project(") {
            if let Some(p) = parse_project_line(rest) {
                projects.push(p);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("GlobalSection(") {
            section = rest.split(')').next().map(str::to_string);
            continue;
        }
        if line.starts_with("EndGlobalSection") {
            section = None;
            continue;
        }
        let Some((left, right)) = line.split_once('=') else {
            continue;
        };
        match section.as_deref() {
            Some("SolutionConfigurationPlatforms") => {
                let config = left.trim();
                if !config.is_empty() && !configurations.iter().any(|c| c == config) {
                    configurations.push(config.to_string());
                }
            }
            Some("NestedProjects") => {
                nested.insert(guid_key(left), guid_key(right));
            }
            Some("ProjectConfigurationPlatforms") => {
                let Some(key) = left.trim().strip_suffix(".ActiveCfg") else {
                    continue;
                };
                let Some((guid, sln_config)) = key.split_once('.') else {
                    continue;
                };
                let project_config = right.trim();
                if sln_config.is_empty() || project_config.is_empty() {
                    continue;
                }
                project_configs
                    .entry(guid_key(guid))
                    .or_default()
                    .push((sln_config.to_string(), project_config.to_string()));
            }
            _ => {}
        }
    }
    ParsedSln {
        projects,
        configurations,
        nested,
        project_configs,
    }
}

fn parse_project_line(rest: &str) -> Option<SlnProject> {
    let quoted: Vec<&str> = rest.split('"').skip(1).step_by(2).collect();
    let [kind, name, path, guid, ..] = quoted.as_slice() else {
        return None;
    };
    Some(SlnProject {
        is_folder: guid_key(kind) == SOLUTION_FOLDER_TYPE,
        name: name.to_string(),
        path: path.to_string(),
        guid: guid_key(guid),
    })
}

fn guid_key(s: &str) -> String {
    s.trim()
        .trim_matches(|c| c == '{' || c == '}')
        .to_ascii_uppercase()
}

fn folder_chain(parsed: &ParsedSln, guid: &str) -> Vec<String> {
    let mut chain = Vec::new();
    let mut current = guid.to_string();
    for _ in 0..64 {
        let Some(parent) = parsed.nested.get(&current) else {
            break;
        };
        let Some(folder) = parsed
            .projects
            .iter()
            .find(|p| p.is_folder && &p.guid == parent)
        else {
            break;
        };
        chain.push(folder.name.clone());
        current = parent.clone();
    }
    chain.reverse();
    chain
}

fn load_vcxproj(
    root: &Path,
    rel: &Path,
    sln_dir: &Path,
    cases: &mut CaseResolver,
) -> Option<Vec<ProjectItem>> {
    let decoded = text::load(&root.join(rel)).ok()?;
    let project_dir = rel.parent().map(Path::to_path_buf).unwrap_or_default();

    let mut filters: HashMap<String, String> = HashMap::new();
    let mut filters_path = rel.as_os_str().to_owned();
    filters_path.push(".filters");
    let filters_rel = cases.resolve(Path::new(&filters_path));
    if let Ok(f) = text::load(&root.join(&filters_rel)) {
        for entry in scan_items(&f.text) {
            if let Some(filter) = entry.filter
                && let Some(path) = expand_entry(&entry.include, &project_dir, sln_dir)
            {
                filters.insert(path_key(&path), filter);
            }
        }
    }

    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in scan_items(&decoded.text) {
        if entry.include.contains('*') {
            continue;
        }
        let Some(path) = expand_entry(&entry.include, &project_dir, sln_dir) else {
            continue;
        };
        let path = cases.resolve(&path);
        let key = path_key(&path);
        if !seen.insert(key.clone()) {
            continue;
        }
        let kind = match entry.element.as_str() {
            "ClCompile" => ItemKind::Source,
            "ClInclude" => ItemKind::Header,
            _ => kind_by_extension(&path),
        };
        items.push(ProjectItem {
            filter: filters.get(&key).cloned(),
            path,
            kind,
        });
    }
    Some(items)
}

fn expand_entry(entry: &str, project_dir: &Path, sln_dir: &Path) -> Option<PathBuf> {
    const PROJECT_MACROS: &[&str] = &[
        "$(MSBuildThisFileDirectory)",
        "$(MSBuildProjectDirectory)",
        "$(ProjectDir)",
    ];
    let entry = entry.trim();
    let lower = entry.to_ascii_lowercase();
    let mut base = project_dir;
    let mut rest = entry;
    if let Some(m) = PROJECT_MACROS
        .iter()
        .find(|m| lower.starts_with(&m.to_ascii_lowercase()))
    {
        rest = &entry[m.len()..];
    } else if lower.starts_with("$(solutiondir)") {
        base = sln_dir;
        rest = &entry["$(SolutionDir)".len()..];
    }
    if rest.contains("$(") {
        return None;
    }
    Some(join_entry(base, rest))
}

fn kind_by_extension(path: &Path) -> ItemKind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if SOURCE_EXTENSIONS.contains(&ext.as_str()) {
        ItemKind::Source
    } else if HEADER_EXTENSIONS.contains(&ext.as_str()) {
        ItemKind::Header
    } else {
        ItemKind::Other
    }
}

struct ScannedItem {
    element: String,
    include: String,
    filter: Option<String>,
}

fn scan_items(xml: &str) -> Vec<ScannedItem> {
    let mut out: Vec<ScannedItem> = Vec::new();
    let mut open: Option<String> = None;
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        rest = &rest[end.min(rest.len())..];

        if tag.starts_with('!') || tag.starts_with('?') {
            continue;
        }
        if let Some(closing) = tag.strip_prefix('/') {
            if open.as_deref() == Some(closing.trim()) {
                open = None;
            }
            continue;
        }
        let self_closing = tag.trim_end().ends_with('/');
        let name = tag
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");

        if name == "Filter" && open.is_some() && !self_closing && !tag.contains("Include=") {
            let body = rest.strip_prefix('>').unwrap_or(rest);
            let value_end = body.find('<').unwrap_or(body.len());
            let value = unescape(body[..value_end].trim());
            if let Some(last) = out.last_mut()
                && !value.is_empty()
            {
                last.filter = Some(value);
            }
            continue;
        }

        if ITEM_ELEMENTS.contains(&name)
            && let Some(include) = attribute(tag, "Include")
        {
            out.push(ScannedItem {
                element: name.to_string(),
                include: unescape(&include),
                filter: None,
            });
            open = (!self_closing).then(|| name.to_string());
        }
    }
    out
}

pub(crate) fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut search = tag;
    while let Some(i) = search.find(name) {
        let before_ok = i == 0
            || search[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        let after = search[i + name.len()..].trim_start();
        if before_ok && let Some(after_eq) = after.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            let quote = after_eq.chars().next()?;
            if quote == '"' || quote == '\'' {
                let value = &after_eq[1..];
                let close = value.find(quote)?;
                return Some(value[..close].to_string());
            }
        }
        search = &search[i + name.len()..];
    }
    None
}

pub(crate) fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out: Vec<Component> = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.last(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(c);
                }
            }
            other => out.push(other),
        }
    }
    out.iter().collect()
}

pub(crate) fn join_entry(base_dir: &Path, entry: &str) -> PathBuf {
    let entry = entry.trim().replace('\\', "/");
    let relative: PathBuf = entry.split('/').filter(|s| !s.is_empty()).collect();
    normalize(&base_dir.join(relative))
}

pub(crate) fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

struct CaseResolver {
    root: PathBuf,
    listings: HashMap<PathBuf, HashMap<String, OsString>>,
}

impl CaseResolver {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            listings: HashMap::new(),
        }
    }

    fn resolve(&mut self, rel: &Path) -> PathBuf {
        let mut current = PathBuf::new();
        let mut components = rel.components();
        while let Some(c) = components.next() {
            let Component::Normal(part) = c else {
                current.push(c.as_os_str());
                continue;
            };
            let listing = self.listings.entry(current.clone()).or_insert_with(|| {
                std::fs::read_dir(self.root.join(&current))
                    .map(|rd| {
                        rd.flatten()
                            .map(|e| {
                                (
                                    e.file_name().to_string_lossy().to_lowercase(),
                                    e.file_name(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            });
            match listing.get(&part.to_string_lossy().to_lowercase()) {
                Some(real) => current.push(real),
                None => {
                    current.push(part);
                    for rest in components.by_ref() {
                        current.push(rest.as_os_str());
                    }
                    break;
                }
            }
        }
        current
    }
}

#[derive(Default)]
struct Builder {
    folders: Vec<(String, Builder)>,
    projects: Vec<SolutionNode>,
    files: Vec<SolutionNode>,
}

impl Builder {
    fn folder_mut(&mut self, parts: &[&str]) -> &mut Builder {
        let Some((first, rest)) = parts.split_first() else {
            return self;
        };
        let index = match self
            .folders
            .iter()
            .position(|(n, _)| n.eq_ignore_ascii_case(first))
        {
            Some(i) => i,
            None => {
                self.folders.push((first.to_string(), Builder::default()));
                self.folders.len() - 1
            }
        };
        self.folders[index].1.folder_mut(rest)
    }

    fn finish(self) -> Vec<SolutionNode> {
        let mut folders: Vec<SolutionNode> = self
            .folders
            .into_iter()
            .map(|(name, b)| SolutionNode::Folder {
                name,
                children: b.finish(),
            })
            .collect();
        let mut projects = self.projects;
        let mut files = self.files;
        folders.sort_by_key(sort_key);
        projects.sort_by_key(sort_key);
        files.sort_by_key(sort_key);
        folders.extend(projects);
        folders.extend(files);
        folders
    }
}

fn sort_key(node: &SolutionNode) -> String {
    match node {
        SolutionNode::Folder { name, .. }
        | SolutionNode::Project { name, .. }
        | SolutionNode::File { name, .. } => name.to_lowercase(),
    }
}

pub fn is_solution_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("sln"))
}

pub const SOLUTION_SEARCH_DEPTH: usize = 3;

const SOLUTION_SKIP_DIRS: &[&str] = &["bin", "win32", "arm64", "ipch"];

fn skip_for_solution_search(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    SOLUTION_SKIP_DIRS.contains(&lower.as_str())
        || crate::symbols::LIBRARY_DIRS.contains(&lower.as_str())
        || crate::project::ALWAYS_IGNORED
            .iter()
            .any(|d| d.eq_ignore_ascii_case(name))
}

pub fn find_solutions_deep(root: &Path) -> Vec<PathBuf> {
    let mut builder = crate::project::walker(root, Some(SOLUTION_SEARCH_DEPTH + 1));
    builder.filter_entry(|entry| {
        entry.depth() == 0
            || !(entry.file_type().is_some_and(|t| t.is_dir())
                && skip_for_solution_search(entry.file_name()))
    });
    let mut found: Vec<PathBuf> = builder
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && is_solution_file(e.path()))
        .filter_map(|e| e.path().strip_prefix(root).ok().map(Path::to_path_buf))
        .collect();
    found.sort_by_cached_key(|p| (p.components().count(), path_key(p)));
    found
}

pub fn pick_solution(found: &[PathBuf], saved: Option<&Path>) -> Option<PathBuf> {
    if let Some(saved) = saved {
        let key = path_key(&normalize(saved));
        if let Some(p) = found.iter().find(|p| path_key(p) == key) {
            return Some(p.clone());
        }
    }
    found
        .iter()
        .find(|p| p.components().count() == 1)
        .or_else(|| found.first())
        .cloned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPlan {
    pub root: PathBuf,
    pub solutions: Vec<PathBuf>,
    pub solution: Option<PathBuf>,
    pub chosen_by_user: bool,
    pub outside_files: usize,
}

pub fn plan_open(path: &Path) -> io::Result<OpenPlan> {
    let meta = std::fs::metadata(path)?;
    if meta.is_dir() {
        let root = canonical(path)?;
        let mut solutions = find_solutions_deep(&root);
        let saved = crate::build::BuildSettings::load(&root)
            .ok()
            .and_then(|s| s.solution)
            .map(|s| normalize(&s))
            .filter(|s| {
                s.components().all(|c| matches!(c, Component::Normal(_)))
                    && is_solution_file(s)
                    && root.join(s).is_file()
            });
        if let Some(saved) = &saved
            && !contains_path(&solutions, saved)
        {
            solutions.insert(0, saved.clone());
        }
        let solution = pick_solution(&solutions, saved.as_deref());
        return Ok(OpenPlan {
            root,
            solutions,
            solution,
            chosen_by_user: false,
            outside_files: 0,
        });
    }
    if meta.is_file() && is_solution_file(path) {
        let sln_abs = canonical(path)?;
        let picked = root_for_solution(&sln_abs, home_dir().as_deref())?;
        let mut solutions = find_solutions_deep(&picked.root);
        if !contains_path(&solutions, &picked.solution) {
            solutions.insert(0, picked.solution.clone());
        }
        return Ok(OpenPlan {
            root: picked.root,
            solutions,
            solution: Some(picked.solution),
            chosen_by_user: true,
            outside_files: picked.outside_files,
        });
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "폴더나 솔루션(.sln) 파일이 아님",
    ))
}

fn contains_path(list: &[PathBuf], path: &Path) -> bool {
    let key = path_key(path);
    list.iter().any(|p| path_key(p) == key)
}

fn canonical(path: &Path) -> io::Result<PathBuf> {
    Ok(crate::project::strip_verbatim_prefix(
        std::fs::canonicalize(path)?,
    ))
}

fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = PathBuf::from(std::env::var_os(var).filter(|v| !v.is_empty())?);
    Some(canonical(&home).unwrap_or(home))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SolutionRoot {
    root: PathBuf,
    solution: PathBuf,
    outside_files: usize,
}

fn root_for_solution(sln_abs: &Path, home: Option<&Path>) -> io::Result<SolutionRoot> {
    let (Some(sln_dir), Some(file_name)) = (sln_abs.parent(), sln_abs.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "솔루션 폴더를 알 수 없음",
        ));
    };
    let sln = load(sln_dir, Path::new(file_name))?;
    let mut needs = Vec::new();
    for project in &sln.projects {
        let paths = std::iter::once(&project.path).chain(project.items.iter().map(|i| &i.path));
        for p in paths {
            if sln_dir.join(p).exists() {
                needs.push(
                    p.components()
                        .take_while(|c| matches!(c, Component::ParentDir))
                        .count(),
                );
            }
        }
    }
    let limit = climb_limit(sln_dir, home);
    let levels = needs.iter().copied().max().unwrap_or(0).min(limit);
    let outside_files = needs.iter().filter(|&&n| n > limit).count();
    let root = sln_dir
        .ancestors()
        .nth(levels)
        .unwrap_or(sln_dir)
        .to_path_buf();
    let solution = sln_abs
        .strip_prefix(&root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| PathBuf::from(file_name));
    Ok(SolutionRoot {
        root,
        solution,
        outside_files,
    })
}

fn climb_limit(sln_dir: &Path, home: Option<&Path>) -> usize {
    let git_root = sln_dir.ancestors().find(|d| d.join(".git").exists());
    let mut levels = 0;
    let mut current = sln_dir;
    loop {
        if git_root == Some(current) {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent.parent().is_none() || home.is_some_and(|h| h.starts_with(parent)) {
            break;
        }
        levels += 1;
        current = parent;
    }
    levels
}

#[cfg(test)]
mod tests {

    fn suo_stream(units: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for part in units.split('\u{0}') {
            out.extend(part.encode_utf16().flat_map(u16::to_le_bytes));
            out.extend([0x08, 0x00, 0x20, 0x00, 0x00, 0x00]);
        }
        out
    }

    #[test]
    fn reads_last_visual_studio_configuration() {
        let configs: Vec<String> = ["Debug|x64", "Release|x64", "UnityRelease|x64"]
            .map(String::from)
            .to_vec();
        let stream =
            suo_stream("MultiStartupProj=\u{0}Release|x64;ActiveCfg=\u{0}UnityRelease|x64;");
        assert_eq!(
            active_configuration(&stream, &configs).as_deref(),
            Some("UnityRelease|x64")
        );
        let mut odd = vec![0u8];
        odd.extend(&stream);
        assert_eq!(
            active_configuration(&odd, &configs).as_deref(),
            Some("UnityRelease|x64")
        );
        assert_eq!(
            active_configuration(&suo_stream("ActiveCfg=\u{0}Ship|x64;"), &configs),
            None
        );
        assert_eq!(active_configuration(&[], &configs), None);

        let tmp = tempfile::tempdir().unwrap();
        let solution = Solution {
            path: PathBuf::from("Trunk.sln"),
            name: "Trunk".into(),
            projects: Vec::new(),
            configurations: configs.clone(),
        };
        assert_eq!(last_vs_configuration(tmp.path(), &solution), None);
        let dir = tmp.path().join(".vs/Trunk/v17");
        std::fs::create_dir_all(&dir).unwrap();
        let mut suo = cfb::create(dir.join(".suo")).unwrap();
        let mut other = suo.create_stream("/DebuggerWatches").unwrap();
        std::io::Write::write_all(&mut other, &suo_stream("ActiveCfg=\u{0}Debug|x64;")).unwrap();
        drop(other);
        let mut config = suo.create_stream("/SolutionConfiguration").unwrap();
        std::io::Write::write_all(&mut config, &stream).unwrap();
        drop(config);
        suo.flush().unwrap();
        drop(suo);
        assert_eq!(
            last_vs_configuration(tmp.path(), &solution).as_deref(),
            Some("UnityRelease|x64")
        );
    }
    use super::*;

    fn sample_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server")
    }

    fn fixture_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/solution-multi")
    }

    fn names(nodes: &[SolutionNode]) -> Vec<String> {
        nodes.iter().map(sort_key).collect()
    }

    fn children<'a>(nodes: &'a [SolutionNode], name: &str) -> &'a [SolutionNode] {
        nodes
            .iter()
            .find_map(|n| match n {
                SolutionNode::Folder { name: n, children }
                | SolutionNode::Project {
                    name: n, children, ..
                } if n.eq_ignore_ascii_case(name) => Some(children.as_slice()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name} 없음: {:?}", names(nodes)))
    }

    #[test]
    fn finds_solution_in_sample() {
        assert_eq!(
            find_solutions(&sample_root()),
            vec![PathBuf::from("GameServer.sln")]
        );
        assert!(find_solutions(&sample_root().join("src")).is_empty());
    }

    #[test]
    fn loads_sample_solution_with_filters() {
        let root = sample_root();
        let sln = load(&root, Path::new("GameServer.sln")).unwrap();
        assert_eq!(sln.name, "GameServer");
        assert_eq!(sln.configurations, vec!["Debug|x64", "Release|x64"]);
        assert_eq!(sln.projects.len(), 1);
        let project = &sln.projects[0];
        assert_eq!(project.name, "GameServer");
        assert_eq!(project.path, PathBuf::from("GameServer.vcxproj"));
        assert!(project.loaded);
        assert!(project.solution_folder.is_empty());

        let handler = project
            .items
            .iter()
            .find(|i| i.path == Path::new("src/net/PacketHandler.cpp"))
            .expect("PacketHandler.cpp");
        assert_eq!(handler.kind, ItemKind::Source);
        assert_eq!(handler.filter.as_deref(), Some("Source Files\\net"));
        let macros = project
            .items
            .iter()
            .find(|i| i.path == Path::new("src/common/Macros.h"))
            .expect("Macros.h");
        assert_eq!(macros.kind, ItemKind::Header);

        let tree = sln.tree();
        assert_eq!(names(&tree), vec!["gameserver"]);
        let top = children(&tree, "GameServer");
        assert!(names(top).starts_with(&["header files".to_string(), "source files".to_string()]));
        let net = children(children(top, "Source Files"), "net");
        assert_eq!(names(net), vec!["packethandler.cpp", "session.cpp"]);

        let (p, filter) = sln.locate(Path::new("src/net/PacketHandler.cpp")).unwrap();
        assert_eq!(p.name, "GameServer");
        assert_eq!(filter, Some("Source Files\\net"));
        assert!(
            sln.locate(Path::new("SRC\\net\\packethandler.cpp"))
                .is_some()
        );
        assert!(sln.locate(Path::new("src/unknown.cpp")).is_none());
    }

    #[test]
    fn multi_project_solution_with_folders_and_missing_parts() {
        let root = fixture_root();
        assert_eq!(find_solutions(&root), vec![PathBuf::from("Multi.sln")]);
        let sln = load(&root, Path::new("Multi.sln")).unwrap();
        assert_eq!(
            sln.configurations,
            vec!["Debug|x64", "Release|x64", "Debug|Win32"]
        );
        let by_name = |n: &str| sln.projects.iter().find(|p| p.name == n).unwrap();

        let core = by_name("Core");
        assert_eq!(core.solution_folder, vec!["Libs", "Engine"]);
        assert!(core.loaded);
        assert!(core.items.iter().all(|i| i.filter.is_none()));
        assert!(
            core.items
                .iter()
                .any(|i| i.path == Path::new("Libs/Core/Log.cpp")),
            "{:?}",
            core.items
        );

        let ghost = by_name("Ghost");
        assert!(!ghost.loaded);
        assert!(ghost.items.is_empty());

        let server = by_name("Server");
        let readme = server
            .items
            .iter()
            .find(|i| i.path == Path::new("Server/README.md"))
            .unwrap();
        assert_eq!(readme.kind, ItemKind::Other);
        assert!(
            server
                .items
                .iter()
                .all(|i| !i.path.to_string_lossy().contains('*'))
        );
        let mains = server
            .items
            .iter()
            .filter(|i| i.path == Path::new("Server/src/main.cpp"))
            .count();
        assert_eq!(mains, 1);
        let world = server
            .items
            .iter()
            .find(|i| i.path == Path::new("Server/src/World & Zone.h"))
            .expect("&amp; 풀기");
        assert_eq!(world.filter.as_deref(), Some("World"));

        assert!(
            server
                .items
                .iter()
                .any(|i| i.path == Path::new("Server/include/Config.h"))
        );
        assert!(
            server
                .items
                .iter()
                .any(|i| i.path == Path::new("Libs/Core/Log.h"))
        );
        assert!(
            server
                .items
                .iter()
                .all(|i| !i.path.to_string_lossy().contains("Nope"))
        );

        let tree = sln.tree();
        assert_eq!(names(&tree), vec!["libs", "ghost", "server"]);
        let engine = children(children(&tree, "Libs"), "Engine");
        assert_eq!(names(engine), vec!["core"]);
        let server_children = children(&tree, "Server");
        assert_eq!(
            names(server_children),
            vec![
                "network",
                "world",
                "config.h",
                "log.h",
                "main.cpp",
                "readme.md"
            ]
        );
    }

    #[test]
    fn reads_project_configuration_map() {
        let text = "Project(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"Tools\", \"Tools\\Tools.vcxproj\", \"{22222222-2222-2222-2222-222222222222}\"\r\nEndProject\r\nGlobal\r\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\r\n\t\tDebug|x64 = Debug|x64\r\n\t\tRelease|x64 = Release|x64\r\n\tEndGlobalSection\r\n\tGlobalSection(ProjectConfigurationPlatforms) = postSolution\r\n\t\t{22222222-2222-2222-2222-222222222222}.Debug|x64.ActiveCfg = ToolDebug|Win32\r\n\t\t{22222222-2222-2222-2222-222222222222}.Debug|x64.Build.0 = ToolDebug|Win32\r\n\t\t{22222222-2222-2222-2222-222222222222}.Release|x64.ActiveCfg = ToolDebug|Win32\r\n\tEndGlobalSection\r\nEndGlobal\r\n";
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("All.sln"), text).unwrap();
        let sln = load(dir.path(), Path::new("All.sln")).unwrap();
        let tools = &sln.projects[0];
        assert_eq!(
            tools.configuration_map,
            [
                ("Debug|x64".to_string(), "ToolDebug|Win32".to_string()),
                ("Release|x64".to_string(), "ToolDebug|Win32".to_string()),
            ]
        );
        assert_eq!(tools.configuration_for("release|X64"), "ToolDebug|Win32");
        assert_eq!(tools.configuration_for("Profile|x64"), "Profile|x64");
    }

    #[test]
    fn reads_utf16_solution() {
        let dir = tempfile::tempdir().unwrap();
        let text = "\u{feff}Microsoft Visual Studio Solution File, Format Version 12.00\r\nProject(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"App\", \"App\\App.vcxproj\", \"{11111111-1111-1111-1111-111111111111}\"\r\nEndProject\r\nGlobal\r\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\r\n\t\tDebug|x64 = Debug|x64\r\n\tEndGlobalSection\r\nEndGlobal\r\n";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(dir.path().join("App.sln"), bytes).unwrap();
        let sln = load(dir.path(), Path::new("App.sln")).unwrap();
        assert_eq!(sln.projects.len(), 1);
        assert_eq!(sln.projects[0].path, PathBuf::from("App/App.vcxproj"));
        assert!(!sln.projects[0].loaded);
        assert_eq!(sln.configurations, vec!["Debug|x64"]);
    }

    #[test]
    fn missing_solution_is_error() {
        assert!(load(&sample_root(), Path::new("Nope.sln")).is_err());
    }

    #[test]
    fn reads_git_branch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(current_branch(root), None);

        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/feature/rider-ui\n").unwrap();
        std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
        assert_eq!(
            current_branch(&root.join("sub/deeper")).as_deref(),
            Some("feature/rider-ui")
        );

        std::fs::write(
            root.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(current_branch(root).as_deref(), Some("0123456"));

        let wt = root.join("wt");
        std::fs::create_dir_all(root.join(".git/worktrees/wt")).unwrap();
        std::fs::write(
            root.join(".git/worktrees/wt/HEAD"),
            "ref: refs/heads/side\n",
        )
        .unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../.git/worktrees/wt\n").unwrap();
        assert_eq!(current_branch(&wt).as_deref(), Some("side"));
    }

    #[test]
    fn scans_items_and_filters() {
        let xml = r#"<?xml version="1.0"?>
<Project>
  <ItemGroup>
    <ProjectConfiguration Include="Debug|x64" />
    <Filter Include="Source Files" />
  </ItemGroup>
  <ItemGroup>
    <ClCompile Include="a.cpp">
      <Filter>Source Files</Filter>
    </ClCompile>
    <ClInclude Include='b.h' />
    <None Include="c.txt"><Filter>Misc</Filter></None>
  </ItemGroup>
</Project>"#;
        let items = scan_items(xml);
        let got: Vec<(&str, &str, Option<&str>)> = items
            .iter()
            .map(|i| (i.element.as_str(), i.include.as_str(), i.filter.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("ClCompile", "a.cpp", Some("Source Files")),
                ("ClInclude", "b.h", None),
                ("None", "c.txt", Some("Misc")),
            ]
        );
    }

    #[test]
    #[ignore]
    fn real_solution_from_env() {
        let Ok(root) = std::env::var("IDE_SLN_ROOT") else {
            println!("IDE_SLN_ROOT 없음");
            return;
        };
        let root = PathBuf::from(root);
        let slns = find_solutions(&root);
        println!(
            "솔루션 {}개, 브랜치 {:?}",
            slns.len(),
            current_branch(&root)
        );
        for sln in slns {
            let t = std::time::Instant::now();
            let solution = load(&root, &sln).unwrap();
            println!(
                "{}: 프로젝트 {}개, 구성 {:?}, {:?}",
                solution.name,
                solution.projects.len(),
                solution.configurations,
                t.elapsed()
            );
            for p in &solution.projects {
                let filters: std::collections::HashSet<_> =
                    p.items.iter().filter_map(|i| i.filter.as_deref()).collect();
                let missing = p
                    .items
                    .iter()
                    .filter(|i| !root.join(&i.path).exists())
                    .count();
                println!(
                    "  {} loaded={} 폴더={:?} 파일={} 필터={} 없는파일={}",
                    p.name,
                    p.loaded,
                    p.solution_folder,
                    p.items.len(),
                    filters.len(),
                    missing
                );
            }
        }
    }

    #[test]
    #[ignore]
    fn perf_six_projects() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut sln = String::from("Microsoft Visual Studio Solution File, Format Version 12.00\n");
        for p in 0..6 {
            let name = format!("Proj{p}");
            sln.push_str(&format!(
                "Project(\"{{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}}\") = \"{name}\", \"{name}\\{name}.vcxproj\", \"{{00000000-0000-0000-0000-00000000000{p}}}\"\nEndProject\n"
            ));
            std::fs::create_dir_all(root.join(&name).join("src")).unwrap();
            let mut proj = String::from("<Project><ItemGroup>\n");
            let mut filters = String::from("<Project><ItemGroup>\n");
            for f in 0..1000 {
                let file = format!("src\\File{f}.cpp");
                std::fs::write(root.join(&name).join(format!("src/File{f}.cpp")), "").unwrap();
                proj.push_str(&format!("<ClCompile Include=\"{file}\" />\n"));
                filters.push_str(&format!(
                    "<ClCompile Include=\"{file}\"><Filter>Group{}</Filter></ClCompile>\n",
                    f % 20
                ));
            }
            proj.push_str("</ItemGroup></Project>\n");
            filters.push_str("</ItemGroup></Project>\n");
            std::fs::write(root.join(&name).join(format!("{name}.vcxproj")), proj).unwrap();
            std::fs::write(
                root.join(&name).join(format!("{name}.vcxproj.filters")),
                filters,
            )
            .unwrap();
        }
        std::fs::write(root.join("Big.sln"), sln).unwrap();

        let t = std::time::Instant::now();
        let solution = load(root, Path::new("Big.sln")).unwrap();
        let load_time = t.elapsed();
        let t = std::time::Instant::now();
        let tree = solution.tree();
        let tree_time = t.elapsed();
        println!(
            "load: {load_time:?}, tree: {tree_time:?} (프로젝트 {}, 파일 {})",
            tree.len(),
            solution
                .projects
                .iter()
                .map(|p| p.items.len())
                .sum::<usize>()
        );
    }

    fn nested_root() -> PathBuf {
        std::fs::canonicalize(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/solution-nested"),
        )
        .map(crate::project::strip_verbatim_prefix)
        .unwrap()
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    fn write_sln(path: &Path, projects: &[&str]) {
        let mut text =
            String::from("Microsoft Visual Studio Solution File, Format Version 12.00\n");
        for (i, p) in projects.iter().enumerate() {
            text.push_str(&format!(
                "Project(\"{{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}}\") = \"P{i}\", \"{p}\", \"{{DDDDDDDD-0000-0000-0000-00000000000{i}}}\"\nEndProject\n"
            ));
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn write_vcxproj(path: &Path, items: &[&str]) {
        let mut text = String::from("<Project><ItemGroup>\n");
        for item in items {
            text.push_str(&format!("<ClCompile Include=\"{item}\" />\n"));
            let file = path.parent().unwrap().join(item);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "int x;\n").unwrap();
        }
        text.push_str("</ItemGroup></Project>\n");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn real(path: &Path) -> PathBuf {
        crate::project::strip_verbatim_prefix(std::fs::canonicalize(path).unwrap())
    }

    #[test]
    fn solution_file_extension_ignores_case() {
        assert!(is_solution_file(Path::new("a/Game.sln")));
        assert!(is_solution_file(Path::new("GAME.SLN")));
        assert!(!is_solution_file(Path::new("Game.slnx")));
        assert!(!is_solution_file(Path::new("sln")));
    }

    #[test]
    fn deep_search_finds_nested_solutions_and_skips_libraries_and_deep_folders() {
        let found = find_solutions_deep(&nested_root());
        assert_eq!(found, paths(&["Server/Game.sln", "Tools/Tools.sln"]));
    }

    #[test]
    fn pick_prefers_saved_then_top_level_then_first() {
        let found = paths(&["Server/Game.sln", "Tools/Tools.sln", "Top.sln"]);
        assert_eq!(
            pick_solution(&found, Some(Path::new(r"tools\TOOLS.sln"))),
            Some(PathBuf::from("Tools/Tools.sln"))
        );
        assert_eq!(
            pick_solution(&found, Some(Path::new("Gone.sln"))),
            Some(PathBuf::from("Top.sln"))
        );
        assert_eq!(
            pick_solution(&found[..2], None),
            Some(PathBuf::from("Server/Game.sln"))
        );
        assert_eq!(pick_solution(&[], None), None);
    }

    #[test]
    fn opening_nested_solution_climbs_to_include_referenced_projects() {
        let root = nested_root();
        let plan = plan_open(&root.join("Server/Game.sln")).unwrap();
        assert_eq!(plan.root, root);
        assert_eq!(plan.solution, Some(PathBuf::from("Server/Game.sln")));
        assert_eq!(
            plan.solutions,
            paths(&["Server/Game.sln", "Tools/Tools.sln"])
        );
        assert!(plan.chosen_by_user);
        assert_eq!(plan.outside_files, 0);

        let sln = load(&plan.root, plan.solution.as_deref().unwrap()).unwrap();
        let net = sln.projects.iter().find(|p| p.name == "Net").unwrap();
        assert_eq!(net.path, PathBuf::from("Libs/Net/Net.vcxproj"));
        assert!(net.loaded);
    }

    #[test]
    fn opening_self_contained_solution_uses_its_own_folder() {
        let root = nested_root();
        let plan = plan_open(&root.join("Tools/Tools.sln")).unwrap();
        assert_eq!(plan.root, root.join("Tools"));
        assert_eq!(plan.solution, Some(PathBuf::from("Tools.sln")));
        assert_eq!(plan.solutions, paths(&["Tools.sln"]));
    }

    #[test]
    fn opening_folder_lists_solutions_and_picks_first() {
        let root = nested_root();
        let plan = plan_open(&root).unwrap();
        assert_eq!(plan.root, root);
        assert_eq!(
            plan.solutions,
            paths(&["Server/Game.sln", "Tools/Tools.sln"])
        );
        assert_eq!(plan.solution, Some(PathBuf::from("Server/Game.sln")));
        assert!(!plan.chosen_by_user);

        let multi = plan_open(&fixture_root()).unwrap();
        assert_eq!(multi.solution, Some(PathBuf::from("Multi.sln")));
    }

    #[test]
    fn opening_folder_uses_saved_solution_even_beyond_search_depth() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        write_sln(&root.join("Top.sln"), &[]);
        write_sln(&root.join("a/b/c/d/Deep.sln"), &[]);
        assert_eq!(find_solutions_deep(&root), paths(&["Top.sln"]));

        crate::build::BuildSettings {
            solution: Some(PathBuf::from("a/b/c/d/Deep.sln")),
            ..Default::default()
        }
        .save(&root)
        .unwrap();
        let plan = plan_open(&root).unwrap();
        assert_eq!(plan.solutions, paths(&["a/b/c/d/Deep.sln", "Top.sln"]));
        assert_eq!(plan.solution, Some(PathBuf::from("a/b/c/d/Deep.sln")));

        for saved in ["Gone.sln", "../x.sln"] {
            crate::build::BuildSettings {
                solution: Some(PathBuf::from(saved)),
                ..Default::default()
            }
            .save(&root)
            .unwrap();
            let plan = plan_open(&root).unwrap();
            assert_eq!(plan.solution, Some(PathBuf::from("Top.sln")), "{saved}");
        }
    }

    #[test]
    fn open_rejects_other_files_and_missing_paths() {
        let root = nested_root();
        let err = plan_open(&root.join("README.md")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = plan_open(&root.join("없음.sln")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn climbing_stops_at_git_repository_top() {
        let dir = tempfile::tempdir().unwrap();
        let base = real(dir.path());
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        write_vcxproj(&base.join("repo/b/B.vcxproj"), &["b.cpp"]);
        write_vcxproj(&base.join("outside/O/O.vcxproj"), &["o.cpp"]);
        write_sln(
            &base.join("repo/a/X.sln"),
            &[r"..\b\B.vcxproj", r"..\..\outside\O\O.vcxproj"],
        );
        let picked = root_for_solution(&base.join("repo/a/X.sln"), None).unwrap();
        assert_eq!(picked.root, base.join("repo"));
        assert_eq!(picked.solution, PathBuf::from("a/X.sln"));
        assert_eq!(picked.outside_files, 2);
    }

    #[test]
    fn climbing_never_reaches_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let base = real(dir.path());
        let home = base.join("home");
        write_vcxproj(&home.join("other/O.vcxproj"), &["o.cpp"]);
        write_sln(&home.join("work/X.sln"), &[r"..\other\O.vcxproj"]);
        let picked = root_for_solution(&home.join("work/X.sln"), Some(&home)).unwrap();
        assert_eq!(picked.root, home.join("work"));
        assert_eq!(picked.outside_files, 2);

        write_vcxproj(&home.join("proj/lib/L.vcxproj"), &["l.cpp"]);
        write_sln(&home.join("proj/app/A.sln"), &[r"..\lib\L.vcxproj"]);
        let picked = root_for_solution(&home.join("proj/app/A.sln"), Some(&home)).unwrap();
        assert_eq!(picked.root, home.join("proj"));
        assert_eq!(picked.solution, PathBuf::from("app/A.sln"));
        assert_eq!(picked.outside_files, 0);
    }
}
