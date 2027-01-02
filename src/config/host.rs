use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageManager {
    Brew,
    Apt,
}

impl PackageManager {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Brew => "brew",
            Self::Apt => "apt",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub description: Option<String>,
    pub package_manager: Option<PackageManager>,
    pub default_profile: Option<String>,
}

pub fn detect_hostname() -> String {
    hostname::get()
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "unknown".to_string())
}

pub fn detect_os() -> String {
    std::env::consts::OS.to_string()
}

pub fn detect_package_manager(os: &str) -> Option<PackageManager> {
    let candidates = if os == "macos" {
        [("brew", PackageManager::Brew), ("apt", PackageManager::Apt)]
    } else {
        [("apt", PackageManager::Apt), ("brew", PackageManager::Brew)]
    };

    candidates
        .into_iter()
        .find(|(bin, _)| which::which(bin).is_ok())
        .map(|(_, pm)| pm)
}
