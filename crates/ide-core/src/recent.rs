use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::solution::path_key;

pub const RECENT_FILE: &str = "recent.json";

pub fn app_data_dir() -> Option<PathBuf> {
    app_data_dir_from(std::env::var_os)
}

pub fn local_data_dir() -> Option<PathBuf> {
    local_data_dir_from(std::env::var_os)
}

fn local_data_dir_from(var: impl Fn(&'static str) -> Option<OsString>) -> Option<PathBuf> {
    let get = |name: &'static str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = get("IDE_APP_DATA_DIR") {
        return Some(dir);
    }
    if cfg!(windows)
        && let Some(local) = get("LOCALAPPDATA")
    {
        return Some(local.join("ide"));
    }
    app_data_dir_from(var)
}

fn app_data_dir_from(var: impl Fn(&'static str) -> Option<OsString>) -> Option<PathBuf> {
    let get = |name: &'static str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = get("IDE_APP_DATA_DIR") {
        return Some(dir);
    }
    if cfg!(target_os = "macos") {
        return get("HOME").map(|h| h.join("Library/Application Support/ide"));
    }
    if cfg!(windows) {
        return get("APPDATA").map(|a| a.join("ide"));
    }
    get("XDG_CONFIG_HOME")
        .or_else(|| get("HOME").map(|h| h.join(".config")))
        .map(|c| c.join("ide"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub root: PathBuf,
    #[serde(default)]
    pub solution: Option<PathBuf>,
    #[serde(default)]
    pub opened_at: u64,
}

impl RecentEntry {
    pub fn display_name(&self) -> String {
        self.solution
            .as_deref()
            .and_then(Path::file_stem)
            .or_else(|| self.root.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    pub fn exists(&self) -> bool {
        self.root.is_dir()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentList {
    #[serde(default)]
    pub entries: Vec<RecentEntry>,
}

impl RecentList {
    pub const MAX: usize = 10;

    pub fn load() -> RecentList {
        app_data_dir()
            .map(|dir| Self::load_from(&dir.join(RECENT_FILE)))
            .unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> RecentList {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = app_data_dir().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "앱 데이터 폴더를 알 수 없음")
        })?;
        self.save_to(&dir.join(RECENT_FILE))
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&json)?;
        tmp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    pub fn touch(&mut self, root: &Path, solution: Option<&Path>) {
        self.remove(root);
        let opened_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.entries.insert(
            0,
            RecentEntry {
                root: root.to_path_buf(),
                solution: solution.map(Path::to_path_buf),
                opened_at,
            },
        );
        self.entries.truncate(Self::MAX);
    }

    pub fn remove(&mut self, root: &Path) {
        let key = path_key(root);
        self.entries.retain(|e| path_key(&e.root) != key);
    }

    pub fn last_existing(&self) -> Option<&RecentEntry> {
        self.entries.iter().find(|e| e.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_moves_to_front_dedupes_and_caps() {
        let mut list = RecentList::default();
        for i in 0..12 {
            list.touch(Path::new(&format!("/w/p{i}")), None);
        }
        assert_eq!(list.entries.len(), RecentList::MAX);
        assert_eq!(list.entries[0].root, PathBuf::from("/w/p11"));
        assert_eq!(list.entries[9].root, PathBuf::from("/w/p2"));

        list.touch(Path::new("/W/P5"), Some(Path::new("Server/Game.sln")));
        assert_eq!(list.entries.len(), RecentList::MAX);
        assert_eq!(list.entries[0].root, PathBuf::from("/W/P5"));
        assert_eq!(
            list.entries[0].solution,
            Some(PathBuf::from("Server/Game.sln"))
        );
        assert_eq!(
            list.entries
                .iter()
                .filter(|e| path_key(&e.root) == "/w/p5")
                .count(),
            1
        );
        assert!(list.entries[0].opened_at > 0);

        list.remove(Path::new("/w/p5"));
        assert_eq!(list.entries[0].root, PathBuf::from("/w/p11"));
    }

    #[test]
    fn save_and_load_round_trip_and_broken_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/recent.json");
        let mut list = RecentList::default();
        list.touch(dir.path(), Some(Path::new("A.sln")));
        list.save_to(&file).unwrap();
        assert_eq!(RecentList::load_from(&file), list);

        std::fs::write(&file, "{ 깨진").unwrap();
        assert_eq!(RecentList::load_from(&file), RecentList::default());
        assert_eq!(
            RecentList::load_from(&dir.path().join("없음.json")),
            RecentList::default()
        );
    }

    #[test]
    fn last_existing_skips_missing_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut list = RecentList::default();
        list.touch(dir.path(), None);
        list.touch(&dir.path().join("없어진 폴더"), None);
        assert_eq!(list.last_existing().unwrap().root, dir.path());
        assert!(!list.entries[0].exists());
    }

    #[test]
    fn display_name_prefers_solution_then_folder() {
        let entry = RecentEntry {
            root: PathBuf::from("/w/gs"),
            solution: Some(PathBuf::from("Server/GameServer.sln")),
            opened_at: 0,
        };
        assert_eq!(entry.display_name(), "GameServer");
        let folder = RecentEntry {
            solution: None,
            ..entry
        };
        assert_eq!(folder.display_name(), "gs");
    }

    #[test]
    fn app_data_dir_follows_override_then_os_default() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        assert_eq!(
            app_data_dir_from(env(&[("IDE_APP_DATA_DIR", "/tmp/x"), ("HOME", "/h")])),
            Some(PathBuf::from("/tmp/x"))
        );
        let default = app_data_dir_from(env(&[
            ("IDE_APP_DATA_DIR", ""),
            ("HOME", "/h"),
            ("APPDATA", r"C:\Users\u\AppData\Roaming"),
        ]))
        .unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(default, PathBuf::from("/h/Library/Application Support/ide"));
        } else if cfg!(windows) {
            assert_eq!(
                default,
                Path::new(r"C:\Users\u\AppData\Roaming").join("ide")
            );
        } else {
            assert_eq!(default, PathBuf::from("/h/.config/ide"));
        }
        assert_eq!(app_data_dir_from(env(&[])), None);
    }
}
