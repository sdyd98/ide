use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use tree_sitter::{Node, Parser, Tree};

use crate::project::{FileIndex, Project};
use crate::symbol_cache::{self, CacheKey, FileStamp};
use crate::text;

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const MACROS_FILE: &str = "macros.txt";
const CACHE_FILE: &str = "symbols.cache";
const HEADER_EXTS: &[&str] = &["h", "hpp", "hxx", "hh", "inl", "ipp"];
const SOURCE_EXTS: &[&str] = &["c", "cc", "cpp", "cxx"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Namespace,
    Class,
    Struct,
    Union,
    Enum,
    EnumMember,
    Function,
    Method,
    Field,
    Variable,
    TypeAlias,
    Macro,
    Local,
}

impl SymbolKind {
    pub fn label(self) -> &'static str {
        match self {
            SymbolKind::Namespace => "네임스페이스",
            SymbolKind::Class => "클래스",
            SymbolKind::Struct => "구조체",
            SymbolKind::Union => "공용체",
            SymbolKind::Enum => "열거형",
            SymbolKind::EnumMember => "열거 값",
            SymbolKind::Function => "함수",
            SymbolKind::Method => "멤버 함수",
            SymbolKind::Field => "멤버 변수",
            SymbolKind::Variable => "변수",
            SymbolKind::TypeAlias => "타입 별칭",
            SymbolKind::Macro => "매크로",
            SymbolKind::Local => "지역 변수",
        }
    }

    fn is_type(self) -> bool {
        matches!(
            self,
            SymbolKind::Class
                | SymbolKind::Struct
                | SymbolKind::Union
                | SymbolKind::Enum
                | SymbolKind::TypeAlias
        )
    }

    fn is_callable(self) -> bool {
        matches!(
            self,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Macro
        )
    }

    fn is_member(self) -> bool {
        matches!(self, SymbolKind::Method | SymbolKind::Field)
    }

    fn family(self) -> u8 {
        match self {
            SymbolKind::Function | SymbolKind::Method => 1,
            SymbolKind::Class | SymbolKind::Struct | SymbolKind::Union => 2,
            SymbolKind::Field | SymbolKind::Variable => 3,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Symbol {
    pub name: String,
    pub scope: Option<String>,
    pub kind: SymbolKind,
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub is_definition: bool,
    pub from_macro: bool,
}

impl Symbol {
    pub fn qualified_name(&self) -> String {
        match &self.scope {
            Some(s) => format!("{s}::{}", self.name),
            None => self.name.clone(),
        }
    }

    fn same_entity(&self, other: &Symbol) -> bool {
        self.name == other.name
            && self.kind.family() == other.kind.family()
            && (self.kind.family() != 0 || self.kind == other.kind)
            && scopes_match(self.scope.as_deref(), other.scope.as_deref())
    }

    fn scope_last(&self) -> Option<&str> {
        self.scope.as_deref().map(last_segment)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacroRules {
    names: HashSet<String>,
    calls: HashMap<String, Option<(SymbolKind, usize)>>,
}

const MACROS_TEMPLATE: &str = "\
# 매크로 목록: 심볼 색인 전에 지울 매크로 (한 줄에 하나, '#' 뒤는 설명)
#
# 이름만 지운다:
#   GAME_API
# 이름과 괄호 안까지 지운다:
#   DECLARE_LOG_CATEGORY(...)
# 괄호까지 지우고, n번째 값을 그 종류의 심볼로 색인한다 (class, struct, enum, function, variable):
#   DECLARE_PACKET(struct 1)
#
# `class GAME_API Foo`처럼 class/struct와 이름 사이의 대문자 이름은 적지 않아도 지운다.
";

impl MacroRules {
    pub fn load(project: &Project) -> io::Result<(MacroRules, Vec<String>)> {
        let path = macros_path(project);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(MacroRules::parse(&text::decode(&bytes).text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Ok((MacroRules::default(), Vec::new()))
            }
            Err(e) => Err(e),
        }
    }

    pub fn parse(text: &str) -> (MacroRules, Vec<String>) {
        let mut rules = MacroRules::default();
        let mut warnings = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if !rules.add_rule(line) {
                warnings.push(format!(
                    "매크로 목록 {}번째 줄을 알아볼 수 없어요: {}",
                    i + 1,
                    raw.trim()
                ));
            }
        }
        (rules, warnings)
    }

    fn fingerprint(&self) -> String {
        let mut names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        names.sort_unstable();
        let mut calls: Vec<String> = self
            .calls
            .iter()
            .map(|(name, arg)| match arg {
                None => format!("{name}()"),
                Some((kind, n)) => format!("{name}({kind:?} {n})"),
            })
            .collect();
        calls.sort_unstable();
        format!("{}\n{}", names.join(" "), calls.join(" "))
    }

    pub fn ensure_file(project: &Project) -> io::Result<PathBuf> {
        let path = macros_path(project);
        if !path.exists() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, MACROS_TEMPLATE)?;
        }
        Ok(path)
    }

    fn add_rule(&mut self, line: &str) -> bool {
        let Some(open) = line.find('(') else {
            if is_ident(line) {
                self.names.insert(line.to_string());
                return true;
            }
            return false;
        };
        let name = line[..open].trim();
        if !is_ident(name) || !line.ends_with(')') {
            return false;
        }
        let inner = line[open + 1..line.len() - 1].trim();
        if inner.is_empty() || inner == "..." {
            self.calls.insert(name.to_string(), None);
            return true;
        }
        let mut parts = inner.split_whitespace();
        let kind = match parts.next() {
            Some("class") => SymbolKind::Class,
            Some("struct") => SymbolKind::Struct,
            Some("enum") => SymbolKind::Enum,
            Some("function") => SymbolKind::Function,
            Some("variable") => SymbolKind::Variable,
            _ => return false,
        };
        let Some(Ok(n)) = parts.next().map(str::parse::<usize>) else {
            return false;
        };
        if n == 0 || parts.next().is_some() {
            return false;
        }
        self.calls.insert(name.to_string(), Some((kind, n)));
        true
    }
}

fn macros_path(project: &Project) -> PathBuf {
    project.root().join(".ide").join(MACROS_FILE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolFilter {
    All,
    Types,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub symbol: Symbol,
    pub depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolMatch {
    pub symbol: Symbol,
    pub score: u32,
    pub indices: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub name: String,
    pub targets: Vec<Symbol>,
    pub on_declaration: bool,
    pub here: Option<Symbol>,
    pub ambiguous: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UsageScope {
    #[default]
    Project,
    All,
}

#[derive(Debug, Clone, Default)]
struct ProjectScope {
    files: HashSet<String>,
    dirs: Vec<PathBuf>,
    root_project: bool,
}

pub(crate) const LIBRARY_DIRS: &[&str] = &[
    "thirdparty",
    "third_party",
    "third-party",
    "3rdparty",
    "external",
    "externals",
    "extern",
    "vendor",
    "vendors",
    "deps",
    "packages",
    "node_modules",
];

impl ProjectScope {
    fn from_solution(solution: &crate::solution::Solution) -> ProjectScope {
        let mut scope = ProjectScope::default();
        for project in &solution.projects {
            match project.path.parent() {
                Some(dir) if !dir.as_os_str().is_empty() => scope.dirs.push(dir.to_path_buf()),
                _ => scope.root_project = true,
            }
            for item in &project.items {
                scope.files.insert(crate::solution::path_key(&item.path));
            }
        }
        scope
    }
}

fn is_library_path(scope: Option<&ProjectScope>, path: &Path) -> bool {
    let in_library_dir = || {
        path.components().any(|c| match c {
            std::path::Component::Normal(name) => {
                let name = name.to_string_lossy().to_ascii_lowercase();
                LIBRARY_DIRS.contains(&name.as_str())
            }
            _ => false,
        })
    };
    match scope {
        Some(scope) => {
            if scope.files.contains(&crate::solution::path_key(path))
                || scope.dirs.iter().any(|d| path.starts_with(d))
            {
                false
            } else if scope.root_project {
                in_library_dir()
            } else {
                true
            }
        }
        None => in_library_dir(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsageKind {
    Call,
    Definition,
    Declaration,
    Other,
}

impl UsageKind {
    pub fn label(self) -> &'static str {
        match self {
            UsageKind::Call => "호출",
            UsageKind::Definition => "정의",
            UsageKind::Declaration => "선언",
            UsageKind::Other => "사용",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    pub len: u32,
    pub kind: UsageKind,
    pub sure: bool,
    pub line_text: String,
    pub container: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usages {
    pub target: Symbol,
    pub items: Vec<Usage>,
    pub hidden_other_class: usize,
}

#[derive(Debug, Clone)]
pub struct SymbolIndex {
    inner: Arc<RwLock<IndexState>>,
    relations: Arc<Mutex<RelationsCache>>,
}

type RelationsCache = Option<(u64, Arc<Relations>)>;

#[derive(Debug)]
struct IndexState {
    project: Project,
    rules: MacroRules,
    ready: bool,
    generation: u64,
    version: u64,
    files: HashMap<PathBuf, FileEntry>,
    project_scope: Option<ProjectScope>,
    cache_dirty: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FileEntry {
    pub(crate) symbols: Vec<Symbol>,
    pub(crate) bases: Vec<(String, Vec<String>)>,
    pub(crate) var_types: Vec<(String, String, String)>,
    pub(crate) words: HashSet<Box<str>>,
    pub(crate) stamp: Option<FileStamp>,
}

fn cache_path(root: &Path) -> PathBuf {
    root.join(".ide").join(CACHE_FILE)
}

fn cache_key(rules: &MacroRules) -> Option<CacheKey> {
    Some(CacheKey {
        build: symbol_cache::current_build_identity()?,
        rules: rules.fingerprint(),
    })
}

fn load_cache(root: &Path, key: &CacheKey) -> Option<HashMap<PathBuf, FileEntry>> {
    let bytes = std::fs::read(cache_path(root)).ok()?;
    Some(symbol_cache::decode(&bytes, key)?.into_iter().collect())
}

fn stamp_all(root: &Path, files: &[PathBuf], workers: usize) -> Vec<Option<FileStamp>> {
    let chunk = files.len().div_ceil(workers.max(1)).max(1);
    std::thread::scope(|s| {
        let handles: Vec<_> = files
            .chunks(chunk)
            .map(|part| {
                let handle = s.spawn(move || {
                    part.iter()
                        .map(|p| {
                            std::fs::metadata(root.join(p))
                                .ok()
                                .and_then(|m| FileStamp::of(&m))
                        })
                        .collect::<Vec<_>>()
                });
                (part.len(), handle)
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|(len, h)| h.join().unwrap_or_else(|_| vec![None; len]))
            .collect()
    })
}

impl SymbolIndex {
    pub fn new(project: &Project, rules: MacroRules) -> SymbolIndex {
        SymbolIndex {
            inner: Arc::new(RwLock::new(IndexState {
                project: project.clone(),
                rules,
                ready: false,
                generation: 0,
                version: 0,
                files: HashMap::new(),
                project_scope: None,
                cache_dirty: false,
            })),
            relations: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn rules(&self) -> MacroRules {
        self.read().rules.clone()
    }

    pub(crate) fn symbol_at(&self, path: &Path, line: u32, col: u32) -> Option<Symbol> {
        let st = self.read();
        let entry = st.files.get(path)?;
        entry
            .symbols
            .iter()
            .find(|s| s.line == line && s.col == col)
            .or_else(|| {
                entry
                    .symbols
                    .iter()
                    .find(|s| s.line == line && s.col <= col && col < s.col + s.name.len() as u32)
            })
            .cloned()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, IndexState> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, IndexState> {
        let mut st = self.inner.write().unwrap_or_else(|e| e.into_inner());
        st.version += 1;
        st
    }

    fn relations_for(&self, st: &IndexState) -> Arc<Relations> {
        let mut cache = self.relations.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((version, r)) = cache.as_ref()
            && *version == st.version
        {
            return r.clone();
        }
        let r = Arc::new(Relations::from_state(st));
        *cache = Some((st.version, r.clone()));
        r
    }

    pub fn build(&self, progress: impl FnMut(usize, usize)) {
        self.build_from(false, progress);
    }

    pub fn build_reusing_cache(&self, progress: impl FnMut(usize, usize)) -> usize {
        self.build_from(true, progress)
    }

    pub fn save_cache(&self) -> io::Result<bool> {
        let (path, bytes, version) = {
            let st = self.read();
            if !st.ready || !st.cache_dirty {
                return Ok(false);
            }
            let Some(key) = cache_key(&st.rules) else {
                return Ok(false);
            };
            let files: Vec<(&Path, &FileEntry)> =
                st.files.iter().map(|(p, e)| (p.as_path(), e)).collect();
            (
                cache_path(st.project.root()),
                symbol_cache::encode(&key, &files),
                st.version,
            )
        };
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        io::Write::write_all(&mut tmp, &bytes)?;
        tmp.persist(&path).map_err(|e| e.error)?;
        let mut st = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if st.version == version {
            st.cache_dirty = false;
        }
        Ok(true)
    }

    fn build_from(&self, reuse_cache: bool, mut progress: impl FnMut(usize, usize)) -> usize {
        let (project, rules, generation) = {
            let mut st = self.write();
            st.generation += 1;
            st.ready = false;
            st.files.clear();
            (st.project.clone(), st.rules.clone(), st.generation)
        };
        let files: Vec<PathBuf> = project
            .scan_files()
            .paths()
            .iter()
            .filter(|p| is_cpp_file(p))
            .cloned()
            .collect();
        let total = files.len();
        progress(0, total);
        let root = project.root();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8)
            .min(total.max(1));

        let cached = reuse_cache
            .then(|| cache_key(&rules))
            .flatten()
            .and_then(|key| load_cache(root, &key));
        let mut dirty = cached.is_none();
        let mut todo: Vec<usize> = Vec::new();
        let mut reused: Vec<(PathBuf, FileEntry)> = Vec::new();
        match cached {
            Some(mut cached) => {
                let stamps = stamp_all(root, &files, workers);
                for (i, path) in files.iter().enumerate() {
                    match cached.remove(path) {
                        Some(entry) if entry.stamp.is_some() && entry.stamp == stamps[i] => {
                            reused.push((path.clone(), entry));
                        }
                        Some(_) => {
                            dirty = true;
                            todo.push(i);
                        }
                        None => todo.push(i),
                    }
                }
                dirty |= !cached.is_empty();
            }
            None => todo.extend(0..total),
        }
        let reused_count = reused.len();
        {
            let mut st = self.write();
            if st.generation != generation {
                return reused_count;
            }
            st.files.extend(reused);
        }
        let mut done = reused_count;
        if done > 0 {
            progress(done, total);
        }

        let next = AtomicUsize::new(0);
        let workers = workers.min(todo.len()).max(1);
        let (tx, rx) = mpsc::channel::<(usize, Option<FileEntry>)>();
        let mut cancelled = false;
        std::thread::scope(|s| {
            for _ in 0..workers {
                let tx = tx.clone();
                let (files, todo, next, rules) = (&files, &todo, &next, &rules);
                s.spawn(move || {
                    let Some(mut parser) = new_parser() else {
                        return;
                    };
                    loop {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&i) = todo.get(k) else {
                            break;
                        };
                        let entry = index_file(&mut parser, root, &files[i], rules);
                        if tx.send((i, entry)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            for (i, entry) in rx {
                {
                    let mut st = self.write();
                    if st.generation != generation {
                        cancelled = true;
                        break;
                    }
                    if let Some(entry) = entry {
                        st.files.insert(files[i].clone(), entry);
                        dirty = true;
                    }
                }
                done += 1;
                progress(done, total);
            }
        });
        if !cancelled {
            let mut st = self.write();
            if st.generation == generation {
                st.ready = true;
                st.cache_dirty = dirty;
            }
        }
        reused_count
    }

    pub fn is_ready(&self) -> bool {
        self.read().ready
    }

    pub fn set_rules(&self, rules: MacroRules) {
        self.write().rules = rules;
    }

    pub fn update_file(&self, path: &Path) {
        let (root, rules) = {
            let st = self.read();
            (st.project.root().to_path_buf(), st.rules.clone())
        };
        let entry = if is_cpp_file(path) {
            new_parser().and_then(|mut p| index_file(&mut p, &root, path, &rules))
        } else {
            None
        };
        let mut st = self.write();
        st.cache_dirty = true;
        match entry {
            Some(e) => {
                st.files.insert(path.to_path_buf(), e);
            }
            None => {
                st.files.remove(path);
            }
        }
    }

    pub fn remove_file(&self, path: &Path) {
        let mut st = self.write();
        st.cache_dirty = true;
        st.files.remove(path);
    }

    pub fn file_count(&self) -> usize {
        self.read().files.len()
    }

    pub fn symbol_count(&self) -> usize {
        self.read().files.values().map(|f| f.symbols.len()).sum()
    }

    pub fn outline(&self, path: &Path, file_text: &str) -> Vec<OutlineItem> {
        let rules = self.read().rules.clone();
        let Some(mut parser) = new_parser() else {
            return Vec::new();
        };
        let Some(parsed) = parse_text(&mut parser, path, file_text, &rules) else {
            return Vec::new();
        };
        parsed
            .extracted
            .symbols
            .into_iter()
            .map(|(symbol, depth)| OutlineItem { symbol, depth })
            .collect()
    }

    pub fn search(&self, query: &str, filter: SymbolFilter, limit: usize) -> Vec<SymbolMatch> {
        let st = self.read();
        let wanted = |s: &&Symbol| filter == SymbolFilter::All || s.kind.is_type();
        let query = query.trim();
        let mut hits: Vec<(u32, &Symbol, Vec<usize>)> = if query.is_empty() {
            st.files
                .values()
                .flat_map(|e| e.symbols.iter())
                .filter(wanted)
                .map(|s| (0, s, Vec::new()))
                .collect()
        } else {
            let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
            let entries: Vec<&FileEntry> = st.files.values().collect();
            let total: usize = entries.iter().map(|e| e.symbols.len()).sum();
            let threads = if total < 20_000 {
                1
            } else {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
                    .clamp(1, 16)
            };
            let chunk = entries.len().div_ceil(threads).max(1);
            if threads == 1 {
                score_symbols(&entries, &pattern, wanted)
            } else {
                std::thread::scope(|scope| {
                    let workers: Vec<_> = entries
                        .chunks(chunk)
                        .map(|part| {
                            let pattern = &pattern;
                            scope.spawn(move || score_symbols(part, pattern, wanted))
                        })
                        .collect();
                    workers
                        .into_iter()
                        .flat_map(|w| w.join().unwrap_or_default())
                        .collect()
                })
            }
        };
        let by_name = |a: &Symbol, b: &Symbol| {
            a.scope
                .cmp(&b.scope)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.line.cmp(&b.line))
        };
        let order = |a: &(u32, &Symbol, Vec<usize>), b: &(u32, &Symbol, Vec<usize>)| {
            if query.is_empty() {
                by_name(a.1, b.1)
            } else {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.name.len().cmp(&b.1.name.len()))
                    .then_with(|| by_name(a.1, b.1))
            }
        };
        let room = limit.saturating_mul(8).max(64);
        if hits.len() > room {
            hits.select_nth_unstable_by(room, order);
            hits.truncate(room);
        }
        hits.sort_by(order);
        let mut best: HashMap<(String, u8, Option<SymbolKind>), usize> = HashMap::new();
        let mut keep: Vec<(u32, &Symbol, Vec<usize>)> = Vec::new();
        for hit in hits {
            let s = hit.1;
            let fam = s.kind.family();
            let key = (s.qualified_name(), fam, (fam == 0).then_some(s.kind));
            match best.get(&key) {
                Some(&i) => {
                    if s.is_definition && !keep[i].1.is_definition {
                        keep[i] = hit;
                    }
                }
                None => {
                    best.insert(key, keep.len());
                    keep.push(hit);
                }
            }
        }
        keep.truncate(limit);
        keep.into_iter()
            .map(|(score, s, indices)| SymbolMatch {
                symbol: s.clone(),
                score,
                indices,
            })
            .collect()
    }

    pub fn lookup(&self, path: &Path, file_text: &str, line: u32, col: u32) -> Option<Lookup> {
        let offset = byte_offset(file_text, line, col)?;
        let (start, end) = ident_at(file_text, offset)?;
        let name = &file_text[start..end];
        if is_keyword(name) {
            return None;
        }
        let rules = self.read().rules.clone();
        let mut parser = new_parser()?;
        let parsed = parse_text(&mut parser, path, file_text, &rules)?;
        let src = parsed.text.as_bytes();
        let (name_line, name_col) = line_col(file_text, start);
        let name = name.to_string();

        let here = parsed
            .extracted
            .symbols
            .iter()
            .map(|(s, _)| s)
            .find(|s| s.line == name_line && s.col == name_col && s.name == name)
            .cloned();

        let node = parsed
            .tree
            .root_node()
            .descendant_for_byte_range(start, end)
            .filter(|n| n.start_byte() == start && n.end_byte() == end);

        if here.is_none()
            && let Some(node) = node
            && let Some(local) = find_local(node, src, &name, path)
        {
            let on_decl = local.line == name_line && local.col == name_col;
            return Some(Lookup {
                name,
                targets: if on_decl {
                    Vec::new()
                } else {
                    vec![local.clone()]
                },
                on_declaration: on_decl,
                here: on_decl.then_some(local),
                ambiguous: false,
            });
        }

        let (mut candidates, relations) = {
            let st = self.read();
            let c: Vec<Symbol> = st
                .files
                .iter()
                .filter(|(p, _)| p.as_path() != path)
                .flat_map(|(_, e)| e.symbols.iter().filter(|s| s.name == name).cloned())
                .collect();
            (c, self.relations_for(&st))
        };
        candidates.extend(
            parsed
                .extracted
                .symbols
                .iter()
                .map(|(s, _)| s)
                .filter(|s| s.name == name)
                .cloned(),
        );
        let pair_rank = |s: &Symbol| -> u8 {
            if s.path == path {
                0
            } else if is_counterpart(path, &s.path) {
                1
            } else {
                2
            }
        };

        if let Some(here) = here {
            let class_def = here.is_definition && here.kind.family() == 2;
            let mut others: Vec<Symbol> = candidates
                .into_iter()
                .filter(|s| s != &here && s.same_entity(&here))
                .filter(|s| !class_def || s.is_definition)
                .collect();
            others.sort_by_key(|s| {
                (
                    s.is_definition == here.is_definition,
                    pair_rank(s),
                    s.path.clone(),
                    s.line,
                )
            });
            others.dedup();
            return Some(Lookup {
                name,
                targets: others,
                on_declaration: true,
                here: Some(here),
                ambiguous: false,
            });
        }

        let ctx = node
            .map(|n| usage_context(n, src, &relations))
            .unwrap_or_default();
        let is_call = next_non_space(file_text, end) == Some(b'(');
        let is_type_pos = node.is_some_and(|n| n.kind() == "type_identifier");
        let (mut targets, forced_ambiguous) = filter_candidates(candidates, &ctx, &relations);
        targets.sort_by_key(|s| {
            let kind_pref = if is_call {
                if s.kind.is_callable() {
                    0
                } else if s.kind.is_type() {
                    1
                } else {
                    2
                }
            } else if is_type_pos {
                if s.kind.is_type() { 0 } else { 1 }
            } else {
                0
            };
            (
                kind_pref,
                !s.is_definition,
                pair_rank(s),
                s.path.clone(),
                s.line,
            )
        });
        targets.dedup();
        let distinct: HashSet<String> = targets.iter().map(|s| s.qualified_name()).collect();
        Some(Lookup {
            name,
            ambiguous: forced_ambiguous || distinct.len() > 1,
            targets,
            on_declaration: false,
            here: None,
        })
    }

    pub fn usages_of(&self, target: &Symbol) -> Usages {
        self.usages_filtered(target, |_| true)
    }

    pub fn usages_in(&self, target: &Symbol, scope: UsageScope) -> Usages {
        match scope {
            UsageScope::All => self.usages_of(target),
            UsageScope::Project => {
                let project_scope = self.read().project_scope.clone();
                self.usages_filtered(target, |p| !is_library_path(project_scope.as_ref(), p))
            }
        }
    }

    pub fn set_solution(&self, solution: Option<&crate::solution::Solution>) {
        self.write().project_scope = solution.map(ProjectScope::from_solution);
    }

    pub fn is_library(&self, path: &Path) -> bool {
        is_library_path(self.read().project_scope.as_ref(), path)
    }

    pub fn library_files_mentioning(&self, target: &Symbol) -> usize {
        if target.kind == SymbolKind::Local {
            return 0;
        }
        let st = self.read();
        st.files
            .iter()
            .filter(|(p, e)| {
                e.words.contains(target.name.as_str())
                    && is_library_path(st.project_scope.as_ref(), p)
            })
            .count()
    }

    fn usages_filtered(&self, target: &Symbol, keep: impl Fn(&Path) -> bool) -> Usages {
        let (root, rules, paths, relations) = {
            let st = self.read();
            let mut paths: Vec<PathBuf> = if target.kind == SymbolKind::Local {
                vec![target.path.clone()]
            } else {
                st.files
                    .iter()
                    .filter(|(p, e)| e.words.contains(target.name.as_str()) && keep(p))
                    .map(|(p, _)| p.clone())
                    .collect()
            };
            paths.sort();
            (
                st.project.root().to_path_buf(),
                st.rules.clone(),
                paths,
                self.relations_for(&st),
            )
        };
        let mut result = Usages {
            target: target.clone(),
            items: Vec::new(),
            hidden_other_class: 0,
        };
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 16)
            .min(paths.len().max(1));
        let next = AtomicUsize::new(0);
        let parts: Vec<Usages> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        let mut part = Usages {
                            target: target.clone(),
                            items: Vec::new(),
                            hidden_other_class: 0,
                        };
                        let Some(mut parser) = new_parser() else {
                            return part;
                        };
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            let Some(rel) = paths.get(i) else {
                                break;
                            };
                            let Ok(decoded) = text::load(&root.join(rel)) else {
                                continue;
                            };
                            let Some(parsed) = parse_text(&mut parser, rel, &decoded.text, &rules)
                            else {
                                continue;
                            };
                            collect_usages(
                                &parsed,
                                &decoded.text,
                                rel,
                                target,
                                &relations,
                                &mut part,
                            );
                        }
                        part
                    })
                })
                .collect();
            workers.into_iter().filter_map(|w| w.join().ok()).collect()
        });
        for part in parts {
            result.items.extend(part.items);
            result.hidden_other_class += part.hidden_other_class;
        }
        if target.from_macro
            && !result
                .items
                .iter()
                .any(|u| u.path == target.path && u.line == target.line && u.col == target.col)
        {
            let line_text = text::load(&root.join(&target.path))
                .ok()
                .and_then(|d| {
                    d.text
                        .split('\n')
                        .nth(target.line as usize - 1)
                        .map(|l| l.trim().to_string())
                })
                .unwrap_or_default();
            result.items.push(Usage {
                path: target.path.clone(),
                line: target.line,
                col: target.col,
                len: target.name.len() as u32,
                kind: if target.is_definition {
                    UsageKind::Definition
                } else {
                    UsageKind::Declaration
                },
                sure: true,
                line_text,
                container: None,
            });
        }
        result.items.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.col.cmp(&b.col))
        });
        result
            .items
            .dedup_by(|a, b| a.path == b.path && a.line == b.line && a.col == b.col);
        result
    }

    pub fn symbols_in_lines(
        &self,
        path: &Path,
        file_text: &str,
        ranges: &[(u32, u32)],
    ) -> Vec<Symbol> {
        let symbols: Vec<Symbol> = self
            .outline(path, file_text)
            .into_iter()
            .map(|o| o.symbol)
            .filter(|s| match s.kind {
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Macro => true,
                SymbolKind::Class | SymbolKind::Struct | SymbolKind::Union | SymbolKind::Enum => {
                    s.is_definition
                }
                _ => false,
            })
            .collect();
        let mut picked: Vec<&Symbol> = Vec::new();
        for &(a, b) in ranges {
            let (a, b) = (a.min(b), a.max(b));
            let hits: Vec<&Symbol> = symbols
                .iter()
                .filter(|s| s.line <= b && s.end_line >= a)
                .collect();
            for s in &hits {
                let has_inner = hits.iter().any(|t| {
                    !std::ptr::eq(*t, *s)
                        && t.line >= s.line
                        && t.end_line <= s.end_line
                        && (t.line, t.end_line) != (s.line, s.end_line)
                });
                if !has_inner && !picked.iter().any(|p| std::ptr::eq(*p, *s)) {
                    picked.push(s);
                }
            }
        }
        picked.sort_by_key(|s| (s.line, s.col));
        picked.into_iter().cloned().collect()
    }
}

#[derive(Debug, Default)]
struct Relations {
    bases: HashMap<String, Vec<String>>,
    var_types: HashMap<(String, String), String>,
    members: HashMap<String, HashSet<String>>,
    classes: HashSet<String>,
}

impl Relations {
    fn from_state(st: &IndexState) -> Relations {
        let mut r = Relations::default();
        for e in st.files.values() {
            for (c, bs) in &e.bases {
                let list = r.bases.entry(c.clone()).or_default();
                for b in bs {
                    if !list.contains(b) {
                        list.push(b.clone());
                    }
                }
            }
            for (c, v, t) in &e.var_types {
                r.var_types.insert((c.clone(), v.clone()), t.clone());
            }
            for s in &e.symbols {
                if s.kind.is_member()
                    && let Some(c) = s.scope_last()
                {
                    r.members
                        .entry(c.to_string())
                        .or_default()
                        .insert(s.name.clone());
                }
                if matches!(
                    s.kind,
                    SymbolKind::Class | SymbolKind::Struct | SymbolKind::Union
                ) {
                    r.classes.insert(s.name.clone());
                }
            }
        }
        r
    }

    fn related(&self, class_name: &str) -> HashSet<String> {
        let mut out = HashSet::new();
        let mut stack = vec![class_name.to_string()];
        while let Some(c) = stack.pop() {
            if out.insert(c.clone())
                && let Some(bs) = self.bases.get(&c)
            {
                stack.extend(bs.iter().cloned());
            }
        }
        let mut changed = true;
        let mut down: HashSet<String> = HashSet::from([class_name.to_string()]);
        while changed {
            changed = false;
            for (c, bs) in &self.bases {
                if !down.contains(c) && bs.iter().any(|b| down.contains(b)) {
                    down.insert(c.clone());
                    changed = true;
                }
            }
        }
        out.extend(down);
        out
    }

    fn has_member(&self, class_name: &str, member: &str) -> bool {
        let mut stack = vec![class_name.to_string()];
        let mut seen = HashSet::new();
        while let Some(c) = stack.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if self.members.get(&c).is_some_and(|m| m.contains(member)) {
                return true;
            }
            if let Some(bs) = self.bases.get(&c) {
                stack.extend(bs.iter().cloned());
            }
        }
        false
    }

    fn member_type(&self, class_name: &str, member: &str) -> Option<String> {
        let mut stack = vec![class_name.to_string()];
        let mut seen = HashSet::new();
        while let Some(c) = stack.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if let Some(t) = self.var_types.get(&(c.clone(), member.to_string())) {
                return Some(t.clone());
            }
            if let Some(bs) = self.bases.get(&c) {
                stack.extend(bs.iter().cloned());
            }
        }
        None
    }
}

fn score_symbols<'a>(
    entries: &[&'a FileEntry],
    pattern: &Pattern,
    wanted: impl Fn(&&'a Symbol) -> bool,
) -> Vec<(u32, &'a Symbol, Vec<usize>)> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();
    let mut qualified = String::new();
    let mut indices = Vec::new();
    let mut hits = Vec::new();
    for s in entries.iter().flat_map(|e| e.symbols.iter()).filter(wanted) {
        qualified.clear();
        if let Some(scope) = &s.scope {
            qualified.push_str(scope);
            qualified.push_str("::");
        }
        qualified.push_str(&s.name);
        let haystack = Utf32Str::new(&qualified, &mut buf);
        if pattern.score(haystack, &mut matcher).is_none() {
            continue;
        }
        indices.clear();
        let haystack = Utf32Str::new(&qualified, &mut buf);
        let Some(score) = pattern.indices(haystack, &mut matcher, &mut indices) else {
            continue;
        };
        indices.sort_unstable();
        indices.dedup();
        let name_start = qualified.chars().count() - s.name.chars().count();
        let in_name = indices
            .iter()
            .filter(|&&i| i as usize >= name_start)
            .count();
        hits.push((
            score + in_name as u32,
            s,
            indices.iter().map(|&i| i as usize).collect(),
        ));
    }
    hits
}

fn new_parser() -> Option<Parser> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .ok()?;
    Some(parser)
}

fn index_file(
    parser: &mut Parser,
    root: &Path,
    rel: &Path,
    rules: &MacroRules,
) -> Option<FileEntry> {
    let abs = root.join(rel);
    let meta = std::fs::metadata(&abs).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let decoded = text::load(&abs).ok()?;
    let parsed = parse_text(parser, rel, &decoded.text, rules)?;
    Some(FileEntry {
        stamp: FileStamp::of(&meta),
        symbols: parsed
            .extracted
            .symbols
            .into_iter()
            .map(|(s, _)| s)
            .collect(),
        bases: parsed.extracted.bases,
        var_types: parsed.extracted.var_types,
        words: collect_words(&decoded.text),
    })
}

struct Parsed {
    text: String,
    tree: Tree,
    extracted: Extracted,
}

fn parse_text(parser: &mut Parser, path: &Path, src: &str, rules: &MacroRules) -> Option<Parsed> {
    let blanked = blank_macros(src, rules);
    let tree = parser.parse(&blanked.text, None)?;
    let mut ex = Extractor {
        src: blanked.text.as_bytes(),
        path,
        out: Extracted::default(),
    };
    ex.walk_container(tree.root_node(), &[], false, 0);
    let line_starts = line_starts(&blanked.text);
    for (kind, name, offset) in blanked.macro_symbols {
        let (line, col) = line_col_with(&line_starts, offset);
        ex.out.symbols.push((
            Symbol {
                name,
                scope: None,
                kind,
                path: path.to_path_buf(),
                line,
                col,
                end_line: line,
                is_definition: true,
                from_macro: true,
            },
            0,
        ));
    }
    let mut extracted = ex.out;
    extracted.symbols.sort_by_key(|(s, _)| (s.line, s.col));
    Some(Parsed {
        text: blanked.text,
        tree,
        extracted,
    })
}

#[derive(Debug, Default)]
struct Extracted {
    symbols: Vec<(Symbol, u32)>,
    bases: Vec<(String, Vec<String>)>,
    var_types: Vec<(String, String, String)>,
}

struct Extractor<'a> {
    src: &'a [u8],
    path: &'a Path,
    out: Extracted,
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn text_of<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

impl Extractor<'_> {
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        name_node: Node,
        name: &str,
        scope: &[String],
        kind: SymbolKind,
        whole: Node,
        is_definition: bool,
        depth: u32,
    ) {
        if name.is_empty() {
            return;
        }
        let p = name_node.start_position();
        self.out.symbols.push((
            Symbol {
                name: name.to_string(),
                scope: (!scope.is_empty()).then(|| scope.join("::")),
                kind,
                path: self.path.to_path_buf(),
                line: p.row as u32 + 1,
                col: p.column as u32,
                end_line: whole.end_position().row as u32 + 1,
                is_definition,
                from_macro: false,
            },
            depth,
        ));
    }

    fn walk_container(&mut self, node: Node, scope: &[String], in_class: bool, depth: u32) {
        for child in named_children(node) {
            self.visit(child, scope, in_class, depth, true);
        }
    }

    fn visit(&mut self, node: Node, scope: &[String], in_class: bool, depth: u32, direct: bool) {
        match node.kind() {
            "namespace_definition" => {
                let name_node = node.child_by_field_name("name");
                let names: Vec<String> = name_node
                    .map(|n| {
                        text_of(n, self.src)
                            .split("::")
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                if let (Some(n), Some(last)) = (name_node, names.last()) {
                    let mut outer = scope.to_vec();
                    outer.extend(names[..names.len() - 1].iter().cloned());
                    self.push(n, last, &outer, SymbolKind::Namespace, node, true, depth);
                }
                let mut inner = scope.to_vec();
                inner.extend(names);
                if let Some(body) = node.child_by_field_name("body") {
                    let d = if name_node.is_some() {
                        depth + 1
                    } else {
                        depth
                    };
                    self.walk_container(body, &inner, false, d);
                }
            }
            "class_specifier" | "struct_specifier" | "union_specifier" => {
                self.visit_class(node, scope, None, depth, direct);
            }
            "enum_specifier" => self.visit_enum(node, scope, depth),
            "function_definition" => self.visit_function_def(node, scope, in_class, depth),
            "declaration" | "field_declaration" => {
                self.visit_declaration(node, scope, in_class, depth)
            }
            "template_declaration" => {
                for child in named_children(node) {
                    if child.kind() != "template_parameter_list" {
                        self.visit(child, scope, in_class, depth, direct);
                    }
                }
            }
            "linkage_specification" => {
                if let Some(body) = node.child_by_field_name("body") {
                    if body.kind() == "declaration_list" {
                        self.walk_container(body, scope, in_class, depth);
                    } else {
                        self.visit(body, scope, in_class, depth, true);
                    }
                }
            }
            "preproc_if"
            | "preproc_ifdef"
            | "preproc_else"
            | "preproc_elif"
            | "preproc_elifdef"
            | "declaration_list"
            | "field_declaration_list" => {
                self.walk_container(node, scope, in_class, depth);
            }
            "preproc_def" | "preproc_function_def" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = text_of(n, self.src).to_string();
                    self.push(n, &name, &[], SymbolKind::Macro, node, true, depth);
                }
            }
            "type_definition" => {
                if let Some(t) = node.child_by_field_name("type") {
                    let alias = {
                        let mut cursor = node.walk();
                        node.children_by_field_name("declarator", &mut cursor)
                            .find_map(|d| innermost_name(d))
                            .map(|n| text_of(n, self.src).to_string())
                    };
                    match t.kind() {
                        "class_specifier" | "struct_specifier" | "union_specifier"
                            if t.child_by_field_name("body").is_some() =>
                        {
                            self.visit_class(t, scope, alias.as_deref(), depth, false);
                        }
                        "enum_specifier" if t.child_by_field_name("body").is_some() => {
                            self.visit_enum(t, scope, depth);
                        }
                        _ => {}
                    }
                }
                let mut cursor = node.walk();
                let decls: Vec<Node> = node
                    .children_by_field_name("declarator", &mut cursor)
                    .collect();
                for d in decls {
                    if let Some(n) = innermost_name(d) {
                        let name = text_of(n, self.src).to_string();
                        self.push(n, &name, scope, SymbolKind::TypeAlias, node, true, depth);
                    }
                }
            }
            "alias_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = text_of(n, self.src).to_string();
                    self.push(n, &name, scope, SymbolKind::TypeAlias, node, true, depth);
                }
            }
            _ => {}
        }
    }

    fn visit_class(
        &mut self,
        node: Node,
        scope: &[String],
        alias: Option<&str>,
        depth: u32,
        direct: bool,
    ) {
        let body = node.child_by_field_name("body");
        let name_node = node.child_by_field_name("name");
        let name = name_node.map(|n| type_last_name(n, self.src));
        let kind = match node.kind() {
            "struct_specifier" => SymbolKind::Struct,
            "union_specifier" => SymbolKind::Union,
            _ => SymbolKind::Class,
        };
        let Some(body) = body else {
            if direct && let (Some(n), Some(name)) = (name_node, name) {
                self.push(n, &name, scope, kind, node, false, depth);
            }
            return;
        };
        let name = name.or_else(|| alias.map(str::to_string));
        let mut bases = Vec::new();
        for child in named_children(node) {
            if child.kind() == "base_class_clause" {
                for b in named_children(child) {
                    if matches!(
                        b.kind(),
                        "type_identifier" | "qualified_type_identifier" | "template_type"
                    ) {
                        bases.push(type_last_name(b, self.src));
                    }
                }
            }
        }
        match name {
            Some(name) => {
                let anchor = name_node.unwrap_or(node);
                self.push(anchor, &name, scope, kind, node, true, depth);
                if !bases.is_empty() {
                    self.out.bases.push((name.clone(), bases));
                }
                let mut inner = scope.to_vec();
                inner.push(name);
                self.walk_container(body, &inner, true, depth + 1);
            }
            None => self.walk_container(body, scope, true, depth),
        }
    }

    fn visit_enum(&mut self, node: Node, scope: &[String], depth: u32) {
        let name_node = node.child_by_field_name("name");
        let name = name_node.map(|n| type_last_name(n, self.src));
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let mut inner = scope.to_vec();
        let mut d = depth;
        if let (Some(n), Some(name)) = (name_node, name) {
            self.push(n, &name, scope, SymbolKind::Enum, node, true, depth);
            inner.push(name);
            d += 1;
        }
        for e in named_children(body) {
            if e.kind() == "enumerator"
                && let Some(n) = e.child_by_field_name("name")
            {
                let name = text_of(n, self.src).to_string();
                self.push(n, &name, &inner, SymbolKind::EnumMember, e, true, d);
            }
        }
    }

    fn visit_function_def(&mut self, node: Node, scope: &[String], in_class: bool, depth: u32) {
        let Some(func) = node
            .child_by_field_name("declarator")
            .and_then(find_function_declarator)
        else {
            return;
        };
        let Some(name_node) = func.child_by_field_name("declarator") else {
            return;
        };
        let Some((qualifier, name, anchor)) = decl_name(name_node, self.src) else {
            return;
        };
        let kind = if in_class || !qualifier.is_empty() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let mut full = scope.to_vec();
        full.extend(qualifier);
        self.push(anchor, &name, &full, kind, node, true, depth);
    }

    fn visit_declaration(&mut self, node: Node, scope: &[String], in_class: bool, depth: u32) {
        let type_node = node.child_by_field_name("type");
        if let Some(t) = type_node {
            match t.kind() {
                "class_specifier" | "struct_specifier" | "union_specifier"
                    if t.child_by_field_name("body").is_some() =>
                {
                    self.visit_class(t, scope, None, depth, false);
                }
                "enum_specifier" if t.child_by_field_name("body").is_some() => {
                    self.visit_enum(t, scope, depth);
                }
                _ => {}
            }
        }
        let var_type = type_node.and_then(|t| type_base(t, self.src));
        let owner = if in_class {
            scope.last().cloned().unwrap_or_default()
        } else {
            String::new()
        };
        let mut cursor = node.walk();
        let decls: Vec<Node> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for d in decls {
            let d = if d.kind() == "init_declarator" {
                d.child_by_field_name("declarator").unwrap_or(d)
            } else {
                d
            };
            if let Some(func) = find_function_declarator(d) {
                let Some(name_node) = func.child_by_field_name("declarator") else {
                    continue;
                };
                if name_node.kind() == "parenthesized_declarator" {
                    continue;
                }
                let Some((qualifier, name, anchor)) = decl_name(name_node, self.src) else {
                    continue;
                };
                let kind = if in_class || !qualifier.is_empty() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let mut full = scope.to_vec();
                full.extend(qualifier);
                self.push(anchor, &name, &full, kind, node, false, depth);
            } else if let Some(n) = innermost_name(d) {
                let name = text_of(n, self.src).to_string();
                let kind = if in_class {
                    SymbolKind::Field
                } else {
                    SymbolKind::Variable
                };
                if let Some(t) = &var_type {
                    self.out
                        .var_types
                        .push((owner.clone(), name.clone(), t.clone()));
                }
                self.push(n, &name, scope, kind, node, true, depth);
            }
        }
    }
}

fn find_function_declarator(mut node: Node) -> Option<Node> {
    loop {
        match node.kind() {
            "function_declarator" => return Some(node),
            "pointer_declarator" | "reference_declarator" | "attributed_declarator" => {
                node = node
                    .child_by_field_name("declarator")
                    .or_else(|| named_children(node).into_iter().last())?;
            }
            _ => return None,
        }
    }
}

fn innermost_name(mut node: Node) -> Option<Node> {
    loop {
        match node.kind() {
            "identifier" | "field_identifier" | "type_identifier" => return Some(node),
            "pointer_declarator"
            | "reference_declarator"
            | "array_declarator"
            | "init_declarator"
            | "attributed_declarator"
            | "parenthesized_declarator" => {
                node = node
                    .child_by_field_name("declarator")
                    .or_else(|| named_children(node).into_iter().find(|c| c.is_named()))?;
            }
            _ => return None,
        }
    }
}

fn decl_name<'t>(node: Node<'t>, src: &[u8]) -> Option<(Vec<String>, String, Node<'t>)> {
    match node.kind() {
        "identifier" | "field_identifier" | "type_identifier" | "destructor_name"
        | "operator_name" | "operator_cast" => {
            Some((Vec::new(), text_of(node, src).to_string(), node))
        }
        "template_function" => decl_name(node.child_by_field_name("name")?, src),
        "qualified_identifier" => {
            let scope = node.child_by_field_name("scope");
            let (mut q, name, anchor) = decl_name(node.child_by_field_name("name")?, src)?;
            if let Some(s) = scope {
                let mut prefix = vec![type_last_name(s, src)];
                prefix.append(&mut q);
                q = prefix;
            }
            Some((q, name, anchor))
        }
        _ => None,
    }
}

fn type_last_name(node: Node, src: &[u8]) -> String {
    match node.kind() {
        "template_type" | "template_function" => node
            .child_by_field_name("name")
            .map(|n| type_last_name(n, src))
            .unwrap_or_default(),
        "qualified_type_identifier" | "qualified_identifier" => node
            .child_by_field_name("name")
            .map(|n| type_last_name(n, src))
            .unwrap_or_default(),
        _ => {
            let t = text_of(node, src);
            let t = t.split('<').next().unwrap_or(t);
            last_segment(t.trim()).to_string()
        }
    }
}

fn type_base(node: Node, src: &[u8]) -> Option<String> {
    match node.kind() {
        "type_identifier"
        | "qualified_type_identifier"
        | "class_specifier"
        | "struct_specifier"
        | "union_specifier" => {
            let n = if node.kind().ends_with("_specifier") {
                node.child_by_field_name("name")?
            } else {
                node
            };
            Some(type_last_name(n, src))
        }
        "template_type" => {
            let name = type_last_name(node, src);
            if matches!(
                name.as_str(),
                "unique_ptr" | "shared_ptr" | "weak_ptr" | "observer_ptr" | "ComPtr"
            ) {
                let args = node.child_by_field_name("arguments")?;
                let first = named_children(args).into_iter().next()?;
                let inner = if first.kind() == "type_descriptor" {
                    first.child_by_field_name("type")?
                } else {
                    first
                };
                type_base(inner, src)
            } else {
                Some(name)
            }
        }
        _ => None,
    }
}

struct Blanked {
    text: String,
    macro_symbols: Vec<(SymbolKind, String, usize)>,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty() && is_ident_start(b[0]) && b.iter().all(|&c| is_ident_byte(c))
}

fn looks_like_macro(s: &str) -> bool {
    s.len() >= 2
        && s.bytes().any(|b| b.is_ascii_uppercase())
        && !s.bytes().any(|b| b.is_ascii_lowercase())
}

struct IdentScanner<'a> {
    b: &'a [u8],
    i: usize,
    skip_preproc: bool,
}

impl Iterator for IdentScanner<'_> {
    type Item = (usize, usize);
    fn next(&mut self) -> Option<(usize, usize)> {
        let b = self.b;
        while self.i < b.len() {
            let c = b[self.i];
            match c {
                b'/' if b.get(self.i + 1) == Some(&b'/') => {
                    while self.i < b.len() && b[self.i] != b'\n' {
                        self.i += 1;
                    }
                }
                b'/' if b.get(self.i + 1) == Some(&b'*') => {
                    self.i += 2;
                    while self.i + 1 < b.len() && !(b[self.i] == b'*' && b[self.i + 1] == b'/') {
                        self.i += 1;
                    }
                    self.i = (self.i + 2).min(b.len());
                }
                b'"' => self.i = skip_string(b, self.i),
                b'\'' => {
                    if self.i > 0 && b[self.i - 1].is_ascii_alphanumeric() {
                        self.i += 1;
                    } else {
                        self.i = skip_quoted(b, self.i, b'\'');
                    }
                }
                b'#' if self.skip_preproc && at_line_start(b, self.i) => {
                    while self.i < b.len() {
                        if b[self.i] == b'\n' {
                            let mut j = self.i;
                            while j > 0 && (b[j - 1] == b' ' || b[j - 1] == b'\r') {
                                j -= 1;
                            }
                            if j > 0 && b[j - 1] == b'\\' {
                                self.i += 1;
                                continue;
                            }
                            break;
                        }
                        self.i += 1;
                    }
                }
                _ if is_ident_start(c) => {
                    let start = self.i;
                    while self.i < b.len() && is_ident_byte(b[self.i]) {
                        self.i += 1;
                    }
                    if self.i < b.len() && (b[self.i] == b'"' || b[self.i] == b'\'') {
                        let prefix = &b[start..self.i];
                        if matches!(
                            prefix,
                            b"R" | b"u8R" | b"uR" | b"UR" | b"LR" | b"u8" | b"u" | b"U" | b"L"
                        ) {
                            continue;
                        }
                    }
                    return Some((start, self.i));
                }
                _ if c >= 0x80 || c.is_ascii_digit() => {
                    self.i += 1;
                    while self.i < b.len() && (is_ident_byte(b[self.i]) || b[self.i] == b'.') {
                        self.i += 1;
                    }
                }
                _ => self.i += 1,
            }
        }
        None
    }
}

fn at_line_start(b: &[u8], i: usize) -> bool {
    let mut j = i;
    while j > 0 {
        match b[j - 1] {
            b' ' | b'\t' => j -= 1,
            b'\n' => return true,
            _ => return false,
        }
    }
    true
}

fn skip_string(b: &[u8], i: usize) -> usize {
    if i > 0 && b[i - 1] == b'R' {
        let Some(open) = b[i + 1..].iter().position(|&c| c == b'(') else {
            return b.len();
        };
        let delim = &b[i + 1..i + 1 + open];
        let mut end_marker = Vec::with_capacity(delim.len() + 2);
        end_marker.push(b')');
        end_marker.extend_from_slice(delim);
        end_marker.push(b'"');
        let body = i + 1 + open + 1;
        return b[body..]
            .windows(end_marker.len())
            .position(|w| w == end_marker.as_slice())
            .map(|p| body + p + end_marker.len())
            .unwrap_or(b.len());
    }
    skip_quoted(b, i, b'"')
}

fn skip_quoted(b: &[u8], i: usize, q: u8) -> usize {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            c if c == q => return j + 1,
            b'\n' => return j,
            _ => j += 1,
        }
    }
    b.len()
}

fn matching_paren(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut j = open;
    while j < b.len() {
        match b[j] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j + 1);
                }
            }
            b'"' => {
                j = skip_string(b, j);
                continue;
            }
            b'\'' => {
                j = skip_quoted(b, j, b'\'');
                continue;
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn blank_range(out: &mut [u8], start: usize, end: usize) {
    for c in &mut out[start..end] {
        if *c != b'\n' {
            *c = b' ';
        }
    }
}

fn blank_macros(src: &str, rules: &MacroRules) -> Blanked {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let mut macro_symbols = Vec::new();
    let idents: Vec<(usize, usize)> = IdentScanner {
        b,
        i: 0,
        skip_preproc: true,
    }
    .collect();
    let mut k = 0;
    while k < idents.len() {
        let (s, e) = idents[k];
        let word = &src[s..e];
        k += 1;
        if matches!(word, "class" | "struct" | "union") {
            let mut j = k;
            while j + 1 < idents.len() {
                let (ms, me) = idents[j];
                let (ns, _) = idents[j + 1];
                let gap_ok =
                    |from: usize, to: usize| b[from..to].iter().all(u8::is_ascii_whitespace);
                if looks_like_macro(&src[ms..me])
                    && gap_ok(if j == k { e } else { idents[j - 1].1 }, ms)
                    && gap_ok(me, ns)
                {
                    blank_range(&mut out, ms, me);
                    j += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        if rules.names.contains(word) {
            blank_range(&mut out, s, e);
            continue;
        }
        let Some(defines) = rules.calls.get(word) else {
            continue;
        };
        let mut p = e;
        while p < b.len() && b[p].is_ascii_whitespace() {
            p += 1;
        }
        if p >= b.len() || b[p] != b'(' {
            blank_range(&mut out, s, e);
            continue;
        }
        let Some(close) = matching_paren(b, p) else {
            blank_range(&mut out, s, e);
            continue;
        };
        if let Some((kind, n)) = defines
            && let Some((as_, ae)) = nth_arg(b, p, close, *n)
        {
            let arg = &src[as_..ae];
            if is_ident(arg) {
                macro_symbols.push((*kind, arg.to_string(), as_));
            }
        }
        blank_range(&mut out, s, close);
        while k < idents.len() && idents[k].0 < close {
            k += 1;
        }
    }
    Blanked {
        text: String::from_utf8(out).unwrap_or_else(|_| src.to_string()),
        macro_symbols,
    }
}

fn nth_arg(b: &[u8], open: usize, close: usize, n: usize) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut start = open + 1;
    let mut idx = 1;
    let mut j = open + 1;
    let end = close - 1;
    while j <= end {
        let c = if j == end { b',' } else { b[j] };
        match c {
            b'(' | b'[' | b'{' | b'<' if j != end => depth += 1,
            b')' | b']' | b'}' | b'>' if j != end => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if idx == n {
                    let mut s = start;
                    let mut e = j;
                    while s < e && b[s].is_ascii_whitespace() {
                        s += 1;
                    }
                    while e > s && b[e - 1].is_ascii_whitespace() {
                        e -= 1;
                    }
                    return Some((s, e));
                }
                idx += 1;
                start = j + 1;
            }
            b'"' if j != end => {
                j = skip_string(b, j);
                continue;
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn collect_words(text: &str) -> HashSet<Box<str>> {
    IdentScanner {
        b: text.as_bytes(),
        i: 0,
        skip_preproc: false,
    }
    .map(|(s, e)| Box::<str>::from(&text[s..e]))
    .collect()
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(
        text.bytes()
            .enumerate()
            .filter(|(_, c)| *c == b'\n')
            .map(|(i, _)| i + 1),
    );
    v
}

fn line_col_with(starts: &[usize], offset: usize) -> (u32, u32) {
    let row = starts.partition_point(|&s| s <= offset).saturating_sub(1);
    (row as u32 + 1, (offset - starts[row]) as u32)
}

fn line_col(text: &str, offset: usize) -> (u32, u32) {
    line_col_with(&line_starts(text), offset)
}

fn byte_offset(text: &str, line: u32, col: u32) -> Option<usize> {
    let start = if line <= 1 {
        0
    } else {
        text.match_indices('\n')
            .nth(line as usize - 2)
            .map(|(i, _)| i + 1)?
    };
    let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    let off = start + col as usize;
    (off <= line_end).then_some(off)
}

fn ident_at(text: &str, offset: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let mut pos = offset.min(b.len());
    if pos >= b.len() || !is_ident_byte(b[pos]) {
        if pos > 0 && is_ident_byte(b[pos - 1]) {
            pos -= 1;
        } else {
            return None;
        }
    }
    let mut s = pos;
    while s > 0 && is_ident_byte(b[s - 1]) {
        s -= 1;
    }
    let mut e = pos;
    while e < b.len() && is_ident_byte(b[e]) {
        e += 1;
    }
    (is_ident_start(b[s])).then_some((s, e))
}

fn next_non_space(text: &str, from: usize) -> Option<u8> {
    text.as_bytes()[from..]
        .iter()
        .copied()
        .find(|c| !c.is_ascii_whitespace())
}

fn last_segment(s: &str) -> &str {
    s.rsplit("::").next().unwrap_or(s)
}

fn scopes_match(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a == b || a.ends_with(&format!("::{b}")) || b.ends_with(&format!("::{a}"))
        }
        _ => false,
    }
}

fn is_counterpart(a: &Path, b: &Path) -> bool {
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_lowercase());
    let ext = |p: &Path| {
        p.extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    stem(a) == stem(b)
        && ((HEADER_EXTS.contains(&ext(a).as_str()) && SOURCE_EXTS.contains(&ext(b).as_str()))
            || (SOURCE_EXTS.contains(&ext(a).as_str()) && HEADER_EXTS.contains(&ext(b).as_str())))
}

const KEYWORDS: &[&str] = &[
    "alignas",
    "alignof",
    "and",
    "asm",
    "auto",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "char8_t",
    "char16_t",
    "char32_t",
    "class",
    "const",
    "consteval",
    "constexpr",
    "constinit",
    "const_cast",
    "continue",
    "co_await",
    "co_return",
    "co_yield",
    "decltype",
    "default",
    "delete",
    "do",
    "double",
    "dynamic_cast",
    "else",
    "enum",
    "explicit",
    "export",
    "extern",
    "false",
    "final",
    "float",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "not",
    "nullptr",
    "operator",
    "or",
    "override",
    "private",
    "protected",
    "public",
    "register",
    "reinterpret_cast",
    "requires",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "static_assert",
    "static_cast",
    "struct",
    "switch",
    "template",
    "this",
    "thread_local",
    "throw",
    "true",
    "try",
    "typedef",
    "typeid",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "wchar_t",
    "while",
];

fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
}

#[derive(Debug, Default)]
struct UsageCtx {
    qualifier: Option<String>,
    receiver: Option<Option<String>>,
    class: Option<String>,
}

fn enclosing_function_and_class<'t>(
    node: Node<'t>,
    src: &[u8],
) -> (Option<Node<'t>>, Option<String>) {
    let mut func = None;
    let mut class = None;
    let mut cur = node.parent();
    while let Some(n) = cur {
        match n.kind() {
            "function_definition" if func.is_none() => {
                func = Some(n);
                if class.is_none()
                    && let Some((q, _, _)) = n
                        .child_by_field_name("declarator")
                        .and_then(find_function_declarator)
                        .and_then(|f| f.child_by_field_name("declarator"))
                        .and_then(|d| decl_name(d, src))
                    && let Some(last) = q.last()
                {
                    class = Some(last.clone());
                }
            }
            "class_specifier" | "struct_specifier" | "union_specifier" if class.is_none() => {
                class = n
                    .child_by_field_name("name")
                    .map(|nm| type_last_name(nm, src));
            }
            _ => {}
        }
        cur = n.parent();
    }
    (func, class)
}

fn container_name(node: Node, src: &[u8]) -> Option<String> {
    let (func, class) = enclosing_function_and_class(node, src);
    let func = func?;
    let (q, name, _) = func
        .child_by_field_name("declarator")
        .and_then(find_function_declarator)
        .and_then(|f| f.child_by_field_name("declarator"))
        .and_then(|d| decl_name(d, src))?;
    if !q.is_empty() {
        return Some(format!("{}::{name}", q.join("::")));
    }
    match class {
        Some(c) => Some(format!("{c}::{name}")),
        None => Some(name),
    }
}

fn local_declaration<'t>(
    func: Node<'t>,
    src: &[u8],
    name: &str,
    before: usize,
) -> Option<(Node<'t>, Option<Node<'t>>)> {
    let mut best: Option<(Node, Option<Node>)> = None;
    let mut stack = vec![func];
    while let Some(n) = stack.pop() {
        let decl_kinds = matches!(
            n.kind(),
            "parameter_declaration"
                | "optional_parameter_declaration"
                | "declaration"
                | "for_range_loop"
                | "condition_clause"
        );
        if decl_kinds {
            let ty = n.child_by_field_name("type");
            let mut cursor = n.walk();
            let decls: Vec<Node> = n
                .children_by_field_name("declarator", &mut cursor)
                .collect();
            for d in decls {
                if find_function_declarator(d).is_some() {
                    continue;
                }
                if let Some(id) = innermost_name(d)
                    && text_of(id, src) == name
                    && id.start_byte() <= before
                    && best.is_none_or(|(b, _)| b.start_byte() < id.start_byte())
                {
                    best = Some((id, ty));
                }
            }
        }
        stack.extend(named_children(n));
    }
    best
}

fn find_local(node: Node, src: &[u8], name: &str, path: &Path) -> Option<Symbol> {
    if let Some(p) = node.parent() {
        let is_field = p.kind() == "field_expression"
            && p.child_by_field_name("field")
                .is_some_and(|f| f.id() == node.id());
        let is_qualified = matches!(
            p.kind(),
            "qualified_identifier" | "qualified_type_identifier"
        ) && p
            .child_by_field_name("name")
            .is_some_and(|f| f.id() == node.id());
        if is_field || is_qualified {
            return None;
        }
    }
    if !matches!(node.kind(), "identifier") {
        return None;
    }
    let (func, _) = enclosing_function_and_class(node, src);
    let func = func?;
    let (id, _) = local_declaration(func, src, name, node.start_byte())?;
    let p = id.start_position();
    Some(Symbol {
        name: name.to_string(),
        scope: container_name(id, src),
        kind: SymbolKind::Local,
        path: path.to_path_buf(),
        line: p.row as u32 + 1,
        col: p.column as u32,
        end_line: func.end_position().row as u32 + 1,
        is_definition: true,
        from_macro: false,
    })
}

fn receiver_type(
    argument: Node,
    src: &[u8],
    rel: &Relations,
    class: Option<&str>,
) -> Option<String> {
    match argument.kind() {
        "this" => class.map(str::to_string),
        "parenthesized_expression" | "pointer_expression" => {
            let inner = named_children(argument).into_iter().last()?;
            receiver_type(inner, src, rel, class)
        }
        "identifier" => {
            let name = text_of(argument, src);
            let (func, _) = enclosing_function_and_class(argument, src);
            if let Some(func) = func
                && let Some((_, ty)) = local_declaration(func, src, name, argument.start_byte())
            {
                return ty.and_then(|t| type_base(t, src));
            }
            if let Some(c) = class
                && let Some(t) = rel.member_type(c, name)
            {
                return Some(t);
            }
            rel.var_types
                .get(&(String::new(), name.to_string()))
                .cloned()
        }
        "field_identifier" => class.and_then(|c| rel.member_type(c, text_of(argument, src))),
        "field_expression" => {
            let obj = argument.child_by_field_name("argument")?;
            let field = argument.child_by_field_name("field")?;
            let owner = receiver_type(obj, src, rel, class)?;
            rel.member_type(&owner, text_of(field, src))
        }
        _ => None,
    }
}

fn usage_context(node: Node, src: &[u8], rel: &Relations) -> UsageCtx {
    let (_, class) = enclosing_function_and_class(node, src);
    let mut ctx = UsageCtx {
        class,
        ..UsageCtx::default()
    };
    let Some(parent) = node.parent() else {
        return ctx;
    };
    match parent.kind() {
        "qualified_identifier" | "qualified_type_identifier"
            if parent
                .child_by_field_name("name")
                .is_some_and(|n| n.id() == node.id()) =>
        {
            let mut parts = Vec::new();
            let mut cur = parent;
            loop {
                if let Some(s) = cur.child_by_field_name("scope") {
                    parts.push(type_last_name(s, src));
                }
                match cur.parent() {
                    Some(p)
                        if matches!(
                            p.kind(),
                            "qualified_identifier" | "qualified_type_identifier"
                        ) && p
                            .child_by_field_name("name")
                            .is_some_and(|n| n.id() == cur.id()) =>
                    {
                        cur = p;
                    }
                    _ => break,
                }
            }
            parts.reverse();
            if !parts.is_empty() {
                ctx.qualifier = Some(parts.join("::"));
            }
        }
        "field_expression"
            if parent
                .child_by_field_name("field")
                .is_some_and(|n| n.id() == node.id()) =>
        {
            let ty = parent
                .child_by_field_name("argument")
                .and_then(|a| receiver_type(a, src, rel, ctx.class.as_deref()));
            ctx.receiver = Some(ty);
        }
        _ => {}
    }
    ctx
}

fn filter_candidates(
    candidates: Vec<Symbol>,
    ctx: &UsageCtx,
    rel: &Relations,
) -> (Vec<Symbol>, bool) {
    let is_class_scope =
        |s: &Symbol| s.kind.is_member() || s.scope_last().is_some_and(|c| rel.classes.contains(c));
    let keep: Vec<Symbol> = if let Some(q) = &ctx.qualifier {
        candidates
            .iter()
            .filter(|s| scopes_match(s.scope.as_deref(), Some(q)))
            .cloned()
            .collect()
    } else if let Some(receiver) = &ctx.receiver {
        match receiver {
            Some(t) => {
                let related = rel.related(t);
                candidates
                    .iter()
                    .filter(|s| {
                        s.kind.is_member() && s.scope_last().is_some_and(|c| related.contains(c))
                    })
                    .cloned()
                    .collect()
            }
            None => candidates
                .iter()
                .filter(|s| s.kind.is_member())
                .cloned()
                .collect(),
        }
    } else {
        let own: Vec<Symbol> = match &ctx.class {
            Some(c) => {
                let related = rel.related(c);
                candidates
                    .iter()
                    .filter(|s| s.scope_last().is_some_and(|sc| related.contains(sc)))
                    .cloned()
                    .collect()
            }
            None => Vec::new(),
        };
        if own.is_empty() {
            candidates
                .iter()
                .filter(|s| !is_class_scope(s))
                .cloned()
                .collect()
        } else {
            own
        }
    };
    if keep.is_empty() {
        let any = !candidates.is_empty();
        (candidates, any)
    } else {
        (keep, false)
    }
}

fn is_call_site(node: Node) -> bool {
    let mut cur = node;
    loop {
        let Some(p) = cur.parent() else {
            return false;
        };
        match p.kind() {
            "call_expression" => {
                return p
                    .child_by_field_name("function")
                    .is_some_and(|f| f.id() == cur.id());
            }
            "new_expression" => {
                return p
                    .child_by_field_name("type")
                    .is_some_and(|f| f.id() == cur.id());
            }
            "qualified_identifier" | "template_function" | "template_method"
                if p.child_by_field_name("name")
                    .is_some_and(|n| n.id() == cur.id()) =>
            {
                cur = p;
            }
            "field_expression"
                if p.child_by_field_name("field")
                    .is_some_and(|n| n.id() == cur.id()) =>
            {
                cur = p;
            }
            _ => return false,
        }
    }
}

const NAME_NODE_KINDS: &[&str] = &[
    "identifier",
    "field_identifier",
    "type_identifier",
    "namespace_identifier",
];

fn collect_usages(
    parsed: &Parsed,
    original: &str,
    path: &Path,
    target: &Symbol,
    rel: &Relations,
    out: &mut Usages,
) {
    let src = parsed.text.as_bytes();
    let lines: Vec<&str> = original.split('\n').collect();
    let decls: HashMap<(u32, u32), &Symbol> = parsed
        .extracted
        .symbols
        .iter()
        .map(|(s, _)| ((s.line, s.col), s))
        .collect();
    let target_class = if target.kind.is_member() {
        target.scope_last().map(str::to_string)
    } else {
        None
    };
    let related = target_class.as_deref().map(|c| rel.related(c));

    let mut stack = vec![parsed.tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.child_count() > 0 {
            stack.extend(named_children(n));
            continue;
        }
        let node = n;
        if !NAME_NODE_KINDS.contains(&node.kind()) || text_of(node, src) != target.name {
            continue;
        }
        let p = node.start_position();
        let (line, col) = (p.row as u32 + 1, p.column as u32);

        if target.kind == SymbolKind::Local {
            if line < target.line || line > target.end_line {
                continue;
            }
            let decl_here = line == target.line && col == target.col;
            if !decl_here {
                let Some(local) = find_local(node, src, &target.name, path) else {
                    continue;
                };
                if (local.line, local.col) != (target.line, target.col) {
                    continue;
                }
            }
            push_usage(
                out,
                path,
                &lines,
                node,
                src,
                line,
                col,
                &target.name,
                decl_here.then_some(UsageKind::Definition),
                true,
            );
            continue;
        }

        if let Some(sym) = decls.get(&(line, col))
            && sym.name == target.name
        {
            if sym.same_entity(target) {
                let kind = if sym.is_definition {
                    UsageKind::Definition
                } else {
                    UsageKind::Declaration
                };
                push_usage(
                    out,
                    path,
                    &lines,
                    node,
                    src,
                    line,
                    col,
                    &target.name,
                    Some(kind),
                    true,
                );
            } else if sym.kind.is_member() || target.kind.is_member() {
                out.hidden_other_class += 1;
            }
            continue;
        }

        if node.kind() == "identifier" && find_local(node, src, &target.name, path).is_some() {
            continue;
        }

        let ctx = usage_context(node, src, rel);
        let verdict: Option<bool> = if let Some(q) = &ctx.qualifier {
            if scopes_match(target.scope.as_deref(), Some(q))
                || related
                    .as_ref()
                    .is_some_and(|r| r.contains(last_segment(q)))
            {
                Some(true)
            } else {
                if target.kind.is_member() || rel.classes.contains(last_segment(q)) {
                    out.hidden_other_class += 1;
                }
                None
            }
        } else if let Some(receiver) = &ctx.receiver {
            match (&related, receiver) {
                (Some(r), Some(t)) if r.contains(t) => Some(true),
                (Some(_), Some(_)) | (None, _) => {
                    out.hidden_other_class += 1;
                    None
                }
                (Some(_), None) => Some(false),
            }
        } else {
            match (&target_class, &ctx.class) {
                (Some(_), Some(c)) => {
                    if related.as_ref().is_some_and(|r| r.contains(c)) {
                        Some(true)
                    } else if rel.has_member(c, &target.name) {
                        out.hidden_other_class += 1;
                        None
                    } else {
                        Some(false)
                    }
                }
                (Some(_), None) => None,
                (None, Some(c)) => {
                    if !target.kind.is_type()
                        && rel.has_member(c, &target.name)
                        && target.kind != SymbolKind::Macro
                    {
                        out.hidden_other_class += 1;
                        None
                    } else {
                        Some(true)
                    }
                }
                (None, None) => Some(true),
            }
        };
        let Some(sure) = verdict else {
            continue;
        };
        let kind = if is_call_site(node) {
            UsageKind::Call
        } else {
            UsageKind::Other
        };
        push_usage(
            out,
            path,
            &lines,
            node,
            src,
            line,
            col,
            &target.name,
            Some(kind),
            sure,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn push_usage(
    out: &mut Usages,
    path: &Path,
    lines: &[&str],
    node: Node,
    src: &[u8],
    line: u32,
    col: u32,
    name: &str,
    kind: Option<UsageKind>,
    sure: bool,
) {
    let kind = kind.unwrap_or_else(|| {
        if is_call_site(node) {
            UsageKind::Call
        } else {
            UsageKind::Other
        }
    });
    out.items.push(Usage {
        path: path.to_path_buf(),
        line,
        col,
        len: name.len() as u32,
        kind,
        sure,
        line_text: lines
            .get(line as usize - 1)
            .map(|l| l.trim().to_string())
            .unwrap_or_default(),
        container: container_name(node, src),
    });
}

pub(crate) fn describe_positions(
    rel: &Path,
    text: &str,
    rules: &MacroRules,
    positions: &[(u32, u32)],
) -> Vec<(UsageKind, Option<String>)> {
    let fallback = || positions.iter().map(|_| (UsageKind::Other, None)).collect();
    let Some(mut parser) = new_parser() else {
        return fallback();
    };
    let Some(parsed) = parse_text(&mut parser, rel, text, rules) else {
        return fallback();
    };
    let src = parsed.text.as_bytes();
    let decls: HashMap<(u32, u32), &Symbol> = parsed
        .extracted
        .symbols
        .iter()
        .map(|(s, _)| ((s.line, s.col), s))
        .collect();
    positions
        .iter()
        .map(|&(line, col)| {
            let start = tree_sitter::Point {
                row: line.saturating_sub(1) as usize,
                column: col as usize,
            };
            let end = tree_sitter::Point {
                row: start.row,
                column: start.column + 1,
            };
            let node = parsed
                .tree
                .root_node()
                .descendant_for_point_range(start, end);
            let container = node.and_then(|n| container_name(n, src));
            if let Some(sym) = decls.get(&(line, col)) {
                let kind = if sym.is_definition {
                    UsageKind::Definition
                } else {
                    UsageKind::Declaration
                };
                return (kind, container);
            }
            let kind = if node.is_some_and(is_call_site) {
                UsageKind::Call
            } else {
                UsageKind::Other
            };
            (kind, container)
        })
        .collect()
}

pub fn counterparts(files: &FileIndex, path: &Path) -> Vec<PathBuf> {
    let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()) else {
        return Vec::new();
    };
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let wanted: &[&str] = if HEADER_EXTS.contains(&ext.as_str()) {
        SOURCE_EXTS
    } else if SOURCE_EXTS.contains(&ext.as_str()) {
        HEADER_EXTS
    } else {
        return Vec::new();
    };
    let dir = path.parent().unwrap_or(Path::new(""));
    let mut found: Vec<&PathBuf> = files
        .paths()
        .iter()
        .filter(|p| p.as_path() != path)
        .filter(|p| {
            p.file_stem()
                .is_some_and(|s| s.to_string_lossy().to_lowercase() == stem)
                && p.extension()
                    .is_some_and(|e| wanted.contains(&e.to_string_lossy().to_lowercase().as_str()))
        })
        .collect();
    let common = |p: &Path| {
        p.parent()
            .unwrap_or(Path::new(""))
            .components()
            .zip(dir.components())
            .take_while(|(a, b)| a == b)
            .count()
    };
    found.sort_by(|a, b| {
        let same_a = a.parent() == Some(dir);
        let same_b = b.parent() == Some(dir);
        same_b
            .cmp(&same_a)
            .then_with(|| common(b).cmp(&common(a)))
            .then_with(|| a.cmp(b))
    });
    found.into_iter().cloned().collect()
}

pub fn is_cpp_file(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| HEADER_EXTS.contains(&e.as_str()) || SOURCE_EXTS.contains(&e.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::tests::copy_sample;

    fn setup() -> (tempfile::TempDir, Project, SymbolIndex) {
        let dir = copy_sample();
        let project = Project::open(dir.path()).unwrap();
        let (rules, warnings) = MacroRules::parse("DECLARE_PACKET(struct 1)\nEND_PACKET()\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        let index = SymbolIndex::new(&project, rules);
        let mut last = (0, 0);
        index.build(|done, total| last = (done, total));
        assert!(index.is_ready());
        assert_eq!(last.0, last.1);
        assert!(last.1 > 5);
        (dir, project, index)
    }

    fn read(project: &Project, rel: &str) -> String {
        text::load(&project.root().join(rel)).unwrap().text
    }

    fn pos(text: &str, needle: &str, word: &str) -> (u32, u32) {
        let at = text
            .find(needle)
            .unwrap_or_else(|| panic!("못 찾음: {needle}"));
        let off = at + needle.find(word).unwrap();
        line_col(text, off)
    }

    fn rel(p: &str) -> PathBuf {
        p.split('/').collect()
    }

    #[test]
    fn macro_rules_parse_and_warn() {
        let (rules, warnings) = MacroRules::parse(
            "# 설명\nGAME_API  # 이름만\nLOG_CAT(...)\nDECLARE_PACKET(struct 1)\nBAD(rule here)\n2BAD\nX(class 0)\n",
        );
        assert!(rules.names.contains("GAME_API"));
        assert_eq!(rules.calls.get("LOG_CAT"), Some(&None));
        assert_eq!(
            rules.calls.get("DECLARE_PACKET"),
            Some(&Some((SymbolKind::Struct, 1)))
        );
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].contains("5번째 줄"));
    }

    fn snapshot(index: &SymbolIndex) -> Vec<String> {
        let st = index.read();
        let mut out: Vec<String> = st
            .files
            .iter()
            .map(|(p, e)| {
                let mut words: Vec<&str> = e.words.iter().map(|w| &**w).collect();
                words.sort_unstable();
                format!(
                    "{p:?} {:?} {:?} {:?} {words:?}",
                    e.symbols, e.bases, e.var_types
                )
            })
            .collect();
        out.sort();
        out
    }

    fn sample_rules() -> MacroRules {
        MacroRules::parse("DECLARE_PACKET(struct 1)\nEND_PACKET()\n").0
    }

    #[test]
    fn cache_reuses_unchanged_files_and_rereads_the_rest() {
        let (dir, project, fresh) = setup();
        assert!(fresh.save_cache().unwrap());
        assert!(dir.path().join(".ide").join(CACHE_FILE).is_file());

        let again = SymbolIndex::new(&project, sample_rules());
        let mut last = (0, 0);
        let reused = again.build_reusing_cache(|d, t| last = (d, t));
        assert_eq!(reused, fresh.file_count());
        assert_eq!(last.0, last.1);
        assert!(again.is_ready());
        assert_eq!(snapshot(&again), snapshot(&fresh));
        assert!(!again.save_cache().unwrap());

        let session = dir.path().join(rel("src/net/Session.cpp"));
        let mut text = std::fs::read_to_string(&session).unwrap();
        text.push_str("\nvoid CachedProbeFunction() {}\n");
        std::fs::write(&session, text).unwrap();
        std::fs::remove_file(dir.path().join(rel("src/legacy/OldItem.cpp"))).unwrap();
        std::fs::write(
            dir.path().join(rel("src/game/NewOne.cpp")),
            "int NewCachedThing() { return 1; }\n",
        )
        .unwrap();

        let changed = SymbolIndex::new(&project, sample_rules());
        let reused = changed.build_reusing_cache(|_, _| {});
        assert_eq!(reused, fresh.file_count() - 2);
        let truth = SymbolIndex::new(&project, sample_rules());
        truth.build(|_, _| {});
        assert_eq!(snapshot(&changed), snapshot(&truth));
        let names: Vec<String> = changed
            .search("Cached", SymbolFilter::All, 50)
            .into_iter()
            .map(|m| m.symbol.name)
            .collect();
        assert!(
            names.contains(&"CachedProbeFunction".to_string()),
            "{names:?}"
        );
        assert!(names.contains(&"NewCachedThing".to_string()), "{names:?}");
        assert!(changed.save_cache().unwrap());
        let after = SymbolIndex::new(&project, sample_rules());
        assert_eq!(after.build_reusing_cache(|_, _| {}), truth.file_count());
    }

    #[test]
    fn cache_is_dropped_when_macro_rules_change_and_ignored_by_plain_build() {
        let (_dir, project, fresh) = setup();
        assert!(fresh.save_cache().unwrap());

        let other_rules = SymbolIndex::new(&project, MacroRules::default());
        assert_eq!(other_rules.build_reusing_cache(|_, _| {}), 0);
        let truth = SymbolIndex::new(&project, MacroRules::default());
        truth.build(|_, _| {});
        assert_eq!(snapshot(&other_rules), snapshot(&truth));

        let plain = SymbolIndex::new(&project, sample_rules());
        plain.build(|_, _| {});
        assert!(plain.save_cache().unwrap());
    }

    #[test]
    fn damaged_cache_falls_back_to_a_full_read() {
        let (dir, project, fresh) = setup();
        assert!(fresh.save_cache().unwrap());
        let path = dir.path().join(".ide").join(CACHE_FILE);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        let index = SymbolIndex::new(&project, sample_rules());
        assert_eq!(index.build_reusing_cache(|_, _| {}), 0);
        assert_eq!(snapshot(&index), snapshot(&fresh));
    }

    #[test]
    fn ensure_file_creates_template_once() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open(dir.path()).unwrap();
        let path = MacroRules::ensure_file(&project).unwrap();
        assert!(path.ends_with(".ide/macros.txt") || path.ends_with(".ide\\macros.txt"));
        std::fs::write(&path, "GAME_API\n").unwrap();
        MacroRules::ensure_file(&project).unwrap();
        let (rules, warnings) = MacroRules::load(&project).unwrap();
        assert!(warnings.is_empty());
        assert!(rules.names.contains("GAME_API"));
        assert!(MacroRules::parse(MACROS_TEMPLATE).1.is_empty());
    }

    #[test]
    fn blanking_keeps_byte_positions() {
        let src = "class GAME_API Foo : public Bar {};\n#define GAME_API __declspec(dllexport)\nDECLARE_PACKET(CS_Ping, 7)\n  int x;\nEND_PACKET()\n// DECLARE_PACKET(InComment, 1)\nconst char* s = \"DECLARE_PACKET(InString, 1)\";\n";
        let (rules, _) = MacroRules::parse("DECLARE_PACKET(struct 1)\nEND_PACKET()");
        let b = blank_macros(src, &rules);
        assert_eq!(b.text.len(), src.len());
        assert_eq!(b.text.matches('\n').count(), src.matches('\n').count());
        assert!(b.text.starts_with("class          Foo : public Bar {};"));
        assert!(b.text.contains("#define GAME_API __declspec(dllexport)"));
        assert!(!b.text.contains("DECLARE_PACKET(CS_Ping"));
        assert!(b.text.contains("// DECLARE_PACKET(InComment, 1)"));
        assert!(b.text.contains("\"DECLARE_PACKET(InString, 1)\""));
        assert_eq!(b.macro_symbols.len(), 1);
        let (kind, name, off) = &b.macro_symbols[0];
        assert_eq!((*kind, name.as_str()), (SymbolKind::Struct, "CS_Ping"));
        assert_eq!(&src[*off..*off + 7], "CS_Ping");
        let b2 = blank_macros("struct FOO { int a; };", &MacroRules::default());
        assert_eq!(b2.text, "struct FOO { int a; };");
    }

    #[test]
    fn outline_of_header_with_export_macro() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.h");
        let items = index.outline(&p, &read(&project, "src/net/PacketHandler.h"));
        let find = |name: &str| {
            items
                .iter()
                .find(|o| o.symbol.name == name)
                .unwrap_or_else(|| panic!("{name} 없음: {items:#?}"))
        };
        let class = find("PacketHandler");
        assert_eq!(class.symbol.kind, SymbolKind::Class);
        assert!(class.symbol.is_definition);
        assert_eq!(class.depth, 0);
        let send = find("Send");
        assert_eq!(send.symbol.kind, SymbolKind::Method);
        assert_eq!(send.symbol.qualified_name(), "PacketHandler::Send");
        assert!(!send.symbol.is_definition);
        assert_eq!(send.depth, 1);
        assert_eq!(find("session_").symbol.kind, SymbolKind::Field);
        let fwd = find("Session");
        assert_eq!(fwd.symbol.kind, SymbolKind::Class);
        assert!(!fwd.symbol.is_definition);
        assert!(items.windows(2).all(|w| (w[0].symbol.line, w[0].symbol.col) <= (w[1].symbol.line, w[1].symbol.col)));
    }

    #[test]
    fn goto_send_in_member_prefers_own_class() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "Send(SC_LoginResult::kId", "Send");
        let lk = index.lookup(&p, &text, line, col).unwrap();
        assert_eq!(lk.name, "Send");
        assert!(!lk.on_declaration);
        assert!(!lk.ambiguous, "{lk:#?}");
        assert_eq!(lk.targets[0].qualified_name(), "PacketHandler::Send");
        assert!(lk.targets[0].is_definition);
        assert_eq!(lk.targets[0].path, p);
        assert!(
            lk.targets
                .iter()
                .all(|t| t.scope.as_deref() == Some("PacketHandler"))
        );
        assert!(
            lk.targets
                .iter()
                .any(|t| !t.is_definition && t.path == rel("src/net/PacketHandler.h"))
        );
    }

    #[test]
    fn goto_member_through_typed_field() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "session_.Send(", "Send");
        let lk = index.lookup(&p, &text, line, col).unwrap();
        assert!(!lk.ambiguous, "{lk:#?}");
        assert_eq!(lk.targets[0].qualified_name(), "Session::Send");
        assert!(lk.targets[0].is_definition);
    }

    #[test]
    fn unknown_receiver_is_ambiguous() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "player->Update(", "Update");
        let lk = index.lookup(&p, &text, line, col).unwrap();
        assert!(lk.ambiguous);
        let names: HashSet<String> = lk.targets.iter().map(|t| t.qualified_name()).collect();
        assert!(names.contains("Player::Update"));
    }

    #[test]
    fn definition_and_declaration_toggle() {
        let (_dir, project, index) = setup();
        let cpp = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "void PacketHandler::OnLogin", "OnLogin");
        let lk = index.lookup(&cpp, &text, line, col).unwrap();
        assert!(lk.on_declaration);
        assert_eq!(
            lk.here.as_ref().unwrap().qualified_name(),
            "PacketHandler::OnLogin"
        );
        assert_eq!(lk.targets.len(), 1, "{lk:#?}");
        assert_eq!(lk.targets[0].path, rel("src/net/PacketHandler.h"));
        assert!(!lk.targets[0].is_definition);

        let h = rel("src/net/PacketHandler.h");
        let htext = read(&project, "src/net/PacketHandler.h");
        let (line, col) = pos(&htext, "void OnLogin", "OnLogin");
        let lk = index.lookup(&h, &htext, line, col).unwrap();
        assert!(lk.on_declaration);
        assert_eq!(lk.targets[0].path, cpp);
        assert!(lk.targets[0].is_definition);

        let (line, col) = pos(&htext, "class GAME_API PacketHandler", "PacketHandler");
        let lk = index.lookup(&h, &htext, line, col).unwrap();
        assert!(lk.on_declaration && lk.targets.is_empty(), "{lk:#?}");
        let s = rel("src/net/Session.h");
        let stext = read(&project, "src/net/Session.h");
        let (line, col) = pos(&stext, "class PacketHandler;", "PacketHandler");
        let lk = index.lookup(&s, &stext, line, col).unwrap();
        assert_eq!(lk.targets[0].path, h);
        assert!(lk.targets[0].is_definition);

        let (line, col) = pos(&htext, "Session& session_", "session_");
        let lk = index.lookup(&h, &htext, line, col).unwrap();
        assert!(lk.on_declaration && lk.targets.is_empty());
        assert_eq!(lk.here.unwrap().kind, SymbolKind::Field);
    }

    #[test]
    fn goto_macro_defined_packet() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "const CS_Login& packet", "CS_Login");
        let lk = index.lookup(&p, &text, line, col).unwrap();
        let t = &lk.targets[0];
        assert_eq!(t.kind, SymbolKind::Struct);
        assert!(t.from_macro);
        assert_eq!(t.path, rel("src/net/Packets.h"));
        let packets = read(&project, "src/net/Packets.h");
        assert_eq!(
            (t.line, t.col),
            pos(&packets, "DECLARE_PACKET(CS_Login", "CS_Login")
        );

        let usages = index.usages_of(t);
        assert!(
            usages
                .items
                .iter()
                .any(|u| u.kind == UsageKind::Definition && u.path == rel("src/net/Packets.h"))
        );
        assert!(usages.items.iter().any(|u| u.path == p));
    }

    #[test]
    fn usages_of_send_skip_other_class() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "void PacketHandler::Send", "Send");
        let here = index.lookup(&p, &text, line, col).unwrap().here.unwrap();
        let usages = index.usages_of(&here);
        let calls: Vec<&Usage> = usages
            .items
            .iter()
            .filter(|u| u.kind == UsageKind::Call)
            .collect();
        let containers: HashSet<&str> = calls
            .iter()
            .filter_map(|u| u.container.as_deref())
            .collect();
        assert_eq!(
            containers,
            HashSet::from(["PacketHandler::OnLogin", "PacketHandler::OnChat"]),
            "{usages:#?}"
        );
        assert!(calls.iter().all(|u| u.sure));
        assert!(
            !usages
                .items
                .iter()
                .any(|u| u.line_text.contains("session_.Send"))
        );
        assert!(
            usages
                .items
                .iter()
                .any(|u| u.kind == UsageKind::Definition && u.path == p)
        );
        assert!(
            usages
                .items
                .iter()
                .any(|u| u.kind == UsageKind::Declaration
                    && u.path == rel("src/net/PacketHandler.h"))
        );
        assert!(
            usages.hidden_other_class >= 3,
            "{}",
            usages.hidden_other_class
        );
        assert!(
            usages
                .items
                .windows(2)
                .all(|w| (&w[0].path, w[0].line) <= (&w[1].path, w[1].line))
        );
    }

    #[test]
    fn local_variable_lookup_and_usages() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "result.playerId = ", "result");
        let lk = index.lookup(&p, &text, line, col).unwrap();
        let local = &lk.targets[0];
        assert_eq!(local.kind, SymbolKind::Local);
        assert_eq!(local.scope.as_deref(), Some("PacketHandler::OnLogin"));
        assert_eq!(
            (local.line, local.col),
            pos(&text, "SC_LoginResult result{}", "result")
        );
        let usages = index.usages_of(local);
        assert!(usages.items.len() >= 5, "{usages:#?}");
        assert!(
            usages
                .items
                .iter()
                .all(|u| u.line >= local.line && u.line <= local.end_line)
        );
        assert!(
            usages
                .items
                .iter()
                .all(|u| u.container.as_deref() == Some("PacketHandler::OnLogin"))
        );
        let (line, col) = pos(&text, "packet.account[0]", "packet");
        let lk = index.lookup(&p, &text, line, col).unwrap();
        assert_eq!(lk.targets[0].kind, SymbolKind::Local);
    }

    #[test]
    fn header_source_counterparts() {
        let files = FileIndex::from_paths(vec![
            rel("src/net/PacketHandler.h"),
            rel("src/net/PacketHandler.cpp"),
            rel("src/other/packethandler.cpp"),
            rel("src/net/Session.cpp"),
            rel("README.md"),
        ]);
        assert_eq!(
            counterparts(&files, &rel("src/net/PacketHandler.h")),
            vec![
                rel("src/net/PacketHandler.cpp"),
                rel("src/other/packethandler.cpp")
            ]
        );
        assert_eq!(
            counterparts(&files, &rel("src/net/PacketHandler.cpp")),
            vec![rel("src/net/PacketHandler.h")]
        );
        assert!(counterparts(&files, &rel("README.md")).is_empty());
        assert!(is_cpp_file(Path::new("a/B.HPP")));
        assert!(!is_cpp_file(Path::new("a/b.txt")));
    }

    #[test]
    fn fuzzy_symbol_search() {
        let (_dir, _project, index) = setup();
        let found = index.search("OnLog", SymbolFilter::All, 10);
        assert_eq!(found[0].symbol.qualified_name(), "PacketHandler::OnLogin");
        assert!(found[0].symbol.is_definition, "정의가 대표");
        assert_eq!(
            found
                .iter()
                .filter(|m| m.symbol.qualified_name() == "PacketHandler::OnLogin")
                .count(),
            1
        );
        let types = index.search("Pack", SymbolFilter::Types, 10);
        assert!(!types.is_empty());
        assert!(types.iter().all(|m| m.symbol.kind.is_type()));
        assert!(
            types
                .iter()
                .take(3)
                .any(|m| m.symbol.name == "PacketHandler"),
            "{types:#?}"
        );
        assert!(index.search("", SymbolFilter::All, 3).len() == 3);
    }

    #[test]
    fn changed_lines_map_to_innermost_symbols() {
        let (_dir, project, index) = setup();
        let p = rel("src/net/PacketHandler.cpp");
        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, _) = pos(&text, "result.playerId = ", "result");
        let (chat, _) = pos(&text, "chat.senderId", "chat");
        let syms = index.symbols_in_lines(&p, &text, &[(line, line), (chat, chat + 1)]);
        let names: Vec<String> = syms.iter().map(|s| s.qualified_name()).collect();
        assert_eq!(
            names,
            vec!["PacketHandler::OnLogin", "PacketHandler::OnChat"]
        );

        let h = rel("src/net/PacketHandler.h");
        let htext = read(&project, "src/net/PacketHandler.h");
        let (line, _) = pos(&htext, "void Send(", "Send");
        let syms = index.symbols_in_lines(&h, &htext, &[(line, line)]);
        assert_eq!(syms.len(), 1);
        assert_eq!(syms[0].qualified_name(), "PacketHandler::Send");
    }

    #[test]
    fn update_and_remove_file() {
        let (_dir, project, index) = setup();
        let p = rel("src/game/Player.cpp");
        let abs = project.root().join(&p);
        let mut text = read(&project, "src/game/Player.cpp");
        text.push_str("\nvoid Player::Teleport(float x) {}\n");
        std::fs::write(&abs, &text).unwrap();
        let start = std::time::Instant::now();
        index.update_file(&p);
        let took = start.elapsed();
        assert!(took.as_millis() < 500, "{took:?}");
        let found = index.search("Teleport", SymbolFilter::All, 5);
        assert_eq!(found[0].symbol.qualified_name(), "Player::Teleport");

        let before = index.file_count();
        std::fs::remove_file(&abs).unwrap();
        index.update_file(&p);
        assert_eq!(index.file_count(), before - 1);
        assert!(
            index
                .search("Teleport", SymbolFilter::All, 5)
                .iter()
                .all(|m| m.symbol.name != "Teleport")
        );
    }

    #[test]
    #[ignore]
    fn perf_with_large_generated_file() {
        let dir = copy_sample();
        let mut lines = vec![
            "// 자동 생성 파일".to_string(),
            "#include <cstdint>".into(),
            String::new(),
            "namespace generated {".into(),
            String::new(),
        ];
        let mut i = 0;
        while lines.len() < 99_998 {
            lines.push(format!("// 패킷 {i}: 한글 주석이 섞인 줄"));
            lines.push(format!(
                "struct Packet{i} {{ std::int32_t id = {i}; float value = {i}.5f; }};"
            ));
            lines.push(format!(
                "inline std::int32_t Handle{i}(const Packet{i}& p) {{ return p.id * 2 + {}; }}",
                i % 7
            ));
            lines.push(String::new());
            i += 1;
        }
        lines.push("}  // namespace generated".into());
        let gen_dir = dir.path().join("src").join("gen");
        std::fs::create_dir_all(&gen_dir).unwrap();
        std::fs::write(gen_dir.join("PacketTable.gen.cpp"), lines.join("\n")).unwrap();

        let project = Project::open(dir.path()).unwrap();
        let index = SymbolIndex::new(&project, MacroRules::default());
        let t = std::time::Instant::now();
        index.build(|_, _| {});
        println!(
            "전체 색인: {:?} (파일 {}, 심볼 {})",
            t.elapsed(),
            index.file_count(),
            index.symbol_count()
        );

        let p = rel("src/net/PacketHandler.cpp");
        let t = std::time::Instant::now();
        index.update_file(&p);
        println!("보통 파일 다시 색인: {:?}", t.elapsed());
        let big = rel("src/gen/PacketTable.gen.cpp");
        let t = std::time::Instant::now();
        index.update_file(&big);
        println!("10만 줄 파일 다시 색인: {:?}", t.elapsed());

        let text = read(&project, "src/net/PacketHandler.cpp");
        let (line, col) = pos(&text, "void PacketHandler::Send", "Send");
        let t = std::time::Instant::now();
        let here = index.lookup(&p, &text, line, col).unwrap().here.unwrap();
        println!("lookup: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let u = index.usages_of(&here);
        println!("참조 찾기 Send: {:?} ({}건)", t.elapsed(), u.items.len());
        let t = std::time::Instant::now();
        let found = index.search("Handle4242", SymbolFilter::All, 20);
        println!(
            "검색: {:?} (첫 결과 {:?})",
            t.elapsed(),
            found.first().map(|m| m.symbol.qualified_name())
        );
        for q in ["e", "Pa", ""] {
            let t = std::time::Instant::now();
            let n = index.search(q, SymbolFilter::All, 50).len();
            println!("검색 {q:?}: {:?} ({n}건)", t.elapsed());
        }
        let target = found[0].symbol.clone();
        let t = std::time::Instant::now();
        let u = index.usages_of(&target);
        println!(
            "참조 찾기 Handle4242: {:?} ({}건)",
            t.elapsed(),
            u.items.len()
        );
    }

    #[test]
    #[ignore]
    fn real_project_perf_from_env() {
        let Ok(root) = std::env::var("IDE_PERF_ROOT") else {
            println!("IDE_PERF_ROOT 없음");
            return;
        };
        fn stats(label: &str, mut v: Vec<std::time::Duration>) {
            if v.is_empty() {
                println!("{label}: 없음");
                return;
            }
            v.sort();
            let n = v.len();
            println!(
                "{label}: {n}회, 중간 {:?}, 90% {:?}, 최대 {:?}",
                v[n / 2],
                v[(n * 9 / 10).min(n - 1)],
                v[n - 1]
            );
        }
        let project = Project::open(&root).unwrap();
        let (rules, _) = MacroRules::load(&project).unwrap();
        for round in 1..=2 {
            let index = SymbolIndex::new(&project, rules.clone());
            let t = std::time::Instant::now();
            index.build(|_, _| {});
            println!(
                "전체 색인 {round}회차: {:?} (파일 {}, 심볼 {})",
                t.elapsed(),
                index.file_count(),
                index.symbol_count()
            );
        }
        let cache = cache_path(project.root());
        let had_cache = cache.exists();
        let index = SymbolIndex::new(&project, rules.clone());
        index.build(|_, _| {});
        let t = std::time::Instant::now();
        index.save_cache().unwrap();
        println!(
            "색인 저장: {:?} ({} KB)",
            t.elapsed(),
            std::fs::metadata(&cache).map_or(0, |m| m.len() / 1024)
        );
        for round in 1..=2 {
            let reopened = SymbolIndex::new(&project, rules.clone());
            let t = std::time::Instant::now();
            let reused = reopened.build_reusing_cache(|_, _| {});
            println!(
                "저장한 색인으로 다시 열기 {round}회차: {:?} (재사용 {reused}, 파일 {})",
                t.elapsed(),
                reopened.file_count()
            );
        }
        if !had_cache {
            let _ = std::fs::remove_file(&cache);
            if let Some(dir) = cache.parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }

        let all = index.search("", SymbolFilter::All, 100_000);
        let mut search_times = Vec::new();
        let mut queries: Vec<String> = ["", "a", "Ma", "Ser", "Get", "Upd"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        for m in all.iter().step_by((all.len() / 20).max(1)).take(20) {
            let name = &m.symbol.name;
            queries.push(name.chars().take(3).collect());
            queries.push(name.clone());
        }
        for q in &queries {
            let t = std::time::Instant::now();
            let _ = index.search(q, SymbolFilter::All, 50);
            search_times.push(t.elapsed());
        }
        stats("심볼 검색", search_times);

        let mut seen = std::collections::HashSet::new();
        let targets: Vec<Symbol> = all
            .iter()
            .map(|m| &m.symbol)
            .filter(|s| {
                s.is_definition && matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
            })
            .filter(|s| seen.insert(s.qualified_name()))
            .cloned()
            .collect();
        let step = (targets.len() / 60).max(1);
        let mut usage_times = Vec::new();
        let mut usage_counts = Vec::new();
        let mut call_sites = Vec::new();
        for target in targets.iter().step_by(step).take(60) {
            let t = std::time::Instant::now();
            let u = index.usages_of(target);
            usage_times.push(t.elapsed());
            usage_counts.push(u.items.len());
            call_sites.extend(
                u.items
                    .iter()
                    .filter(|i| i.kind == UsageKind::Call)
                    .take(3)
                    .map(|i| (i.path.clone(), i.line, i.col)),
            );
        }
        let root_path = project.root().to_path_buf();
        if let Some(sln) = crate::solution::find_solutions(&root_path).first() {
            let solution = crate::solution::load(&root_path, sln).unwrap();
            index.set_solution(Some(&solution));
        }
        let library_files = index
            .read()
            .files
            .keys()
            .filter(|p| index.is_library(p))
            .count();
        println!("라이브러리로 본 파일: {library_files}개");
        let mut scoped_times = Vec::new();
        for target in targets.iter().step_by(step).take(60) {
            let t = std::time::Instant::now();
            let _ = index.usages_in(target, UsageScope::Project);
            scoped_times.push(t.elapsed());
        }
        stats("참조 찾기 (내 코드만, 같은 대상)", scoped_times);
        let mine: Vec<&Symbol> = targets
            .iter()
            .filter(|t| !index.is_library(&t.path))
            .collect();
        let mine_step = (mine.len() / 60).max(1);
        let mut mine_project = Vec::new();
        let mut mine_all = Vec::new();
        for target in mine.iter().step_by(mine_step).take(60) {
            let t = std::time::Instant::now();
            let _ = index.usages_in(target, UsageScope::Project);
            mine_project.push(t.elapsed());
            let t = std::time::Instant::now();
            let _ = index.usages_of(target);
            mine_all.push(t.elapsed());
        }
        println!("내 코드 함수: {}개 중 {}개", mine.len(), mine_project.len());
        stats("내 코드 함수 참조 찾기 (내 코드만)", mine_project);
        stats("내 코드 함수 참조 찾기 (라이브러리 포함)", mine_all);

        usage_counts.sort();
        println!(
            "참조 찾기 대상: 함수 {}개 중 {}개, 결과 건수 중간 {} 최대 {}",
            targets.len(),
            usage_times.len(),
            usage_counts
                .get(usage_counts.len() / 2)
                .copied()
                .unwrap_or(0),
            usage_counts.last().copied().unwrap_or(0)
        );
        stats("참조 찾기", usage_times);

        let mut texts: std::collections::HashMap<PathBuf, String> = Default::default();
        let mut lookup_times = Vec::new();
        let mut found = 0;
        for (path, line, col) in call_sites.iter().take(120) {
            let text = texts
                .entry(path.clone())
                .or_insert_with(|| text::load(&project.root().join(path)).unwrap().text);
            let t = std::time::Instant::now();
            let l = index.lookup(path, text, *line, *col);
            lookup_times.push(t.elapsed());
            if l.is_some_and(|l| !l.targets.is_empty()) {
                found += 1;
            }
        }
        println!(
            "정의로 이동: 호출 위치 {}곳 중 {found}곳에서 대상 찾음",
            lookup_times.len()
        );
        stats("정의로 이동", lookup_times);
    }

    #[test]
    #[ignore]
    fn clangd_compare_from_env() {
        let (Ok(root), Ok(answers)) = (
            std::env::var("IDE_PERF_ROOT"),
            std::env::var("IDE_CLANGD_ANSWERS"),
        ) else {
            println!("IDE_PERF_ROOT / IDE_CLANGD_ANSWERS 없음");
            return;
        };
        let answers: serde_json::Value =
            serde_json::from_slice(&std::fs::read(answers).unwrap()).unwrap();
        let project = Project::open(&root).unwrap();
        let (rules, _) = MacroRules::load(&project).unwrap();
        let index = SymbolIndex::new(&project, rules);
        index.build(|_, _| {});
        if let Some(sln) = crate::solution::find_solutions(project.root()).first() {
            let solution = crate::solution::load(project.root(), sln).unwrap();
            index.set_solution(Some(&solution));
        }
        let rel = |s: &str| -> PathBuf { s.split(['\\', '/']).collect() };
        let key = |p: &Path, line: u32| -> (String, u32) {
            (p.to_string_lossy().replace('\\', "/").to_lowercase(), line)
        };
        let mut texts: HashMap<PathBuf, String> = HashMap::new();
        let mut text_of = |p: &Path| -> String {
            texts
                .entry(p.to_path_buf())
                .or_insert_with(|| {
                    text::load(&project.root().join(p))
                        .map(|d| d.text)
                        .unwrap_or_default()
                })
                .clone()
        };

        let (mut same, mut missed, mut extra, mut no_target, mut targets) = (0, 0, 0, 0, 0);
        let mut unsure_total = 0;
        for m in answers["methods"].as_array().unwrap() {
            let path = rel(m["file"].as_str().unwrap());
            let line = m["line"].as_u64().unwrap() as u32 + 1;
            let col = m["col"].as_u64().unwrap() as u32;
            let text = text_of(&path);
            let Some(target) = index
                .lookup(&path, &text, line, col)
                .and_then(|l| l.here.or_else(|| l.targets.first().cloned()))
            else {
                no_target += 1;
                continue;
            };
            targets += 1;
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
                .collect();
            let usages = index.usages_in(&target, UsageScope::Project);
            unsure_total += usages.items.iter().filter(|u| !u.sure).count();
            let ours: HashSet<(String, u32)> = usages
                .items
                .iter()
                .filter(|u| u.sure)
                .filter(|u| !matches!(u.kind, UsageKind::Definition | UsageKind::Declaration))
                .map(|u| key(&u.path, u.line))
                .collect();
            let truth: HashSet<(String, u32)> = truth
                .into_iter()
                .filter(|(p, _)| !index.is_library(Path::new(p)))
                .collect();
            same += ours.intersection(&truth).count();
            missed += truth.difference(&ours).count();
            extra += ours.difference(&truth).count();
            if std::env::var("IDE_COMPARE_DETAIL").is_ok() {
                let show = |label: &str, set: Vec<&(String, u32)>| {
                    for (p, l) in set.into_iter().take(6) {
                        let line_text = std::fs::read(project.root().join(p))
                            .ok()
                            .map(|b| text::decode(&b).text)
                            .and_then(|t| {
                                t.split('\n')
                                    .nth(*l as usize - 1)
                                    .map(|s| s.trim().chars().take(90).collect::<String>())
                            })
                            .unwrap_or_default();
                        println!("    {label} {p}:{l}  {line_text}");
                    }
                };
                println!(
                    "  대상 {} ({:?}) 같음 {} 놓침 {} 더함 {}",
                    target.qualified_name(),
                    target.kind,
                    ours.intersection(&truth).count(),
                    truth.difference(&ours).count(),
                    ours.difference(&truth).count()
                );
                show("놓침", truth.difference(&ours).collect());
                show("더함", ours.difference(&truth).collect());
            }
        }
        println!(
            "참조 찾기(내 코드, 확실한 것): 대상 {targets}개(못 잡은 대상 {no_target}), clangd와 같은 줄 {same}, 우리가 놓친 줄 {missed}, 우리만 낸 줄 {extra}, 확실하지 않음으로 따로 둔 줄 {unsure_total}"
        );

        let (mut ok, mut wrong, mut none) = (0, 0, 0);
        for l in answers["locals"].as_array().unwrap() {
            let path = rel(l["file"].as_str().unwrap());
            let line = l["use_line"].as_u64().unwrap() as u32 + 1;
            let col = l["use_col"].as_u64().unwrap() as u32;
            let truth: Vec<(String, u32)> = l["clangd"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    key(
                        &rel(r[0].as_str().unwrap()),
                        r[1].as_u64().unwrap() as u32 + 1,
                    )
                })
                .collect();
            let text = text_of(&path);
            match index
                .lookup(&path, &text, line, col)
                .and_then(|l| l.targets.first().cloned())
            {
                Some(t) if truth.contains(&key(&t.path, t.line)) => ok += 1,
                Some(_) => wrong += 1,
                None => none += 1,
            }
        }
        println!("정의로 이동(지역 변수 자리): clangd와 같음 {ok}, 다름 {wrong}, 못 찾음 {none}");
    }

    #[test]
    fn usage_scope_skips_library_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |rel: &str, text: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        write("App/foo.cpp", "void Foo() {}\n");
        write(
            "App/main.cpp",
            "void Foo();\nint main() { Foo(); return 0; }\n",
        );
        write(
            "ThirdParty/lib/x.cpp",
            "void Foo();\nvoid Bar() { Foo(); }\n",
        );
        write("Tools/t.cpp", "void Foo();\nvoid Tool() { Foo(); }\n");
        let project = Project::open(root).unwrap();
        let index = SymbolIndex::new(&project, MacroRules::default());
        index.build(|_, _| {});
        let foo = index
            .search("Foo", SymbolFilter::All, 10)
            .into_iter()
            .map(|m| m.symbol)
            .find(|s| s.name == "Foo" && s.is_definition)
            .unwrap();
        let files = |u: &Usages| -> Vec<String> {
            let mut v: Vec<String> = u
                .items
                .iter()
                .map(|i| i.path.to_string_lossy().replace('\\', "/"))
                .collect();
            v.dedup();
            v
        };

        assert_eq!(
            files(&index.usages_in(&foo, UsageScope::All)),
            [
                "App/foo.cpp",
                "App/main.cpp",
                "ThirdParty/lib/x.cpp",
                "Tools/t.cpp"
            ]
        );
        assert_eq!(
            files(&index.usages_in(&foo, UsageScope::Project)),
            ["App/foo.cpp", "App/main.cpp", "Tools/t.cpp"]
        );
        assert_eq!(index.library_files_mentioning(&foo), 1);
        assert!(index.is_library(Path::new("ThirdParty/lib/x.cpp")));

        write(
            "App.sln",
            "Project(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"App\", \"App\\App.vcxproj\", \"{11111111-1111-1111-1111-111111111111}\"\nEndProject\n",
        );
        write(
            "App/App.vcxproj",
            "<Project><ItemGroup><ClCompile Include=\"main.cpp\" /></ItemGroup></Project>\n",
        );
        let solution = crate::solution::load(root, Path::new("App.sln")).unwrap();
        index.set_solution(Some(&solution));
        assert_eq!(
            files(&index.usages_in(&foo, UsageScope::Project)),
            ["App/foo.cpp", "App/main.cpp"]
        );
        assert_eq!(index.library_files_mentioning(&foo), 2);
        assert!(!index.is_library(Path::new("App/foo.cpp")));
        assert!(index.is_library(Path::new("Tools/t.cpp")));

        write(
            "Root.sln",
            "Project(\"{8BC9CEB8-8B4A-11D0-8D11-00A0C91BC942}\") = \"Root\", \"Root.vcxproj\", \"{22222222-2222-2222-2222-222222222222}\"\nEndProject\n",
        );
        write(
            "Root.vcxproj",
            "<Project><ItemGroup><ClCompile Include=\"App\\main.cpp\" /></ItemGroup></Project>\n",
        );
        let solution = crate::solution::load(root, Path::new("Root.sln")).unwrap();
        index.set_solution(Some(&solution));
        assert_eq!(
            files(&index.usages_in(&foo, UsageScope::Project)),
            ["App/foo.cpp", "App/main.cpp", "Tools/t.cpp"]
        );
        index.set_solution(None);
        assert!(!index.is_library(Path::new("Tools/t.cpp")));
    }

    #[test]
    fn index_is_send_and_sync() {
        fn check<T: Send + Sync + Clone>() {}
        check::<SymbolIndex>();
    }

    #[test]
    fn index_is_shared_and_usable_while_building() {
        let (_dir, project, _) = setup();
        let index = SymbolIndex::new(&project, MacroRules::default());
        assert!(!index.is_ready());
        assert_eq!(index.file_count(), 0);
        let clone = index.clone();
        std::thread::spawn(move || clone.build(|_, _| {}))
            .join()
            .unwrap();
        assert!(index.is_ready());
        assert!(index.symbol_count() > 20);
        assert!(
            index
                .search("CS_Login", SymbolFilter::Types, 5)
                .iter()
                .all(|m| m.symbol.name != "CS_Login")
        );
    }
}
