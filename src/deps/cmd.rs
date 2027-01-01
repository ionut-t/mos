use std::process::{Command, Stdio};

use color_eyre::eyre::{self, Result};

use crate::config::module::CommandDep;

pub fn is_installed(dep: &CommandDep) -> bool {
    match &dep.check {
        Some(check) => Command::new("sh")
            .arg("-c")
            .arg(check)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success()),
        None => which::which(&dep.name).is_ok(),
    }
}

pub fn run(name: &str, cmd: &str, verb: &str) -> Result<()> {
    let status = Command::new("sh").arg("-c").arg(cmd).status()?;

    if !status.success() {
        eyre::bail!("failed to {} '{}'", verb, name);
    }

    Ok(())
}
