use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::process::Command;

use color_eyre::eyre::{Result, eyre};
use dialoguer::{Input, theme::ColorfulTheme};

use crate::{
    config::{
        Config,
        host::{detect_hostname, detect_os},
    },
    linker,
    state::State,
    ui,
};

#[derive(clap::Parser, Debug)]
pub struct SyncCommand {
    #[command(subcommand)]
    command: SyncCommands,
}

#[derive(clap::Subcommand, Debug)]
enum SyncCommands {
    /// Pull latest changes and re-link modules
    Pull,
    /// Commit and push local changes
    Push {
        #[arg(short, long)]
        message: Option<String>,
    },
}

impl SyncCommand {
    pub fn run(&self, config_path: &Path) -> Result<()> {
        let config = Config::load(config_path)?;
        let dotfiles_dir = config.dotfiles_dir()?;
        let state = State::load()?;

        match &self.command {
            SyncCommands::Pull => pull(&config, &dotfiles_dir, state),
            SyncCommands::Push { message } => push(
                &dotfiles_dir,
                message.as_deref(),
                config.commit_cmd().as_deref(),
                &config,
            ),
        }
    }
}

fn pull(config: &Config, dotfiles_dir: &Path, mut state: State) -> Result<()> {
    let hostname = detect_hostname()?;

    ui::step("Pulling latest changes...");
    git(&["pull"], dotfiles_dir)?;

    let profile_name = match state.active_profile.clone() {
        Some(p) => p,
        None => {
            ui::warn("No active profile — skipping re-link.");
            return Ok(());
        }
    };

    let os = detect_os();
    let modules = config.resolve_profile_modules_for_os(&profile_name, &os)?;

    ui::step(format!("Re-linking profile '{}'...", profile_name));
    for module_name in &modules {
        linker::link_module(
            config,
            &mut state,
            module_name,
            Some(&profile_name),
            &hostname,
        )?;
    }

    state.last_sync = Some(chrono::Local::now().to_rfc3339());
    state.save()?;

    Ok(())
}

fn push(
    dotfiles_dir: &Path,
    message: Option<&str>,
    commit_cmd: Option<&str>,
    config: &Config,
) -> Result<()> {
    stage(dotfiles_dir, config)?;

    if let Some(cmd) = commit_cmd {
        let mut parts = cmd.split_whitespace();
        let bin = parts
            .next()
            .ok_or_else(|| eyre!("commit_cmd cannot be empty"))?;
        let args: Vec<&str> = parts.collect();

        let status = Command::new(bin)
            .args(args)
            .current_dir(dotfiles_dir)
            .status()
            .map_err(|e| eyre!("failed to run commit_cmd '{}': {}", cmd, e))?;

        if !status.success() {
            return Err(eyre!("commit_cmd '{}' failed", cmd));
        }
    } else {
        let msg = match message {
            Some(m) => m.to_string(),
            None => {
                let theme = ColorfulTheme::default();
                Input::with_theme(&theme)
                    .with_prompt("Commit message")
                    .interact_text()?
            }
        };
        git(&["commit", "-m", &msg], dotfiles_dir)?;
    }

    git(&["push"], dotfiles_dir)?;
    ui::success("Pushed.");
    Ok(())
}

/// Stages everything except what the config marks untracked.
fn stage(dotfiles_dir: &Path, config: &Config) -> Result<()> {
    let untracked = reconcile_gitignore(dotfiles_dir, config)?;
    evict(dotfiles_dir, &untracked)?;
    git(&["add", "-A"], dotfiles_dir)?;

    // An ignore rule can fail to apply, for example when a later `!pattern`
    // overrides it, and these files must not be published.
    let staged = staged_files(dotfiles_dir, &untracked)?;
    if !staged.is_empty() {
        evict(dotfiles_dir, &untracked)?;
        return Err(eyre!(
            "untracked files are not ignored by git: {} - check .gitignore for a rule that overrides the mos block",
            staged.join(", ")
        ));
    }
    Ok(())
}

fn evict(dotfiles_dir: &Path, paths: &BTreeSet<String>) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }

    // Literal, so that a name like `cache[1]` can't match `cache1`.
    let mut args = vec![
        "--literal-pathspecs",
        "rm",
        "--cached",
        "-r",
        "--ignore-unmatch",
        "--",
    ];

    args.extend(paths.iter().map(String::as_str));
    git(&args, dotfiles_dir)
}

/// Files in the git index at or under any of `paths`.
fn staged_files(dotfiles_dir: &Path, paths: &BTreeSet<String>) -> Result<Vec<String>> {
    // Without a path, `git ls-files` lists the whole index.
    if paths.is_empty() {
        return Ok(Vec::new());
    }

    let out = Command::new("git")
        .args(["--literal-pathspecs", "ls-files", "--"])
        .args(paths)
        .current_dir(dotfiles_dir)
        .output()
        .map_err(|e| eyre!("failed to run git command: {}", e))?;

    if !out.status.success() {
        return Err(eyre!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect())
}

const BLOCK_START: &str = "# >>> managed by mos, do not edit >>>";
const BLOCK_END: &str = "# <<< managed by mos <<<";

/// Updates the mos block in .gitignore and returns the untracked paths.
/// Iterates all profiles and all modules so the result is correct regardless
/// of which profile is currently active on this machine.
fn reconcile_gitignore(dotfiles_dir: &Path, config: &Config) -> Result<BTreeSet<String>> {
    let mut tracked = BTreeSet::new();
    let mut untracked = BTreeSet::new();
    let mut untracked_paths = BTreeSet::new();

    for (profile_name, profile) in &config.profiles {
        let profile_path = format!("profiles/{}", profile_name);
        let profile_pattern = format!("{}/", profile_path);
        if !profile.tracked {
            untracked.insert(profile_pattern);
            untracked_paths.insert(profile_path);
            continue;
        }
        tracked.insert(profile_pattern);

        for module_name in config.resolve_profile_modules(profile_name)? {
            let path = format!("{}/{}", profile_path, source_path(config, &module_name));
            if profile.untracked.contains(&module_name) {
                untracked.insert(path.clone());
                untracked_paths.insert(path);
            } else {
                tracked.insert(path);
            }
        }
    }

    for (module_name, module) in &config.modules {
        let source = source_path(config, module_name);
        let patterns = ["base", "profiles/*", "hosts/*"].map(|l| format!("{}/{}", l, source));
        if module.tracked {
            tracked.extend(patterns);
            continue;
        }
        untracked.extend(patterns);
        for root in config.layer_roots()? {
            let layer = root.strip_prefix(dotfiles_dir)?;
            untracked_paths.insert(format!("{}/{}", layer.display(), source));
        }
    }

    let gitignore_path = dotfiles_dir.join(".gitignore");
    let existing = if gitignore_path.exists() {
        std::fs::read_to_string(&gitignore_path)?
    } else {
        String::new()
    };

    // Rules for profiles and modules that are no longer in the config stay,
    // since their files may still be here. Untracked wins when modules share a
    // source.
    let mut patterns = block_patterns(&existing);
    patterns.retain(|p| !tracked.contains(p));
    patterns.extend(untracked);

    let updated = replace_block(&existing, &patterns);
    if updated != existing {
        std::fs::write(&gitignore_path, updated)?;
    }

    Ok(untracked_paths)
}

/// The module's source as git spells it: no leading `./` or trailing slash, which
/// in an ignore rule would match only directories.
fn source_path<'a>(config: &'a Config, module_name: &'a str) -> &'a str {
    config
        .effective_source(module_name)
        .trim_start_matches("./")
        .trim_end_matches('/')
}

/// Where the block of rules mos owns is, including its final newline.
fn block_range(gitignore: &str) -> Option<Range<usize>> {
    let end = gitignore.find(BLOCK_END)?;
    let start = gitignore[..end].rfind(BLOCK_START)?;
    let end = end + BLOCK_END.len();
    Some(start..end + usize::from(gitignore[end..].starts_with('\n')))
}

fn block_patterns(gitignore: &str) -> BTreeSet<String> {
    let block = block_range(gitignore).map_or("", |range| &gitignore[range]);
    block
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Rewrites the block where it stands, or appends it, leaving every other line
/// alone: a `!pattern` after the block has to stay after it.
fn replace_block(existing: &str, patterns: &BTreeSet<String>) -> String {
    let block = if patterns.is_empty() {
        String::new()
    } else {
        let rules: String = patterns.iter().map(|p| format!("{p}\n")).collect();
        format!("{BLOCK_START}\n{rules}{BLOCK_END}\n")
    };

    let mut result = existing.to_string();
    if let Some(mut range) = block_range(existing) {
        // Take the blank line added above the block with it.
        if block.is_empty() && existing[..range.start].ends_with("\n\n") {
            range.start -= 1;
        }
        result.replace_range(range, &block);
    } else if !block.is_empty() {
        if !result.is_empty() {
            result.push_str(if result.ends_with('\n') { "\n" } else { "\n\n" });
        }
        result.push_str(&block);
    }
    result
}

fn git(args: &[&str], dir: &Path) -> Result<()> {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .map_err(|e| eyre!("failed to run git command: {}", e))?;

    if !status.success() {
        return Err(eyre!("git command failed with status: {}", status));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every file in the git index.
    fn index(dir: &Path) -> Vec<String> {
        staged_files(dir, &BTreeSet::from([".".to_string()])).unwrap()
    }

    #[test]
    fn only_untracked_modules_stay_out_of_the_index() {
        let dir = std::env::temp_dir().join(format!("mos-sync-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["base/shell", "profiles/work/shell", "profiles/work/ssh"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for file in [
            "base/.env",
            "base/shell/local.env",
            "profiles/work/shell/.zshrc",
            "profiles/work/shell/local.env",
            "profiles/work/ssh/config",
        ] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        std::os::unix::fs::symlink("missing", dir.join("profiles/work/dangling")).unwrap();
        std::fs::write(dir.join(".gitignore"), "base/.env\n").unwrap();
        git(&["init", "-q"], &dir).unwrap();

        let staged = |untracked: &str, env_tracked: bool| {
            let config = format!(
                r#"
[modules.env]
source = ".env"
[modules.zsh]
source = "shell/.zshrc"
[modules.local]
source = "./shell/local.env"
tracked = {env_tracked}
[modules.dangling]
[profiles.work]
modules = ["local", "ssh", "dangling", "zsh", "env"]
untracked = {untracked}
"#
            );
            let config = Config::load_from_str(&config, dir.clone()).unwrap();
            stage(&dir, &config).unwrap();
            index(&dir)
        };

        let everything = [
            ".gitignore",
            "base/shell/local.env",
            "profiles/work/dangling",
            "profiles/work/shell/.zshrc",
            "profiles/work/shell/local.env",
            "profiles/work/ssh/config",
        ];
        assert_eq!(staged("[]", true), everything);
        assert_eq!(
            staged(r#"["local", "ssh", "dangling"]"#, true),
            [
                ".gitignore",
                "base/shell/local.env",
                "profiles/work/shell/.zshrc"
            ]
        );
        assert_eq!(
            staged("[]", false),
            [
                ".gitignore",
                "profiles/work/dangling",
                "profiles/work/shell/.zshrc",
                "profiles/work/ssh/config"
            ]
        );
        assert_eq!(staged("[]", true), everything);
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
            "base/.env\n"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn staging_stops_when_an_ignore_rule_does_not_apply() {
        let dir = std::env::temp_dir().join(format!("mos-sync-leak-{}", std::process::id()));

        for (case, source) in [
            ("negation", "shell/local.env"),
            ("symlink", "shell/local.env"),
            ("dot", "shell/./local.env"),
        ] {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("base/shell")).unwrap();
            std::fs::write(dir.join("base/shell/local.env"), "").unwrap();
            git(&["init", "-q"], &dir).unwrap();
            match case {
                "negation" => std::fs::write(
                    dir.join(".gitignore"),
                    format!("{BLOCK_START}\nbase/x\n{BLOCK_END}\n!base/shell/local.env\n"),
                )
                .unwrap(),
                "symlink" => {
                    std::fs::write(dir.join("ignore"), "").unwrap();
                    std::os::unix::fs::symlink("ignore", dir.join(".gitignore")).unwrap();
                }
                _ => {}
            }

            let config = format!("[modules.local]\nsource = \"{source}\"\ntracked = false\n");
            let config = Config::load_from_str(&config, dir.clone()).unwrap();
            let err = stage(&dir, &config).unwrap_err().to_string();

            assert!(err.contains("base/shell/local.env"), "{case}: {err}");
            assert!(
                !index(&dir).contains(&"base/shell/local.env".to_string()),
                "{case}: still staged"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn untracked_names_are_not_patterns() {
        let dir = std::env::temp_dir().join(format!("mos-sync-literal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("base")).unwrap();
        std::fs::write(dir.join("base/cache1"), "").unwrap();
        git(&["init", "-q"], &dir).unwrap();
        git(&["add", "-A"], &dir).unwrap();

        let config = "[modules.cache]\nsource = \"cache[1]\"\ntracked = false\n";
        let config = Config::load_from_str(config, dir.clone()).unwrap();
        stage(&dir, &config).unwrap();
        assert_eq!(index(&dir), [".gitignore", "base/cache1"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rules_outlive_removed_profiles_and_modules() {
        let dir = std::env::temp_dir().join(format!("mos-sync-removed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&["init", "-q"], &dir).unwrap();

        let gitignore = |config: &str| {
            let config = Config::load_from_str(config, dir.clone()).unwrap();
            reconcile_gitignore(&dir, &config).unwrap();
            std::fs::read_to_string(dir.join(".gitignore")).unwrap()
        };

        let private =
            gitignore("[profiles.secret]\ntracked = false\n[modules.keys]\ntracked = false\n");
        assert_eq!(
            private,
            format!(
                "{BLOCK_START}\nbase/keys\nhosts/*/keys\nprofiles/*/keys\nprofiles/secret/\n{BLOCK_END}\n"
            )
        );
        assert_eq!(gitignore(""), private);
        assert_eq!(gitignore("[profiles.secret]\n[modules.keys]\n"), "");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_block_is_replaced_where_it_stands() {
        let patterns = |p: &str| BTreeSet::from([p.to_string()]);
        let block = |p: &str| format!("{BLOCK_START}\n{p}\n{BLOCK_END}\n");

        let first = replace_block("dist", &patterns("base/a"));
        assert_eq!(first, format!("dist\n\n{}", block("base/a")));

        let edited = format!("{first}!base/b/keep\n");
        assert_eq!(replace_block(&edited, &patterns("base/a")), edited);
        assert_eq!(
            replace_block(&edited, &patterns("base/b")),
            format!("dist\n\n{}!base/b/keep\n", block("base/b"))
        );
        assert_eq!(
            replace_block(&edited, &BTreeSet::new()),
            "dist\n!base/b/keep\n"
        );
    }
}
