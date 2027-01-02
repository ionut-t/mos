pub mod apt;
pub mod brew;
pub mod cmd;

use std::collections::HashSet;

use crate::config::{
    host::PackageManager,
    module::{CommandDep, Dep},
};

#[derive(Debug, Default)]
pub struct CollectedDeps {
    pub apt: Vec<String>,
    pub brew: Vec<String>,
    pub cmd: Vec<CommandDep>,
}

impl CollectedDeps {
    /// Deduplicated deps, resolved for the host's package manager and OS.
    pub fn from_deps(deps: &[Dep], pkg_manager: Option<&PackageManager>, os: &str) -> Self {
        let mut collected = CollectedDeps::default();
        collect(&mut collected, deps, pkg_manager, os);
        collected.dedup();
        collected
    }

    fn dedup(&mut self) {
        dedup_strings(&mut self.apt);
        dedup_strings(&mut self.brew);

        let mut seen = HashSet::new();
        self.cmd.retain(|c| seen.insert(c.name.clone()));
    }
}

fn dedup_strings(items: &mut Vec<String>) {
    let mut seen = HashSet::new();
    items.retain(|s| seen.insert(s.clone()));
}

fn collect(into: &mut CollectedDeps, deps: &[Dep], pkg_manager: Option<&PackageManager>, os: &str) {
    for dep in deps {
        match dep {
            Dep::Simple(name) => match pkg_manager {
                Some(PackageManager::Brew) => into.brew.push(name.clone()),
                Some(PackageManager::Apt) => into.apt.push(name.clone()),
                None => {}
            },
            Dep::Platform(p) => match pkg_manager {
                Some(PackageManager::Brew) => {
                    if let Some(name) = &p.brew {
                        into.brew.push(name.clone());
                    }
                }
                Some(PackageManager::Apt) => {
                    if let Some(name) = &p.apt {
                        into.apt.push(name.clone());
                    }
                }
                None => {}
            },
            Dep::Command(c) => {
                if c.matches_os(os) {
                    into.cmd.push(c.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::module::PlatformDep;

    fn sample_deps() -> Vec<Dep> {
        vec![
            Dep::Simple("ripgrep".into()),
            Dep::Simple("ripgrep".into()),
            Dep::Platform(PlatformDep {
                brew: Some("sevenzip".into()),
                apt: Some("7zip".into()),
            }),
            Dep::Platform(PlatformDep {
                brew: Some("resvg".into()),
                apt: None,
            }),
            Dep::Command(CommandDep {
                name: "tsm".into(),
                install: "cargo install tsm".into(),
                check: None,
                upgrade: None,
                os: None,
            }),
            Dep::Command(CommandDep {
                name: "tsm".into(),
                install: "echo duplicate".into(),
                check: None,
                upgrade: None,
                os: None,
            }),
            Dep::Command(CommandDep {
                name: "mac-tool".into(),
                install: "echo mac".into(),
                check: None,
                upgrade: None,
                os: Some("macos".into()),
            }),
        ]
    }

    #[test]
    fn resolves_for_brew_and_deduplicates() {
        let collected =
            CollectedDeps::from_deps(&sample_deps(), Some(&PackageManager::Brew), "macos");
        assert_eq!(collected.brew, vec!["ripgrep", "sevenzip", "resvg"]);
        assert!(collected.apt.is_empty());
        assert_eq!(collected.cmd.len(), 2);
        assert_eq!(collected.cmd[0].name, "tsm");
        assert_eq!(collected.cmd[0].install, "cargo install tsm");
        assert_eq!(collected.cmd[1].name, "mac-tool");
    }

    #[test]
    fn resolves_for_apt_and_filters_os() {
        let collected =
            CollectedDeps::from_deps(&sample_deps(), Some(&PackageManager::Apt), "linux");
        assert!(collected.brew.is_empty());
        assert_eq!(collected.apt, vec!["ripgrep", "7zip"]);
        assert_eq!(collected.cmd.len(), 1);
        assert_eq!(collected.cmd[0].name, "tsm");
    }

    #[test]
    fn no_package_manager_keeps_only_commands() {
        let collected = CollectedDeps::from_deps(&sample_deps(), None, "linux");
        assert!(collected.brew.is_empty());
        assert!(collected.apt.is_empty());
        assert_eq!(collected.cmd.len(), 1);
    }
}
