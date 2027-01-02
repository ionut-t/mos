use serde::{Deserialize, Serialize};

use crate::config::module::Dep;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub description: Option<String>,
    #[serde(default = "default_true")]
    pub tracked: bool,
    pub extends: Option<String>,
    #[serde(default)]
    pub modules: Vec<String>,
    #[serde(default)]
    pub deps: Vec<Dep>,
    /// Modules whose profile-layer overrides should not be committed.
    #[serde(default)]
    pub untracked: Vec<String>,
}

fn default_true() -> bool {
    true
}
