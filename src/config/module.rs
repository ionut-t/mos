use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    pub source: Option<String>,
    pub target: Option<String>,
    pub os: Option<String>,
    #[serde(default = "default_true")]
    pub tracked: bool,
    #[serde(default)]
    pub deps: Vec<Dep>,
}

impl Module {
    pub fn matches_os(&self, os: &str) -> bool {
        self.os.as_deref().is_none_or(|o| o == os)
    }

    /// Declares dependencies but no files of its own.
    pub fn is_deps_only(&self) -> bool {
        self.source.is_none() && self.target.is_none() && !self.deps.is_empty()
    }
}

/// A dependency entry in a module's or profile's `deps` list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Dep {
    /// Package name installed via the host's package manager (or a
    /// fully-qualified Homebrew tap like `nikitabobko/tap/aerospace`).
    Simple(String),
    /// Custom shell command dependency.
    Command(CommandDep),
    /// Package with different names (or availability) across managers.
    Platform(PlatformDep),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformDep {
    pub brew: Option<String>,
    pub apt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDep {
    pub name: String,
    pub install: String,
    /// Shell command that exits 0 when the dependency is installed.
    /// Defaults to checking `name` is on `PATH`.
    pub check: Option<String>,
    /// Shell command to upgrade the dependency.
    /// Defaults to `install` when omitted.
    pub upgrade: Option<String>,
    pub os: Option<String>,
}

impl CommandDep {
    pub fn upgrade_cmd(&self) -> &str {
        self.upgrade.as_deref().unwrap_or(&self.install)
    }

    pub fn matches_os(&self, os: &str) -> bool {
        self.os.as_deref().is_none_or(|o| o == os)
    }
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_dep_variants() {
        #[derive(Deserialize)]
        struct Wrapper {
            deps: Vec<Dep>,
        }

        let parsed: Wrapper = toml::from_str(
            r#"
deps = [
  "ripgrep",
  { brew = "sevenzip", apt = "7zip" },
  { brew = "resvg" },
  { name = "tsm", install = "cargo install tsm" },
  { name = "tpm", check = "test -d ~/.tmux/plugins/tpm", install = "git clone a b", upgrade = "git -C b pull", os = "linux" },
]
"#,
        )
        .unwrap();

        assert_eq!(parsed.deps[0], Dep::Simple("ripgrep".into()));
        assert_eq!(
            parsed.deps[1],
            Dep::Platform(PlatformDep {
                brew: Some("sevenzip".into()),
                apt: Some("7zip".into()),
            })
        );
        assert_eq!(
            parsed.deps[2],
            Dep::Platform(PlatformDep {
                brew: Some("resvg".into()),
                apt: None,
            })
        );
        assert_eq!(
            parsed.deps[3],
            Dep::Command(CommandDep {
                name: "tsm".into(),
                install: "cargo install tsm".into(),
                check: None,
                upgrade: None,
                os: None,
            })
        );
        assert_eq!(
            parsed.deps[4],
            Dep::Command(CommandDep {
                name: "tpm".into(),
                install: "git clone a b".into(),
                check: Some("test -d ~/.tmux/plugins/tpm".into()),
                upgrade: Some("git -C b pull".into()),
                os: Some("linux".into()),
            })
        );
    }

    #[test]
    fn command_dep_upgrade_defaults_to_install() {
        let dep = CommandDep {
            name: "tsm".into(),
            install: "cargo install tsm".into(),
            check: None,
            upgrade: None,
            os: None,
        };
        assert_eq!(dep.upgrade_cmd(), "cargo install tsm");

        let custom = CommandDep {
            upgrade: Some("cargo install --force tsm".into()),
            ..dep
        };
        assert_eq!(custom.upgrade_cmd(), "cargo install --force tsm");
    }

    #[test]
    fn rejects_old_and_invalid_dep_shapes() {
        let old_deps_table = r#"
[deps]
packages = ["git"]
"#;
        assert!(toml::from_str::<Module>(old_deps_table).is_err());

        let old_script_cmd = r#"deps = [{ name = "x", cmd = "echo x" }]"#;
        assert!(toml::from_str::<Module>(old_script_cmd).is_err());

        let upgrade_bool = r#"deps = [{ name = "x", install = "echo x", upgrade = false }]"#;
        assert!(toml::from_str::<Module>(upgrade_bool).is_err());

        let unknown_field = r#"files = {}"#;
        assert!(toml::from_str::<Module>(unknown_field).is_err());
    }
}
