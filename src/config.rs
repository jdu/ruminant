use anyhow::Result;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize, Clone)]
pub struct Config {
    pub github_token: String,
    #[serde(default)]
    pub repos: Vec<RepoConfig>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct RepoConfig {
    pub owner: String,
    pub name: String,
    pub project_number: Option<u64>,
}

impl RepoConfig {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

pub fn load_config() -> Result<Config> {
    let path = config_path();
    if path.exists() {
        let content = std::fs::read_to_string(&path)?;
        return Ok(toml::from_str(&content)?);
    }
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        return Ok(Config { github_token: token, repos: vec![] });
    }
    anyhow::bail!(
        "Config not found at {}.\n\nCreate it:\n\ngithub_token = \"ghp_...\"\n\n[[repos]]\nowner = \"myorg\"\nname = \"myrepo\"\n# project_number = 1  # optional GitHub Projects v2 number",
        path.display()
    )
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ruminant")
        .join("config.toml")
}
