use std::ffi::OsString;
use std::path::Path;

use color_eyre::eyre::{Result, eyre};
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
pub fn detect_hostname() -> Result<String> {
    hostname_or_override(std::env::var_os("MOS_HOSTNAME"))
}

fn hostname_or_override(name: Option<OsString>) -> Result<String> {
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        return Ok(hostname::get()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "unknown".to_string()));
    };

    // The name is also a directory under `hosts/`, so it must not lead elsewhere.
    match name.to_str() {
        Some(n) if Path::new(n).file_name() == Some(name.as_os_str()) => Ok(n.to_string()),
        _ => Err(eyre!(
            "MOS_HOSTNAME must be a single UTF-8 directory name, got {:?}",
            name
        )),
    }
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
        for name in ["laptop", "my-mac.local"] {
            assert_eq!(hostname_or_override(Some(name.into())).unwrap(), name);
        }
    }

    #[test]
    fn empty_override_is_ignored() {
        let real = hostname::get().unwrap().to_string_lossy().into_owned();
        assert_eq!(hostname_or_override(Some("".into())).unwrap(), real);
        assert_eq!(hostname_or_override(None).unwrap(), real);
    }

    #[test]
    fn override_cannot_escape_the_hosts_directory() {
        for name in [".", "..", "../base", "/etc", "a/b", "laptop/"] {
            assert!(hostname_or_override(Some(name.into())).is_err(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn override_must_be_utf8() {
        use std::os::unix::ffi::OsStringExt;

        let name = OsString::from_vec(vec![b'm', 0xff]);
        assert!(hostname_or_override(Some(name)).is_err());
    }
}
