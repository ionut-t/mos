use std::collections::BTreeMap;
use std::path::Path;

use color_eyre::eyre::{Result, eyre};
use colored::Colorize;

use crate::{
    config::{
        Config,
        host::{self, PackageManager},
        module::{CommandDep, Dep},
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
    /// Check if dependencies are installed for the active profile or one module
    Check(ScopeArgs),
    /// Install missing dependencies for the active profile or one module
    Install(ScopeArgs),
    /// Upgrade installed dependencies for the active profile or one module
    Upgrade(ScopeArgs),
}

#[derive(clap::Args, Clone)]
struct ScopeArgs {
    /// Only act on this module's dependencies
    module: Option<String>,
}

impl DepsCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        let (args, action): (_, fn(&Context) -> Result<()>) = match &self.command {
            DepsCommands::Check(args) => (args, check),
            DepsCommands::Install(args) => (args, install),
            DepsCommands::Upgrade(args) => (args, upgrade),
        };
        let ctx = load_context(config_path, args.module.clone())?;

        if let Scope::Module(module_name) = &ctx.scope
            && !ctx.config.module_matches_os(module_name, &ctx.os)
        {
            ui::warn(format!(
                "Skipping '{}' (not applicable on {})",
                module_name, ctx.os
            ));
            return Ok(());
        }
        if ctx.pkg_manager.is_none() {
            ui::warn("Neither brew nor apt was found - skipping package dependencies");
        }

        action(&ctx)
    }
}

enum Scope {
    Module(String),
    Profile(String),
}

struct Context {
    config: Config,
    scope: Scope,
    os: String,
    pkg_manager: Option<PackageManager>,
}

impl Context {
    fn scope_label(&self) -> String {
        match &self.scope {
            Scope::Module(name) => format!("module '{}'", name),
            Scope::Profile(name) => format!("profile '{}'", name),
        }
    }

    /// The install command for the same scope, shown in hints.
    fn install_hint(&self) -> String {
        match &self.scope {
            Scope::Module(name) => format!("mos deps install {}", name),
            Scope::Profile(_) => "mos deps install".to_string(),
        }
    }

    /// Declared deps with the name they are listed under: the single module in
    /// scope, or the profile's own deps followed by those of its modules.
    fn dep_groups(&self) -> Result<Vec<(String, Vec<Dep>)>> {
        let mut groups = Vec::new();
        let modules = match &self.scope {
            Scope::Module(name) => vec![name.clone()],
            Scope::Profile(profile) => {
                let deps = self.config.resolve_profile_deps(profile)?;
                groups.push(("(profile)".to_string(), deps));
                self.config
                    .resolve_profile_modules_for_os(profile, &self.os)?
            }
        };

        for name in modules {
            if let Some(module) = self.config.modules.get(&name) {
                groups.push((name, module.deps.clone()));
            }
        }
        Ok(groups)
    }

    fn resolve(&self, deps: &[Dep]) -> CollectedDeps {
        CollectedDeps::from_deps(deps, self.pkg_manager.as_ref(), &self.os)
    }

    fn collect(&self) -> Result<CollectedDeps> {
        let deps: Vec<Dep> = self
            .dep_groups()?
            .into_iter()
            .flat_map(|(_, deps)| deps)
            .collect();
        Ok(self.resolve(&deps))
    }
}

fn load_context(config_path: &Path, module: Option<String>) -> Result<Context> {
    let config = Config::load(config_path)?;

    let scope = match module {
        Some(name) => {
            if !config.has_module(&name)? {
                return Err(eyre!(
                    "module '{}' not found in config or dotfiles layers",
                    name
                ));
            }
            Scope::Module(name)
        }
        None => {
            let name = State::load()?.active_profile.ok_or_else(|| {
                eyre!("no active profile set - run `mos profile switch <name>` first")
            })?;
            if !config.profiles.contains_key(&name) {
                return Err(eyre!("active profile '{}' does not exist in config", name));
            }
            Scope::Profile(name)
        }
    };

    let os = host::detect_os();
    let pkg_manager = config
        .hosts
        .get(&host::detect_hostname()?)
        .and_then(|h| h.package_manager.clone())
        .or_else(|| host::detect_package_manager(&os));

    Ok(Context {
        config,
        scope,
        os,
        pkg_manager,
    })
}

fn run_step(
    idx: &mut usize,
    total: usize,
    tag: &str,
    verb: &str,
    pkg: &str,
    action: impl FnOnce() -> Result<()>,
    failed: &mut Vec<String>,
) {
    *idx += 1;
    println!("[{}/{}] [{}] {} {}...", idx, total, tag, verb, pkg);
    match action() {
        Ok(()) => ui::success(format!("[{}] {}", tag, pkg)),
        Err(e) => {
            ui::error(format!("[{}] {}: {}", tag, pkg, e));
            failed.push(pkg.to_string());
        }
    }
}

fn check_group(
    c: &CollectedDeps,
    apt_cache: &deps::apt::InstalledCache,
    brew_cache: &deps::brew::InstalledCache,
    unique: &mut BTreeMap<String, bool>,
) -> Vec<(String, bool)> {
    let mut row = Vec::new();
    let mut add = |key: String, name: &str, ok: bool| {
        *unique.entry(key).or_insert(true) &= ok;
        row.push((name.to_string(), ok));
    };

    for pkg in &c.apt {
        add(format!("apt:{}", pkg), pkg, apt_cache.is_installed(pkg));
    }
    for pkg in &c.brew {
        let short = deps::brew::short_name(pkg);
        add(
            format!("brew:{}", pkg),
            short,
            brew_cache.is_installed(short),
        );
    }
    for dep in &c.cmd {
        add(
            format!("cmd:{}", dep.name),
            &dep.name,
            deps::cmd::is_installed(dep),
        );
    }

    // Same display name from multiple sources collapses into one entry that is
    // only ok when every underlying check passes.
    let mut merged: Vec<(String, bool)> = Vec::new();
    for (name, ok) in row {
        match merged.iter_mut().find(|(n, _)| *n == name) {
            Some((_, merged_ok)) => *merged_ok &= ok,
            None => merged.push((name, ok)),
        }
    }
    merged
}

fn check(ctx: &Context) -> Result<()> {
    ui::step(format!(
        "Checking dependencies for {}...",
        ctx.scope_label()
    ));

    let apt_cache = deps::apt::InstalledCache::load();
    let brew_cache = deps::brew::InstalledCache::load();

    let mut rows: Vec<(String, Vec<(String, bool)>)> = Vec::new();
    let mut unique: BTreeMap<String, bool> = BTreeMap::new();

    for (name, deps) in ctx.dep_groups()? {
        let row = check_group(&ctx.resolve(&deps), &apt_cache, &brew_cache, &mut unique);
        if !row.is_empty() {
            rows.push((name, row));
        }
    }

    let total = unique.len();
    let missing = unique.values().filter(|ok| !**ok).count();

    if total == 0 {
        ui::detail(format!(
            "No dependencies declared for {}.",
            ctx.scope_label()
        ));
        return Ok(());
    }

    println!();

    // One line per group: a status mark, the name padded to a column, then its
    // deps (dimmed when installed, red when missing). A module whose only dep
    // shares its name omits the redundant dep list.
    const MAX_WIDTH: usize = 80;
    let name_width = rows
        .iter()
        .map(|(m, _)| m.chars().count())
        .max()
        .unwrap_or(0);
    let deps_col = 4 + name_width + 2; // "  ✓ " + name + gap
    let pad = " ".repeat(deps_col);

    for (name, row) in &rows {
        let group_ok = row.iter().all(|(_, ok)| *ok);
        let mark = if group_ok { "✓".green() } else { "✗".red() };
        let title = format!("{:<width$}", name, width = name_width);
        let title = if group_ok {
            title.normal()
        } else {
            title.red()
        };

        let trivial = row.len() == 1 && row[0].0 == *name;
        if trivial {
            let label = if group_ok { name.normal() } else { name.red() };
            println!("  {} {}", mark, label);
            continue;
        }

        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        let mut line_width = 0;
        for (dep_name, ok) in row {
            let (entry, entry_width) = if *ok {
                (dep_name.dimmed().to_string(), dep_name.chars().count())
            } else {
                (
                    format!("{} {}", "✗".red(), dep_name.red()),
                    dep_name.chars().count() + 2,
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
            "{}/{} installed · {} missing - run `{}`",
            total - missing,
            total,
            missing,
            ctx.install_hint()
        ));
    }

    Ok(())
}

fn install(ctx: &Context) -> Result<()> {
    let collected = ctx.collect()?;

    let apt_cache = deps::apt::InstalledCache::load();
    let brew_cache = deps::brew::InstalledCache::load();

    let missing_apt: Vec<&str> = collected
        .apt
        .iter()
        .filter(|pkg| !apt_cache.is_installed(pkg))
        .map(String::as_str)
        .collect();
    let missing_brew: Vec<&str> = collected
        .brew
        .iter()
        .filter(|pkg| !brew_cache.is_installed(deps::brew::short_name(pkg)))
        .map(String::as_str)
        .collect();
    let mut brew_taps: Vec<&str> = missing_brew
        .iter()
        .filter_map(|pkg| deps::brew::tap(pkg))
        .collect();
    brew_taps.sort_unstable();
    brew_taps.dedup();
    let missing_cmd: Vec<&CommandDep> = collected
        .cmd
        .iter()
        .filter(|dep| !deps::cmd::is_installed(dep))
        .collect();

    let total = usize::from(!missing_apt.is_empty())
        + usize::from(!brew_taps.is_empty())
        + usize::from(!missing_brew.is_empty())
        + missing_cmd.len();

    if total == 0 {
        ui::success(format!(
            "All dependencies for {} are already installed.",
            ctx.scope_label()
        ));
        return Ok(());
    }

    ui::step(format!(
        "Installing missing dependencies for {}...",
        ctx.scope_label()
    ));

    let mut idx = 0usize;
    let mut failed: Vec<String> = Vec::new();

    if !missing_apt.is_empty() {
        run_batch(
            &mut idx,
            total,
            "apt",
            "installing",
            &missing_apt,
            deps::apt::install,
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
            "trusting taps",
            &brew_taps.join(", "),
            || deps::brew::trust_taps(&brew_taps),
            &mut failed,
        );
    }

    if !missing_brew.is_empty() {
        run_batch(
            &mut idx,
            total,
            "brew",
            "installing",
            &missing_brew,
            deps::brew::install,
            &mut failed,
        );
    }

    for dep in &missing_cmd {
        run_step(
            &mut idx,
            total,
            "cmd",
            "installing",
            &dep.name,
            || deps::cmd::run(&dep.name, &dep.install, "install"),
            &mut failed,
        );
    }

    finish(failed, "install")
}

fn upgrade(ctx: &Context) -> Result<()> {
    let collected = ctx.collect()?;

    let apt_cache = deps::apt::InstalledCache::load();
    let brew_cache = deps::brew::InstalledCache::load();

    let installed_apt: Vec<&str> = collected
        .apt
        .iter()
        .filter(|pkg| apt_cache.is_installed(pkg))
        .map(String::as_str)
        .collect();
    let installed_brew: Vec<&str> = collected
        .brew
        .iter()
        .filter(|pkg| brew_cache.is_installed(deps::brew::short_name(pkg)))
        .map(String::as_str)
        .collect();
    let installed_cmd: Vec<&CommandDep> = collected
        .cmd
        .iter()
        .filter(|dep| deps::cmd::is_installed(dep))
        .collect();

    let total_declared = collected.apt.len() + collected.brew.len() + collected.cmd.len();
    let total_installed = installed_apt.len() + installed_brew.len() + installed_cmd.len();
    let missing = total_declared - total_installed;

    if total_installed == 0 {
        if missing > 0 {
            ui::warn(format!(
                "No installed dependencies for {} ({} missing - run `{}`).",
                ctx.scope_label(),
                missing,
                ctx.install_hint()
            ));
        } else {
            ui::detail(format!(
                "No dependencies declared for {}.",
                ctx.scope_label()
            ));
        }
        return Ok(());
    }

    let total_steps = usize::from(!installed_apt.is_empty()) * 2
        + usize::from(!installed_brew.is_empty())
        + installed_cmd.len();

    ui::step(format!(
        "Upgrading installed dependencies for {}...",
        ctx.scope_label()
    ));

    let mut idx = 0usize;
    let mut failed: Vec<String> = Vec::new();

    if !installed_apt.is_empty() {
        let mut update_failed = Vec::new();
        run_step(
            &mut idx,
            total_steps,
            "apt",
            "updating",
            "package index",
            deps::apt::update,
            &mut update_failed,
        );
        if update_failed.is_empty() {
            run_batch(
                &mut idx,
                total_steps,
                "apt",
                "upgrading",
                &installed_apt,
                deps::apt::upgrade,
                &mut failed,
            );
        } else {
            idx += 1;
            failed.extend(update_failed);
        }
    }

    if !installed_brew.is_empty() {
        run_batch(
            &mut idx,
            total_steps,
            "brew",
            "upgrading",
            &installed_brew,
            deps::brew::upgrade,
            &mut failed,
        );
    }

    for dep in &installed_cmd {
        run_step(
            &mut idx,
            total_steps,
            "cmd",
            "upgrading",
            &dep.name,
            || deps::cmd::run(&dep.name, dep.upgrade_cmd(), "upgrade"),
            &mut failed,
        );
    }

    if missing > 0 {
        let word = if missing == 1 {
            "dependency"
        } else {
            "dependencies"
        };
        ui::detail(format!(
            "Skipped {} not-installed {} — run `{}`",
            missing,
            word,
            ctx.install_hint()
        ));
    }

    finish(failed, "upgrade")
}

/// Runs `action` on all packages at once. brew and apt give up on the whole
/// batch when one package fails, so on failure each package is retried alone.
fn run_batch(
    idx: &mut usize,
    total: usize,
    tag: &str,
    verb: &str,
    pkgs: &[&str],
    action: impl Fn(&[&str]) -> Result<()>,
    failed: &mut Vec<String>,
) {
    let mut batch_failed = Vec::new();
    run_step(
        idx,
        total,
        tag,
        verb,
        &pkgs.join(", "),
        || action(pkgs),
        &mut batch_failed,
    );

    if batch_failed.is_empty() || pkgs.len() == 1 {
        failed.extend(batch_failed);
        return;
    }

    ui::warn(format!(
        "{} batch failed - retrying packages individually",
        tag
    ));
    for pkg in pkgs {
        match action(&[pkg]) {
            Ok(()) => ui::success(format!("[{}] {}", tag, pkg)),
            Err(e) => {
                ui::error(format!("[{}] {}: {}", tag, pkg, e));
                failed.push((*pkg).to_string());
            }
        }
    }
}

fn finish(failed: Vec<String>, verb: &str) -> Result<()> {
    println!();
    if failed.is_empty() {
        ui::success("Done.");
        Ok(())
    } else {
        Err(eyre!("failed to {}: {}", verb, failed.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_package_does_not_block_the_batch() {
        let installed = std::cell::RefCell::new(Vec::new());
        let mut failed = Vec::new();
        run_batch(
            &mut 0,
            1,
            "apt",
            "installing",
            &["git", "typo", "jq"],
            |pkgs| {
                if pkgs.contains(&"typo") {
                    return Err(eyre!("unable to locate package"));
                }
                installed
                    .borrow_mut()
                    .extend(pkgs.iter().map(|p| p.to_string()));
                Ok(())
            },
            &mut failed,
        );

        assert_eq!(*installed.borrow(), ["git", "jq"]);
        assert_eq!(failed, ["typo"]);
    }
}
