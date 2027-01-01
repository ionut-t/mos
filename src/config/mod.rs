pub mod host;
pub mod module;
pub mod profile;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use color_eyre::eyre::{Result, eyre};
use serde::{Deserialize, Serialize};

pub use host::Host;
pub use module::{Dep, Module};
pub use profile::Profile;

use crate::path::expand_path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub hosts: HashMap<String, Host>,
    #[serde(default)]
    pub profiles: HashMap<String, Profile>,
    #[serde(default)]
    pub modules: HashMap<String, Module>,
    #[serde(skip)]
    config_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub dotfiles_dir: Option<String>,
    #[serde(default = "default_backup_dir")]
    pub backup_dir: String,
    #[serde(default = "default_backup_format")]
    pub backup_format: String,
    pub commit_cmd: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dotfiles_dir: None,
            backup_dir: default_backup_dir(),
            backup_format: default_backup_format(),
            commit_cmd: None,
        }
    }
}

fn default_backup_dir() -> String {
    "~/.mos-backups".to_string()
}

fn default_backup_format() -> String {
    "{name}.{datetime}.bak".to_string()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| eyre!("failed to read config at {}: {}", path.display(), e))?;
        // Absolute, because link sources are built from this directory and a
        // relative symlink would resolve against its own location.
        let config_dir = std::path::absolute(path)?
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| eyre!("config path {} has no parent directory", path.display()))?;
        Self::load_from_str(&content, config_dir)
    }

    pub fn load_from_str(content: &str, config_dir: PathBuf) -> Result<Self> {
        let mut config: Config =
            toml::from_str(content).map_err(|e| eyre!("failed to parse config: {}", e))?;
        config.config_dir = config_dir;
        config.validate()?;
        Ok(config)
    }

    pub fn dotfiles_dir(&self) -> Result<PathBuf> {
        match &self.settings.dotfiles_dir {
            Some(dir) => expand_path(dir),
            None => Ok(self.config_dir.clone()),
        }
    }

    pub fn backup_dir(&self) -> Result<PathBuf> {
        expand_path(&self.settings.backup_dir)
    }

    pub fn commit_cmd(&self) -> Option<String> {
        self.settings.commit_cmd.clone()
    }

    /// Source path relative to each layer directory; defaults to the module name.
    pub fn effective_source<'a>(&'a self, module_name: &'a str) -> &'a str {
        self.modules
            .get(module_name)
            .and_then(|m| m.source.as_deref())
            .unwrap_or(module_name)
    }

    /// Target path for linking; defaults to `~/.config/<module_name>`.
    pub fn effective_target(&self, module_name: &str) -> String {
        self.modules
            .get(module_name)
            .and_then(|m| m.target.clone())
            .unwrap_or_else(|| format!("~/.config/{}", module_name))
    }

    pub fn module_matches_os(&self, module_name: &str, os: &str) -> bool {
        self.modules
            .get(module_name)
            .is_none_or(|m| m.matches_os(os))
    }

    /// Existing layer directories: `base/`, `profiles/*/`, and `hosts/*/`.
    pub fn layer_roots(&self) -> Result<Vec<PathBuf>> {
        let dotfiles_dir = self.dotfiles_dir()?;
        let mut roots = vec![dotfiles_dir.join("base")];

        for layer in ["profiles", "hosts"] {
            let layer_dir = dotfiles_dir.join(layer);
            if layer_dir.is_dir() {
                roots.extend(read_dir_paths(&layer_dir)?);
            }
        }

        roots.retain(|root| root.is_dir());
        Ok(roots)
    }

    /// Whether a module's source exists in any layer.
    pub fn module_exists_in_layers(&self, module_name: &str) -> Result<bool> {
        let source = self.effective_source(module_name);
        Ok(exists_in(&self.layer_roots()?, source))
    }

    /// Whether a module is declared in `[modules]` or exists in dotfiles layers.
    pub fn has_module(&self, module_name: &str) -> Result<bool> {
        if self.modules.contains_key(module_name) {
            return Ok(true);
        }
        // An undeclared name is also its path, so `.`, `..` or `/etc` must not
        // reach outside a single directory in a layer.
        let mut components = Path::new(module_name).components();
        if !matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return Ok(false);
        }
        self.module_exists_in_layers(module_name)
    }

    /// Sorted, deduplicated union of declared modules and non-hidden directories
    /// across `base/`, `profiles/*/`, and `hosts/*/`. Directories that a declared
    /// module uses as its source are left out.
    pub fn all_module_names(&self) -> Result<Vec<String>> {
        let mut names = BTreeSet::new();

        for root in self.layer_roots()? {
            for path in read_dir_paths(&root)? {
                if let Some(name) = path.file_name().map(|n| n.to_string_lossy())
                    && !name.starts_with('.')
                    && path.is_dir()
                {
                    names.insert(name.into_owned());
                }
            }
        }

        for name in self.modules.keys() {
            if let Some(dir) = self.effective_source(name).split('/').next() {
                names.remove(dir);
            }
        }
        names.extend(self.modules.keys().cloned());

        Ok(names.into_iter().collect())
    }

    /// The profile and everything it `extends`, root first.
    fn profile_chain(&self, profile_name: &str) -> Result<Vec<&Profile>> {
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut name = profile_name;
        let mut profile = self
            .profiles
            .get(name)
            .ok_or_else(|| eyre!("profile '{}' not found in config", name))?;

        loop {
            if !seen.insert(name) {
                return Err(eyre!("circular profile inheritance involving '{}'", name));
            }
            chain.push(profile);

            let Some(parent) = &profile.extends else {
                break;
            };
            profile = self.profiles.get(parent).ok_or_else(|| {
                eyre!(
                    "profile '{}' extends non-existent profile '{}'",
                    name,
                    parent
                )
            })?;
            name = parent;
        }

        chain.reverse();
        Ok(chain)
    }

    /// Resolve a profile's module list including inherited `extends` chains.
    pub fn resolve_profile_modules(&self, profile_name: &str) -> Result<Vec<String>> {
        let mut modules = Vec::new();
        for profile in self.profile_chain(profile_name)? {
            for name in &profile.modules {
                if !modules.contains(name) {
                    modules.push(name.clone());
                }
            }
        }
        Ok(modules)
    }

    pub fn resolve_profile_modules_for_os(
        &self,
        profile_name: &str,
        os: &str,
    ) -> Result<Vec<String>> {
        let modules = self.resolve_profile_modules(profile_name)?;
        Ok(modules
            .into_iter()
            .filter(|name| self.module_matches_os(name, os))
            .collect())
    }

    /// Resolve a profile's own `deps` list, including inherited parent deps first.
    pub fn resolve_profile_deps(&self, profile_name: &str) -> Result<Vec<Dep>> {
        Ok(self
            .profile_chain(profile_name)?
            .into_iter()
            .flat_map(|profile| profile.deps.iter().cloned())
            .collect())
    }

    /// What would stop the config from loading once this profile is removed and,
    /// with `purge`, its dotfiles directory deleted.
    pub fn profile_removal_blockers(&self, name: &str, purge: bool) -> Result<Vec<String>> {
        let mut blockers = Vec::new();

        for (host_name, host) in &self.hosts {
            if host.default_profile.as_deref() == Some(name) {
                blockers.push(format!("default profile of host '{}'", host_name));
            }
        }

        let purged = self.dotfiles_dir()?.join("profiles").join(name);
        let mut remaining_roots = self.layer_roots()?;
        remaining_roots.retain(|root| *root != purged);

        for (other_name, other) in self.profiles.iter().filter(|(n, _)| *n != name) {
            if other.extends.as_deref() == Some(name) {
                blockers.push(format!("extended by '{}'", other_name));
            }
            if !purge {
                continue;
            }
            for module in &other.modules {
                if !self.modules.contains_key(module) && !exists_in(&remaining_roots, module) {
                    blockers.push(format!(
                        "its directory has the only copy of module '{}', used by '{}'",
                        module, other_name
                    ));
                }
            }
        }

        blockers.sort();
        Ok(blockers)
    }

    fn validate(&self) -> Result<()> {
        // Validate profile inheritance chains and referenced modules
        for (profile_name, profile) in &self.profiles {
            self.profile_chain(profile_name)?;

            for module_name in &profile.modules {
                if !self.has_module(module_name)? {
                    return Err(eyre!(
                        "profile '{}' references unknown module '{}' (not in [modules] and not found in dotfiles layers)",
                        profile_name,
                        module_name
                    ));
                }
            }

            validate_deps(&profile.deps, &format!("profile '{}'", profile_name))?;
        }

        for (module_name, module) in &self.modules {
            validate_deps(&module.deps, &format!("module '{}'", module_name))?;
        }

        // All default_profile values must reference existing profiles
        for (host_name, host) in &self.hosts {
            if let Some(ref dp) = host.default_profile
                && !self.profiles.contains_key(dp)
            {
                return Err(eyre!(
                    "host '{}' references non-existent default_profile '{}'",
                    host_name,
                    dp
                ));
            }
        }

        Ok(())
    }
}

fn exists_in(roots: &[PathBuf], source: &str) -> bool {
    roots
        .iter()
        .any(|root| root.join(source).symlink_metadata().is_ok())
}

fn read_dir_paths(dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::read_dir(dir)
        .and_then(|entries| entries.map(|e| e.map(|e| e.path())).collect())
        .map_err(|e| eyre!("failed to read {}: {}", dir.display(), e))
}

fn validate_deps(deps: &[Dep], owner: &str) -> Result<()> {
    for dep in deps {
        if let Dep::Platform(p) = dep
            && p.brew.is_none()
            && p.apt.is_none()
        {
            return Err(eyre!(
                "{} has an empty platform dep — specify at least one of 'brew' or 'apt'",
                owner
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mos-config-test-{}-{}", label, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn settings_and_host_fields_are_optional() {
        let dir = temp_dir("minimal");
        let cfg = Config::load_from_str(
            r#"
[hosts."mac.local"]
default_profile = "home"

[profiles.home]
deps = ["ripgrep"]
"#,
            dir.clone(),
        )
        .unwrap();

        assert_eq!(cfg.dotfiles_dir().unwrap(), dir);
        assert_eq!(cfg.hosts["mac.local"].package_manager, None);
        assert_eq!(cfg.effective_source("nvim"), "nvim");
        assert_eq!(cfg.effective_target("nvim"), "~/.config/nvim");

        let err = Config::load_from_str(
            r#"
[hosts."mac.local"]
os = "macos"
"#,
            dir.clone(),
        );
        assert!(err.is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn implicit_modules_discovered_from_layers() {
        let dir = temp_dir("implicit");
        std::fs::create_dir_all(dir.join("base/nvim")).unwrap();
        std::fs::create_dir_all(dir.join("profiles/work/tmux")).unwrap();
        std::fs::create_dir_all(dir.join("hosts/mac/zsh")).unwrap();
        std::fs::write(dir.join("base/.DS_Store"), "").unwrap();
        std::fs::write(dir.join("profiles/.DS_Store"), "").unwrap();

        let cfg = Config::load_from_str(
            r#"
[profiles.work]
modules = ["nvim", "tmux", "zsh"]
"#,
            dir.clone(),
        )
        .unwrap();

        assert!(cfg.has_module("nvim").unwrap());
        assert!(cfg.has_module("tmux").unwrap());
        assert!(cfg.has_module("zsh").unwrap());
        assert!(!cfg.has_module("missing").unwrap());
        assert_eq!(cfg.all_module_names().unwrap(), vec!["nvim", "tmux", "zsh"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undeclared_names_cannot_escape_a_layer() {
        let dir = temp_dir("escape");
        std::fs::create_dir_all(dir.join("base/nvim/lua")).unwrap();
        let cfg = Config::load_from_str("", dir.clone()).unwrap();

        assert!(cfg.has_module("nvim").unwrap());
        for name in ["", ".", "..", "../base", "nvim/lua", "/"] {
            assert!(!cfg.has_module(name).unwrap(), "{name:?} was accepted");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn module_names_skip_files_and_declared_sources() {
        let dir = temp_dir("names");
        std::fs::create_dir_all(dir.join("base/mise")).unwrap();
        std::fs::create_dir_all(dir.join("base/nvim")).unwrap();
        std::fs::write(dir.join("base/README.md"), "").unwrap();

        let cfg = Config::load_from_str(
            r#"
[modules.toolchains]
source = "mise/.config/mise"
"#,
            dir.clone(),
        )
        .unwrap();
        assert_eq!(cfg.all_module_names().unwrap(), vec!["nvim", "toolchains"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_config_path_gives_absolute_dotfiles_dir() {
        let dir = temp_dir("relative");
        std::fs::write(dir.join("mos.toml"), "").unwrap();
        let cwd = std::env::current_dir().unwrap();
        let up: PathBuf = cwd.components().skip(1).map(|_| "..").collect();
        let relative = up.join(dir.strip_prefix("/").unwrap()).join("mos.toml");
        assert!(relative.is_relative());

        let cfg = Config::load(&relative).unwrap();
        assert!(cfg.dotfiles_dir().unwrap().is_absolute());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_extends_and_deps_inheritance() {
        let dir = temp_dir("extends");
        std::fs::create_dir_all(dir.join("base/nvim")).unwrap();
        std::fs::create_dir_all(dir.join("base/aerospace")).unwrap();
        std::fs::create_dir_all(dir.join("base/slack")).unwrap();

        let cfg = Config::load_from_str(
            r#"
[profiles.core]
modules = ["nvim"]
deps = ["ripgrep"]

[profiles.home]
extends = "core"
modules = ["aerospace", "nvim"]
deps = ["bat"]

[profiles.work]
extends = "home"
modules = ["slack"]
deps = ["jq"]

[modules.aerospace]
os = "macos"
"#,
            dir.clone(),
        )
        .unwrap();

        assert_eq!(
            cfg.resolve_profile_modules("work").unwrap(),
            vec!["nvim", "aerospace", "slack"]
        );
        assert_eq!(
            cfg.resolve_profile_modules_for_os("home", "macos").unwrap(),
            vec!["nvim", "aerospace"]
        );
        assert_eq!(
            cfg.resolve_profile_modules_for_os("home", "linux").unwrap(),
            vec!["nvim"]
        );
        assert_eq!(
            cfg.resolve_profile_deps("work").unwrap(),
            vec![
                Dep::Simple("ripgrep".into()),
                Dep::Simple("bat".into()),
                Dep::Simple("jq".into()),
            ]
        );

        let err = Config::load_from_str(
            r#"
[profiles.bad]
extends = "core"
add = ["nvim"]
"#,
            dir.clone(),
        );
        assert!(err.is_err());

        let err = Config::load_from_str(
            r#"
[profiles.bad]
extends = "core"
remove = ["nvim"]
"#,
            dir.clone(),
        );
        assert!(err.is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_removal_is_blocked_while_still_needed() {
        let dir = temp_dir("removal");
        std::fs::create_dir_all(dir.join("base/shared")).unwrap();
        std::fs::create_dir_all(dir.join("profiles/old/shared")).unwrap();
        std::fs::create_dir_all(dir.join("profiles/old/tool")).unwrap();

        let cfg = Config::load_from_str(
            r#"
[hosts.mac]
default_profile = "base"

[profiles.old]
modules = ["tool"]

[profiles.base]

[profiles.home]
extends = "base"
modules = ["shared", "tool"]
"#,
            dir.clone(),
        )
        .unwrap();

        assert!(
            cfg.profile_removal_blockers("old", false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            cfg.profile_removal_blockers("old", true).unwrap(),
            ["its directory has the only copy of module 'tool', used by 'home'"]
        );
        assert_eq!(
            cfg.profile_removal_blockers("base", false).unwrap(),
            ["default profile of host 'mac'", "extended by 'home'"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_profile_inheritance_cycle() {
        let dir = temp_dir("cycle");
        let err = Config::load_from_str(
            r#"
[profiles.a]
extends = "b"

[profiles.b]
extends = "a"
"#,
            dir.clone(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("circular profile inheritance"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_unknown_module_and_empty_platform_dep() {
        let dir = temp_dir("invalid");
        let err = Config::load_from_str(
            r#"
[profiles.home]
modules = ["nonexistent"]
"#,
            dir.clone(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unknown module 'nonexistent'"), "{err}");

        let err = Config::load_from_str(
            r#"
[profiles.home]
deps = [{}]
"#,
            dir.clone(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("empty platform dep"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
