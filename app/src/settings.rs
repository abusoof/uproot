use serde::{Deserialize, Serialize};
use uproot_core::backup;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// `auto`, `ar` or `en`.
    pub language: String,
    /// `system`, `dark` or `light`.
    pub theme: String,
    pub restore_point: bool,
    pub keep_backups: bool,
    /// Zero keeps backups until they are deleted by hand.
    pub backup_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            theme: "dark".into(),
            restore_point: true,
            keep_backups: true,
            backup_days: 30,
        }
    }
}

impl Settings {
    fn file() -> std::path::PathBuf {
        backup::data_root().join("settings.json")
    }

    /// Unreadable settings are replaced by the defaults.
    pub fn load() -> Self {
        std::fs::read(Self::file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let write = || -> Result<(), Box<dyn std::error::Error>> {
            backup::create_private(&backup::data_root())?;
            std::fs::write(Self::file(), serde_json::to_vec_pretty(self)?)?;
            Ok(())
        };
        write().map_err(|e| e.to_string())
    }
}
