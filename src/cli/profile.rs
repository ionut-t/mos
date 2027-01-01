use color_eyre::eyre::{self, Result, eyre};
use dialoguer::{Confirm, Input, MultiSelect, Select, theme::ColorfulTheme};
use std::path::Path;
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::{
    config::{Config, host},
    linker,
    state::State,
    ui,
};

#[derive(clap::Parser, Debug)]
pub struct ProfileCommand {
    #[command(subcommand)]
    command: ProfileCommands,
}

#[derive(clap::Subcommand, Debug)]
enum ProfileCommands {
    /// List all profiles
    List(ListCommand),
    /// Switch to a different profile
    Switch(SwitchCommand),
    /// Create a new profile
    Create(CreateCommand),
    /// Override a module for the active profile
    Override(OverrideCommand),
    /// Remove a profile
    Remove(RemoveCommand),
}

impl ProfileCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        match &self.command {
            ProfileCommands::List(cmd) => cmd.run(config_path),
            ProfileCommands::Switch(cmd) => cmd.run(config_path),
            ProfileCommands::Create(cmd) => cmd.run(config_path),
            ProfileCommands::Override(cmd) => cmd.run(config_path),
            ProfileCommands::Remove(cmd) => cmd.run(config_path),
        }
    }
}

#[derive(clap::Parser, Debug)]
pub struct ListCommand;

impl ListCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        let config = Config::load(config_path)?;
        let state = State::load()?;

        if config.profiles.is_empty() {
            ui::warn("No profiles configured.");
            return Ok(());
        }

        for name in config.profiles.keys() {
            let active = state.active_profile.as_deref() == Some(name);
            let module_count = config.resolve_profile_modules(name)?.len();

            println!("{} {} ({} modules)", ui::bullet(active), name, module_count);
        }

        Ok(())
    }
}

#[derive(clap::Parser, Debug)]
pub struct SwitchCommand {
    /// Name of the profile to switch to
    name: String,
}

impl SwitchCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        let config = Config::load(config_path)?;
        let mut state = State::load()?;
        let hostname = host::detect_hostname();

        if !config.profiles.contains_key(&self.name) {
            eyre::bail!("profile '{}' does not exist", self.name);
        }

        if state.active_profile.as_deref() == Some(&self.name) {
            ui::warn(format!("Already on profile '{}'", self.name));
            return Ok(());
        }

        let os = host::detect_os();

        // Unlink current profile
        if let Some(ref current_profile_name) = state.active_profile
            && config.profiles.contains_key(current_profile_name)
        {
            let current_modules = config.resolve_profile_modules(current_profile_name)?;
            ui::step(format!(
                "Unlinking current profile '{}'...",
                current_profile_name
            ));
            for module_name in &current_modules {
                if state.links.contains_key(module_name) {
                    linker::unlink_module(&mut state, module_name)?;
                }
            }
        }

        // Link new profile
        let new_modules = config.resolve_profile_modules_for_os(&self.name, &os)?;
        let to_link: Vec<&String> = new_modules
            .iter()
            .filter(|m| !state.links.contains_key(*m))
            .collect();
        ui::step(format!("Linking new profile '{}'...", self.name));
        for module_name in to_link {
            linker::link_module(
                &config,
                &mut state,
                module_name,
                Some(&self.name),
                &hostname,
            )?;
        }

        state.active_profile = Some(self.name.clone());
        state.save()?;
        ui::success(format!("Switched to profile '{}'", self.name));

        Ok(())
    }
}

#[derive(clap::Parser, Debug)]
pub struct CreateCommand {
    /// Profile name
    name: String,
    /// Clone modules from an existing profile
    #[arg(long)]
    from: Option<String>,
}

impl CreateCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        let config = Config::load(config_path)?;
        let theme = ColorfulTheme::default();

        if config.profiles.contains_key(&self.name) {
            eyre::bail!("profile '{}' already exists", self.name);
        }

        let description: String = Input::with_theme(&theme)
            .with_prompt("Description")
            .allow_empty(true)
            .interact_text()?;

        // Collect available modules (declared + base/), pre-selecting from --from profile if given
        let module_names = config.all_module_names()?;

        let preselected: Vec<bool> = if let Some(ref from) = self.from {
            let from_modules = config.resolve_profile_modules(from)?;
            module_names
                .iter()
                .map(|m| from_modules.contains(m))
                .collect()
        } else {
            vec![false; module_names.len()]
        };

        let items: Vec<&str> = module_names.iter().map(|m| m.as_str()).collect();
        let selections = MultiSelect::with_theme(&theme)
            .with_prompt("Select modules")
            .items(&items)
            .defaults(&preselected)
            .interact()?;

        let selected_modules: Vec<&str> = selections.iter().map(|&i| items[i]).collect();

        // Write to mos.toml using toml_edit
        let raw = std::fs::read_to_string(config_path)
            .map_err(|e| eyre!("failed to read {}: {}", config_path.display(), e))?;
        let mut doc: DocumentMut = raw
            .parse()
            .map_err(|e| eyre!("failed to parse mos.toml: {}", e))?;

        let mut profile_table = Table::new();
        if !description.is_empty() {
            profile_table["description"] = value(description);
        }
        profile_table["tracked"] = value(true);

        let mut modules_array = Array::new();
        for m in &selected_modules {
            modules_array.push(*m);
        }
        profile_table["modules"] = Item::Value(modules_array.into());

        if !doc.contains_key("profiles") {
            doc["profiles"] = Item::Table(Table::new());
        }
        doc["profiles"][&self.name] = Item::Table(profile_table);

        std::fs::write(config_path, doc.to_string())
            .map_err(|e| eyre!("failed to write mos.toml: {}", e))?;

        // Create the profile directory in the dotfiles repo
        let config = Config::load(config_path)?;
        let profile_dir = config.dotfiles_dir()?.join("profiles").join(&self.name);
        std::fs::create_dir_all(&profile_dir)
            .map_err(|e| eyre!("failed to create profile directory: {}", e))?;

        ui::success(format!("Created profile '{}'.", self.name));

        Ok(())
    }
}

#[derive(clap::Parser, Debug)]
pub struct OverrideCommand {
    /// Module to override
    module: String,
}

impl OverrideCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        let config = Config::load(config_path)?;
        let state = State::load()?;

        let profile_name = state
            .active_profile
            .as_deref()
            .ok_or_else(|| eyre!("no active profile — run `mos profile switch <name>` first"))?;

        if !config.has_module(&self.module)? {
            eyre::bail!(
                "module '{}' not found in config or dotfiles layers",
                self.module
            );
        }

        let source = config.effective_source(&self.module);
        let dotfiles_dir = config.dotfiles_dir()?;

        let base_source = dotfiles_dir.join("base").join(source);
        let dest = dotfiles_dir
            .join("profiles")
            .join(profile_name)
            .join(source);

        if dest.exists() {
            eyre::bail!("override already exists at {}", dest.display());
        }

        if base_source.is_file() {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&base_source, &dest)?;
        } else if base_source.is_dir() {
            copy_dir(&base_source, &dest)?;
        } else {
            eyre::bail!("no base source found for module '{}'", self.module);
        }

        ui::success(format!("Created override at {}", dest.display()));
        ui::detail(format!(
            "Edit the files there, then run `mos link {}` to apply.",
            self.module
        ));

        Ok(())
    }
}

#[derive(clap::Parser, Debug)]
pub struct RemoveCommand {
    /// Name of the profile to remove
    name: Option<String>,
    /// Also delete the profile's dotfiles directory
    #[arg(long)]
    purge: bool,
}

impl RemoveCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        let config = Config::load(config_path)?;
        let state = State::load()?;

        let name = match &self.name {
            Some(n) => {
                if !config.profiles.contains_key(n) {
                    eyre::bail!("profile '{}' does not exist", n);
                }
                n.clone()
            }
            None => {
                let mut names: Vec<&String> = config.profiles.keys().collect();
                names.sort();
                if names.is_empty() {
                    eyre::bail!("no profiles configured");
                }
                let idx = Select::with_theme(&ColorfulTheme::default())
                    .with_prompt("Select profile to remove")
                    .items(&names)
                    .default(0)
                    .interact()?;
                names[idx].clone()
            }
        };

        if state.active_profile.as_deref() == Some(&name) {
            eyre::bail!(
                "profile '{}' is currently active — switch to another profile first",
                name
            );
        }

        let dependents: Vec<&str> = config
            .profiles
            .iter()
            .filter(|(_, p)| p.extends.as_deref() == Some(&name))
            .map(|(n, _)| n.as_str())
            .collect();
        if !dependents.is_empty() {
            eyre::bail!(
                "cannot remove profile '{}' — extended by: {}",
                name,
                dependents.join(", ")
            );
        }

        let prompt = if self.purge {
            format!(
                "Remove profile '{}' and delete its dotfiles directory?",
                name
            )
        } else {
            format!("Remove profile '{}'?", name)
        };
        let confirmed = Confirm::with_theme(&ColorfulTheme::default())
            .with_prompt(prompt)
            .default(false)
            .interact()?;
        if !confirmed {
            ui::warn("Aborted.");
            return Ok(());
        }

        let raw = std::fs::read_to_string(config_path)
            .map_err(|e| eyre!("failed to read {}: {}", config_path.display(), e))?;
        let mut doc: DocumentMut = raw
            .parse()
            .map_err(|e| eyre!("failed to parse mos.toml: {}", e))?;

        doc["profiles"]
            .as_table_mut()
            .ok_or_else(|| eyre!("no [profiles] table found in mos.toml"))?
            .remove(&name);

        std::fs::write(config_path, doc.to_string())
            .map_err(|e| eyre!("failed to write mos.toml: {}", e))?;

        if self.purge {
            let dotfiles_dir = config.dotfiles_dir()?;

            let gitignore_path = dotfiles_dir.join(".gitignore");
            if gitignore_path.exists() {
                let existing = std::fs::read_to_string(&gitignore_path)
                    .map_err(|e| eyre!("failed to read .gitignore: {}", e))?;
                let prefix = format!("profiles/{}/", name);
                let filtered: Vec<&str> = existing
                    .lines()
                    .filter(|l| !l.starts_with(&prefix))
                    .collect();
                if filtered.len() != existing.lines().count() {
                    std::fs::write(&gitignore_path, filtered.join("\n") + "\n")
                        .map_err(|e| eyre!("failed to write .gitignore: {}", e))?;
                }
            }

            let profile_dir = dotfiles_dir.join("profiles").join(&name);
            if profile_dir.exists() {
                std::fs::remove_dir_all(&profile_dir)
                    .map_err(|e| eyre!("failed to remove {}: {}", profile_dir.display(), e))?;
                ui::item(format!("Removed directory {}", profile_dir.display()));
            }
        }

        ui::success(format!("Removed profile '{}'.", name));
        Ok(())
    }
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let dst_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dst_path)?;
        } else {
            std::fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}
