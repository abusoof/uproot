//! Types shared by the engine and the user interface.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum ProgramKind {
    /// A classic program with an uninstall entry in the registry.
    Desktop,
    /// A Microsoft Store (MSIX/AppX) package.
    Store,
    /// A program folder that Windows has no uninstall entry for.
    Unregistered,
}

/// Why Windows does not show a program in its own list.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum HiddenReason {
    SystemComponent,
    ChildComponent,
    NoUninstaller,
    SystemApp,
    NotRegistered,
}

/// How careful the user has to be with a program.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Guard {
    None,
    /// Other programs or devices may depend on it.
    Caution,
    /// Windows depends on it: removal is refused.
    Blocked,
}

/// What a program that nobody remembers installing is there for.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    /// Other programs need it to run, such as Visual C++.
    Runtime,
    /// Makes a part of the computer work.
    Driver,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Hive {
    Hklm,
    Hkcu,
}

/// A registry key. Paths are always those of the 64-bit view; 32-bit keys are
/// addressed explicitly through `WOW6432Node`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Hash, Debug)]
pub struct RegLocation {
    pub hive: Hive,
    pub path: String,
}

impl RegLocation {
    pub fn new(hive: Hive, path: impl Into<String>) -> Self {
        Self {
            hive,
            path: path.into(),
        }
    }

    pub fn child(&self, name: &str) -> Self {
        Self::new(self.hive, format!("{}\\{}", self.path, name))
    }

    pub fn display(&self) -> String {
        let hive = match self.hive {
            Hive::Hklm => "HKLM",
            Hive::Hkcu => "HKCU",
        };
        format!("{hive}\\{}", self.path)
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Program {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// `YYYY-MM-DD`, or empty when unknown.
    pub install_date: String,
    pub size_bytes: Option<u64>,
    pub kind: ProgramKind,
    pub hidden: Option<HiddenReason>,
    pub guard: Guard,
    pub role: Option<Role>,
    /// The entry exists but its uninstaller file is gone.
    pub broken: bool,
    pub install_location: Option<PathBuf>,

    #[serde(skip)]
    pub uninstall_string: String,
    #[serde(skip)]
    pub quiet_uninstall_string: String,
    #[serde(skip)]
    pub product_code: Option<String>,
    #[serde(skip)]
    pub reg: Option<RegLocation>,
    #[serde(skip)]
    pub display_icon: String,
    #[serde(skip)]
    pub package_full_name: Option<String>,
    #[serde(skip)]
    pub package_family: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Official uninstaller, then leftovers that certainly belong to the program.
    Standard,
    /// Also leftovers that very likely belong to it.
    Deep,
    /// Ends its processes, removes it by force, and lists every possible trace.
    Eradicate,
}

impl Mode {
    pub fn threshold(self) -> Confidence {
        match self {
            Mode::Standard => Confidence::Certain,
            Mode::Deep => Confidence::Likely,
            Mode::Eradicate => Confidence::Possible,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Confidence {
    Possible,
    Likely,
    Certain,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    Files,
    Shortcuts,
    Registry,
    Startup,
    Services,
    Tasks,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Target {
    Path {
        path: PathBuf,
        is_dir: bool,
    },
    RegKey {
        key: RegLocation,
    },
    RegValue {
        key: RegLocation,
        name: String,
    },
    /// One entry of a `Path` environment variable.
    PathEntry {
        key: RegLocation,
        entry: String,
    },
    Service {
        name: String,
    },
    Task {
        name: String,
        file: PathBuf,
    },
}

/// Why the scanner connects an item with the program.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    InstallFolder,
    UninstallEntry,
    PointsToProgram,
    NameMatch,
    SimilarName,
    PublisherFolder,
    InstallerRecord,
    /// Found by its name, but there is a program inside that can still be started.
    HoldsProgram,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Leftover {
    pub id: u32,
    pub category: Category,
    #[serde(skip)]
    pub target: Target,
    pub display: String,
    pub confidence: Confidence,
    pub reason: Reason,
    pub size_bytes: u64,
    /// Another installed program that seems to use the same item.
    pub shared_with: Option<String>,
    /// Something inside that looks like the user's own work.
    pub personal: Option<String>,
    /// Size of everything of that kind.
    pub personal_bytes: u64,
    #[serde(skip)]
    pub personal_paths: Vec<PathBuf>,
    pub preselected: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub display: String,
    pub error: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct RemovalReport {
    pub removed: usize,
    /// Items that Windows will finish removing at the next restart.
    pub after_restart: Vec<String>,
    pub failed: Vec<Failure>,
    /// Files of the user that stayed where they are.
    pub kept: Vec<String>,
    pub size_bytes: u64,
    pub backup_id: Option<String>,
}
