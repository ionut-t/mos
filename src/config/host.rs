use std::ffi::OsString;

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

/// The machine's hostname, or `MOS_HOSTNAME` when it is set and not empty.
pub fn detect_hostname() -> String {
    hostname_or_override(std::env::var_os("MOS_HOSTNAME"))
}

fn hostname_or_override(name: Option<OsString>) -> String {
    name.filter(|n| !n.is_empty())
        .or_else(|| hostname::get().ok())
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_replaces_the_real_hostname() {
        assert_eq!(hostname_or_override(Some("laptop".into())), "laptop");
    }

    #[test]
    fn empty_override_is_ignored() {
        let real = hostname::get().unwrap().to_string_lossy().into_owned();
        assert_eq!(hostname_or_override(Some("".into())), real);
        assert_eq!(hostname_or_override(None), real);
    }
}
