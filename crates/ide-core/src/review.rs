use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::project::{ALWAYS_IGNORED, Project};
use crate::text::{self, Encoding};

pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const KEEP_REVIEWED: usize = 20;
const BASELINE_REF: &str = "refs/ide/baseline";
const REVIEWED_PREFIX: &str = "refs/ide/reviewed/";
const BASELINE_TIME_FILE: &str = "ide-baseline-time";
const LARGE_FILES_BEGIN: &str = "# >>> ide: 큰 파일 (자동 생성)";
const LARGE_FILES_END: &str = "# <<< ide: 큰 파일";
const WRITE_GUARD_FILE: &str = "ide-write-guard";
const GIT_LOCK_FILES: &[&str] = &["index.lock", "HEAD.lock", "config.lock", "packed-refs.lock"];
pub const FULL_SCAN_EVERY: Duration = Duration::from_secs(60);
const MAX_SCOPED_PATHS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanScope {
    Everything,
    Paths(Vec<PathBuf>),
}

#[derive(Debug, Default)]
pub struct PendingScan {
    paths: BTreeSet<PathBuf>,
    everything: bool,
    last_full: Option<Instant>,
}

impl PendingScan {
    pub fn note(&mut self, relative: &Path) {
        if self.everything {
            return;
        }
        if relative.as_os_str().is_empty() || !relative.is_relative() {
            self.note_everything();
            return;
        }
        self.paths.insert(relative.to_path_buf());
        if self.paths.len() > MAX_SCOPED_PATHS {
            self.note_everything();
        }
    }

    pub fn note_everything(&mut self) {
        self.everything = true;
        self.paths.clear();
    }

    pub fn take_everything(&mut self, now: Instant) {
        self.everything = false;
        self.paths.clear();
        self.last_full = Some(now);
    }

    pub fn take(&mut self, now: Instant) -> ScanScope {
        let paths = std::mem::take(&mut self.paths);
        let full_due = self
            .last_full
            .is_none_or(|t| now.saturating_duration_since(t) >= FULL_SCAN_EVERY);
        if std::mem::take(&mut self.everything) || full_due || paths.is_empty() {
            self.last_full = Some(now);
            ScanScope::Everything
        } else {
            ScanScope::Paths(paths.into_iter().collect())
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReviewRepo {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    project: Project,
    git_dir: PathBuf,
    index_lock: Mutex<()>,
}

struct WriteGuard<'a> {
    _in_process: MutexGuard<'a, ()>,
    _file: std::fs::File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    pub tree: String,
    pub created_at: SystemTime,
}

#[derive(Debug, Clone)]
pub struct ChangeSet {
    pub baseline: Baseline,
    pub current_tree: String,
    pub files: Vec<FileChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub status: ChangeStatus,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl ChangeStatus {
    pub fn label(self) -> &'static str {
        match self {
            ChangeStatus::Added => "추가",
            ChangeStatus::Modified => "수정",
            ChangeStatus::Deleted => "삭제",
            ChangeStatus::Renamed => "이름 바뀜",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiffOptions {
    pub ignore_whitespace: bool,
    pub ignore_line_endings: bool,
}

#[derive(Debug, Clone)]
pub struct FilePatch {
    pub patch: String,
    pub encoding: Encoding,
    pub binary: bool,
}

#[derive(Debug)]
pub enum ReviewError {
    GitMissing,
    Git(String),
    Io(io::Error),
}

impl fmt::Display for ReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReviewError::GitMissing => f.write_str(
                "git을 찾지 못함 (macOS: Xcode 명령줄 도구, Windows: Git for Windows 필요)",
            ),
            ReviewError::Git(msg) => write!(f, "git 오류: {msg}"),
            ReviewError::Io(e) => write!(f, "파일 오류: {e}"),
        }
    }
}

impl std::error::Error for ReviewError {}

impl From<io::Error> for ReviewError {
    fn from(e: io::Error) -> Self {
        ReviewError::Io(e)
    }
}

fn git_path(s: &str) -> PathBuf {
    s.split('/').collect()
}

fn to_git_path(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

impl ReviewRepo {
    pub fn open(project: &Project) -> Result<ReviewRepo, ReviewError> {
        let git_dir = project.root().join(".ide").join("shadow.git");
        let repo = ReviewRepo {
            inner: Arc::new(Inner {
                project: project.clone(),
                git_dir,
                index_lock: Mutex::new(()),
            }),
        };
        if !repo.inner.git_dir.join("HEAD").exists() {
            repo.init()?;
        }
        repo.exclude_ide_from_user_git();
        if repo.read_ref(BASELINE_REF)?.is_none() {
            repo.refresh_large_file_excludes()?;
            let tree = repo.snapshot()?;
            repo.set_baseline(&tree)?;
        }
        Ok(repo)
    }

    fn root(&self) -> &Path {
        self.inner.project.root()
    }

    fn git<I, S>(&self, args: I) -> Result<Vec<u8>, ReviewError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut cmd = Command::new("git");
        cmd.arg("--git-dir")
            .arg(&self.inner.git_dir)
            .arg("--work-tree")
            .arg(self.root())
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.safecrlf=false",
                "-c",
                "core.quotepath=false",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.longpaths=true",
                "-c",
                "core.precomposeunicode=true",
                "-c",
                "diff.renames=true",
            ])
            .args(args)
            .current_dir(self.root())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd.output().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                ReviewError::GitMissing
            } else {
                ReviewError::Io(e)
            }
        })?;
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(ReviewError::Git(msg));
        }
        Ok(out.stdout)
    }

    fn git_text<I, S>(&self, args: I) -> Result<String, ReviewError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        Ok(String::from_utf8_lossy(&self.git(args)?).trim().to_string())
    }

    fn init(&self) -> Result<(), ReviewError> {
        std::fs::create_dir_all(&self.inner.git_dir)?;
        let out = Command::new("git")
            .arg("init")
            .arg("--quiet")
            .arg("--bare")
            .arg(&self.inner.git_dir)
            .output()
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    ReviewError::GitMissing
                } else {
                    ReviewError::Io(e)
                }
            })?;
        if !out.status.success() {
            return Err(ReviewError::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        self.git(["config", "core.bare", "false"])?;
        self.write_exclude(&[])?;
        Ok(())
    }

    fn write_exclude(&self, large_files: &[String]) -> Result<(), ReviewError> {
        let info = self.inner.git_dir.join("info");
        std::fs::create_dir_all(&info)?;
        let mut s = String::from("# IDE 그림자 저장소: 기준점에 넣지 않을 것\n");
        for name in ALWAYS_IGNORED {
            s.push_str(name);
            s.push_str("/\n");
        }
        s.push_str(LARGE_FILES_BEGIN);
        s.push('\n');
        for f in large_files {
            s.push('/');
            s.push_str(f);
            s.push('\n');
        }
        s.push_str(LARGE_FILES_END);
        s.push('\n');
        std::fs::write(info.join("exclude"), s)?;
        Ok(())
    }

    fn refresh_large_file_excludes(&self) -> Result<(), ReviewError> {
        let root = self.root();
        let large: Vec<String> = self
            .inner
            .project
            .scan_files()
            .paths()
            .iter()
            .filter(|p| std::fs::metadata(root.join(p)).is_ok_and(|m| m.len() > MAX_FILE_BYTES))
            .map(|p| to_git_path(p))
            .collect();
        self.write_exclude(&large)
    }

    fn exclude_ide_from_user_git(&self) {
        let dot_git = self.root().join(".git");
        if !dot_git.is_dir() {
            return;
        }
        let exclude = dot_git.join("info").join("exclude");
        let current = std::fs::read_to_string(&exclude).unwrap_or_default();
        if current
            .lines()
            .any(|l| l.trim() == ".ide/" || l.trim() == "/.ide/")
        {
            return;
        }
        let mut next = current;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str("# IDE 데이터 폴더\n/.ide/\n");
        let _ = std::fs::create_dir_all(dot_git.join("info"));
        let _ = std::fs::write(&exclude, next);
    }

    fn write_guard(&self) -> Result<WriteGuard<'_>, ReviewError> {
        let in_process = self
            .inner
            .index_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.inner.git_dir.join(WRITE_GUARD_FILE))?;
        file.lock()?;
        remove_stale_git_locks(&self.inner.git_dir)?;
        Ok(WriteGuard {
            _in_process: in_process,
            _file: file,
        })
    }

    fn snapshot(&self) -> Result<String, ReviewError> {
        let _guard = self.write_guard()?;
        self.stage(&ScanScope::Everything)?;
        self.git_text(["write-tree"])
    }

    fn stage(&self, scope: &ScanScope) -> Result<(), ReviewError> {
        if let ScanScope::Paths(paths) = scope
            && let Some(specs) = scoped_pathspecs(self.root(), paths)
        {
            let mut args = vec![
                "--literal-pathspecs".to_string(),
                "add".into(),
                "--all".into(),
                "--".into(),
            ];
            args.extend(specs);
            match self.git(&args) {
                Ok(_) => return Ok(()),
                Err(ReviewError::Git(_)) => {}
                Err(e) => return Err(e),
            }
        }
        self.git(["add", "--all", "--", "."])?;
        Ok(())
    }

    fn read_ref(&self, name: &str) -> Result<Option<String>, ReviewError> {
        match self.git(["rev-parse", "--verify", "--quiet", name]) {
            Ok(out) => Ok(Some(String::from_utf8_lossy(&out).trim().to_string())),
            Err(ReviewError::Git(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn set_baseline(&self, tree: &str) -> Result<Baseline, ReviewError> {
        let _guard = self.write_guard()?;
        let now = SystemTime::now();
        let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        self.git(["update-ref", BASELINE_REF, tree])?;
        self.git(["update-ref", &format!("{REVIEWED_PREFIX}{secs:012}"), tree])?;
        std::fs::write(
            self.inner.git_dir.join(BASELINE_TIME_FILE),
            format!("{tree} {secs}\n"),
        )?;
        self.prune_reviewed()?;
        let _ = self.git(["-c", "gc.autoDetach=false", "gc", "--auto", "--quiet"]);
        Ok(Baseline {
            tree: tree.to_string(),
            created_at: UNIX_EPOCH + Duration::from_secs(secs),
        })
    }

    fn prune_reviewed(&self) -> Result<(), ReviewError> {
        let list = self.git_text(["for-each-ref", "--format=%(refname)", REVIEWED_PREFIX])?;
        let mut refs: Vec<&str> = list.lines().filter(|l| !l.is_empty()).collect();
        refs.sort();
        if refs.len() > KEEP_REVIEWED {
            for old in &refs[..refs.len() - KEEP_REVIEWED] {
                self.git(["update-ref", "-d", old])?;
            }
        }
        Ok(())
    }

    fn read_ref_without_git(&self, name: &str) -> Option<String> {
        let is_oid =
            |t: &str| matches!(t.len(), 40 | 64) && t.bytes().all(|b| b.is_ascii_hexdigit());
        if let Ok(text) = std::fs::read_to_string(self.inner.git_dir.join(name)) {
            let oid = text.trim();
            return is_oid(oid).then(|| oid.to_string());
        }
        let packed = std::fs::read_to_string(self.inner.git_dir.join("packed-refs")).ok()?;
        packed.lines().find_map(|line| {
            let (oid, refname) = line.split_once(' ')?;
            (refname == name && is_oid(oid)).then(|| oid.to_string())
        })
    }

    pub fn baseline(&self) -> Result<Baseline, ReviewError> {
        let tree = match self.read_ref_without_git(BASELINE_REF) {
            Some(tree) => tree,
            None => self
                .read_ref(BASELINE_REF)?
                .ok_or_else(|| ReviewError::Git("기준점이 없음".into()))?,
        };
        let created_at = std::fs::read_to_string(self.inner.git_dir.join(BASELINE_TIME_FILE))
            .ok()
            .and_then(|s| {
                let mut parts = s.split_whitespace();
                let t = parts.next()?;
                let secs: u64 = parts.next()?.parse().ok()?;
                (t == tree).then(|| UNIX_EPOCH + Duration::from_secs(secs))
            })
            .unwrap_or(UNIX_EPOCH);
        Ok(Baseline { tree, created_at })
    }

    pub fn mark_reviewed(&self) -> Result<Baseline, ReviewError> {
        self.refresh_large_file_excludes()?;
        let tree = self.snapshot()?;
        self.set_baseline(&tree)
    }

    pub fn changes(&self) -> Result<ChangeSet, ReviewError> {
        self.changes_in(&ScanScope::Everything)
    }

    pub fn changes_in(&self, scope: &ScanScope) -> Result<ChangeSet, ReviewError> {
        let baseline = self.baseline()?;
        let _guard = self.write_guard()?;
        self.stage(scope)?;
        let (current_tree, files) = std::thread::scope(|s| {
            let tree = s.spawn(|| self.git_text(["write-tree"]));
            let files = self.diff_index_against(&baseline.tree);
            let tree = tree
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            (tree, files)
        });
        Ok(ChangeSet {
            baseline,
            current_tree: current_tree?,
            files: files?,
        })
    }

    fn diff_index_against(&self, base: &str) -> Result<Vec<FileChange>, ReviewError> {
        let out = self.git([
            "diff-index",
            "--cached",
            "-M",
            "--raw",
            "--numstat",
            "-z",
            base,
        ])?;
        let (names, stats) = split_raw_and_numstat(&out);
        let mut files = parse_name_status(&names);
        let numbers = parse_numstat(&stats);
        for f in &mut files {
            if let Some(&(add, del, binary)) = numbers.get(&f.path) {
                f.additions = add;
                f.deletions = del;
                f.binary = binary;
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    pub fn file_patch(
        &self,
        changes: &ChangeSet,
        path: &Path,
        options: DiffOptions,
    ) -> Result<FilePatch, ReviewError> {
        let change = changes.files.iter().find(|f| f.path == path);
        let mut args: Vec<String> = vec![
            "diff-tree".into(),
            "-p".into(),
            "-M".into(),
            "--no-color".into(),
            "--no-ext-diff".into(),
        ];
        if options.ignore_whitespace {
            args.push("--ignore-all-space".into());
        }
        if options.ignore_line_endings {
            args.push("--ignore-cr-at-eol".into());
        }
        args.push(changes.baseline.tree.clone());
        args.push(changes.current_tree.clone());
        args.push("--".into());
        if let Some(old) = change.and_then(|c| c.old_path.as_ref()) {
            args.push(to_git_path(old));
        }
        args.push(to_git_path(path));
        let raw = self.git(&args)?;

        let sample = match std::fs::read(self.root().join(path)) {
            Ok(bytes) => bytes,
            Err(_) => self
                .git([
                    "cat-file",
                    "-p",
                    &format!("{}:{}", changes.baseline.tree, to_git_path(path)),
                ])
                .unwrap_or_default(),
        };
        let encoding = text::decode(&sample).format.encoding();
        let binary = change.is_some_and(|c| c.binary)
            || raw.split(|&b| b == b'\n').any(|line| {
                line.starts_with(b"Binary files ") || line.starts_with(b"GIT binary patch")
            });
        if binary {
            return Ok(FilePatch {
                patch: String::new(),
                encoding,
                binary: true,
            });
        }
        let decoded = match encoding {
            Encoding::Cp949 => encoding_rs::EUC_KR
                .decode_without_bom_handling(&raw)
                .0
                .into_owned(),
            _ => String::from_utf8_lossy(&raw).into_owned(),
        };
        let patch = decoded.replace("\r\n", "\n").replace('\u{FEFF}', "");
        Ok(FilePatch {
            patch,
            encoding,
            binary: false,
        })
    }
}

fn scoped_pathspecs(root: &Path, paths: &[PathBuf]) -> Option<Vec<String>> {
    let mut specs = BTreeSet::new();
    for path in paths {
        let existing = path
            .ancestors()
            .filter(|p| !p.as_os_str().is_empty())
            .find(|p| root.join(p).symlink_metadata().is_ok())?;
        specs.insert(to_git_path(existing));
    }
    (!specs.is_empty()).then(|| specs.into_iter().collect())
}

fn remove_stale_git_locks(git_dir: &Path) -> Result<(), ReviewError> {
    let mut found: Vec<PathBuf> = GIT_LOCK_FILES
        .iter()
        .map(|name| git_dir.join(name))
        .filter(|p| p.is_file())
        .collect();
    collect_lock_files(&git_dir.join("refs"), &mut found);
    for path in found {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(ReviewError::Io(io::Error::new(
                    e.kind(),
                    format!(
                        "그림자 저장소의 남은 잠금 파일을 지우지 못함 ({}): {e}",
                        path.display()
                    ),
                )));
            }
        }
    }
    Ok(())
}

fn collect_lock_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => collect_lock_files(&path, out),
            Ok(t) if t.is_file() && path.extension().is_some_and(|e| e == "lock") => out.push(path),
            _ => {}
        }
    }
}

fn parse_name_status(out: &[u8]) -> Vec<FileChange> {
    let mut fields = out
        .split(|&b| b == 0)
        .map(|f| String::from_utf8_lossy(f).into_owned());
    let mut files = Vec::new();
    while let Some(status) = fields.next() {
        if status.is_empty() {
            continue;
        }
        let kind = status.chars().next().unwrap_or('M');
        let (status, old_path, path) = match kind {
            'R' | 'C' => {
                let old = fields.next().unwrap_or_default();
                let new = fields.next().unwrap_or_default();
                (ChangeStatus::Renamed, Some(git_path(&old)), git_path(&new))
            }
            'A' => (
                ChangeStatus::Added,
                None,
                git_path(&fields.next().unwrap_or_default()),
            ),
            'D' => (
                ChangeStatus::Deleted,
                None,
                git_path(&fields.next().unwrap_or_default()),
            ),
            _ => (
                ChangeStatus::Modified,
                None,
                git_path(&fields.next().unwrap_or_default()),
            ),
        };
        files.push(FileChange {
            path,
            old_path,
            status,
            additions: 0,
            deletions: 0,
            binary: false,
        });
    }
    files
}

fn split_raw_and_numstat(out: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut names = Vec::new();
    let mut stats = Vec::new();
    let mut fields = out.split(|&b| b == 0);
    let copy = |into: &mut Vec<u8>, field: &[u8]| {
        into.extend_from_slice(field);
        into.push(0);
    };
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        if field[0] == b':' {
            let status = field.rsplit(|&b| b == b' ').next().unwrap_or(b"M");
            let paths = if matches!(status.first(), Some(b'R' | b'C')) {
                2
            } else {
                1
            };
            copy(&mut names, status);
            for path in fields.by_ref().take(paths) {
                copy(&mut names, path);
            }
        } else {
            copy(&mut stats, field);
            if field.ends_with(b"\t") {
                for path in fields.by_ref().take(2) {
                    copy(&mut stats, path);
                }
            }
        }
    }
    (names, stats)
}

fn parse_numstat(out: &[u8]) -> BTreeMap<PathBuf, (u32, u32, bool)> {
    let mut map = BTreeMap::new();
    let mut fields = out.split(|&b| b == 0);
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(field);
        let mut parts = text.splitn(3, '\t');
        let add = parts.next().unwrap_or("0");
        let del = parts.next().unwrap_or("0");
        let rest = parts.next().unwrap_or("");
        let path = if rest.is_empty() {
            let _old = fields.next();
            String::from_utf8_lossy(fields.next().unwrap_or_default()).into_owned()
        } else {
            rest.to_string()
        };
        let binary = add == "-" || del == "-";
        map.insert(
            git_path(&path),
            (add.parse().unwrap_or(0), del.parse().unwrap_or(0), binary),
        );
    }
    map
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn copy_sample() -> tempfile::TempDir {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server");
        let dir = tempfile::tempdir().unwrap();
        copy_dir(&src, dir.path());
        dir
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                if entry.file_name() == ".ide" || entry.file_name() == "generated" {
                    continue;
                }
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    fn open(dir: &tempfile::TempDir) -> (Project, ReviewRepo) {
        let project = Project::open(dir.path()).unwrap();
        let repo = ReviewRepo::open(&project).unwrap();
        (project, repo)
    }

    fn statuses(set: &ChangeSet) -> Vec<(String, ChangeStatus)> {
        set.files
            .iter()
            .map(|f| (to_git_path(&f.path), f.status))
            .collect()
    }

    #[test]
    fn fresh_repo_has_no_changes() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        assert!(project.root().join(".ide/shadow.git/HEAD").exists());
        let set = repo.changes().unwrap();
        assert!(set.files.is_empty(), "{:?}", set.files);
        assert_eq!(set.baseline.tree, set.current_tree);
    }

    #[test]
    fn reports_added_modified_deleted_renamed() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let root = project.root();
        std::fs::write(root.join("src/game/Guild.cpp"), "// 길드\nint guild;\n").unwrap();
        let player = root.join("src/game/Player.cpp");
        let mut text = std::fs::read_to_string(&player).unwrap();
        text.push_str("// 추가한 줄\n");
        std::fs::write(&player, text).unwrap();
        std::fs::remove_file(root.join("src/main.cpp")).unwrap();
        std::fs::rename(
            root.join("src/game/Inventory.cpp"),
            root.join("src/game/Bag.cpp"),
        )
        .unwrap();

        let set = repo.changes().unwrap();
        assert_eq!(
            statuses(&set),
            [
                ("src/game/Bag.cpp".to_string(), ChangeStatus::Renamed),
                ("src/game/Guild.cpp".to_string(), ChangeStatus::Added),
                ("src/game/Player.cpp".to_string(), ChangeStatus::Modified),
                ("src/main.cpp".to_string(), ChangeStatus::Deleted),
            ]
        );
        let bag = &set.files[0];
        assert_eq!(
            bag.old_path.as_deref(),
            Some(Path::new("src/game/Inventory.cpp"))
        );
        let player = &set.files[2];
        assert_eq!((player.additions, player.deletions), (1, 0));
        let guild = &set.files[1];
        assert_eq!(guild.additions, 2);
    }

    #[test]
    fn scoped_scan_matches_full_scan() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let root = project.root();
        std::fs::write(root.join("src/game/Guild.cpp"), "int guild;\n").unwrap();
        let player = root.join("src/game/Player.cpp");
        let mut text = std::fs::read_to_string(&player).unwrap();
        text.push_str("// 추가한 줄\n");
        std::fs::write(&player, text).unwrap();
        std::fs::remove_file(root.join("src/main.cpp")).unwrap();
        std::fs::rename(
            root.join("src/game/Inventory.cpp"),
            root.join("src/game/Bag.cpp"),
        )
        .unwrap();
        std::fs::write(root.join("src/game/.tmp1234"), "x").unwrap();
        std::fs::remove_file(root.join("src/game/.tmp1234")).unwrap();

        let scope = ScanScope::Paths(
            [
                "src/game/Guild.cpp",
                "src/game/Player.cpp",
                "src/main.cpp",
                "src/game/Inventory.cpp",
                "src/game/Bag.cpp",
                "src/game/.tmp1234",
            ]
            .map(PathBuf::from)
            .to_vec(),
        );
        let scoped = repo.changes_in(&scope).unwrap();
        let full = repo.changes().unwrap();
        assert_eq!(statuses(&scoped), statuses(&full));
        assert_eq!(scoped.current_tree, full.current_tree);
        assert_eq!(scoped.files, full.files);
        assert_eq!(statuses(&scoped).len(), 4);
    }

    #[test]
    fn scoped_scan_sees_only_named_paths() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let root = project.root();
        std::fs::write(root.join("src/game/Guild.cpp"), "int guild;\n").unwrap();
        std::fs::write(root.join("README.md"), "바뀜\n").unwrap();
        let scope = ScanScope::Paths(vec![PathBuf::from("src/game/Guild.cpp")]);
        let scoped = repo.changes_in(&scope).unwrap();
        assert_eq!(
            statuses(&scoped),
            [("src/game/Guild.cpp".to_string(), ChangeStatus::Added)]
        );
        let full = repo.changes().unwrap();
        assert_eq!(full.files.len(), 2);
    }

    #[test]
    fn scoped_scan_falls_back_when_git_refuses_a_path() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let root = project.root();
        std::fs::write(
            root.join("big.dat"),
            vec![b'a'; (MAX_FILE_BYTES + 1) as usize],
        )
        .unwrap();
        repo.mark_reviewed().unwrap();
        std::fs::write(
            root.join("big.dat"),
            vec![b'b'; (MAX_FILE_BYTES + 1) as usize],
        )
        .unwrap();
        std::fs::write(root.join("README.md"), "바뀜\n").unwrap();
        let scope = ScanScope::Paths(vec![PathBuf::from("big.dat")]);
        let set = repo.changes_in(&scope).unwrap();
        assert_eq!(
            statuses(&set),
            [("README.md".to_string(), ChangeStatus::Modified)]
        );
    }

    #[test]
    fn pathspecs_use_nearest_existing_folder_and_give_up_at_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/c.cpp"), "").unwrap();
        let specs = |paths: &[&str]| {
            scoped_pathspecs(root, &paths.iter().map(PathBuf::from).collect::<Vec<_>>())
        };
        assert_eq!(
            specs(&["a/b/c.cpp", "a/b/gone/x.cpp", "a/b/c.cpp"]),
            Some(vec!["a/b".to_string(), "a/b/c.cpp".to_string()])
        );
        assert_eq!(specs(&["a/b/c.cpp", "gone.cpp"]), None);
        assert_eq!(specs(&[]), None);
    }

    #[test]
    fn pending_scan_runs_everything_first_then_only_noted_paths() {
        let start = Instant::now();
        let mut pending = PendingScan::default();
        pending.note(Path::new("src/a.cpp"));
        assert_eq!(pending.take(start), ScanScope::Everything);
        assert_eq!(pending.take(start), ScanScope::Everything);

        pending.note(Path::new("src/b.cpp"));
        pending.note(Path::new("src/a.cpp"));
        pending.note(Path::new("src/b.cpp"));
        assert_eq!(
            pending.take(start + Duration::from_secs(1)),
            ScanScope::Paths(vec![PathBuf::from("src/a.cpp"), PathBuf::from("src/b.cpp")])
        );

        pending.note(Path::new("src/a.cpp"));
        pending.note_everything();
        pending.note(Path::new("src/c.cpp"));
        assert_eq!(
            pending.take(start + Duration::from_secs(2)),
            ScanScope::Everything
        );

        let later = start + Duration::from_secs(3);
        pending.note(Path::new(""));
        assert_eq!(pending.take(later), ScanScope::Everything);

        for i in 0..=MAX_SCOPED_PATHS {
            pending.note(&PathBuf::from(format!("f{i}.cpp")));
        }
        assert_eq!(pending.take(later), ScanScope::Everything);

        pending.note(Path::new("src/a.cpp"));
        assert!(matches!(pending.take(later), ScanScope::Paths(_)));
        pending.note(Path::new("src/a.cpp"));
        assert_eq!(pending.take(later + FULL_SCAN_EVERY), ScanScope::Everything);
    }

    #[test]
    fn splits_combined_raw_and_numstat_output() {
        let out = b":000000 100644 0000 8ba3 A\x00added.txt\x00:100644 100644 bdc9 8835 M\x00bin.dat\x00:100644 100644 04c7 04c7 R100\x00old.txt\x00new name.txt\x001\t0\tadded.txt\x00-\t-\tbin.dat\x000\t0\t\x00old.txt\x00new name.txt\x00";
        let (names, stats) = split_raw_and_numstat(out);
        assert_eq!(
            names,
            b"A\x00added.txt\x00M\x00bin.dat\x00R100\x00old.txt\x00new name.txt\x00".to_vec()
        );
        assert_eq!(
            stats,
            b"1\t0\tadded.txt\x00-\t-\tbin.dat\x000\t0\t\x00old.txt\x00new name.txt\x00".to_vec()
        );
    }

    #[test]
    fn reads_baseline_after_refs_are_packed() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let before = repo.baseline().unwrap();
        std::fs::write(project.root().join("src/new.cpp"), "int x;\n").unwrap();
        repo.git(["pack-refs", "--all"]).unwrap();
        assert!(!repo.inner.git_dir.join(BASELINE_REF).exists());
        assert_eq!(repo.baseline().unwrap().tree, before.tree);
        assert_eq!(repo.changes().unwrap().files.len(), 1);
    }

    #[test]
    fn mark_reviewed_clears_changes() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let first = repo.baseline().unwrap();
        std::fs::write(project.root().join("src/new.cpp"), "int x;\n").unwrap();
        assert_eq!(repo.changes().unwrap().files.len(), 1);
        let next = repo.mark_reviewed().unwrap();
        assert_ne!(first.tree, next.tree);
        assert!(repo.changes().unwrap().files.is_empty());
        let reopened = ReviewRepo::open(&project).unwrap();
        assert_eq!(reopened.baseline().unwrap().tree, next.tree);
        assert!(next.created_at > UNIX_EPOCH);
    }

    #[test]
    fn stale_git_locks_from_crashed_ide_are_removed() {
        let dir = copy_sample();
        let git_dir = dir.path().join(".ide/shadow.git");
        let (project, repo) = open(&dir);
        drop(repo);
        std::fs::remove_file(git_dir.join("refs/ide/baseline")).unwrap();
        std::fs::write(git_dir.join("index.lock"), b"").unwrap();
        std::fs::write(git_dir.join("refs/ide/baseline.lock"), b"").unwrap();

        let repo = ReviewRepo::open(&project).unwrap();
        assert!(!git_dir.join("index.lock").exists());
        assert!(!git_dir.join("refs/ide/baseline.lock").exists());

        std::fs::write(git_dir.join("index.lock"), b"").unwrap();
        std::fs::write(project.root().join("src/new.cpp"), "int x;\n").unwrap();
        assert_eq!(repo.changes().unwrap().files.len(), 1);
        assert!(!git_dir.join("index.lock").exists());
    }

    #[test]
    fn write_guard_excludes_other_handles() {
        let dir = copy_sample();
        let (_project, repo) = open(&dir);
        let path = repo.inner.git_dir.join(WRITE_GUARD_FILE);
        let other = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        {
            let _guard = repo.write_guard().unwrap();
            assert!(matches!(
                other.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
        }
        other.lock().unwrap();
    }

    #[test]
    fn cp949_patch_is_decoded_and_crlf_removed() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let path = project.root().join("src/legacy/OldItem.cpp");
        let d = text::load(&path).unwrap();
        let edited = d.text.replace("// 일반", "// 일반 등급 (수정됨)");
        text::save(&path, &edited, &d.format).unwrap();

        let set = repo.changes().unwrap();
        let patch = repo
            .file_patch(
                &set,
                Path::new("src/legacy/OldItem.cpp"),
                DiffOptions::default(),
            )
            .unwrap();
        assert_eq!(patch.encoding, Encoding::Cp949);
        assert!(!patch.binary);
        assert!(
            patch.patch.contains("-    Normal = 0,   // 일반\n"),
            "{}",
            patch.patch
        );
        assert!(
            patch
                .patch
                .contains("+    Normal = 0,   // 일반 등급 (수정됨)\n")
        );
        assert!(!patch.patch.contains('\r'));
    }

    #[test]
    fn whitespace_only_change_can_be_ignored() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let path = project.root().join("src/game/Player.cpp");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("    x_ = x;", "        x_ = x;")).unwrap();
        let set = repo.changes().unwrap();
        let rel = Path::new("src/game/Player.cpp");
        let normal = repo.file_patch(&set, rel, DiffOptions::default()).unwrap();
        assert!(normal.patch.contains("@@"));
        let ignored = repo
            .file_patch(
                &set,
                rel,
                DiffOptions {
                    ignore_whitespace: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!ignored.patch.contains("@@"), "{}", ignored.patch);
    }

    #[test]
    fn line_ending_only_change_can_be_ignored() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let path = project.root().join("src/legacy/Config.h");
        let bytes = std::fs::read(&path).unwrap();
        let lf: Vec<u8> = String::from_utf8(bytes)
            .unwrap()
            .replace("\r\n", "\n")
            .into_bytes();
        std::fs::write(&path, lf).unwrap();
        let set = repo.changes().unwrap();
        let rel = Path::new("src/legacy/Config.h");
        let ignored = repo
            .file_patch(
                &set,
                rel,
                DiffOptions {
                    ignore_line_endings: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!ignored.patch.contains("@@"), "{}", ignored.patch);
    }

    #[test]
    fn large_and_ignored_files_are_left_out() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let root = project.root();
        std::fs::create_dir_all(root.join("x64/Debug")).unwrap();
        std::fs::write(root.join("x64/Debug/GameServer.obj"), "obj").unwrap();
        std::fs::write(
            root.join("big.dat"),
            vec![b'a'; (MAX_FILE_BYTES + 1) as usize],
        )
        .unwrap();
        repo.mark_reviewed().unwrap();
        std::fs::write(
            root.join("big.dat"),
            vec![b'b'; (MAX_FILE_BYTES + 1) as usize],
        )
        .unwrap();
        std::fs::write(root.join("x64/Debug/GameServer.obj"), "obj2").unwrap();
        let set = repo.changes().unwrap();
        assert!(set.files.is_empty(), "{:?}", set.files);
        assert!(set.files.iter().all(|f| !f.path.starts_with(".ide")));
    }

    #[test]
    fn user_git_repo_gets_ide_excluded_once() {
        let dir = copy_sample();
        let out = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        let (project, _repo) = open(&dir);
        let _again = ReviewRepo::open(&project).unwrap();
        let exclude = std::fs::read_to_string(project.root().join(".git/info/exclude")).unwrap();
        assert_eq!(exclude.matches("/.ide/").count(), 1, "{exclude}");
        let staged = Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(project.root())
            .output()
            .unwrap();
        assert!(staged.stdout.is_empty());
    }

    #[test]
    fn parses_name_status_with_rename() {
        let out = b"M\0src/a.cpp\0R087\0src/old.h\0src/new.h\0A\0x.cpp\0";
        let files = parse_name_status(out);
        assert_eq!(files.len(), 3);
        assert_eq!(files[1].status, ChangeStatus::Renamed);
        assert_eq!(files[1].old_path, Some(git_path("src/old.h")));
        assert_eq!(files[1].path, git_path("src/new.h"));
    }

    #[test]
    fn parses_numstat_with_rename_and_binary() {
        let out = b"3\t1\tsrc/a.cpp\0-\t-\timg.png\0" as &[u8];
        let mut with_rename = out.to_vec();
        with_rename.extend_from_slice(b"2\t0\t\0src/old.h\0src/new.h\0");
        let map = parse_numstat(&with_rename);
        assert_eq!(map[&git_path("src/a.cpp")], (3, 1, false));
        assert_eq!(map[&git_path("img.png")], (0, 0, true));
        assert_eq!(map[&git_path("src/new.h")], (2, 0, false));
    }
}
