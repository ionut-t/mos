use std::collections::HashSet;

use color_eyre::eyre::{self, Result};

/// Name as reported by `brew list`: the last segment of a fully-qualified
/// name like `felixkratz/formulae/borders`.
pub fn short_name(pkg: &str) -> &str {
    pkg.rsplit('/').next().unwrap_or(pkg)
}

/// Tap to trust before installing: the `user/repo` prefix of a
/// fully-qualified name like `felixkratz/formulae/borders`.
pub fn tap(pkg: &str) -> Option<&str> {
    let (tap, _) = pkg.rsplit_once('/')?;
    tap.contains('/').then_some(tap)
}

pub struct InstalledCache {
    packages: HashSet<String>,
}

impl InstalledCache {
    pub fn load() -> Self {
        let mut packages = HashSet::new();

        for flag in ["--formula", "--cask"] {
            if let Ok(out) = std::process::Command::new("brew")
                .args(["list", flag])
                .output()
                && out.status.success()
            {
                String::from_utf8_lossy(&out.stdout).lines().for_each(|l| {
                    packages.insert(l.trim().to_string());
                });
            }
        }

        Self { packages }
    }

    pub fn is_installed(&self, pkg: &str) -> bool {
        self.packages.contains(pkg)
    }
}

/// Taps Homebrew has been told to trust (`brew trust --tap`).
fn trusted_taps() -> HashSet<String> {
    #[derive(serde::Deserialize)]
    struct Trust {
        #[serde(default)]
        taps: Vec<String>,
    }

    std::process::Command::new("brew")
        .args(["trust", "--json", "v1"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| serde_json::from_slice::<Trust>(&out.stdout).ok())
        .map(|t| t.taps.into_iter().collect())
        .unwrap_or_default()
}

/// Taps and trusts each tap that isn't trusted yet. Homebrew 7+ refuses to
/// load formulae or casks from untrusted third-party taps.
pub fn trust_taps(taps: &[&str]) -> Result<()> {
    let trusted = trusted_taps();

    for tap in taps.iter().filter(|t| !trusted.contains(**t)) {
        for args in [vec!["tap", tap], vec!["trust", "--tap", tap]] {
            let status = std::process::Command::new("brew").args(&args).status()?;
            if !status.success() {
                eyre::bail!("`brew {}` failed", args.join(" "));
            }
        }
    }

    Ok(())
}

pub fn install(pkgs: &[&str]) -> Result<()> {
    run("install", pkgs)
}

pub fn upgrade(pkgs: &[&str]) -> Result<()> {
    run("upgrade", pkgs)
}

fn run(verb: &str, pkgs: &[&str]) -> Result<()> {
    let status = std::process::Command::new("brew")
        .arg(verb)
        .args(pkgs)
        .status()?;

    if !status.success() {
        eyre::bail!("failed to {} brew packages: {}", verb, pkgs.join(", "));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_package_name() {
        assert_eq!(short_name("ripgrep"), "ripgrep");
        assert_eq!(tap("ripgrep"), None);
    }

    #[test]
    fn fully_qualified_tap_name() {
        assert_eq!(short_name("felixkratz/formulae/borders"), "borders");
        assert_eq!(
            tap("felixkratz/formulae/borders"),
            Some("felixkratz/formulae")
        );
        assert_eq!(short_name("nikitabobko/tap/aerospace"), "aerospace");
        assert_eq!(tap("nikitabobko/tap/aerospace"), Some("nikitabobko/tap"));
    }

    #[test]
    fn single_slash_is_not_a_tap() {
        assert_eq!(tap("foo/bar"), None);
        assert_eq!(short_name("foo/bar"), "bar");
    }
}
