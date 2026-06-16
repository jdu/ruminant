use anyhow::Result;
use std::path::PathBuf;

use crate::github::types::Issue;

pub fn cache_path(owner: &str, repo: &str) -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ruminant")
        .join(format!("cache_{}_{}.json", owner, repo))
}

pub fn save(owner: &str, repo: &str, issues: &[Issue]) -> Result<()> {
    let path = cache_path(owner, repo);
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&path, serde_json::to_string(issues)?)?;
    Ok(())
}

pub fn load(owner: &str, repo: &str) -> Option<Vec<Issue>> {
    let path = cache_path(owner, repo);
    let json = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&json).ok()
}

/// Returns the most-recent `updated_at` timestamp across all cached issues,
/// suitable for use as the `since` query parameter on the next refresh.
pub fn latest_updated_at(owner: &str, repo: &str) -> Option<String> {
    let issues = load(owner, repo)?;
    issues.into_iter().map(|i| i.updated_at).max()
}
