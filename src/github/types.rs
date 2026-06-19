#![allow(dead_code)]
use serde::{Deserialize, Serialize};

/// Summary of an issue's sub-issues (from the GitHub Sub-Issues API, GA 2024).
/// Defaults to zero when the field is absent (e.g. for repos without sub-issues).
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct SubIssuesSummary {
    pub total: u64,
    pub completed: u64,
    pub percent_completed: u64,
}

/// A repository the authenticated user has access to, from `GET /user/repos`.
/// Only the fields the picker needs are deserialized.
#[derive(Debug, Clone, Deserialize)]
pub struct AccessibleRepo {
    pub name: String,
    pub full_name: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub archived: bool,
    pub owner: RepoOwner,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RepoOwner {
    /// Org or user login — the grouping key in the picker.
    pub login: String,
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub body: Option<String>,
    pub state: String,
    pub labels: Vec<Label>,
    pub user: User,
    pub created_at: String,
    pub updated_at: String,
    pub comments: u64,
    pub html_url: String,
    pub assignees: Vec<User>,
    pub pull_request: Option<serde_json::Value>,
    /// GraphQL node ID — needed to add the issue to a GitHub Project v2.
    #[serde(default)]
    pub node_id: String,
    /// How many sub-issues this issue has (0 if none or field absent).
    #[serde(default)]
    pub sub_issues_summary: SubIssuesSummary,
}

impl Issue {
    pub fn is_pr(&self) -> bool {
        self.pull_request.is_some()
    }

    pub fn short_date(ts: &str) -> &str {
        ts.get(..10).unwrap_or(ts)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Label {
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct User {
    pub login: String,
}

/// A single PR review submission (GET /pulls/{n}/reviews). `state` is one of
/// APPROVED, CHANGES_REQUESTED, COMMENTED, DISMISSED, PENDING.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PrReview {
    pub user: User,
    pub state: String,
    pub submitted_at: Option<String>,
}

/// A single line/range comment on a PR diff (GET/POST /pulls/{n}/comments).
/// `line`/`original_line` and `side` locate it in the current (or last-known)
/// diff; `start_line`/`start_side` are present only for multi-line comments.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PrReviewComment {
    pub id: u64,
    pub user: User,
    pub body: String,
    pub path: String,
    pub line: Option<u32>,
    pub original_line: Option<u32>,
    pub start_line: Option<u32>,
    pub side: Option<String>,
    pub start_side: Option<String>,
    pub in_reply_to_id: Option<u64>,
    pub created_at: String,
}

/// One inline comment in a `POST /pulls/{n}/reviews` request body. Mirrors
/// `app::PendingReviewComment` minus its UI-only display-position fields.
#[derive(Debug, Clone, Serialize)]
pub struct ReviewCommentInput {
    pub path: String,
    pub line: u32,
    pub side: String,
    pub start_line: Option<u32>,
    pub start_side: Option<String>,
    pub body: String,
}

/// One check run from the Checks API (GET /commits/{sha}/check-runs). `status`
/// is queued|in_progress|completed; `conclusion` is only set once completed.
#[derive(Debug, Clone, Deserialize)]
pub struct CheckRun {
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
}

/// One legacy commit status (GET /commits/{sha}/status). `state` is
/// success|pending|failure|error.
#[derive(Debug, Clone, Deserialize)]
pub struct CommitStatus {
    pub context: String,
    pub state: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Comment {
    pub id: u64,
    pub user: User,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub enum TimelineEventKind {
    Comment { id: u64, body: String },
    CrossReferenced { number: u64, title: String, is_pr: bool },
    Connected { number: u64, title: String },
    Closed,
    Reopened,
    Merged,
    Assigned { to: String },
    Unassigned { from: String },
    Labeled { name: String, color: String },
    Unlabeled { name: String },
    /// A PR review submission (approved / changes-requested / commented).
    Reviewed { state: String, body: String },
    /// A review was requested from a user or team.
    ReviewRequested { reviewer: String },
}

#[derive(Debug, Clone)]
pub struct TimelineEvent {
    pub kind: TimelineEventKind,
    pub actor: String,
    pub created_at: String,
}

impl TimelineEvent {
    pub fn from_comment(c: Comment) -> Self {
        TimelineEvent {
            kind: TimelineEventKind::Comment { id: c.id, body: c.body },
            actor: c.user.login,
            created_at: c.created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProjectFieldType {
    Text,
    SingleSelect,
    Number,
    Date,
    Iteration,
}

#[derive(Debug, Clone)]
pub struct ProjectFieldOption {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct ProjectField {
    pub name: String,
    pub value: String,
    pub field_id: String,
    pub field_type: ProjectFieldType,
    pub options: Vec<ProjectFieldOption>,
    pub current_option_id: Option<String>,
    pub item_id: String,
    pub project_id: String,
}

#[derive(Debug, Clone)]
pub struct IssueTemplate {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct CreateIssueRequest {
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CreateCommentRequest {
    pub body: String,
}
