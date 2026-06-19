use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A personal annotation on a PR — never sent to GitHub, just a working
/// note kept alongside the review (e.g. "this branch looks dangerous,
/// double check the null case"). Anchored by line+side rather than a
/// display row index, so it stays attached to the right line even if the
/// diff is re-fetched later in a different terminal width.
///
/// `path`/`line`/`side` are `None` for a general note about the PR as a
/// whole, not tied to any specific file or line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffNote {
    pub owner: String,
    pub repo: String,
    pub pr_number: u64,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub side: Option<String>,
    pub start_line: Option<u32>,
    pub start_side: Option<String>,
    pub text: String,
    pub created_at: String,
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn notes_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ruminant")
        .join("diff_notes.json")
}

pub fn load() -> Vec<DiffNote> {
    let path = notes_path();
    let json = match std::fs::read_to_string(path) {
        Ok(j) => j,
        Err(_) => return vec![],
    };
    serde_json::from_str(&json).unwrap_or_default()
}

pub fn save(notes: &[DiffNote]) -> Result<()> {
    let path = notes_path();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&path, serde_json::to_string(notes)?)?;
    Ok(())
}
