use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TaskStatus {
    NotStarted,
    InProgress,
    Blocked,
    Done,
    NotDoing,
}

impl TaskStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::NotStarted => "Not Started",
            Self::InProgress => "In Progress",
            Self::Blocked => "Blocked",
            Self::Done => "Done",
            Self::NotDoing => "Not Doing",
        }
    }

    pub fn all() -> &'static [TaskStatus] {
        &[
            Self::NotStarted,
            Self::InProgress,
            Self::Blocked,
            Self::Done,
            Self::NotDoing,
        ]
    }

    /// Advances to the next status in a fixed cycle, wrapping back to `NotStarted`.
    pub fn cycle(&self) -> TaskStatus {
        match self {
            Self::NotStarted => Self::InProgress,
            Self::InProgress => Self::Blocked,
            Self::Blocked => Self::Done,
            Self::Done => Self::NotDoing,
            Self::NotDoing => Self::NotStarted,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::NotDoing)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Annotation {
    pub text: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub title: String,
    pub status: TaskStatus,
    pub labels: Vec<String>,
    pub annotations: Vec<Annotation>,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn tasks_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ruminant")
        .join("tasks.json")
}

pub fn load() -> Vec<Task> {
    let path = tasks_path();
    let json = match std::fs::read_to_string(path) {
        Ok(j) => j,
        Err(_) => return vec![],
    };
    serde_json::from_str(&json).unwrap_or_default()
}

pub fn save(tasks: &[Task]) -> Result<()> {
    let path = tasks_path();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&path, serde_json::to_string(tasks)?)?;
    Ok(())
}
