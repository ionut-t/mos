use color_eyre::eyre::{Result, eyre};
use colored::Colorize;

use crate::{
    config::{
        Config, host,
        module::{BrewDep, ScriptDep},
    },
    deps::{self, CollectedDeps},
    state::State,
    ui,
};

#[derive(clap::Parser, Clone)]
pub struct DepsCommand {
    #[clap(subcommand)]
    command: DepsCommands,
}

#[derive(clap::Subcommand, Clone)]
enum DepsCommands {
    /// Check if dependencies are installed for the active profile
    Check,
    /// Install missing dependencies for the active profile
    Install,
}

impl DepsCommand {
    pub fn run(&self, config_path: &std::path::Path) -> Result<()> {
        match &self.command {
            DepsCommands::Check => check(config_path),
            DepsCommands::Install => install(config_path),
        }
    }
}

struct Context {
    config: Config,
    profile_name: String,
    pkg_manager: Option<host::PackageManager>,
}

fn load_context(config_path: &std::path::Path) -> Result<Context> {
    let config = Config::load(config_path)?;
    let state = State::load()?;

    let profile_name = state
        .active_profile
        .as_deref()
        .ok_or_else(|| eyre!("no active profile set - run `mos profile switch <name>` first"))?
        .to_string();

    if !config.profiles.contains_key(&profile_name) {
        return Err(eyre!(
            "active profile '{}' does not exist in config",
            profile_name
        ));
    }

    let pkg_manager = config
        .hosts
        .get(&host::detect_hostname())
        .and_then(|h| h.package_manager.clone());

    Ok(Context {
        config,
        profile_name,
        pkg_manager,
    })
}

fn collect(config_path: &std::path::Path) -> Result<(CollectedDeps, String)> {
    let ctx = load_context(config_path)?;
    let collected =
        CollectedDeps::from_profile(&ctx.config, &ctx.profile_name, ctx.pkg_manager.as_ref());

    Ok((collected, ctx.profile_name))
}

fn run_step(
    idx: &mut usize,
    total: usize,
    tag: &str,
    pkg: &str,
    install: impl FnOnce() -> Result<()>,
    failed: &mut Vec<String>,
) {
    *idx += 1;
    println!("[{}/{}] [{}] installing {}...", idx, total, tag, pkg);
    match install() {
        Ok(()) => ui::success(format!("[{}] {}", tag, pkg)),
        Err(e) => {
            ui::error(format!("[{}] {}: {}", tag, pkg, e));
            failed.push(pkg.to_string());
        }
    }
}

fn check(config_path: &std::path::Path) -> Result<()> {
    let ctx = load_context(config_path)?;

    ui::step(format!(
        "Checking dependencies for profile '{}'...",
        ctx.profile_name
    ));

    let apt_cache = deps::apt::InstalledCache::load();
    let brew_cache = deps::brew::InstalledCache::load();

    // Each module as a header with its deps by short name underneath.
    // A dep shared by several modules shows in each of their rows.
    let mut rows: Vec<(&str, Vec<(String, bool)>)> = vec![];
    // For the summary, every dep keyed by backend and full package name,
    // so distinct packages that share a short name are counted apart and
    // a dep shared by several modules is counted once.
    let mut unique: std::collections::BTreeMap<String, bool> = Default::default();
    for module_name in &ctx.config.profiles[&ctx.profile_name].modules {
        let Some(deps) = ctx
            .config
            .modules
            .get(module_name)
            .and_then(|m| m.deps.as_ref())
        else {
            continue;
        };

        let c = CollectedDeps::from_deps(deps, ctx.pkg_manager.as_ref());
        let mut row = vec![];
        let mut add = |key: String, name: &str, ok: bool| {
            *unique.entry(key).or_insert(true) &= ok;
            row.push((name.to_string(), ok));
        };
        for dep in &c.apt {
            let name = dep.short_name();
            add(
                format!("apt:{}", dep.pkg()),
                name,
                apt_cache.is_installed(name),
            );
        }
        for dep in &c.brew {
            let name = dep.short_name();
            add(
                format!("brew:{}", dep.install_name()),
                name,
                brew_cache.is_installed(name),
            );
        }
        for dep in &c.script {
            add(
                format!("script:{}", dep.name),
                &dep.name,
                deps::script::is_installed(dep),
            );
        }
        for dep in &c.cargo {
            add(
                format!("cargo:{}", dep.pkg()),
                dep.bin(),
                deps::cargo::is_installed(dep.bin()),
            );
        }
        for dep in &c.go {
            add(
                format!("go:{}", dep.pkg()),
                dep.bin(),
                deps::go::is_installed(dep.bin()),
            );
        }

        // Same name from two backends (e.g. a brew package plus a setup
        // script) collapses into one entry that's only ok if both are.
        let mut merged: Vec<(String, bool)> = vec![];
        for (name, ok) in row {
            match merged.iter_mut().find(|(n, _)| *n == name) {
                Some((_, merged_ok)) => *merged_ok &= ok,
                None => merged.push((name, ok)),
            }
        }

        if !merged.is_empty() {
            rows.push((module_name, merged));
        }
    }

    let total = unique.len();
    let missing = unique.values().filter(|ok| !**ok).count();

    println!();

    // One line per module: a status mark, the module name padded to a
    // column, then its deps (dimmed when installed, red when missing).
    // A module whose only dep shares its name shows no dep list.
    // Long dep lists wrap and stay aligned under the deps column.
    const MAX_WIDTH: usize = 80;
    let name_width = rows
        .iter()
        .map(|(m, _)| m.chars().count())
        .max()
        .unwrap_or(0);
    let deps_col = 4 + name_width + 2; // "  ✓ " + name + gap
    let pad = " ".repeat(deps_col);

    for (module_name, row) in &rows {
        let module_ok = row.iter().all(|(_, ok)| *ok);
        let mark = if module_ok {
            "✓".green()
        } else {
            "✗".red()
        };
        let title = format!("{:<width$}", module_name, width = name_width);
        let title = if module_ok {
            title.normal()
        } else {
            title.red()
        };

        let trivial = row.len() == 1 && row[0].0 == **module_name;
        if trivial {
            let name = if module_ok {
                module_name.normal()
            } else {
                module_name.red()
            };
            println!("  {} {}", mark, name);
            continue;
        }

        let mut lines: Vec<String> = vec![];
        let mut line = String::new();
        let mut line_width = 0;
        for (name, ok) in row {
            let (entry, entry_width) = if *ok {
                (name.dimmed().to_string(), name.chars().count())
            } else {
                (
                    format!("{} {}", "✗".red(), name.red()),
                    name.chars().count() + 2,
                )
            };

            if line_width > 0 && deps_col + line_width + 2 + entry_width > MAX_WIDTH {
                lines.push(std::mem::take(&mut line));
                line_width = 0;
            }
            if line_width > 0 {
                line.push_str("  ");
                line_width += 2;
            }
            line.push_str(&entry);
            line_width += entry_width;
        }
        lines.push(line);

        println!("  {} {}  {}", mark, title, lines[0]);
        for l in &lines[1..] {
            println!("{}{}", pad, l);
        }
    }

    println!();
    if missing == 0 {
        ui::success(format!("{}/{} installed", total, total));
    } else {
        ui::warn(format!(
            "{}/{} installed · {} missing - run `mos deps install`",
            total - missing,
            total,
            missing
        ));
    }

    Ok(())
}

fn install(config_path: &std::path::Path) -> Result<()> {
    let (collected, profile_name) = collect(config_path)?;

    let apt_cache = deps::apt::InstalledCache::load();
    let brew_cache = deps::brew::InstalledCache::load();

    let missing_apt: Vec<&str> = collected
        .apt
        .iter()
        .filter(|dep| !apt_cache.is_installed(dep.short_name()))
        .map(|dep| dep.pkg())
        .collect();
    let missing_brew: Vec<&BrewDep> = collected
        .brew
        .iter()
        .filter(|dep| !brew_cache.is_installed(dep.short_name()))
        .collect();
    let mut brew_taps: Vec<&str> = missing_brew.iter().filter_map(|dep| dep.tap()).collect();
    brew_taps.sort_unstable();
    brew_taps.dedup();
    let missing_script: Vec<&ScriptDep> = collected
        .script
        .iter()
        .filter(|dep| !deps::script::is_installed(dep))
        .collect();
    let missing_cargo: Vec<&str> = collected
        .cargo
        .iter()
        .filter(|dep| !deps::cargo::is_installed(dep.bin()))
        .map(|dep| dep.pkg())
        .collect();
    let missing_go: Vec<&str> = collected
        .go
        .iter()
        .filter(|dep| !deps::go::is_installed(dep.bin()))
        .map(|dep| dep.pkg())
        .collect();

    let total = missing_apt.len()
        + usize::from(!brew_taps.is_empty())
        + usize::from(!missing_brew.is_empty())
        + missing_script.len()
        + missing_cargo.len()
        + missing_go.len();

    if total == 0 {
        ui::success(format!(
            "All dependencies for profile '{}' are already installed.",
            profile_name
        ));
        return Ok(());
    }

    ui::step(format!(
        "Installing missing dependencies for profile '{}'...",
        profile_name
    ));

    // These installers shell out to brew/apt/cargo/go/sh with the terminal
    // inherited — they can prompt for a sudo password or print their own
    // multi-line progress (brew casks, cargo builds). A live progress bar
    // would fight them for the terminal, so each step gets a plain
    // announce-then-result pair instead of a redrawing widget.
    let mut idx = 0usize;
    let mut failed: Vec<String> = vec![];

    for pkg in &missing_apt {
        run_step(
            &mut idx,
            total,
            "apt",
            pkg,
            || deps::apt::install(pkg),
            &mut failed,
        );
    }

    if !brew_taps.is_empty() {
        // A failed trust isn't fatal: packages from other taps can still
        // install, and the affected ones fail with brew's own error below.
        run_step(
            &mut idx,
            total,
            "brew",
            &format!("trusted taps {}", brew_taps.join(", ")),
            || deps::brew::trust_taps(&brew_taps),
            &mut failed,
        );
    }

    if !missing_brew.is_empty() {
        let names: Vec<String> = missing_brew.iter().map(|dep| dep.install_name()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut batch_failed = vec![];
        run_step(
            &mut idx,
            total,
            "brew",
            &names.join(", "),
            || deps::brew::install(&names),
            &mut batch_failed,
        );

        // brew aborts the whole batch when one package fails to resolve, so
        // retry individually to install the rest and pinpoint the culprit.
        if !batch_failed.is_empty() && names.len() > 1 {
            ui::warn("brew batch failed - retrying packages individually");
            let brew_cache = deps::brew::InstalledCache::load();
            for (dep, name) in missing_brew.iter().zip(&names) {
                if brew_cache.is_installed(dep.short_name()) {
                    continue;
                }
                match deps::brew::install(&[name]) {
                    Ok(()) => ui::success(format!("[brew] {}", name)),
                    Err(e) => {
                        ui::error(format!("[brew] {}: {}", name, e));
                        failed.push(name.to_string());
                    }
                }
            }
        } else {
            failed.extend(batch_failed);
        }
    }

    for dep in &missing_script {
        run_step(
            &mut idx,
            total,
            "script",
            &dep.name,
            || deps::script::install(&dep.name, &dep.cmd),
            &mut failed,
        );
    }

    for pkg in &missing_cargo {
        run_step(
            &mut idx,
            total,
            "cargo",
            pkg,
            || deps::cargo::install(pkg),
            &mut failed,
        );
    }

    for pkg in &missing_go {
        run_step(
            &mut idx,
            total,
            "go",
            pkg,
            || deps::go::install(pkg),
            &mut failed,
        );
    }

    println!();
    if failed.is_empty() {
        ui::success("Done.");
    } else {
        ui::error(format!(
            "Done with errors. Failed to install: {}",
            failed.join(", ")
        ));
    }

    Ok(())
}
