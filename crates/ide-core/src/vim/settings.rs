use std::io;

use serde::{Deserialize, Serialize};

pub const SETTINGS_FILE: &str = "vim.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VimSettings {
    pub enabled: bool,
}

impl VimSettings {
    pub fn load() -> VimSettings {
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
