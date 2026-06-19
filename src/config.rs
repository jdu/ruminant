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

pub(crate) fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ruminant")
        .join("config.toml")
}

/// Persist the working repository set back to `config.toml`, preserving the
/// existing `github_token`, any other top-level keys, and user comments.
///
/// Only the `repos` array-of-tables is rewritten — we edit an existing document
/// in place via `toml_edit` rather than re-serializing the whole `Config`, so
/// formatting and comments survive. If no config file exists yet (e.g. the token
/// came from `$GITHUB_TOKEN`), a fresh document is created with the token.
pub fn save_config(repos: &[RepoConfig], token: &str) -> Result<()> {
    let path = config_path();
    let existing = if path.exists() {
        Some(std::fs::read_to_string(&path)?)
    } else {
        None
    };
    let rendered = render_config(existing.as_deref(), repos, token)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, rendered)?;
    Ok(())
}

/// Pure rendering step for [`save_config`]: take the existing file contents (if
/// any) and produce the new file contents with only the `repos` array rewritten.
/// Kept separate from disk IO so it can be unit-tested.
fn render_config(existing: Option<&str>, repos: &[RepoConfig], token: &str) -> Result<String> {
    use toml_edit::{value, Array, ArrayOfTables, DocumentMut, Item, Table};

    let mut doc = match existing {
        Some(s) => s.parse::<DocumentMut>()?,
        None => DocumentMut::new(),
    };

    // Ensure the token is present (it always is when loaded from a file, but a
    // freshly-created document needs it written explicitly).
    if doc.get("github_token").is_none() {
        doc["github_token"] = value(token);
    }

    let mut tables = ArrayOfTables::new();
    for repo in repos {
        let mut t = Table::new();
        t["owner"] = value(repo.owner.clone());
        t["name"] = value(repo.name.clone());
        if let Some(n) = repo.project_number {
            // TOML integers are signed 64-bit; Projects v2 numbers are tiny, so
            // this saturating cast can never actually clamp.
            t["project_number"] = value(i64::try_from(n).unwrap_or(i64::MAX));
        }
        tables.push(t);
    }

    if tables.is_empty() {
        // Represent "no repos" as an empty inline array rather than leaving a
        // stale array-of-tables behind.
        doc["repos"] = value(Array::new());
    } else {
        doc["repos"] = Item::ArrayOfTables(tables);
    }

    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(owner: &str, name: &str, project: Option<u64>) -> RepoConfig {
        RepoConfig { owner: owner.into(), name: name.into(), project_number: project }
    }

    #[test]
    fn preserves_token_and_comments_and_rewrites_repos() {
        let existing = "\
# my ruminant config
github_token = \"ghp_secret\"  # keep me

[[repos]]
owner = \"old\"
name = \"gone\"
project_number = 9
";
        let out = render_config(
            Some(existing),
            &[repo("acme", "widgets", None), repo("acme", "gadgets", Some(3))],
            "ghp_secret",
        )
        .unwrap();

        // Comments and token are preserved.
        assert!(out.contains("# my ruminant config"));
        assert!(out.contains("github_token = \"ghp_secret\""));
        assert!(out.contains("# keep me"));
        // Old repo replaced by the new selection.
        assert!(!out.contains("gone"));
        assert!(out.contains("name = \"widgets\""));
        assert!(out.contains("name = \"gadgets\""));
        assert!(out.contains("project_number = 3"));
        // widgets has no project_number written.
        let widgets_block = out.split("widgets").nth(1).unwrap_or("");
        assert!(!widgets_block.trim_start().starts_with("project_number"));

        // Round-trips back into a Config.
        let cfg: Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.github_token, "ghp_secret");
        assert_eq!(cfg.repos.len(), 2);
    }

    #[test]
    fn creates_fresh_document_with_token_when_no_file() {
        let out = render_config(None, &[repo("acme", "widgets", None)], "ghp_new").unwrap();
        let cfg: Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.github_token, "ghp_new");
        assert_eq!(cfg.repos.len(), 1);
        assert_eq!(cfg.repos[0].full_name(), "acme/widgets");
    }

    #[test]
    fn empty_selection_writes_empty_repos() {
        let out = render_config(None, &[], "ghp_new").unwrap();
        let cfg: Config = toml::from_str(&out).unwrap();
        assert!(cfg.repos.is_empty());
    }

    #[test]
    fn clearing_all_repos_from_existing_file_preserves_token() {
        // The destructive branch: an existing file with [[repos]] tables saved
        // with an empty selection must drop the tables but keep the token.
        let existing = "\
# header
github_token = \"ghp_secret\"

[[repos]]
owner = \"acme\"
name = \"widgets\"

[[repos]]
owner = \"acme\"
name = \"gadgets\"
project_number = 7
";
        let out = render_config(Some(existing), &[], "ghp_secret").unwrap();
        assert!(out.contains("# header"));
        assert!(out.contains("github_token = \"ghp_secret\""));
        assert!(!out.contains("widgets"));
        assert!(!out.contains("gadgets"));
        let cfg: Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.github_token, "ghp_secret");
        assert!(cfg.repos.is_empty());
    }
}
