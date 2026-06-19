use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::widgets::ListState;
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;
use tui_textarea::TextArea;

use crate::cache;
use crate::config::RepoConfig;
use crate::diff_notes::{self, DiffNote};
use crate::github::types::*;
use crate::github::GitHubClient;
use crate::tasks::{self, Annotation, Task, TaskStatus};

pub const PAGE_JUMP: usize = 20;

/// Maximum content width (characters) for word-wrapping body text and comments.
pub const BODY_WRAP_WIDTH: usize = 78;

/// Word-wrap `text` so no line exceeds `max_width` characters.
/// Preserves blank lines (paragraph breaks). Each original line is wrapped
/// independently so intentional line breaks in code/lists are kept.
pub fn word_wrap(text: &str, max_width: usize) -> Vec<String> {
    let mut result = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            result.push(String::new());
            continue;
        }
        let indent_len = line.len() - line.trim_start().len();
        let indent = &line[..indent_len];
        let mut current = String::new();
        for word in line[indent_len..].split_whitespace() {
            if current.is_empty() {
                current.push_str(indent);
            } else if current.len() + 1 + word.len() <= max_width {
                current.push(' ');
                current.push_str(word);
                continue;
            } else {
                result.push(std::mem::take(&mut current));
                current.push_str(indent);
            }
            // A single word longer than max_width can't be wrapped on a word
            // boundary; hard-break it so the line count we compute (used for
            // scroll bounds) matches what the terminal actually renders —
            // ratatui's Paragraph wrap would otherwise split it for us, behind
            // our back, desyncing total_lines from the visible content.
            let mut rest = word;
            while current.len() + rest.len() > max_width && max_width > current.len() {
                let avail = max_width - current.len();
                let mut split = avail.min(rest.len());
                while split > 0 && !rest.is_char_boundary(split) {
                    split -= 1;
                }
                if split == 0 {
                    break;
                }
                let (chunk, remainder) = rest.split_at(split);
                current.push_str(chunk);
                result.push(std::mem::take(&mut current));
                rest = remainder;
            }
            current.push_str(rest);
        }
        if !current.is_empty() {
            result.push(current);
        }
    }
    if result.is_empty() {
        result.push(String::new());
    }
    result
}

/// Wrap width for a section indented by `indent` spaces at render time, given
/// the actual viewport width. Capped at `BODY_WRAP_WIDTH` for readability on
/// wide terminals, but never wider than what the viewport can actually show —
/// otherwise ratatui's own line wrapping kicks in at render time and produces
/// more visual rows than `compute_layout` counted, desyncing scroll bounds.
pub fn wrap_width(view_width: u16, indent: usize) -> usize {
    (view_width as usize).saturating_sub(indent).clamp(10, BODY_WRAP_WIDTH)
}

/// Strips HTML comment blocks (`<!-- ... -->`, possibly spanning multiple
/// lines) from a description body before display. GitHub hides these when
/// rendering markdown — they're typically template boilerplate like
/// "describe your changes here" — but we render the raw body text, so we
/// have to hide them ourselves. An unterminated `<!--` drops everything
/// after it. Also collapses the runs of blank lines that stripping a
/// comment block typically leaves behind, down to a single blank line —
/// both `compute_layout` and `build_issue_document` call this same
/// function, so they can't disagree on the resulting line count.
pub fn strip_html_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        match rest.find("<!--") {
            None => {
                out.push_str(rest);
                break;
            }
            Some(start) => {
                out.push_str(&rest[..start]);
                match rest[start..].find("-->") {
                    Some(end_rel) => rest = &rest[start + end_rel + 3..],
                    None => break,
                }
            }
        }
    }
    collapse_blank_lines(&out)
}

/// Collapses runs of 2+ consecutive blank (whitespace-only) lines down to a
/// single blank line.
fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_blank = false;
    let mut first = true;
    for line in text.lines() {
        let blank = line.trim().is_empty();
        if blank && prev_blank {
            continue;
        }
        if !first {
            out.push('\n');
        }
        out.push_str(line);
        first = false;
        prev_blank = blank;
    }
    out
}

/// Greedily packs items of known display width onto as few lines as possible
/// without exceeding `max_width`, with `prefix_width` consumed up front (the
/// label like `"Labels:     "` on the first line only — continuation lines
/// are assumed to be indented by the caller to the same width). A single item
/// wider than `max_width` on its own still gets its own line. Returns the
/// item indices belonging to each output line.
///
/// Shared by `compute_layout` (which only needs `.len()` of the result) and
/// the renderer (which groups items identically when building spans), so a
/// metadata line with many assignees/labels/reviews/checks can never
/// silently wrap into more visual rows than `compute_layout` counted — the
/// same class of bug fixed for body text by `word_wrap`/`wrap_width` above.
pub fn pack_metadata_items(prefix_width: usize, item_widths: &[usize], max_width: usize) -> Vec<Vec<usize>> {
    let mut lines: Vec<Vec<usize>> = vec![];
    let mut current: Vec<usize> = vec![];
    let mut current_width = prefix_width;
    for (idx, &w) in item_widths.iter().enumerate() {
        if !current.is_empty() && current_width + w > max_width {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current_width += w;
        current.push(idx);
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Extra blank lines appended to the end of the issue/PR detail document.
/// Acts as a safety margin: if any line ever silently wraps into more visual
/// rows than `compute_layout` counted (e.g. an edge case we haven't wrapped
/// explicitly), this padding still lets the user scroll the true last line
/// of content into view instead of getting stuck just short of it.
pub const DETAIL_BOTTOM_PADDING: u16 = 32;

/// Vim's `scrolloff`: how many lines of margin to try to keep visible above
/// and below the cursor. Without this, scrolling only kicks in once the
/// cursor reaches the very top/bottom row of the viewport; with it, the
/// view starts scrolling `SCROLL_MARGIN` lines early so the cursor never
/// sits flush against an edge. Shared by the issue/PR detail views
/// (`App::scroll_to_cursor`) and the PR diff view (`App::scroll_to_pr_diff_cursor`).
pub const SCROLL_MARGIN: u16 = 10;

/// Adjusts `scroll` so `cursor` stays at least `SCROLL_MARGIN` lines away
/// from the top/bottom edge of a `height`-row viewport, clamping the margin
/// down for viewports too short to fit it twice. Returns `scroll` unchanged
/// if the cursor is already comfortably within it.
fn clamp_scroll_for_cursor(cursor: u16, scroll: u16, height: u16) -> u16 {
    let height = height.max(1);
    let margin = SCROLL_MARGIN.min(height.saturating_sub(1) / 2);
    if cursor < scroll + margin {
        cursor.saturating_sub(margin)
    } else if cursor + margin + 1 > scroll + height {
        (cursor + margin + 1).saturating_sub(height)
    } else {
        scroll
    }
}

/// One file's entry in a PR diff: where it starts in the rendered diff lines
/// (so the file panel can jump the scroll position there) and its +/- counts.
#[derive(Debug, Clone)]
pub struct DiffFileEntry {
    pub path: String,
    pub line_start: u16,
    pub additions: u32,
    pub deletions: u32,
}

/// Returns just the diff lines belonging to file `idx` (from its `diff --git`
/// line up to the next file's, or end of diff for the last file). Shared by
/// line-counting and rendering so they always agree on the slice boundaries.
pub fn pr_diff_file_lines<'a>(diff: &'a str, files: &[DiffFileEntry], idx: usize) -> Vec<&'a str> {
    let all: Vec<&str> = diff.lines().collect();
    if files.is_empty() {
        return all;
    }
    let idx = idx.min(files.len() - 1);
    let start = (files[idx].line_start as usize).min(all.len());
    let end = files
        .get(idx + 1)
        .map(|f| f.line_start as usize)
        .unwrap_or(all.len())
        .max(start);
    all[start..end].to_vec()
}

/// Parses a unified diff into one entry per file, in document order. `line_start`
/// is the 0-based index of that file's `diff --git` line among `diff.lines()` —
/// the same indexing `pr_diff_file_lines` slices with, so it can be used directly
/// as a slice boundary.
pub fn compute_pr_diff_files(diff: &str) -> Vec<DiffFileEntry> {
    let mut files: Vec<DiffFileEntry> = vec![];
    for (i, line) in diff.lines().enumerate() {
        let i = i as u16;
        if line.starts_with("diff --git ") {
            let path = line.rsplit(" b/").next().unwrap_or("").to_string();
            files.push(DiffFileEntry { path, line_start: i, additions: 0, deletions: 0 });
        } else if let Some(f) = files.last_mut() {
            if line.starts_with("+++ b/") {
                f.path = line.trim_start_matches("+++ b/").to_string();
            } else if line.starts_with('+') && !line.starts_with("+++") {
                f.additions += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                f.deletions += 1;
            }
        }
    }
    files
}

/// Where one diff line falls in the old/new file, if at all. `None` for
/// structural lines (`diff --git`, `index`, `+++`, `---`, `@@`) that can't be
/// commented on.
#[derive(Debug, Clone, Copy)]
pub struct DiffLinePos {
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
}

/// Walks one file's diff lines, parsing `@@ -old_start,old_count +new_start,new_count @@`
/// hunk headers and tracking running old/new line counters to assign each line
/// its position. Lines outside any hunk (file headers) get `None`.
pub fn compute_diff_line_positions(lines: &[&str]) -> Vec<Option<DiffLinePos>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut old_line = 0u32;
    let mut new_line = 0u32;
    let mut in_hunk = false;
    for line in lines {
        if line.starts_with("@@") {
            in_hunk = true;
            // "@@ -old_start,old_count +new_start,new_count @@ optional context" —
            // only the 2nd/3rd whitespace-separated tokens are the ranges; the
            // optional trailing context (e.g. a function signature) can itself
            // contain a `-` token (like `->`), so it must NOT be scanned for one.
            let mut parts = line.split_whitespace().skip(1);
            let old_start = parts
                .next()
                .and_then(|p| p.strip_prefix('-'))
                .and_then(|p| p.split(',').next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let new_start = parts
                .next()
                .and_then(|p| p.strip_prefix('+'))
                .and_then(|p| p.split(',').next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            old_line = old_start;
            new_line = new_start;
            out.push(None);
            continue;
        }
        if !in_hunk || line.starts_with("diff --git ") || line.starts_with("index ")
            || line.starts_with("+++ ") || line.starts_with("--- ")
        {
            out.push(None);
            continue;
        }
        if line.starts_with('+') {
            out.push(Some(DiffLinePos { old_line: None, new_line: Some(new_line) }));
            new_line += 1;
        } else if line.starts_with('-') {
            out.push(Some(DiffLinePos { old_line: Some(old_line), new_line: None }));
            old_line += 1;
        } else {
            out.push(Some(DiffLinePos { old_line: Some(old_line), new_line: Some(new_line) }));
            old_line += 1;
            new_line += 1;
        }
    }
    out
}

/// A review comment queued locally, not yet submitted to GitHub. `display_start`/
/// `display_end` are source-line indices within the current file's diff slice,
/// used to place it inline and to find it again for deletion.
#[derive(Debug, Clone)]
pub struct PendingReviewComment {
    pub path: String,
    pub line: u32,
    pub side: String,
    pub start_line: Option<u32>,
    pub start_side: Option<String>,
    pub body: String,
    pub display_start: u16,
    pub display_end: u16,
}

impl From<&PendingReviewComment> for ReviewCommentInput {
    fn from(c: &PendingReviewComment) -> Self {
        ReviewCommentInput {
            path: c.path.clone(),
            line: c.line,
            side: c.side.clone(),
            start_line: c.start_line,
            start_side: c.start_side.clone(),
            body: c.body.clone(),
        }
    }
}

/// One row in the diff pane's rendered document: a real diff line, or a
/// trailing blank padding line (see `DETAIL_BOTTOM_PADDING`). Comment threads
/// are no longer inlined here — they're shown in the side panel instead, see
/// `App::pr_diff_comments_by_line`. Built once per render by `App::pr_diff_rows`,
/// the single source of truth shared by cursor/scroll math (app.rs) and
/// styling (ui/pr_diff.rs).
#[derive(Debug, Clone)]
pub enum PrDiffRow {
    Source(u16),
    Blank,
}

/// One comment attached to a diff line, for the side panel — either an
/// existing (posted) review comment or one queued locally and not yet
/// submitted.
pub enum PrDiffCommentEntry<'a> {
    Existing(&'a PrReviewComment),
    Pending(&'a PendingReviewComment),
    /// Carries its index into `App::diff_notes` alongside the borrow, so the
    /// Comments panel can jump straight to editing it without re-deriving
    /// which note was selected.
    Note(usize, &'a DiffNote),
}

/// Which overlay (if any) is active over the PR diff view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PrDiffOverlay {
    None,
    Comment,
    Review,
    Note,
    /// Browses every local note for the current PR (line-anchored and
    /// general), across all files.
    AllNotes,
}

/// Which pane has keyboard focus in the PR diff view. `Tab` cycles
/// Diff → Files → Comments → Diff (skipping `Files` when there's only one
/// file, since that panel isn't rendered in that case).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PrDiffFocus {
    Diff,
    Files,
    Comments,
}

/// Per-reviewer approval state, deduped to each reviewer's most recent review.
#[derive(Debug, Default)]
pub struct ReviewSummary {
    pub approved: Vec<String>,
    pub changes_requested: Vec<String>,
    pub commented: Vec<String>,
}

/// Collapses a PR's review history down to one entry per reviewer (their latest
/// non-pending review), grouped by state. Returns `None` if there's nothing to show.
pub fn summarize_reviews(reviews: &[PrReview]) -> Option<ReviewSummary> {
    if reviews.is_empty() {
        return None;
    }
    let mut latest: HashMap<String, String> = HashMap::new();
    for r in reviews {
        if r.state == "PENDING" {
            continue;
        }
        latest.insert(r.user.login.clone(), r.state.clone());
    }
    if latest.is_empty() {
        return None;
    }
    let mut summary = ReviewSummary::default();
    for (login, state) in latest {
        match state.as_str() {
            "APPROVED" => summary.approved.push(login),
            "CHANGES_REQUESTED" => summary.changes_requested.push(login),
            _ => summary.commented.push(login),
        }
    }
    summary.approved.sort();
    summary.changes_requested.sort();
    summary.commented.sort();
    Some(summary)
}

/// Collapsed status of one CI check or commit status.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CheckState {
    Success,
    Pending,
    Failure,
}

/// Maps a Checks API run's `status`/`conclusion` to a `CheckState`.
pub fn check_run_state(status: &str, conclusion: Option<&str>) -> CheckState {
    if status != "completed" {
        return CheckState::Pending;
    }
    match conclusion.unwrap_or("") {
        "success" | "neutral" | "skipped" => CheckState::Success,
        _ => CheckState::Failure,
    }
}

/// Maps a legacy commit status's `state` to a `CheckState`.
pub fn commit_status_state(state: &str) -> CheckState {
    match state {
        "success" => CheckState::Success,
        "pending" => CheckState::Pending,
        _ => CheckState::Failure,
    }
}

/// One CI result, merged from either the Checks API or the legacy Status API.
#[derive(Debug, Clone)]
pub struct PrCheckItem {
    pub name: String,
    pub state: CheckState,
}

/// Counts of CI results across both APIs. Lists failing check names (actionable)
/// rather than just a count.
#[derive(Debug, Default)]
pub struct CheckSummary {
    pub success: u32,
    pub pending: u32,
    pub failing: Vec<String>,
}

/// Collapses a PR's merged CI results into pass/pending/fail counts. Returns
/// `None` if there's nothing to show.
pub fn summarize_checks(checks: &[PrCheckItem]) -> Option<CheckSummary> {
    if checks.is_empty() {
        return None;
    }
    let mut summary = CheckSummary::default();
    for c in checks {
        match c.state {
            CheckState::Success => summary.success += 1,
            CheckState::Pending => summary.pending += 1,
            CheckState::Failure => summary.failing.push(c.name.clone()),
        }
    }
    summary.failing.sort();
    Some(summary)
}

/// Exact per-item display text for the "Reviews:" metadata line, in the same
/// order it's rendered (approved, then changes requested, then commented).
/// Shared by `compute_layout` (widths only) and the renderer (text + a
/// per-range color derived from `summary.approved.len()` etc.) so a PR with
/// many reviewers can't desync line counting from rendering.
pub fn review_summary_item_texts(summary: &ReviewSummary) -> Vec<String> {
    let mut items = vec![];
    for login in &summary.approved {
        items.push(format!("✓ {}  ", login));
    }
    for login in &summary.changes_requested {
        items.push(format!("✗ {}  ", login));
    }
    for login in &summary.commented {
        items.push(format!("💬 {}  ", login));
    }
    items
}

/// Exact per-item display text for the "Checks:" metadata line (success
/// count, pending count, then one item per failing check). Same sharing
/// rationale as `review_summary_item_texts` — a PR with many failing checks
/// can't desync line counting from rendering.
pub fn check_summary_item_texts(summary: &CheckSummary) -> Vec<String> {
    let mut items = vec![];
    if summary.success > 0 {
        items.push(format!("✓ {} passed  ", summary.success));
    }
    if summary.pending > 0 {
        items.push(format!("⏳ {} pending  ", summary.pending));
    }
    for name in &summary.failing {
        items.push(format!("✗ {}  ", name));
    }
    items
}

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub enum Screen {
    Work,
    IssueList,
    IssueDetail,
    PrDetail,
    TemplateSelect,
    CreateIssue,
    // These are kept for potential direct access but IssueDetail now uses overlays instead.
    EditIssue,
    AddComment,
    ThreadView,
    PrDiffView,
    TaskDetail,
}

/// Which tab is active on the home screen.
#[derive(Debug, Clone, PartialEq)]
pub enum HomeTab {
    Work,
    Repos,
}

/// Which tab is active in the issue list screen.
#[derive(Debug, Clone, PartialEq)]
pub enum IssueListTab {
    Issues,
    Discussion,
    PullRequests,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputMode {
    Normal,
    Insert,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CreateFocus {
    Title,
    Body,
    Labels,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EditFocus {
    Title,
    Body,
}

/// Which inline overlay is active in the issue detail view.
#[derive(Debug, Clone, PartialEq)]
pub enum DetailOverlay {
    None,
    Title,
    Body,
    Field,    // uses detail_field_idx + field_edit_input / field_option_state
    Comment,  // uses comment_input
}

pub enum RefreshUpdate {
    Progress { fetched: usize, state: String, page: u64 },
    Done { owner: String, repo: String, issues: Vec<Issue> },
    Error(String),
}

pub enum DiscRefreshUpdate {
    Done(Vec<Issue>),
    Error(String),
}

/// Result of the background fetch of all repositories the user can access.
pub enum RepoPickerUpdate {
    Done(Vec<AccessibleRepo>),
    Error(String),
}

/// A row in the repo picker list: either an organisation header or a repo
/// (carrying its index into `repo_picker_filtered`). Headers are skipped during
/// selection navigation.
pub enum PickerRow {
    Header(String),
    Repo(usize),
}

/// View/filter modes for the issue list.
#[derive(Debug, Clone, PartialEq)]
pub enum IssueFilterMode {
    Open,
    Closed,
    AssignedToMe,
    GroupedByAssignee,
    TreeView,
}

impl IssueFilterMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Closed => "Closed",
            Self::AssignedToMe => "Assigned to me",
            Self::GroupedByAssignee => "Group by assignee",
            Self::TreeView => "Hierarchical",
        }
    }
    pub fn all() -> &'static [IssueFilterMode] {
        &[Self::Open, Self::Closed, Self::AssignedToMe, Self::GroupedByAssignee, Self::TreeView]
    }
}

/// Background update from a sub-issues tree-load task.
pub enum TreeLoadUpdate {
    Done(HashMap<u64, Vec<u64>>),  // parent issue number → child issue numbers
}

/// A single row in the hierarchical tree list view.
pub struct TreeRow {
    pub issue_idx: usize,
    pub depth: u8,
    pub is_last_child: bool,
    /// For each ancestor level 1..depth, whether that ancestor continues (has siblings after it).
    /// Used to draw "│" vs " " continuation lines.
    pub parent_continues: Vec<bool>,
    pub has_children: bool,
}

/// A row in the grouped-by-assignee list view — either an assignee header or an issue.
pub enum GroupedListRow {
    AssigneeHeader(String),
    Issue(usize),  // index into App::issues
}

/// A GitHub issue assigned to the current user, pooled from a repo's local
/// cache for display in the Work tab. `repo_idx` records which `App::repos`
/// entry it came from so opening it can set `selected_repo` correctly.
pub struct AssignedIssueRef {
    pub repo_idx: usize,
    pub issue: Issue,
}

/// A row in the Work tab's list (Today section + grouped completed-task history).
pub enum WorkListRow {
    SectionHeader(String),
    AssignedIssue(usize),  // index into App::work_assigned_issues
    Task(usize),           // index into App::tasks — incomplete/in-progress
    CompletedTask(usize),  // index into App::tasks — terminal status
}

/// Which inline overlay is active in the task detail view.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskDetailOverlay {
    None,
    Title,
    Labels,
    Status,
    Annotation,
}

/// A row in the task detail view's list.
pub enum TaskDetailRow {
    Title,
    Status,
    Labels,
    AnnotationsHeader,
    Annotation(usize),
}

/// Modals that float over the issue list.
#[derive(Debug, Clone, PartialEq)]
pub enum IssueListModal {
    None,
    CloseWithComment,   // uses close_comment TextArea; issue number in close_issue_number
    FilterMode,         // uses filter_modal_state ListState
    AssigneeEdit,       // uses assignee_modal_state + assignee_modal_selected
}

/// Saved state for one level of issue detail navigation.
/// Pushed when drilling into a sub-issue; popped on back.
pub struct DetailSnapshot {
    pub issue: Issue,
    pub timeline: Vec<TimelineEvent>,
    pub project_fields: Vec<ProjectField>,
    pub sub_issues: Vec<Issue>,
    pub sub_issue_children: HashMap<u64, Vec<u64>>,
    pub pr_reviews: Vec<PrReview>,
    pub pr_head_sha: String,
    pub pr_node_id: String,
    pub pr_checks: Vec<PrCheckItem>,
    pub detail_scroll: u16,
    pub detail_cursor: u16,
    pub detail_layout: DocLayout,
}

/// A single row in the sub-issues tree rendered inside the issue detail view.
#[allow(dead_code)]
pub struct SubIssueRow {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub depth: u8,
    pub is_last_child: bool,
    pub parent_continues: Vec<bool>,
    pub has_children: bool,
}

/// Result sent back from the background sub-issues load task.
#[allow(dead_code)]
pub enum SubIssuesUpdate {
    Done { issues: Vec<Issue>, children: HashMap<u64, Vec<u64>> },
    Error(String),
}

/// Maps document line numbers to editable sections.
#[derive(Debug, Clone, Default)]
pub struct DocLayout {
    pub title_line: u16,
    pub field_lines: Vec<u16>,
    pub body_start: u16,
    pub body_end: u16,
    pub sub_issue_lines: Vec<u16>,
    /// Index of the last line of real content, *before* `DETAIL_BOTTOM_PADDING`
    /// is appended. `total_lines - 1` is the last line of the document
    /// including that padding — `content_end` is what "scroll to the bottom"
    /// should actually target; see `App::jump_detail_cursor_to_bottom`.
    pub content_end: u16,
    pub total_lines: u16,
}

#[derive(Debug, Clone)]
pub enum DocSection {
    Title,
    Field(usize),
    Body,
    SubIssue(usize),
    Other,
}

impl DocLayout {
    pub fn section_at(&self, line: u16) -> DocSection {
        if line == self.title_line {
            return DocSection::Title;
        }
        for (i, &fl) in self.field_lines.iter().enumerate() {
            if line == fl {
                return DocSection::Field(i);
            }
        }
        if self.body_start <= self.body_end
            && line >= self.body_start
            && line <= self.body_end
        {
            return DocSection::Body;
        }
        for (i, &sl) in self.sub_issue_lines.iter().enumerate() {
            if line == sl {
                return DocSection::SubIssue(i);
            }
        }
        DocSection::Other
    }
}

pub struct App {
    pub screen: Screen,
    pub should_quit: bool,
    pub input_mode: InputMode,
    pub show_help: bool,

    pub repos: Vec<RepoConfig>,
    pub selected_repo: usize,
    pub repo_list_state: ListState,

    pub issues: Vec<Issue>,
    pub issue_list_state: ListState,
    pub issue_state: String,
    pub search_query: String,
    pub search_active: bool,

    pub issue_list_tab: IssueListTab,

    // Discussion tab
    pub discussion_items: Vec<Issue>,
    pub discussion_list_state: ListState,
    pub disc_loading: bool,
    pub disc_refresh_rx: Option<mpsc::Receiver<DiscRefreshUpdate>>,

    // Pull Requests tab
    pub pull_requests: Vec<Issue>,
    pub pr_list_state: ListState,
    pub pr_loading: bool,
    pub pr_show_closed: bool,
    pub pr_refresh_rx: Option<mpsc::Receiver<DiscRefreshUpdate>>,

    // Thread view
    pub thread_timeline: Vec<TimelineEvent>,
    pub thread_scroll: u16,
    pub thread_view_height: u16,
    pub thread_reply: TextArea<'static>,
    pub thread_reply_focus: bool,
    pub thread_reply_insert: bool,

    // PR diff view
    pub pr_diff: String,
    pub pr_diff_scroll: u16,
    pub pr_diff_view_height: u16,
    pub pr_diff_files: Vec<DiffFileEntry>,
    pub pr_diff_file_state: ListState,
    pub pr_diff_focus: PrDiffFocus,
    /// Selection index into whichever entries `pr_diff_comments_by_line`
    /// returns for `pr_diff_cursor`, used only while `pr_diff_focus ==
    /// Comments`. Reset to 0 whenever the cursor moves or the panel gains
    /// focus, since the entry list itself can change line-to-line.
    pub pr_comment_panel_state: ListState,
    /// Accumulates `[`/`]` keystrokes while matching a `[[q` or `]]q` prefix.
    pub pr_diff_key_buffer: String,

    // PR diff view — line/range review comments
    pub pr_head_sha: String,
    pub pr_review_comments: Vec<PrReviewComment>,
    pub pr_diff_for_number: Option<u64>,
    pub pr_diff_cursor: u16,
    pub pr_diff_line_positions: Vec<Option<DiffLinePos>>,
    pub pr_diff_visual_anchor: Option<u16>,
    pub pr_pending_comments: Vec<PendingReviewComment>,
    pub pr_diff_overlay: PrDiffOverlay,
    pub pr_comment_input: TextArea<'static>,
    pub pr_comment_insert: bool,
    pub pr_comment_target: Option<(u16, u16)>,
    /// Local, non-review annotations on diff lines — never sent to GitHub.
    /// Loaded once at startup and filtered to the current PR on demand.
    pub diff_notes: Vec<DiffNote>,
    pub pr_note_input: TextArea<'static>,
    pub pr_note_insert: bool,
    pub pr_note_target: Option<(u16, u16)>,
    /// Index into `diff_notes` of the note being edited via the Comments
    /// panel, if any. `None` means the Note overlay is creating a new note
    /// (the normal `a` flow) rather than editing an existing one.
    pub pr_note_editing: Option<usize>,
    /// Set by `A` to mark the in-progress Note overlay as a general PR-level
    /// note (no `pr_note_target`) rather than a line-anchored one.
    pub pr_note_is_general: bool,
    /// Selection index into `App::pr_diff_all_note_indices()`, used by the
    /// `AllNotes` overlay.
    pub pr_notes_browser_state: ListState,
    pub pr_review_body: TextArea<'static>,
    pub pr_review_body_focused: bool,
    pub pr_review_body_insert: bool,
    pub pr_review_event_state: ListState,
    pub pr_viewed_files: HashMap<String, bool>,

    // PR detail — CI status
    pub pr_node_id: String,
    pub pr_checks: Vec<PrCheckItem>,

    pub current_issue: Option<Issue>,
    pub timeline: Vec<TimelineEvent>,
    pub project_fields: Vec<ProjectField>,
    pub pr_reviews: Vec<PrReview>,

    // Detail view state
    pub detail_scroll: u16,
    pub detail_cursor: u16,
    pub detail_view_height: u16,
    /// Wrapping width available for body text in the detail document — the
    /// actual terminal content width, kept in sync each tick. `compute_layout`
    /// and `build_issue_document` must both wrap against this (not a fixed
    /// constant) or their line counts diverge from what's actually rendered.
    pub detail_view_width: u16,
    pub detail_layout: DocLayout,
    pub detail_overlay: DetailOverlay,
    pub detail_overlay_insert: bool,
    pub detail_field_idx: usize,
    pub normal_pending: Option<char>,

    pub templates: Vec<IssueTemplate>,
    pub template_list_state: ListState,
    pub create_focus: CreateFocus,
    pub create_title: TextArea<'static>,
    pub create_body: TextArea<'static>,
    pub create_labels: TextArea<'static>,

    pub edit_focus: EditFocus,
    pub edit_title: TextArea<'static>,
    pub edit_body: TextArea<'static>,

    pub field_edit_input: TextArea<'static>,
    pub field_option_state: ListState,

    pub comment_input: TextArea<'static>,

    // Issue-list modals
    pub issue_list_modal: IssueListModal,
    pub close_comment: TextArea<'static>,
    pub close_comment_insert: bool,
    pub close_issue_number: u64,   // which issue the CloseWithComment modal targets
    pub filter_modal_state: ListState,
    pub filter_mode: IssueFilterMode,
    pub current_user: Option<String>,

    // Assignee edit modal
    pub repo_assignees: Vec<String>,         // cached eligible assignees for the current repo
    pub assignee_modal_state: ListState,
    pub assignee_modal_selected: HashSet<String>,
    pub assignee_editing_number: u64,
    /// Cached project node ID so we don't look it up on every issue creation.
    pub project_node_id: Option<String>,

    pub loading: bool,
    pub status: Option<String>,
    pub error: Option<String>,

    pub refresh_rx: Option<mpsc::Receiver<RefreshUpdate>>,

    // Tree view (hierarchical sub-issues)
    pub issue_children: HashMap<u64, Vec<u64>>,  // parent number → child numbers
    pub tree_loading: bool,
    pub tree_loaded: bool,   // true once a load has completed (even if result is empty)
    pub tree_rx: Option<mpsc::Receiver<TreeLoadUpdate>>,

    // Sub-issues tree in the issue detail view
    pub sub_issues: Vec<Issue>,
    pub sub_issue_children: HashMap<u64, Vec<u64>>,
    pub sub_issues_loading: bool,
    pub sub_issues_rx: Option<mpsc::Receiver<SubIssuesUpdate>>,

    // Navigation stack: previous issue detail states when drilling into sub-issues
    pub detail_history: Vec<DetailSnapshot>,

    // Work tab (home screen)
    pub home_tab: HomeTab,
    pub tasks: Vec<Task>,
    pub work_assigned_issues: Vec<AssignedIssueRef>,
    pub work_list_state: ListState,
    pub new_task_active: bool,
    pub new_task_input: TextArea<'static>,

    // Task detail screen
    pub current_task: Option<usize>,
    pub task_detail_state: ListState,
    pub task_detail_overlay: TaskDetailOverlay,
    pub task_detail_overlay_insert: bool,
    pub task_title_edit: TextArea<'static>,
    pub task_labels_edit: TextArea<'static>,
    pub task_annotation_input: TextArea<'static>,
    pub task_status_modal_state: ListState,
    /// Set (to the task's index) while the "delete task?" confirmation
    /// prompt is up — reachable from both the Work tab list and Task Detail.
    pub confirm_delete_task: Option<usize>,

    // Repo picker overlay (add/remove configured repositories)
    /// The GitHub PAT, kept here (separate from the opaque `GitHubClient`) so
    /// `commit_repo_picker` can rewrite config.toml without re-reading the token.
    pub config_token: String,
    pub repo_picker_active: bool,
    pub repo_picker_loading: bool,
    pub repo_picker_rx: Option<mpsc::Receiver<RepoPickerUpdate>>,
    pub repo_picker_all: Vec<AccessibleRepo>,
    pub repo_picker_filtered: Vec<usize>,
    pub repo_picker_selected: HashSet<String>,
    pub repo_picker_query: String,
    pub repo_picker_list_state: ListState,
    pub repo_picker_error: Option<String>,
    /// Distinct owners (orgs + personal) plus a leading "All" entry.
    pub repo_picker_orgs: Vec<String>,
    pub repo_picker_org_idx: usize,

    pub github: GitHubClient,
}

impl App {
    pub fn new(repos: Vec<RepoConfig>, github: GitHubClient, github_token: String) -> Self {
        let mut repo_list_state = ListState::default();
        if !repos.is_empty() {
            repo_list_state.select(Some(0));
        }
        Self {
            screen: Screen::Work,
            should_quit: false,
            input_mode: InputMode::Normal,
            show_help: false,
            repos,
            selected_repo: 0,
            repo_list_state,
            issues: vec![],
            issue_list_state: ListState::default(),
            issue_state: "open".into(),
            search_query: String::new(),
            search_active: false,
            issue_list_tab: IssueListTab::Issues,
            discussion_items: vec![],
            discussion_list_state: ListState::default(),
            disc_loading: false,
            disc_refresh_rx: None,

            pull_requests: vec![],
            pr_list_state: ListState::default(),
            pr_loading: false,
            pr_show_closed: false,
            pr_refresh_rx: None,
            thread_timeline: vec![],
            thread_scroll: 0,
            thread_view_height: 20,
            thread_reply: TextArea::default(),
            thread_reply_focus: false,
            thread_reply_insert: false,
            pr_diff: String::new(),
            pr_diff_scroll: 0,
            pr_diff_view_height: 20,
            pr_diff_files: vec![],
            pr_diff_file_state: ListState::default(),
            pr_diff_focus: PrDiffFocus::Diff,
            pr_comment_panel_state: ListState::default(),
            pr_diff_key_buffer: String::new(),
            pr_head_sha: String::new(),
            pr_review_comments: vec![],
            pr_diff_for_number: None,
            pr_diff_cursor: 0,
            pr_diff_line_positions: vec![],
            pr_diff_visual_anchor: None,
            pr_pending_comments: vec![],
            pr_diff_overlay: PrDiffOverlay::None,
            pr_comment_input: TextArea::default(),
            pr_comment_insert: false,
            pr_comment_target: None,
            diff_notes: diff_notes::load(),
            pr_note_input: TextArea::default(),
            pr_note_insert: false,
            pr_note_target: None,
            pr_note_editing: None,
            pr_note_is_general: false,
            pr_notes_browser_state: ListState::default(),
            pr_review_body: TextArea::default(),
            pr_review_body_focused: false,
            pr_review_body_insert: false,
            pr_review_event_state: ListState::default(),
            pr_viewed_files: HashMap::new(),
            pr_node_id: String::new(),
            pr_checks: vec![],
            current_issue: None,
            timeline: vec![],
            project_fields: vec![],
            pr_reviews: vec![],
            detail_scroll: 0,
            detail_cursor: 0,
            detail_view_height: 20,
            detail_view_width: BODY_WRAP_WIDTH as u16,
            detail_layout: DocLayout::default(),
            detail_overlay: DetailOverlay::None,
            detail_overlay_insert: false,
            detail_field_idx: 0,
            templates: vec![],
            template_list_state: ListState::default(),
            create_focus: CreateFocus::Title,
            create_title: TextArea::default(),
            create_body: TextArea::default(),
            create_labels: TextArea::default(),
            edit_focus: EditFocus::Title,
            edit_title: TextArea::default(),
            edit_body: TextArea::default(),
            field_edit_input: TextArea::default(),
            field_option_state: ListState::default(),
            comment_input: TextArea::default(),
            issue_list_modal: IssueListModal::None,
            close_comment: TextArea::default(),
            close_comment_insert: false,
            close_issue_number: 0,
            filter_modal_state: ListState::default(),
            filter_mode: IssueFilterMode::Open,
            current_user: None,
            project_node_id: None,
            repo_assignees: vec![],
            assignee_modal_state: ListState::default(),
            assignee_modal_selected: HashSet::new(),
            assignee_editing_number: 0,
            normal_pending: None,
            loading: false,
            status: None,
            error: None,
            refresh_rx: None,
            issue_children: HashMap::new(),
            tree_loading: false,
            tree_loaded: false,
            tree_rx: None,
            sub_issues: vec![],
            sub_issue_children: HashMap::new(),
            sub_issues_loading: false,
            sub_issues_rx: None,
            detail_history: vec![],
            home_tab: HomeTab::Repos,
            tasks: vec![],
            work_assigned_issues: vec![],
            work_list_state: ListState::default(),
            new_task_active: false,
            new_task_input: TextArea::default(),
            current_task: None,
            task_detail_state: ListState::default(),
            task_detail_overlay: TaskDetailOverlay::None,
            task_detail_overlay_insert: false,
            task_title_edit: TextArea::default(),
            task_labels_edit: TextArea::default(),
            task_annotation_input: TextArea::default(),
            task_status_modal_state: ListState::default(),
            confirm_delete_task: None,
            config_token: github_token,
            repo_picker_active: false,
            repo_picker_loading: false,
            repo_picker_rx: None,
            repo_picker_all: vec![],
            repo_picker_filtered: vec![],
            repo_picker_selected: HashSet::new(),
            repo_picker_query: String::new(),
            repo_picker_list_state: ListState::default(),
            repo_picker_error: None,
            repo_picker_orgs: vec![],
            repo_picker_org_idx: 0,
            github,
        }
    }

    pub fn current_repo(&self) -> Option<&RepoConfig> {
        self.repos.get(self.selected_repo)
    }

    pub fn displayed_issues(&self) -> Vec<&Issue> {
        let q = self.search_query.to_lowercase();
        let me = self.current_user.as_deref().unwrap_or("");
        self.issues
            .iter()
            .filter(|i| match &self.filter_mode {
                IssueFilterMode::Open
                | IssueFilterMode::GroupedByAssignee
                | IssueFilterMode::TreeView => i.state == "open",
                IssueFilterMode::Closed => i.state == "closed",
                IssueFilterMode::AssignedToMe => {
                    i.state == "open" && i.assignees.iter().any(|a| a.login == me)
                }
            })
            .filter(|i| {
                q.is_empty()
                    || i.title.to_lowercase().contains(&q)
                    || i.number.to_string().contains(&q)
                    || i.labels.iter().any(|l| l.name.to_lowercase().contains(&q))
            })
            .collect()
    }

    /// Flat list of (group_name, issue_indices) rows for the "group by assignee" view.
    /// Groups are sorted alphabetically; "Unassigned" is last.
    /// Issues within each group preserve the existing sort order (newest first).
    pub fn grouped_by_assignee(&self) -> Vec<GroupedListRow> {
        let q = self.search_query.to_lowercase();
        let mut groups: Vec<(String, Vec<usize>)> = vec![];

        for (idx, issue) in self.issues.iter().enumerate() {
            if issue.state != "open" {
                continue;
            }
            if !q.is_empty()
                && !issue.title.to_lowercase().contains(&q)
                && !issue.number.to_string().contains(&q)
                && !issue.labels.iter().any(|l| l.name.to_lowercase().contains(&q))
            {
                continue;
            }
            let name = issue
                .assignees
                .first()
                .map(|u| u.login.clone())
                .unwrap_or_else(|| "Unassigned".to_string());
            if let Some(g) = groups.iter_mut().find(|(n, _)| n == &name) {
                g.1.push(idx);
            } else {
                groups.push((name, vec![idx]));
            }
        }

        groups.sort_by(|(a, _), (b, _)| {
            match (a == "Unassigned", b == "Unassigned") {
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                _ => a.to_lowercase().cmp(&b.to_lowercase()),
            }
        });

        let mut rows = vec![];
        for (name, indices) in groups {
            rows.push(GroupedListRow::AssigneeHeader(name));
            for idx in indices {
                rows.push(GroupedListRow::Issue(idx));
            }
        }
        rows
    }

    /// Reloads local tasks from disk and re-pools "assigned to me" issues from
    /// every configured repo's local issue cache (no network calls — the Work
    /// tab is a view over data already fetched for the per-repo issue lists).
    pub fn refresh_work_data(&mut self) {
        self.tasks = tasks::load();
        let mut pooled: Vec<AssignedIssueRef> = vec![];
        if let Some(me) = &self.current_user {
            for (repo_idx, r) in self.repos.iter().enumerate() {
                if let Some(issues) = cache::load(&r.owner, &r.name) {
                    for issue in issues {
                        if issue.state == "open" && issue.assignees.iter().any(|a| &a.login == me) {
                            pooled.push(AssignedIssueRef { repo_idx, issue });
                        }
                    }
                }
            }
        }
        pooled.sort_by(|a, b| b.issue.updated_at.cmp(&a.issue.updated_at));
        self.work_assigned_issues = pooled;

        if self.work_list_state.selected().is_none() {
            let rows = self.build_work_rows();
            self.work_list_state.select(first_work_row(&rows));
        }
    }

    /// Builds the Work tab's flat row list: a "Today" section (assigned
    /// issues, then incomplete/in-progress tasks) followed by up to 5 days of
    /// completed-task history, grouped by completion date (most recent first).
    pub fn build_work_rows(&self) -> Vec<WorkListRow> {
        let mut rows = vec![WorkListRow::SectionHeader("Today".into())];
        for i in 0..self.work_assigned_issues.len() {
            rows.push(WorkListRow::AssignedIssue(i));
        }

        let mut incomplete: Vec<usize> = self
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.status.is_terminal())
            .map(|(i, _)| i)
            .collect();
        incomplete.sort_by_key(|&i| {
            let prio = match self.tasks[i].status {
                TaskStatus::InProgress => 0,
                TaskStatus::Blocked => 1,
                TaskStatus::NotStarted => 2,
                TaskStatus::Done | TaskStatus::NotDoing => 3,
            };
            (prio, std::cmp::Reverse(self.tasks[i].updated_at.clone()))
        });
        for i in incomplete {
            rows.push(WorkListRow::Task(i));
        }

        let today = today_date_string();
        for offset in 0..5i64 {
            let day = date_offset_string(&today, offset);
            let mut completed: Vec<usize> = self
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    t.status.is_terminal()
                        && t.completed_at.as_deref().map(|c| c.get(..10).unwrap_or(c) == day.as_str()).unwrap_or(false)
                })
                .map(|(i, _)| i)
                .collect();
            if completed.is_empty() {
                continue;
            }
            completed.sort_by(|&a, &b| self.tasks[b].completed_at.cmp(&self.tasks[a].completed_at));
            let label = match offset {
                0 => "Today".to_string(),
                1 => "Yesterday".to_string(),
                _ => day.clone(),
            };
            rows.push(WorkListRow::SectionHeader(label));
            for i in completed {
                rows.push(WorkListRow::CompletedTask(i));
            }
        }

        rows
    }

    /// Returns the currently selected issue from the list view, respecting the filter mode.
    /// Returns `None` when nothing is selected or when a group header is selected.
    pub fn selected_issue_in_list(&self) -> Option<Issue> {
        let i = self.issue_list_state.selected()?;
        match &self.filter_mode {
            IssueFilterMode::GroupedByAssignee => {
                let rows = self.grouped_by_assignee();
                match rows.get(i)? {
                    GroupedListRow::Issue(idx) => self.issues.get(*idx).cloned(),
                    GroupedListRow::AssigneeHeader(_) => None,
                }
            }
            IssueFilterMode::TreeView => {
                let rows = self.build_tree_rows();
                rows.get(i).and_then(|r| self.issues.get(r.issue_idx)).cloned()
            }
            _ => self.displayed_issues().get(i).copied().cloned(),
        }
    }

    /// Select the first visible issue row for the current filter mode.
    fn select_first_visible(&mut self) {
        match &self.filter_mode {
            IssueFilterMode::GroupedByAssignee => {
                let rows = self.grouped_by_assignee();
                self.issue_list_state.select(first_issue_row(&rows));
            }
            IssueFilterMode::TreeView => {
                let rows = self.build_tree_rows();
                self.issue_list_state.select(if rows.is_empty() { None } else { Some(0) });
            }
            _ => {
                let visible = self.displayed_issues().len();
                self.issue_list_state.select(if visible > 0 { Some(0) } else { None });
            }
        }
    }

    /// Builds the flat ordered list of rows for the tree view via DFS.
    /// All issues (open and closed) appear in the tree; children of a parent
    /// include both open and closed regardless of state.
    pub fn build_tree_rows(&self) -> Vec<TreeRow> {
        if !self.tree_loaded {
            return vec![];  // still loading or never triggered
        }
        let all_children: std::collections::HashSet<u64> =
            self.issue_children.values().flatten().copied().collect();

        // Root issues = open issues NOT listed as someone's child, newest first.
        // Children still include both open and closed regardless of state.
        let mut roots: Vec<u64> = self
            .issues
            .iter()
            .filter(|i| i.state == "open" && !all_children.contains(&i.number))
            .map(|i| i.number)
            .collect();
        roots.sort_by(|a, b| b.cmp(a));

        let mut rows = vec![];
        for (ri, &root_num) in roots.iter().enumerate() {
            let is_last = ri == roots.len() - 1;
            add_tree_subtree(root_num, &self.issues, &self.issue_children, 0, is_last, vec![], &mut rows);
        }
        rows
    }

    /// Kicks off a background task that fetches sub-issue relationships.
    ///
    /// Fast path: use `sub_issues_summary.total > 0` to identify parents when
    /// the field is populated (e.g. after a fresh refresh on newer GitHub API
    /// versions). Fallback: probe every issue via the sub-issues API if the
    /// field is absent or the cache predates it. All requests run concurrently.
    pub fn start_tree_load(&mut self) {
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return,
        };
        if self.issues.is_empty() {
            self.status = Some("No issues cached — press r to refresh first".into());
            return;
        }

        let to_check: Vec<u64> = {
            let fast: Vec<u64> = self
                .issues
                .iter()
                .filter(|i| i.sub_issues_summary.total > 0)
                .map(|i| i.number)
                .collect();
            if fast.is_empty() {
                // sub_issues_summary not populated — probe everything
                self.issues.iter().map(|i| i.number).collect()
            } else {
                fast
            }
        };

        let (tx, rx) = mpsc::channel::<TreeLoadUpdate>(4);
        self.tree_rx = Some(rx);
        self.tree_loading = true;
        self.status = Some(format!(
            "Loading hierarchy ({} issues to check)…",
            to_check.len()
        ));

        let github = self.github.clone();
        tokio::spawn(async move {
            // Fire all sub-issues requests concurrently.
            let futs = to_check.into_iter().map(|num| {
                let g = github.clone();
                let o = owner.clone();
                let r = repo.clone();
                async move {
                    let subs = g.list_sub_issues(&o, &r, num).await.unwrap_or_default();
                    (num, subs)
                }
            });
            let results = futures::future::join_all(futs).await;

            let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
            for (parent_num, subs) in results {
                if !subs.is_empty() {
                    let mut child_nums: Vec<u64> = subs.iter().map(|i| i.number).collect();
                    child_nums.sort_by(|a, b| b.cmp(a));
                    children.insert(parent_num, child_nums);
                }
            }
            let _ = tx.send(TreeLoadUpdate::Done(children)).await;
        });
    }

    pub fn apply_tree_update(&mut self, update: TreeLoadUpdate) {
        let TreeLoadUpdate::Done(children) = update;
        self.issue_children = children;
        self.tree_loading = false;
        self.tree_loaded = true;
        let total_children: usize = self.issue_children.values().map(|v| v.len()).sum();
        if total_children > 0 {
            self.status = Some(format!("Tree loaded — {} sub-issue relationships", total_children));
        } else {
            self.status = Some("No sub-issue relationships found".into());
        }
        let rows = self.build_tree_rows();
        self.issue_list_state.select(if rows.is_empty() { None } else { Some(0) });
    }

    pub fn load_from_cache(&mut self) {
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return,
        };
        match cache::load(&owner, &repo) {
            Some(issues) => {
                let total = issues.len();
                self.issues = issues;
                self.select_first_visible();
                self.status = Some(format!("Cache: {} issues — press r to refresh", total));
            }
            None => {
                self.issues = vec![];
                self.issue_list_state.select(None);
                self.status = Some("No cache — press r to fetch from GitHub".into());
            }
        }
    }

    pub fn start_refresh_task(&mut self) {
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return,
        };
        // Incremental: only fetch issues updated since the latest cached timestamp.
        // Fall back to a full refresh if there's no cache.
        let since = cache::latest_updated_at(&owner, &repo);
        let existing: Vec<Issue> = cache::load(&owner, &repo).unwrap_or_default();

        let (tx, rx) = mpsc::channel::<RefreshUpdate>(64);
        self.refresh_rx = Some(rx);
        self.loading = true;
        if since.is_some() {
            self.status = Some("Refreshing (incremental)…".into());
        } else {
            self.status = Some("Starting full refresh…".into());
        }

        let github = self.github.clone();
        tokio::spawn(async move {
            let mut updated: Vec<Issue> = vec![];
            for state in &["open", "closed"] {
                let mut page = 1u64;
                loop {
                    let _ = tx
                        .send(RefreshUpdate::Progress {
                            fetched: updated.len(),
                            state: state.to_string(),
                            page,
                        })
                        .await;
                    match github
                        .list_issues(&owner, &repo, page, 100, state, since.as_deref())
                        .await
                    {
                        Ok((issues, has_next)) => {
                            updated.extend(issues);
                            if !has_next {
                                break;
                            }
                            page += 1;
                        }
                        Err(e) => {
                            let _ = tx.send(RefreshUpdate::Error(e.to_string())).await;
                            return;
                        }
                    }
                }
            }

            // Merge: start with existing cache, overwrite with anything freshly fetched.
            let mut merged: Vec<Issue> = existing;
            for fresh in updated {
                if let Some(slot) = merged.iter_mut().find(|i| i.number == fresh.number) {
                    *slot = fresh;
                } else {
                    merged.push(fresh);
                }
            }
            // Most-recent first (standard list order).
            merged.sort_by(|a, b| b.number.cmp(&a.number));

            let _ = tx
                .send(RefreshUpdate::Done { owner, repo, issues: merged })
                .await;
        });
    }

    pub fn apply_refresh_update(&mut self, update: RefreshUpdate) {
        match update {
            RefreshUpdate::Progress { fetched, state, page } => {
                self.status = Some(format!(
                    "Fetching {} issues… pg {} ({} so far)",
                    state, page, fetched
                ));
            }
            RefreshUpdate::Done { owner, repo, issues } => {
                let total = issues.len();
                if let Err(e) = cache::save(&owner, &repo, &issues) {
                    self.error = Some(format!("Cache write failed: {}", e));
                }
                self.issues = issues;
                self.search_query.clear();
                self.select_first_visible();
                // Invalidate cached tree — new issues may have new relationships.
                self.issue_children.clear();
                self.tree_loaded = false;
                self.status = Some(format!("Refreshed: {} issues cached", total));
                self.loading = false;
            }
            RefreshUpdate::Error(e) => {
                self.error = Some(e);
                self.loading = false;
            }
        }
    }

    // ── Cache helpers ─────────────────────────────────────────────────────────

    /// Replace the issue in the in-memory list and write through to the cache.
    fn push_issue_to_cache(&mut self, updated: &Issue) {
        let number = updated.number;
        if let Some(slot) = self.issues.iter_mut().find(|i| i.number == number) {
            *slot = updated.clone();
        } else {
            self.issues.push(updated.clone());
        }
        if let (Some(r), ) = (self.current_repo(), ) {
            let _ = cache::save(&r.owner, &r.name, &self.issues);
        }
    }

    fn open_in_browser(&mut self, url: &str) {
        match std::process::Command::new("firefox")
            .arg(url)
            .spawn()
        {
            Ok(_) => self.status = Some(format!("Opening in Firefox…")),
            Err(e) => self.error = Some(format!("firefox: {}", e)),
        }
    }

    // ── Sub-issues tree (issue detail view) ──────────────────────────────────

    /// Starts a background BFS to fetch sub-issues for `current_issue` recursively.
    pub fn start_sub_issues_load(&mut self) {
        let root_number = match &self.current_issue {
            Some(i) => i.number,
            None => return,
        };
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return,
        };

        self.sub_issues = vec![];
        self.sub_issue_children = HashMap::new();
        self.sub_issues_loading = true;

        let (tx, rx) = mpsc::channel::<SubIssuesUpdate>(4);
        self.sub_issues_rx = Some(rx);

        let github = self.github.clone();
        tokio::spawn(async move {
            let mut all_issues: Vec<Issue> = vec![];
            let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
            let mut queue: Vec<u64> = vec![root_number];
            let mut visited: std::collections::HashSet<u64> = std::collections::HashSet::new();
            visited.insert(root_number);

            while !queue.is_empty() {
                let futs = queue.iter().map(|&num| {
                    let g = github.clone();
                    let o = owner.clone();
                    let r = repo.clone();
                    async move {
                        let subs = g.list_sub_issues(&o, &r, num).await.unwrap_or_default();
                        (num, subs)
                    }
                });
                let results = futures::future::join_all(futs).await;
                queue.clear();

                for (parent_num, subs) in results {
                    if subs.is_empty() {
                        continue;
                    }
                    let mut child_nums: Vec<u64> = vec![];
                    for sub in subs {
                        let num = sub.number;
                        child_nums.push(num);
                        if !visited.contains(&num) {
                            visited.insert(num);
                            all_issues.push(sub);
                            queue.push(num);
                        }
                    }
                    children.insert(parent_num, child_nums);
                }
            }

            let _ = tx.send(SubIssuesUpdate::Done { issues: all_issues, children }).await;
        });
    }

    pub fn apply_sub_issues_update(&mut self, update: SubIssuesUpdate) {
        match update {
            SubIssuesUpdate::Done { issues, children } => {
                self.sub_issues = issues;
                self.sub_issue_children = children;
                self.sub_issues_loading = false;
                self.detail_layout = self.compute_layout();
            }
            SubIssuesUpdate::Error(e) => {
                self.sub_issues_loading = false;
                self.error = Some(format!("Sub-issues: {}", e));
                self.detail_layout = self.compute_layout();
            }
        }
    }

    /// Builds a flat DFS-ordered list of sub-issue rows for rendering in the detail view.
    pub fn build_sub_issue_rows(&self) -> Vec<SubIssueRow> {
        let direct = match self.sub_issue_children.get(&self.current_issue.as_ref().map(|i| i.number).unwrap_or(0)) {
            Some(v) => v.as_slice(),
            None => return vec![],
        };
        let mut rows = vec![];
        for (ci, &child_num) in direct.iter().enumerate() {
            let is_last = ci == direct.len() - 1;
            add_sub_issue_subtree(child_num, &self.sub_issues, &self.sub_issue_children, 0, is_last, vec![], &mut rows);
        }
        rows
    }

    // ── Document layout ───────────────────────────────────────────────────────

    /// Computes which line numbers in the document correspond to editable sections.
    /// Must mirror the structure in ui::build_issue_document exactly.
    pub fn compute_layout(&self) -> DocLayout {
        let issue = match &self.current_issue {
            Some(i) => i,
            None => return DocLayout::default(),
        };

        let mut lnum = 0u16;

        // Title line
        let title_line = lnum;
        lnum += 1;

        // Metadata: 1 line for author/date/state
        lnum += 1;
        if !issue.assignees.is_empty() {
            let widths: Vec<usize> = issue.assignees.iter().map(|u| u.login.len() + 2).collect();
            let packed = pack_metadata_items(12, &widths, wrap_width(self.detail_view_width, 0));
            lnum += packed.len() as u16;
        }
        if !issue.labels.is_empty() {
            let widths: Vec<usize> = issue.labels.iter().map(|l| l.name.len() + 3).collect();
            let packed = pack_metadata_items(12, &widths, wrap_width(self.detail_view_width, 0));
            lnum += packed.len() as u16;
        }
        if let Some(summary) = summarize_reviews(&self.pr_reviews) {
            let items = review_summary_item_texts(&summary);
            let widths: Vec<usize> = items.iter().map(|s| s.len()).collect();
            let packed = pack_metadata_items(12, &widths, wrap_width(self.detail_view_width, 0));
            lnum += packed.len() as u16;
        }
        if let Some(summary) = summarize_checks(&self.pr_checks) {
            let items = check_summary_item_texts(&summary);
            let widths: Vec<usize> = items.iter().map(|s| s.len()).collect();
            let packed = pack_metadata_items(12, &widths, wrap_width(self.detail_view_width, 0));
            lnum += packed.len() as u16;
        }
        lnum += 1; // blank

        // Project fields
        let mut field_lines = vec![];
        if !self.project_fields.is_empty() {
            lnum += 1; // separator
            for _ in &self.project_fields {
                field_lines.push(lnum);
                lnum += 1;
            }
            lnum += 1; // blank
        }

        // Description
        lnum += 1; // separator
        let body_start = lnum;
        let body = strip_html_comments(issue.body.as_deref().unwrap_or(""));
        let body_lines = if body.trim().is_empty() {
            1usize
        } else {
            word_wrap(&body, wrap_width(self.detail_view_width, 2)).len()
        };
        lnum += body_lines as u16;
        let body_end = lnum - 1;
        lnum += 1; // blank

        // Sub-issues
        let mut sub_issue_lines = vec![];
        if self.sub_issues_loading {
            lnum += 1; // separator
            lnum += 1; // "Loading…"
            lnum += 1; // blank
        } else {
            let rows = self.build_sub_issue_rows();
            if !rows.is_empty() {
                lnum += 1; // separator
                for _ in &rows {
                    sub_issue_lines.push(lnum);
                    lnum += 1;
                }
                lnum += 1; // blank
            }
        }

        // Activity
        if !self.timeline.is_empty() {
            lnum += 1; // separator
            for event in &self.timeline {
                match &event.kind {
                    TimelineEventKind::Comment { body, .. } => {
                        lnum += 1; // header
                        let clines = if body.trim().is_empty() { 1 } else { word_wrap(body, wrap_width(self.detail_view_width, 3)).len() };
                        lnum += clines as u16;
                        lnum += 1; // blank
                    }
                    TimelineEventKind::CrossReferenced { title, .. }
                    | TimelineEventKind::Connected { title, .. } => {
                        lnum += 1;
                        if !title.is_empty() {
                            let quoted = format!("\"{}\"", title);
                            lnum += word_wrap(&quoted, wrap_width(self.detail_view_width, 3)).len() as u16;
                        }
                        lnum += 1; // blank
                    }
                    TimelineEventKind::Closed
                    | TimelineEventKind::Reopened
                    | TimelineEventKind::Merged => {
                        lnum += 1;
                        lnum += 1; // blank
                    }
                    TimelineEventKind::Assigned { .. }
                    | TimelineEventKind::Unassigned { .. }
                    | TimelineEventKind::Labeled { .. }
                    | TimelineEventKind::Unlabeled { .. }
                    | TimelineEventKind::ReviewRequested { .. } => {
                        lnum += 1;
                    }
                    TimelineEventKind::Reviewed { body, .. } => {
                        lnum += 1; // header line
                        if !body.trim().is_empty() {
                            lnum += word_wrap(body, wrap_width(self.detail_view_width, 3)).len() as u16;
                        }
                        lnum += 1; // blank
                    }
                }
            }
        }

        let content_end = lnum.saturating_sub(1);
        lnum += DETAIL_BOTTOM_PADDING;

        DocLayout {
            title_line,
            field_lines,
            body_start,
            body_end,
            sub_issue_lines,
            content_end,
            total_lines: lnum,
        }
    }

    fn scroll_to_cursor(&mut self) {
        self.detail_scroll = clamp_scroll_for_cursor(self.detail_cursor, self.detail_scroll, self.detail_view_height);
    }

    /// Moves the detail cursor to the true last line of *content* (not the
    /// trailing `DETAIL_BOTTOM_PADDING` blank lines) and scrolls there with
    /// some of that padding folded into the scroll offset as slack — enough
    /// to still reveal the true bottom if an unwrapped line (title/metadata)
    /// desyncs the renderer from `compute_layout` by a few rows, without
    /// scrolling so far past it that the viewport ends up showing nothing
    /// but blank padding, which is what naively jumping to `total_lines - 1`
    /// did. The slack is capped at `height - 1` so the zero-desync case
    /// (the common one) never pushes `content_end` above the viewport.
    fn jump_detail_cursor_to_bottom(&mut self) {
        let content_end = self.detail_layout.content_end;
        let height = self.detail_view_height.max(1);
        let slack = DETAIL_BOTTOM_PADDING.min(height.saturating_sub(1));
        self.detail_cursor = content_end;
        self.detail_scroll = (content_end + slack).saturating_sub(height.saturating_sub(1));
    }

    // ── Issue loading ─────────────────────────────────────────────────────────

    /// Fetches the PR's head SHA/node ID plus merged Checks API + legacy commit
    /// status results. Best-effort: leaves fields empty on failure rather than
    /// erroring the whole detail load, mirroring the `project_fields` fetch above.
    async fn fetch_pr_checks(&mut self, owner: &str, repo: &str, number: u64) {
        let (sha, node_id) = match self.github.get_pr_meta(owner, repo, number).await {
            Ok(meta) => meta,
            Err(_) => return,
        };
        self.pr_head_sha = sha.clone();
        self.pr_node_id = node_id;

        let mut checks = vec![];
        if let Ok(runs) = self.github.list_check_runs(owner, repo, &sha).await {
            checks.extend(runs.into_iter().map(|r| PrCheckItem {
                name: r.name,
                state: check_run_state(&r.status, r.conclusion.as_deref()),
            }));
        }
        if let Ok(statuses) = self.github.list_commit_statuses(owner, repo, &sha).await {
            checks.extend(statuses.into_iter().map(|s| PrCheckItem {
                name: s.context,
                state: commit_status_state(&s.state),
            }));
        }
        self.pr_checks = checks;
    }

    async fn load_issue_detail(&mut self, issue: Issue) -> Result<()> {
        let (owner, repo, number, project_number) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone(), issue.number, r.project_number),
            None => return Ok(()),
        };
        let is_pr = issue.is_pr();
        self.current_issue = Some(issue);
        self.detail_scroll = 0;
        self.detail_cursor = 0;
        self.detail_overlay = DetailOverlay::None;
        self.timeline = vec![];
        self.project_fields = vec![];
        self.pr_reviews = vec![];
        self.pr_review_comments = vec![];
        self.pr_head_sha = String::new();
        self.pr_node_id = String::new();
        self.pr_checks = vec![];
        self.sub_issues = vec![];
        self.sub_issue_children = HashMap::new();
        self.sub_issues_rx = None;

        match self.github.get_timeline(&owner, &repo, number).await {
            Ok(events) => self.timeline = events,
            Err(e) => self.error = Some(format!("Timeline: {}", e)),
        }

        if project_number.is_some() {
            match self.github.get_project_fields(&owner, &repo, number).await {
                Ok(fields) => self.project_fields = fields,
                Err(_) => {}
            }
        }

        if is_pr {
            match self.github.get_pr_reviews(&owner, &repo, number).await {
                Ok(reviews) => self.pr_reviews = reviews,
                Err(_) => {}
            }
            match self.github.list_pr_review_comments(&owner, &repo, number).await {
                Ok(comments) => self.pr_review_comments = comments,
                Err(_) => {}
            }
            self.fetch_pr_checks(&owner, &repo, number).await;
        }

        self.detail_layout = self.compute_layout();
        self.start_sub_issues_load();
        Ok(())
    }

    async fn refresh_issue_detail(&mut self) -> Result<()> {
        let (owner, repo, number, project_number) =
            match (self.current_repo(), &self.current_issue) {
                (Some(r), Some(i)) => (r.owner.clone(), r.name.clone(), i.number, r.project_number),
                _ => return Ok(()),
            };
        self.status = Some("Refreshing…".into());

        match self.github.get_issue(&owner, &repo, number).await {
            Ok(issue) => self.current_issue = Some(issue),
            Err(e) => {
                self.error = Some(format!("Refresh failed: {}", e));
                return Ok(());
            }
        }

        self.timeline = vec![];
        match self.github.get_timeline(&owner, &repo, number).await {
            Ok(events) => self.timeline = events,
            Err(e) => self.error = Some(format!("Timeline: {}", e)),
        }

        if project_number.is_some() {
            self.project_fields = vec![];
            match self.github.get_project_fields(&owner, &repo, number).await {
                Ok(fields) => self.project_fields = fields,
                Err(_) => {}
            }
        }

        if self.current_issue.as_ref().map(|i| i.is_pr()).unwrap_or(false) {
            self.pr_reviews = vec![];
            match self.github.get_pr_reviews(&owner, &repo, number).await {
                Ok(reviews) => self.pr_reviews = reviews,
                Err(_) => {}
            }
            self.pr_review_comments = vec![];
            match self.github.list_pr_review_comments(&owner, &repo, number).await {
                Ok(comments) => self.pr_review_comments = comments,
                Err(_) => {}
            }
            self.pr_head_sha = String::new();
            self.pr_node_id = String::new();
            self.pr_checks = vec![];
            self.fetch_pr_checks(&owner, &repo, number).await;
        }

        self.sub_issues = vec![];
        self.sub_issue_children = HashMap::new();
        self.sub_issues_rx = None;
        self.detail_layout = self.compute_layout();
        self.start_sub_issues_load();
        self.status = Some("Refreshed".into());
        Ok(())
    }

    // ── Main key dispatch ─────────────────────────────────────────────────────

    pub async fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        // Ctrl+C: cancel active overlay or quit
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            if self.detail_overlay != DetailOverlay::None {
                self.detail_overlay = DetailOverlay::None;
                self.detail_overlay_insert = false;
            } else {
                self.should_quit = true;
            }
            return Ok(());
        }

        // Help overlay: ? toggles (not in insert mode)
        if self.input_mode != InputMode::Insert && self.detail_overlay == DetailOverlay::None {
            if key.code == KeyCode::Char('?') {
                self.show_help = !self.show_help;
                return Ok(());
            }
            if self.show_help {
                self.show_help = false;
                return Ok(());
            }
        }

        self.error = None;

        match self.screen.clone() {
            Screen::Work => self.handle_work(key).await,
            Screen::IssueList => self.handle_issue_list(key).await,
            Screen::IssueDetail => self.handle_issue_detail(key).await,
            Screen::PrDetail => self.handle_pr_detail(key).await,
            Screen::TemplateSelect => self.handle_template_select(key).await,
            Screen::CreateIssue => self.handle_create_issue(key).await,
            Screen::EditIssue => self.handle_edit_issue(key).await,
            Screen::AddComment => self.handle_add_comment(key).await,
            Screen::ThreadView => self.handle_thread_view(key).await,
            Screen::PrDiffView => self.handle_pr_diff_view(key).await,
            Screen::TaskDetail => self.handle_task_detail(key).await,
        }
    }

    // ── Screen handlers ───────────────────────────────────────────────────────

    async fn handle_work(&mut self, key: KeyEvent) -> Result<()> {
        if self.repo_picker_active {
            return self.handle_repo_picker(key).await;
        }
        if self.confirm_delete_task.is_some() {
            return self.handle_confirm_delete_task(key).await;
        }
        if self.new_task_active {
            return self.handle_new_task_overlay(key).await;
        }
        if self.task_detail_overlay == TaskDetailOverlay::Annotation {
            return self.handle_task_annotation_overlay(key).await;
        }
        if key.code == KeyCode::Tab {
            self.home_tab = match self.home_tab {
                HomeTab::Work => HomeTab::Repos,
                HomeTab::Repos => HomeTab::Work,
            };
            return Ok(());
        }
        match self.home_tab {
            HomeTab::Repos => self.handle_repos_tab(key).await,
            HomeTab::Work => self.handle_work_tab(key).await,
        }
    }

    async fn handle_work_tab(&mut self, key: KeyEvent) -> Result<()> {
        let rows = self.build_work_rows();
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => self.should_quit = true,
            KeyCode::Char('j') | KeyCode::Down => {
                let i = self.work_list_state.selected().unwrap_or(0);
                self.work_list_state.select(Some(next_work_row(&rows, i)));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.work_list_state.selected().unwrap_or(0);
                self.work_list_state.select(Some(prev_work_row(&rows, i)));
            }
            KeyCode::Char('g') => {
                if let Some(i) = first_work_row(&rows) {
                    self.work_list_state.select(Some(i));
                }
            }
            KeyCode::Char('G') => {
                if let Some(i) = rows.iter().rposition(|r| {
                    matches!(r, WorkListRow::AssignedIssue(_) | WorkListRow::Task(_) | WorkListRow::CompletedTask(_))
                }) {
                    self.work_list_state.select(Some(i));
                }
            }
            KeyCode::Enter => {
                let selected = self.work_list_state.selected().and_then(|i| rows.get(i));
                match selected {
                    Some(WorkListRow::AssignedIssue(i)) => {
                        if let Some(r) = self.work_assigned_issues.get(*i) {
                            let issue = r.issue.clone();
                            self.selected_repo = r.repo_idx;
                            self.detail_history = vec![];
                            self.load_issue_detail(issue).await?;
                            self.screen = self.detail_screen_for_current();
                        }
                    }
                    Some(WorkListRow::Task(i)) | Some(WorkListRow::CompletedTask(i)) => {
                        self.current_task = Some(*i);
                        self.task_detail_state.select(Some(0));
                        self.task_detail_overlay = TaskDetailOverlay::None;
                        self.screen = Screen::TaskDetail;
                    }
                    _ => {}
                }
            }
            KeyCode::Char(' ') => {
                let idx = match self.work_list_state.selected().and_then(|i| rows.get(i)) {
                    Some(WorkListRow::Task(i)) => Some(*i),
                    Some(WorkListRow::CompletedTask(i)) => Some(*i),
                    _ => None,
                };
                if let Some(idx) = idx {
                    self.cycle_task_status(idx);
                }
            }
            KeyCode::Char('n') => {
                self.new_task_active = true;
                self.new_task_input = TextArea::default();
            }
            KeyCode::Char('a') => {
                let idx = match self.work_list_state.selected().and_then(|i| rows.get(i)) {
                    Some(WorkListRow::Task(i)) => Some(*i),
                    Some(WorkListRow::CompletedTask(i)) => Some(*i),
                    _ => None,
                };
                if let Some(idx) = idx {
                    self.current_task = Some(idx);
                    self.open_task_annotation_overlay();
                }
            }
            KeyCode::Char('D') => {
                let idx = match self.work_list_state.selected().and_then(|i| rows.get(i)) {
                    Some(WorkListRow::Task(i)) => Some(*i),
                    Some(WorkListRow::CompletedTask(i)) => Some(*i),
                    _ => None,
                };
                if let Some(idx) = idx {
                    self.confirm_delete_task = Some(idx);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn cycle_task_status(&mut self, idx: usize) {
        let Some(task) = self.tasks.get_mut(idx) else { return };
        task.status = task.status.cycle();
        task.updated_at = tasks::now();
        task.completed_at = if task.status.is_terminal() { Some(tasks::now()) } else { None };
        let _ = tasks::save(&self.tasks);
    }

    /// Removes task `idx`, persists, and snaps `work_list_state`'s selection
    /// back onto a valid row (the row list shrinks/reshuffles once the task
    /// is gone, so the old selected index may now be out of range or land on
    /// a header).
    fn delete_task(&mut self, idx: usize) {
        if idx >= self.tasks.len() {
            return;
        }
        self.tasks.remove(idx);
        let _ = tasks::save(&self.tasks);
        let rows = self.build_work_rows();
        let from = self.work_list_state.selected().unwrap_or(0).min(rows.len().saturating_sub(1));
        self.work_list_state.select(nearest_work_row(&rows, from));
    }

    async fn handle_confirm_delete_task(&mut self, key: KeyEvent) -> Result<()> {
        let Some(idx) = self.confirm_delete_task else { return Ok(()) };
        if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter) {
            self.delete_task(idx);
            if self.screen == Screen::TaskDetail {
                self.current_task = None;
                self.screen = Screen::Work;
            }
        }
        self.confirm_delete_task = None;
        Ok(())
    }

    async fn handle_new_task_overlay(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => {
                self.new_task_active = false;
            }
            KeyCode::Backspace if self.new_task_input.lines().join("").is_empty() => {
                self.new_task_active = false;
            }
            KeyCode::Enter => {
                let title = self.new_task_input.lines().join("").trim().to_string();
                if !title.is_empty() {
                    let id = self.tasks.iter().map(|t| t.id).max().unwrap_or(0) + 1;
                    let now = tasks::now();
                    self.tasks.push(Task {
                        id,
                        title,
                        status: TaskStatus::NotStarted,
                        labels: vec![],
                        annotations: vec![],
                        created_at: now.clone(),
                        updated_at: now,
                        completed_at: None,
                    });
                    let _ = tasks::save(&self.tasks);
                }
                self.new_task_active = false;
            }
            _ => {
                let input = tui_textarea::Input::from(key);
                self.new_task_input.input(input);
            }
        }
        Ok(())
    }

    async fn handle_repos_tab(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => self.should_quit = true,
            KeyCode::Char('j') | KeyCode::Down => {
                let i = self.repo_list_state.selected().unwrap_or(0);
                self.repo_list_state
                    .select(Some((i + 1).min(self.repos.len().saturating_sub(1))));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.repo_list_state.selected().unwrap_or(0);
                self.repo_list_state.select(Some(i.saturating_sub(1)));
            }
            KeyCode::Char('g') => self.repo_list_state.select(Some(0)),
            KeyCode::Char('G') => self
                .repo_list_state
                .select(Some(self.repos.len().saturating_sub(1))),
            KeyCode::Char('e') => self.open_repo_picker(),
            KeyCode::Enter => {
                if let Some(i) = self.repo_list_state.selected() {
                    self.selected_repo = i;
                    self.search_query.clear();
                    self.screen = Screen::IssueList;
                    self.load_from_cache();
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ── Repo picker overlay ───────────────────────────────────────────────────

    /// Open the picker, seed selections from the current config, and kick off a
    /// background fetch (cached across opens unless empty).
    fn open_repo_picker(&mut self) {
        self.repo_picker_active = true;
        self.repo_picker_error = None;
        self.repo_picker_query.clear();
        self.repo_picker_org_idx = 0;
        self.repo_picker_selected = self.repos.iter().map(|r| r.full_name()).collect();
        if self.repo_picker_all.is_empty() {
            self.start_repo_picker_load();
        } else {
            self.recompute_picker_filter();
        }
    }

    pub fn start_repo_picker_load(&mut self) {
        let (tx, rx) = mpsc::channel::<RepoPickerUpdate>(4);
        self.repo_picker_rx = Some(rx);
        self.repo_picker_loading = true;
        self.repo_picker_error = None;
        let github = self.github.clone();
        tokio::spawn(async move {
            match github.list_accessible_repos().await {
                Ok(repos) => {
                    let _ = tx.send(RepoPickerUpdate::Done(repos)).await;
                }
                Err(e) => {
                    let _ = tx.send(RepoPickerUpdate::Error(e.to_string())).await;
                }
            }
        });
    }

    pub fn apply_repo_picker_update(&mut self, update: RepoPickerUpdate) {
        match update {
            RepoPickerUpdate::Done(repos) => {
                self.repo_picker_all = repos;
                // Distinct owners in first-seen (server-sorted) order, with a
                // leading "All" entry for browsing across every org.
                let mut orgs: Vec<String> = vec!["All".to_string()];
                for r in &self.repo_picker_all {
                    if !orgs.iter().any(|o| o == &r.owner.login) {
                        orgs.push(r.owner.login.clone());
                    }
                }
                self.repo_picker_orgs = orgs;
                self.repo_picker_org_idx = 0;
                self.repo_picker_loading = false;
                self.recompute_picker_filter();
            }
            RepoPickerUpdate::Error(e) => {
                self.repo_picker_error = Some(e);
                self.repo_picker_loading = false;
            }
        }
    }

    /// Recompute `repo_picker_filtered` from the active org + query, then snap the
    /// selection onto the first repo row.
    pub fn recompute_picker_filter(&mut self) {
        let q = self.repo_picker_query.to_lowercase();
        let org = self.repo_picker_orgs.get(self.repo_picker_org_idx).cloned();
        // `repo_picker_orgs[0]` is always the synthetic "All" sentinel (see
        // apply_repo_picker_update); a real owner login of "All" would collide,
        // but that's vanishingly unlikely and only affects org-scoping, not data.
        let all_orgs = matches!(org.as_deref(), Some("All") | None);
        self.repo_picker_filtered = self
            .repo_picker_all
            .iter()
            .enumerate()
            .filter(|(_, r)| all_orgs || Some(&r.owner.login) == org.as_ref())
            .filter(|(_, r)| q.is_empty() || r.full_name.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect();
        self.select_first_picker_repo();
    }

    /// Build the displayed rows: an org header whenever the owner changes,
    /// followed by its repos. Owner headers are omitted when a single org is
    /// already selected (the header would be redundant).
    pub fn build_picker_rows(&self) -> Vec<PickerRow> {
        let single_org = self
            .repo_picker_orgs
            .get(self.repo_picker_org_idx)
            .map(|o| o != "All")
            .unwrap_or(false);
        let mut rows = Vec::new();
        let mut last_owner: Option<&str> = None;
        for (pos, &repo_idx) in self.repo_picker_filtered.iter().enumerate() {
            let r = &self.repo_picker_all[repo_idx];
            if !single_org && last_owner != Some(r.owner.login.as_str()) {
                rows.push(PickerRow::Header(r.owner.login.clone()));
                last_owner = Some(r.owner.login.as_str());
            }
            rows.push(PickerRow::Repo(pos));
        }
        rows
    }

    /// Move the list selection onto the first repo row (skipping a leading header).
    fn select_first_picker_repo(&mut self) {
        let rows = self.build_picker_rows();
        let idx = rows.iter().position(|r| matches!(r, PickerRow::Repo(_)));
        self.repo_picker_list_state.select(idx);
    }

    /// Step the selection by `delta` rows, skipping header rows.
    fn move_picker_selection(&mut self, delta: isize) {
        let rows = self.build_picker_rows();
        if rows.is_empty() {
            self.repo_picker_list_state.select(None);
            return;
        }
        let cur = self.repo_picker_list_state.selected().unwrap_or(0) as isize;
        let mut i = cur;
        loop {
            let next = i + delta;
            if next < 0 || next >= rows.len() as isize {
                break; // hit an edge; keep current
            }
            i = next;
            if matches!(rows[i as usize], PickerRow::Repo(_)) {
                self.repo_picker_list_state.select(Some(i as usize));
                return;
            }
        }
    }

    fn toggle_selected_picker_repo(&mut self) {
        let rows = self.build_picker_rows();
        let Some(sel) = self.repo_picker_list_state.selected() else { return };
        let Some(PickerRow::Repo(pos)) = rows.get(sel) else { return };
        let Some(&repo_idx) = self.repo_picker_filtered.get(*pos) else { return };
        let full_name = self.repo_picker_all[repo_idx].full_name.clone();
        if !self.repo_picker_selected.remove(&full_name) {
            self.repo_picker_selected.insert(full_name);
        }
    }

    fn close_repo_picker(&mut self) {
        self.repo_picker_active = false;
        self.repo_picker_query.clear();
    }

    async fn handle_repo_picker(&mut self, key: KeyEvent) -> Result<()> {
        use crossterm::event::KeyModifiers;
        // Ctrl+s saves.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            self.commit_repo_picker()?;
            self.close_repo_picker();
            return Ok(());
        }
        match key.code {
            KeyCode::Esc => self.close_repo_picker(),
            KeyCode::Down => self.move_picker_selection(1),
            KeyCode::Up => self.move_picker_selection(-1),
            KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_picker_selection(1)
            }
            KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_picker_selection(-1)
            }
            KeyCode::Left => {
                if !self.repo_picker_orgs.is_empty() {
                    self.repo_picker_org_idx = (self.repo_picker_org_idx
                        + self.repo_picker_orgs.len()
                        - 1)
                        % self.repo_picker_orgs.len();
                    self.recompute_picker_filter();
                }
            }
            KeyCode::Right => {
                if !self.repo_picker_orgs.is_empty() {
                    self.repo_picker_org_idx =
                        (self.repo_picker_org_idx + 1) % self.repo_picker_orgs.len();
                    self.recompute_picker_filter();
                }
            }
            KeyCode::Char(' ') | KeyCode::Enter => self.toggle_selected_picker_repo(),
            KeyCode::Backspace => {
                self.repo_picker_query.pop();
                self.recompute_picker_filter();
            }
            KeyCode::Char(c) => {
                self.repo_picker_query.push(c);
                self.recompute_picker_filter();
            }
            _ => {}
        }
        Ok(())
    }

    /// Map the toggled selections back to `Vec<RepoConfig>`, preserving the
    /// `project_number` of repos already configured, and persist to disk.
    fn commit_repo_picker(&mut self) -> Result<()> {
        let existing: HashMap<String, RepoConfig> =
            self.repos.iter().map(|r| (r.full_name(), r.clone())).collect();

        let mut new_repos: Vec<RepoConfig> = Vec::new();
        // Selected repos present in the fetched list, in stable sorted order.
        for ar in &self.repo_picker_all {
            if self.repo_picker_selected.contains(&ar.full_name) {
                match existing.get(&ar.full_name) {
                    Some(prev) => new_repos.push(prev.clone()),
                    None => new_repos.push(RepoConfig {
                        owner: ar.owner.login.clone(),
                        name: ar.name.clone(),
                        project_number: None,
                    }),
                }
            }
        }
        // Keep selected repos that weren't in the fetched list (lost access /
        // page cap) so they're never silently dropped.
        for (fname, cfg) in &existing {
            if self.repo_picker_selected.contains(fname)
                && !self.repo_picker_all.iter().any(|a| &a.full_name == fname)
            {
                new_repos.push(cfg.clone());
            }
        }

        self.repos = new_repos;
        self.repo_list_state.select(if self.repos.is_empty() {
            None
        } else {
            let cur = self.repo_list_state.selected().unwrap_or(0);
            Some(cur.min(self.repos.len() - 1))
        });

        crate::config::save_config(&self.repos, &self.config_token)?;
        self.status = Some(format!("Saved {} repositories", self.repos.len()));
        Ok(())
    }

    async fn handle_task_detail(&mut self, key: KeyEvent) -> Result<()> {
        if self.confirm_delete_task.is_some() {
            return self.handle_confirm_delete_task(key).await;
        }
        if self.task_detail_overlay != TaskDetailOverlay::None {
            return self.handle_task_detail_overlay(key).await;
        }
        let Some(idx) = self.current_task else {
            self.screen = Screen::Work;
            return Ok(());
        };
        let Some(task) = self.tasks.get(idx) else {
            self.screen = Screen::Work;
            return Ok(());
        };
        let rows = build_task_detail_rows(task);
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => {
                self.screen = Screen::Work;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let i = self.task_detail_state.selected().unwrap_or(0);
                self.task_detail_state.select(Some((i + 1).min(rows.len().saturating_sub(1))));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.task_detail_state.selected().unwrap_or(0);
                self.task_detail_state.select(Some(i.saturating_sub(1)));
            }
            KeyCode::Char('g') => self.task_detail_state.select(Some(0)),
            KeyCode::Char('G') => self.task_detail_state.select(Some(rows.len().saturating_sub(1))),
            KeyCode::Char(' ') => self.cycle_task_status(idx),
            KeyCode::Char('a') => self.open_task_annotation_overlay(),
            KeyCode::Char('D') => {
                self.confirm_delete_task = Some(idx);
            }
            KeyCode::Enter => {
                let row = self.task_detail_state.selected().and_then(|i| rows.get(i));
                match row {
                    Some(TaskDetailRow::Title) => self.open_task_title_overlay(),
                    Some(TaskDetailRow::Status) => self.open_task_status_overlay(),
                    Some(TaskDetailRow::Labels) => self.open_task_labels_overlay(),
                    Some(TaskDetailRow::AnnotationsHeader) => self.open_task_annotation_overlay(),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_task_detail_overlay(&mut self, key: KeyEvent) -> Result<()> {
        match self.task_detail_overlay {
            TaskDetailOverlay::Title => self.handle_task_title_overlay(key).await,
            TaskDetailOverlay::Labels => self.handle_task_labels_overlay(key).await,
            TaskDetailOverlay::Status => self.handle_task_status_overlay(key).await,
            TaskDetailOverlay::Annotation => self.handle_task_annotation_overlay(key).await,
            TaskDetailOverlay::None => Ok(()),
        }
    }

    fn open_task_title_overlay(&mut self) {
        let Some(task) = self.current_task.and_then(|i| self.tasks.get(i)) else { return };
        self.task_title_edit = TextArea::new(vec![task.title.clone()]);
        self.task_detail_overlay = TaskDetailOverlay::Title;
        self.task_detail_overlay_insert = false;
    }

    fn open_task_labels_overlay(&mut self) {
        let Some(task) = self.current_task.and_then(|i| self.tasks.get(i)) else { return };
        self.task_labels_edit = TextArea::new(vec![task.labels.join(", ")]);
        self.task_detail_overlay = TaskDetailOverlay::Labels;
        self.task_detail_overlay_insert = false;
    }

    fn open_task_annotation_overlay(&mut self) {
        if self.current_task.is_none() {
            return;
        }
        self.task_annotation_input = TextArea::default();
        self.task_detail_overlay = TaskDetailOverlay::Annotation;
        self.task_detail_overlay_insert = false;
    }

    fn open_task_status_overlay(&mut self) {
        let Some(task) = self.current_task.and_then(|i| self.tasks.get(i)) else { return };
        let idx = TaskStatus::all().iter().position(|s| s == &task.status).unwrap_or(0);
        self.task_status_modal_state.select(Some(idx));
        self.task_detail_overlay = TaskDetailOverlay::Status;
    }

    async fn handle_task_title_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.save_task_title_overlay();
        }
        if self.task_detail_overlay_insert {
            match key.code {
                KeyCode::Esc => self.task_detail_overlay_insert = false,
                _ => { self.task_title_edit.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.task_title_edit, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.task_detail_overlay_insert = true,
                VimAction::Cancel => {
                    self.task_detail_overlay = TaskDetailOverlay::None;
                    self.task_detail_overlay_insert = false;
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    fn save_task_title_overlay(&mut self) -> Result<()> {
        let Some(idx) = self.current_task else { return Ok(()) };
        let new_title = self.task_title_edit.lines().join("").trim().to_string();
        if new_title.is_empty() {
            self.error = Some("Title cannot be empty".into());
            return Ok(());
        }
        if let Some(task) = self.tasks.get_mut(idx) {
            task.title = new_title;
            task.updated_at = tasks::now();
        }
        let _ = tasks::save(&self.tasks);
        self.task_detail_overlay = TaskDetailOverlay::None;
        self.task_detail_overlay_insert = false;
        Ok(())
    }

    async fn handle_task_labels_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.save_task_labels_overlay();
        }
        if self.task_detail_overlay_insert {
            match key.code {
                KeyCode::Esc => self.task_detail_overlay_insert = false,
                _ => { self.task_labels_edit.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.task_labels_edit, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.task_detail_overlay_insert = true,
                VimAction::Cancel => {
                    self.task_detail_overlay = TaskDetailOverlay::None;
                    self.task_detail_overlay_insert = false;
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    fn save_task_labels_overlay(&mut self) -> Result<()> {
        let Some(idx) = self.current_task else { return Ok(()) };
        let raw = self.task_labels_edit.lines().join("");
        let labels: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(task) = self.tasks.get_mut(idx) {
            task.labels = labels;
            task.updated_at = tasks::now();
        }
        let _ = tasks::save(&self.tasks);
        self.task_detail_overlay = TaskDetailOverlay::None;
        self.task_detail_overlay_insert = false;
        Ok(())
    }

    async fn handle_task_annotation_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.submit_task_annotation();
        }
        if self.task_detail_overlay_insert {
            match key.code {
                KeyCode::Esc => self.task_detail_overlay_insert = false,
                _ => { self.task_annotation_input.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.task_annotation_input, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.task_detail_overlay_insert = true,
                VimAction::Cancel => {
                    self.task_detail_overlay = TaskDetailOverlay::None;
                    self.task_detail_overlay_insert = false;
                    self.task_annotation_input = TextArea::default();
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    fn submit_task_annotation(&mut self) -> Result<()> {
        let Some(idx) = self.current_task else { return Ok(()) };
        let text = self.task_annotation_input.lines().join("\n").trim().to_string();
        if text.is_empty() {
            self.error = Some("Annotation cannot be empty".into());
            return Ok(());
        }
        if let Some(task) = self.tasks.get_mut(idx) {
            task.annotations.push(Annotation { text, created_at: tasks::now() });
            task.updated_at = tasks::now();
        }
        let _ = tasks::save(&self.tasks);
        self.task_detail_overlay = TaskDetailOverlay::None;
        self.task_detail_overlay_insert = false;
        self.task_annotation_input = TextArea::default();
        Ok(())
    }

    async fn handle_task_status_overlay(&mut self, key: KeyEvent) -> Result<()> {
        let options = TaskStatus::all();
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Esc => {
                self.task_detail_overlay = TaskDetailOverlay::None;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let i = self.task_status_modal_state.selected().unwrap_or(0);
                self.task_status_modal_state.select(Some((i + 1).min(options.len() - 1)));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.task_status_modal_state.selected().unwrap_or(0);
                self.task_status_modal_state.select(Some(i.saturating_sub(1)));
            }
            KeyCode::Enter => {
                if let (Some(idx), Some(sel)) = (self.current_task, self.task_status_modal_state.selected()) {
                    if let Some(status) = options.get(sel).cloned() {
                        if let Some(task) = self.tasks.get_mut(idx) {
                            task.status = status;
                            task.updated_at = tasks::now();
                            task.completed_at = if task.status.is_terminal() { Some(tasks::now()) } else { None };
                        }
                        let _ = tasks::save(&self.tasks);
                    }
                }
                self.task_detail_overlay = TaskDetailOverlay::None;
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_issue_list(&mut self, key: KeyEvent) -> Result<()> {
        // Tab switches between the Issues and Discussion tabs (not when modal/search is active).
        if key.code == KeyCode::Tab
            && self.issue_list_modal == IssueListModal::None
            && !self.search_active
        {
            self.issue_list_tab = match self.issue_list_tab {
                IssueListTab::Issues => {
                    if self.discussion_items.is_empty() && !self.disc_loading {
                        self.start_discussion_load();
                    }
                    IssueListTab::Discussion
                }
                IssueListTab::Discussion => {
                    if self.pull_requests.is_empty() && !self.pr_loading {
                        self.start_pr_load();
                    }
                    IssueListTab::PullRequests
                }
                IssueListTab::PullRequests => IssueListTab::Issues,
            };
            return Ok(());
        }

        if self.issue_list_tab == IssueListTab::Discussion {
            return self.handle_discussion_list(key).await;
        }

        if self.issue_list_tab == IssueListTab::PullRequests {
            return self.handle_pr_list(key).await;
        }

        if self.issue_list_modal != IssueListModal::None {
            return self.handle_issue_list_modal(key).await;
        }

        if self.search_active {
            match key.code {
                KeyCode::Esc => {
                    self.search_active = false;
                    self.search_query.clear();
                    self.select_first_visible();
                }
                KeyCode::Enter => {
                    self.search_active = false;
                }
                KeyCode::Backspace => {
                    self.search_query.pop();
                    self.select_first_visible();
                }
                KeyCode::Char(c) => {
                    self.search_query.push(c);
                    self.select_first_visible();
                }
                _ => {}
            }
            return Ok(());
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.issue_list_state.select(Some(0));
                } else {
                    self.screen = Screen::Work;
                    self.home_tab = HomeTab::Repos;
                }
            }
            KeyCode::Char('/') => {
                self.search_active = true;
                self.issue_list_state.select(Some(0));
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let i = self.issue_list_state.selected().unwrap_or(0);
                match &self.filter_mode {
                    IssueFilterMode::GroupedByAssignee => {
                        let rows = self.grouped_by_assignee();
                        self.issue_list_state.select(Some(next_issue_row(&rows, i)));
                    }
                    IssueFilterMode::TreeView => {
                        let max = self.build_tree_rows().len().saturating_sub(1);
                        self.issue_list_state.select(Some((i + 1).min(max)));
                    }
                    _ => {
                        let max = self.displayed_issues().len().saturating_sub(1);
                        self.issue_list_state.select(Some((i + 1).min(max)));
                    }
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.issue_list_state.selected().unwrap_or(0);
                match &self.filter_mode {
                    IssueFilterMode::GroupedByAssignee => {
                        let rows = self.grouped_by_assignee();
                        self.issue_list_state.select(Some(prev_issue_row(&rows, i)));
                    }
                    _ => self.issue_list_state.select(Some(i.saturating_sub(1))),
                }
            }
            KeyCode::Char('g') => {
                match &self.filter_mode {
                    IssueFilterMode::GroupedByAssignee => {
                        let rows = self.grouped_by_assignee();
                        self.issue_list_state.select(first_issue_row(&rows));
                    }
                    _ => self.issue_list_state.select(Some(0)),
                }
            }
            KeyCode::Char('G') => {
                match &self.filter_mode {
                    IssueFilterMode::GroupedByAssignee => {
                        let rows = self.grouped_by_assignee();
                        self.issue_list_state.select(last_issue_row(&rows));
                    }
                    IssueFilterMode::TreeView => {
                        let max = self.build_tree_rows().len().saturating_sub(1);
                        self.issue_list_state.select(Some(max));
                    }
                    _ => {
                        self.issue_list_state
                            .select(Some(self.displayed_issues().len().saturating_sub(1)));
                    }
                }
            }
            KeyCode::Char(']') => {
                if !matches!(
                    &self.filter_mode,
                    IssueFilterMode::GroupedByAssignee | IssueFilterMode::TreeView
                ) {
                    let max = self.displayed_issues().len().saturating_sub(1);
                    let i = self.issue_list_state.selected().unwrap_or(0);
                    self.issue_list_state.select(Some((i + PAGE_JUMP).min(max)));
                }
            }
            KeyCode::Char('[') => {
                if !matches!(
                    &self.filter_mode,
                    IssueFilterMode::GroupedByAssignee | IssueFilterMode::TreeView
                ) {
                    let i = self.issue_list_state.selected().unwrap_or(0);
                    self.issue_list_state.select(Some(i.saturating_sub(PAGE_JUMP)));
                }
            }
            KeyCode::Enter => {
                if let Some(issue) = self.selected_issue_in_list() {
                    self.detail_history = vec![];
                    self.load_issue_detail(issue).await?;
                    self.screen = self.detail_screen_for_current();
                }
            }
            KeyCode::Char('r') => self.start_refresh_task(),
            KeyCode::Char('c') | KeyCode::Char('N') => self.start_create_issue().await?,
            KeyCode::Char('o') => {
                self.filter_mode = if self.filter_mode == IssueFilterMode::Closed {
                    IssueFilterMode::Open
                } else {
                    IssueFilterMode::Closed
                };
                self.issue_state = self.filter_mode_state_string();
                self.issue_list_state.select(Some(0));
            }
            KeyCode::Char('O') => {
                if let Some(issue) = self.selected_issue_in_list() {
                    self.open_in_browser(&issue.html_url);
                }
            }
            KeyCode::Char('d') => {
                if let Some(issue) = self.selected_issue_in_list() {
                    self.close_issue_number = issue.number;
                    self.close_comment = TextArea::default();
                    self.close_comment_insert = true;
                    self.issue_list_modal = IssueListModal::CloseWithComment;
                }
            }
            KeyCode::Char('f') => {
                let cur = IssueFilterMode::all()
                    .iter()
                    .position(|m| m == &self.filter_mode)
                    .unwrap_or(0);
                self.filter_modal_state.select(Some(cur));
                self.issue_list_modal = IssueListModal::FilterMode;
            }
            KeyCode::Char('a') => {
                if let Some(issue) = self.selected_issue_in_list() {
                    let number = issue.number;
                    let current = issue.assignees.clone();
                    self.open_assignee_modal(number, &current).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn filter_mode_state_string(&self) -> String {
        match &self.filter_mode {
            IssueFilterMode::Open
            | IssueFilterMode::AssignedToMe
            | IssueFilterMode::GroupedByAssignee
            | IssueFilterMode::TreeView => "open".into(),
            IssueFilterMode::Closed => "closed".into(),
        }
    }

    async fn handle_issue_list_modal(&mut self, key: KeyEvent) -> Result<()> {
        match self.issue_list_modal.clone() {
            IssueListModal::None => {}

            IssueListModal::CloseWithComment => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    return self.submit_close_with_comment().await;
                }
                if self.close_comment_insert {
                    match key.code {
                        KeyCode::Esc => self.close_comment_insert = false,
                        _ => { self.close_comment.input(tui_textarea::Input::from(key)); }
                    }
                } else {
                    let mut pending = self.normal_pending.take();
                    let action = apply_vim_normal(&mut self.close_comment, key, &mut pending);
                    self.normal_pending = pending;
                    match action {
                        VimAction::EnterInsert => self.close_comment_insert = true,
                        VimAction::Cancel => {
                            self.issue_list_modal = IssueListModal::None;
                        }
                        VimAction::Stay => {}
                    }
                }
            }

            IssueListModal::FilterMode => {
                let max = IssueFilterMode::all().len();
                match key.code {
                    KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Esc => {
                        self.issue_list_modal = IssueListModal::None;
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        let i = self.filter_modal_state.selected().unwrap_or(0);
                        self.filter_modal_state.select(Some((i + 1).min(max - 1)));
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        let i = self.filter_modal_state.selected().unwrap_or(0);
                        self.filter_modal_state.select(Some(i.saturating_sub(1)));
                    }
                    KeyCode::Enter => {
                        let i = self.filter_modal_state.selected().unwrap_or(0);
                        if let Some(mode) = IssueFilterMode::all().get(i) {
                            self.filter_mode = mode.clone();
                            self.issue_state = self.filter_mode_state_string();
                            if self.filter_mode == IssueFilterMode::TreeView
                                && !self.tree_loaded
                                && !self.tree_loading
                            {
                                self.start_tree_load();
                            } else {
                                self.select_first_visible();
                            }
                        }
                        self.issue_list_modal = IssueListModal::None;
                    }
                    _ => {}
                }
            }

            IssueListModal::AssigneeEdit => {
                let max = self.repo_assignees.len();
                match key.code {
                    KeyCode::Backspace | KeyCode::Esc => {
                        self.issue_list_modal = IssueListModal::None;
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        let i = self.assignee_modal_state.selected().unwrap_or(0);
                        self.assignee_modal_state.select(Some((i + 1).min(max.saturating_sub(1))));
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        let i = self.assignee_modal_state.selected().unwrap_or(0);
                        self.assignee_modal_state.select(Some(i.saturating_sub(1)));
                    }
                    KeyCode::Char(' ') | KeyCode::Enter => {
                        if let Some(i) = self.assignee_modal_state.selected() {
                            if let Some(login) = self.repo_assignees.get(i).cloned() {
                                if self.assignee_modal_selected.contains(&login) {
                                    self.assignee_modal_selected.remove(&login);
                                } else {
                                    self.assignee_modal_selected.insert(login);
                                }
                            }
                        }
                    }
                    KeyCode::Char('s')
                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        return self.submit_assignee_modal().await;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    async fn submit_close_with_comment(&mut self) -> Result<()> {
        let comment = self.close_comment.lines().join("\n").trim_end().to_string();
        let number = self.close_issue_number;
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        match self.github.close_issue(&owner, &repo, number, &comment).await {
            Ok(updated) => {
                self.push_issue_to_cache(&updated);
                // If we're on the detail view for this same issue, update it.
                if self.current_issue.as_ref().map(|i| i.number) == Some(number) {
                    self.current_issue = Some(updated);
                    self.detail_layout = self.compute_layout();
                }
                self.issue_list_modal = IssueListModal::None;
                self.select_first_visible();
                self.status = Some(format!("Issue #{} closed", number));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    async fn open_assignee_modal(&mut self, issue_number: u64, current: &[User]) -> Result<()> {
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        if self.repo_assignees.is_empty() {
            match self.github.list_assignees(&owner, &repo).await {
                Ok(logins) => self.repo_assignees = logins,
                Err(e) => {
                    self.error = Some(format!("Failed to load assignees: {}", e));
                    return Ok(());
                }
            }
        }
        self.assignee_editing_number = issue_number;
        self.assignee_modal_selected = current.iter().map(|u| u.login.clone()).collect();
        self.assignee_modal_state
            .select(if self.repo_assignees.is_empty() { None } else { Some(0) });
        self.issue_list_modal = IssueListModal::AssigneeEdit;
        Ok(())
    }

    async fn submit_assignee_modal(&mut self) -> Result<()> {
        let number = self.assignee_editing_number;
        let assignees: Vec<String> = self.assignee_modal_selected.iter().cloned().collect();
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        match self.github.update_issue_assignees(&owner, &repo, number, &assignees).await {
            Ok(updated) => {
                self.push_issue_to_cache(&updated);
                if self.current_issue.as_ref().map(|i| i.number) == Some(number) {
                    self.current_issue = Some(updated.clone());
                    self.detail_layout = self.compute_layout();
                }
                self.issue_list_modal = IssueListModal::None;
                self.status = Some(format!("Assignees updated for #{}", number));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    // ── Issue detail with cursor + overlays ───────────────────────────────────

    /// Which detail screen the currently-loaded issue belongs to. Single
    /// source of truth for navigation — a `DetailSnapshot` or freshly loaded
    /// issue can be either an issue or a PR, so every transition into the
    /// detail view must re-derive this rather than assuming one or the other.
    fn detail_screen_for_current(&self) -> Screen {
        if self.current_issue.as_ref().map(Issue::is_pr).unwrap_or(false) {
            Screen::PrDetail
        } else {
            Screen::IssueDetail
        }
    }

    async fn handle_issue_detail(&mut self, key: KeyEvent) -> Result<()> {
        // Route modal first (close-with-comment modal is shared with the list view).
        if self.issue_list_modal != IssueListModal::None {
            return self.handle_issue_list_modal(key).await;
        }
        // Route to inline overlay handler if one is active.
        if self.detail_overlay != DetailOverlay::None {
            return self.handle_detail_overlay(key).await;
        }
        self.handle_detail_common_key(key).await
    }

    async fn handle_pr_detail(&mut self, key: KeyEvent) -> Result<()> {
        // Route modal first (close-with-comment modal is shared with the list view).
        if self.issue_list_modal != IssueListModal::None {
            return self.handle_issue_list_modal(key).await;
        }
        // Route to inline overlay handler if one is active.
        if self.detail_overlay != DetailOverlay::None {
            return self.handle_detail_overlay(key).await;
        }
        // View PR diff — unconditional here since this screen is PR-only.
        if key.code == KeyCode::Char('v') {
            return self.open_pr_diff_view().await;
        }
        self.handle_detail_common_key(key).await
    }

    /// Key handling shared by `Screen::IssueDetail` and `Screen::PrDetail` —
    /// everything except the PR-only `v` (view diff) key.
    async fn handle_detail_common_key(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            // Back to list (or parent issue if we navigated into a sub-issue)
            KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Char('h') => {
                if let Some(snap) = self.detail_history.pop() {
                    self.current_issue = Some(snap.issue);
                    self.timeline = snap.timeline;
                    self.project_fields = snap.project_fields;
                    self.pr_reviews = snap.pr_reviews;
                    self.pr_head_sha = snap.pr_head_sha;
                    self.pr_node_id = snap.pr_node_id;
                    self.pr_checks = snap.pr_checks;
                    self.sub_issues = snap.sub_issues;
                    self.sub_issue_children = snap.sub_issue_children;
                    self.sub_issues_loading = false;
                    self.sub_issues_rx = None;
                    self.detail_scroll = snap.detail_scroll;
                    self.detail_cursor = snap.detail_cursor;
                    self.detail_layout = snap.detail_layout;
                    self.screen = self.detail_screen_for_current();
                } else {
                    self.screen = Screen::IssueList;
                }
            }
            // Cursor movement
            KeyCode::Char('j') | KeyCode::Down => {
                let max = self.detail_layout.total_lines.saturating_sub(1);
                self.detail_cursor = (self.detail_cursor + 1).min(max);
                self.scroll_to_cursor();
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.detail_cursor = self.detail_cursor.saturating_sub(1);
                self.scroll_to_cursor();
            }
            // Ctrl+D / Ctrl+U: half-page scroll (d is now close-with-comment)
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let step = (self.detail_view_height / 2).max(1);
                let max = self.detail_layout.total_lines.saturating_sub(1);
                self.detail_cursor = (self.detail_cursor + step).min(max);
                self.scroll_to_cursor();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let step = (self.detail_view_height / 2).max(1);
                self.detail_cursor = self.detail_cursor.saturating_sub(step);
                self.scroll_to_cursor();
            }
            // Close with comment
            KeyCode::Char('d') => {
                if let Some(issue) = &self.current_issue {
                    self.close_issue_number = issue.number;
                    self.close_comment = TextArea::default();
                    self.close_comment_insert = true;
                    self.issue_list_modal = IssueListModal::CloseWithComment;
                }
            }
            KeyCode::Char('g') => {
                self.detail_cursor = 0;
                self.detail_scroll = 0;
            }
            KeyCode::Char('G') => {
                self.jump_detail_cursor_to_bottom();
            }
            // Edit / open overlay at cursor position
            KeyCode::Char('i') | KeyCode::Char('l') | KeyCode::Enter => {
                if let DocSection::SubIssue(idx) = self.detail_layout.section_at(self.detail_cursor) {
                    let rows = self.build_sub_issue_rows();
                    if let Some(row) = rows.get(idx) {
                        let number = row.number;
                        if let Some(issue) = self.sub_issues.iter().find(|i| i.number == number).cloned() {
                            // Save current state before drilling in
                            if let Some(current) = self.current_issue.clone() {
                                self.detail_history.push(DetailSnapshot {
                                    issue: current,
                                    timeline: self.timeline.clone(),
                                    project_fields: self.project_fields.clone(),
                                    pr_reviews: self.pr_reviews.clone(),
                                    pr_head_sha: self.pr_head_sha.clone(),
                                    pr_node_id: self.pr_node_id.clone(),
                                    pr_checks: self.pr_checks.clone(),
                                    sub_issues: self.sub_issues.clone(),
                                    sub_issue_children: self.sub_issue_children.clone(),
                                    detail_scroll: self.detail_scroll,
                                    detail_cursor: self.detail_cursor,
                                    detail_layout: self.detail_layout.clone(),
                                });
                            }
                            self.load_issue_detail(issue).await?;
                            self.screen = self.detail_screen_for_current();
                        }
                    }
                } else {
                    self.open_overlay_at_cursor();
                }
            }
            // Jump cursor to first project field
            KeyCode::Char('p') => {
                if let Some(&line) = self.detail_layout.field_lines.first() {
                    self.detail_cursor = line;
                    self.scroll_to_cursor();
                }
            }
            // Add comment (always opens comment overlay)
            KeyCode::Char('c') => {
                self.comment_input = TextArea::default();
                self.detail_overlay = DetailOverlay::Comment;
                self.detail_overlay_insert = true;
            }
            // Refresh
            KeyCode::Char('r') => {
                self.refresh_issue_detail().await?;
            }
            // Open in browser
            KeyCode::Char('O') => {
                if let Some(url) = self.current_issue.as_ref().map(|i| i.html_url.clone()) {
                    self.open_in_browser(&url);
                }
            }
            // Edit assignees
            KeyCode::Char('a') => {
                if let Some(issue) = self.current_issue.clone() {
                    self.open_assignee_modal(issue.number, &issue.assignees).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn open_overlay_at_cursor(&mut self) {
        match self.detail_layout.section_at(self.detail_cursor) {
            DocSection::Title => {
                let title = self
                    .current_issue
                    .as_ref()
                    .map(|i| i.title.clone())
                    .unwrap_or_default();
                self.edit_title = TextArea::new(vec![title]);
                self.detail_overlay = DetailOverlay::Title;
                self.detail_overlay_insert = true;
            }
            DocSection::Body => {
                let body_raw = self
                    .current_issue
                    .as_ref()
                    .and_then(|i| i.body.as_deref())
                    .unwrap_or("")
                    .trim_end()
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                let body_lines: Vec<String> =
                    body_raw.split('\n').map(String::from).collect();
                self.edit_body = if body_lines.is_empty() || body_raw.is_empty() {
                    TextArea::default()
                } else {
                    TextArea::new(body_lines)
                };
                self.detail_overlay = DetailOverlay::Body;
                self.detail_overlay_insert = false;
                // Scroll so the description separator is visible near the top.
                self.detail_scroll = self.detail_layout.body_start.saturating_sub(2);
            }
            DocSection::Field(idx) => {
                if let Some(field) = self.project_fields.get(idx).cloned() {
                    self.detail_field_idx = idx;
                    self.setup_field_edit_overlay(&field);
                    self.detail_overlay = DetailOverlay::Field;
                }
            }
            DocSection::SubIssue(_) | DocSection::Other => {}
        }
    }

    fn setup_field_edit_overlay(&mut self, field: &ProjectField) {
        match field.field_type {
            ProjectFieldType::SingleSelect | ProjectFieldType::Iteration => {
                let cur_idx = field
                    .current_option_id
                    .as_ref()
                    .and_then(|id| field.options.iter().position(|o| &o.id == id))
                    .unwrap_or(0);
                self.field_option_state.select(Some(cur_idx));
                self.detail_overlay_insert = false;
            }
            _ => {
                self.field_edit_input = TextArea::new(vec![field.value.clone()]);
                self.detail_overlay_insert = true;
            }
        }
    }

    // ── Overlay key handlers ──────────────────────────────────────────────────

    async fn handle_detail_overlay(&mut self, key: KeyEvent) -> Result<()> {
        match self.detail_overlay.clone() {
            DetailOverlay::Title => self.handle_title_overlay(key).await,
            DetailOverlay::Body => self.handle_body_overlay(key).await,
            DetailOverlay::Field => self.handle_field_overlay(key).await,
            DetailOverlay::Comment => self.handle_comment_overlay(key).await,
            DetailOverlay::None => Ok(()),
        }
    }

    async fn handle_title_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.save_title_overlay().await;
        }
        if self.detail_overlay_insert {
            match key.code {
                KeyCode::Esc => self.detail_overlay_insert = false,
                _ => { self.edit_title.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.edit_title, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.detail_overlay_insert = true,
                VimAction::Cancel => {
                    self.detail_overlay = DetailOverlay::None;
                    self.detail_overlay_insert = false;
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    async fn save_title_overlay(&mut self) -> Result<()> {
        let new_title = self.edit_title.lines().join("").trim().to_string();
        if new_title.is_empty() {
            self.error = Some("Title cannot be empty".into());
            return Ok(());
        }
        let current_body = self
            .current_issue
            .as_ref()
            .and_then(|i| i.body.clone())
            .unwrap_or_default();
        let (owner, repo, number) = match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => (r.owner.clone(), r.name.clone(), i.number),
            _ => return Ok(()),
        };
        match self
            .github
            .update_issue(&owner, &repo, number, &new_title, &current_body)
            .await
        {
            Ok(updated) => {
                self.push_issue_to_cache(&updated);
                self.current_issue = Some(updated);
                self.detail_layout = self.compute_layout();
                self.status = Some("Title updated".into());
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.detail_overlay = DetailOverlay::None;
        self.detail_overlay_insert = false;
        Ok(())
    }

    async fn handle_body_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.save_body_overlay().await;
        }
        if self.detail_overlay_insert {
            match key.code {
                KeyCode::Esc => self.detail_overlay_insert = false,
                _ => { self.edit_body.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.edit_body, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.detail_overlay_insert = true,
                VimAction::Cancel => {
                    self.detail_overlay = DetailOverlay::None;
                    self.detail_overlay_insert = false;
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    async fn save_body_overlay(&mut self) -> Result<()> {
        let new_body = self.edit_body.lines().join("\n").trim_end().to_string();
        let current_title = self
            .current_issue
            .as_ref()
            .map(|i| i.title.clone())
            .unwrap_or_default();
        let (owner, repo, number) = match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => (r.owner.clone(), r.name.clone(), i.number),
            _ => return Ok(()),
        };
        match self
            .github
            .update_issue(&owner, &repo, number, &current_title, &new_body)
            .await
        {
            Ok(updated) => {
                self.push_issue_to_cache(&updated);
                self.current_issue = Some(updated);
                self.detail_layout = self.compute_layout();
                self.status = Some("Description updated".into());
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.detail_overlay = DetailOverlay::None;
        self.detail_overlay_insert = false;
        Ok(())
    }

    async fn handle_field_overlay(&mut self, key: KeyEvent) -> Result<()> {
        let idx = self.detail_field_idx;
        let field_type = self.project_fields.get(idx).map(|f| f.field_type.clone());

        match field_type {
            Some(ProjectFieldType::SingleSelect) | Some(ProjectFieldType::Iteration) => match key.code {
                KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Esc => {
                    self.detail_overlay = DetailOverlay::None;
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    let max = self.project_fields[idx].options.len().saturating_sub(1);
                    let i = self.field_option_state.selected().unwrap_or(0);
                    self.field_option_state.select(Some((i + 1).min(max)));
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    let i = self.field_option_state.selected().unwrap_or(0);
                    self.field_option_state.select(Some(i.saturating_sub(1)));
                }
                KeyCode::Enter => self.submit_field_overlay().await?,
                _ => {}
            },
            Some(_) => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    return self.save_field_overlay().await;
                }
                if self.detail_overlay_insert {
                    match key.code {
                        KeyCode::Esc => self.detail_overlay_insert = false,
                        _ => { self.field_edit_input.input(tui_textarea::Input::from(key)); }
                    }
                } else {
                    let mut pending = self.normal_pending.take();
                    let action = apply_vim_normal(&mut self.field_edit_input, key, &mut pending);
                    self.normal_pending = pending;
                    match action {
                        VimAction::EnterInsert => self.detail_overlay_insert = true,
                        VimAction::Cancel => {
                            self.detail_overlay = DetailOverlay::None;
                            self.detail_overlay_insert = false;
                        }
                        VimAction::Stay => {}
                    }
                }
            }
            None => {
                self.detail_overlay = DetailOverlay::None;
            }
        }
        Ok(())
    }

    async fn submit_field_overlay(&mut self) -> Result<()> {
        let idx = self.detail_field_idx;
        let field = match self.project_fields.get(idx).cloned() {
            Some(f) => f,
            None => {
                self.detail_overlay = DetailOverlay::None;
                return Ok(());
            }
        };
        let oi = self.field_option_state.selected().unwrap_or(0);
        let opt = match field.options.get(oi) {
            Some(o) => o.clone(),
            None => {
                self.detail_overlay = DetailOverlay::None;
                return Ok(());
            }
        };
        let value = match field.field_type {
            ProjectFieldType::Iteration => serde_json::json!({ "iterationId": opt.id }),
            _ => serde_json::json!({ "singleSelectOptionId": opt.id }),
        };
        match self
            .github
            .update_project_field(&field.project_id, &field.item_id, &field.field_id, value)
            .await
        {
            Ok(()) => {
                if let Some(f) = self.project_fields.get_mut(idx) {
                    f.value = opt.name.clone();
                    f.current_option_id = Some(opt.id.clone());
                }
                self.status = Some(format!("Updated \"{}\"", field.name));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.detail_overlay = DetailOverlay::None;
        Ok(())
    }

    async fn save_field_overlay(&mut self) -> Result<()> {
        let idx = self.detail_field_idx;
        let field = match self.project_fields.get(idx).cloned() {
            Some(f) => f,
            None => {
                self.detail_overlay = DetailOverlay::None;
                return Ok(());
            }
        };
        let raw = self.field_edit_input.lines().join("").trim().to_string();
        let value = match field.field_type {
            ProjectFieldType::Number => match raw.parse::<f64>() {
                Ok(n) => serde_json::json!({ "number": n }),
                Err(_) => {
                    self.error = Some("Invalid number".into());
                    return Ok(());
                }
            },
            ProjectFieldType::Date => serde_json::json!({ "date": raw }),
            ProjectFieldType::Text => serde_json::json!({ "text": raw }),
            _ => {
                self.detail_overlay = DetailOverlay::None;
                return Ok(());
            }
        };
        match self
            .github
            .update_project_field(&field.project_id, &field.item_id, &field.field_id, value)
            .await
        {
            Ok(()) => {
                if let Some(f) = self.project_fields.get_mut(idx) {
                    f.value = raw;
                }
                self.status = Some(format!("Updated \"{}\"", field.name));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.detail_overlay = DetailOverlay::None;
        self.detail_overlay_insert = false;
        Ok(())
    }

    async fn handle_comment_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.submit_comment_overlay().await;
        }
        if self.detail_overlay_insert {
            match key.code {
                KeyCode::Esc => self.detail_overlay_insert = false,
                _ => { self.comment_input.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.comment_input, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.detail_overlay_insert = true,
                VimAction::Cancel => {
                    self.detail_overlay = DetailOverlay::None;
                    self.detail_overlay_insert = false;
                    self.comment_input = TextArea::default();
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    async fn submit_comment_overlay(&mut self) -> Result<()> {
        let body = self.comment_input.lines().join("\n");
        if body.trim().is_empty() {
            self.error = Some("Comment cannot be empty".into());
            return Ok(());
        }
        let number = match &self.current_issue {
            Some(i) => i.number,
            None => return Ok(()),
        };
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        match self.github.add_comment(&owner, &repo, number, body).await {
            Ok(comment) => {
                self.timeline.push(TimelineEvent::from_comment(comment));
                self.detail_layout = self.compute_layout();
                self.status = Some("Comment added".into());
                self.detail_overlay = DetailOverlay::None;
                self.detail_overlay_insert = false;
                self.comment_input = TextArea::default();
                // Move cursor to the new comment (content_end is the trailing
                // blank line after it; back up one more to land on its body).
                self.detail_cursor = self.detail_layout.content_end.saturating_sub(1);
                self.scroll_to_cursor();
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    // ── Template / create / edit screens (unchanged) ──────────────────────────

    async fn start_create_issue(&mut self) -> Result<()> {
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        match self.github.get_templates(&owner, &repo).await {
            Ok(templates) => {
                self.templates = templates;
                if self.templates.is_empty() {
                    self.init_create_form(None);
                    self.screen = Screen::CreateIssue;
                } else {
                    self.template_list_state.select(Some(0));
                    self.screen = Screen::TemplateSelect;
                }
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    fn init_create_form(&mut self, template_body: Option<&str>) {
        self.create_title = TextArea::default();
        self.create_labels = TextArea::default();
        self.create_body = match template_body {
            Some(body) => TextArea::new(body.lines().map(String::from).collect()),
            None => TextArea::default(),
        };
        self.create_focus = CreateFocus::Title;
        self.input_mode = InputMode::Insert;
    }

    async fn handle_template_select(&mut self, key: KeyEvent) -> Result<()> {
        let max = self.templates.len();
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => self.screen = Screen::IssueList,
            KeyCode::Char('j') | KeyCode::Down => {
                let i = self.template_list_state.selected().unwrap_or(0);
                self.template_list_state.select(Some((i + 1).min(max)));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.template_list_state.selected().unwrap_or(0);
                self.template_list_state.select(Some(i.saturating_sub(1)));
            }
            KeyCode::Enter => {
                let i = self.template_list_state.selected().unwrap_or(0);
                let body = if i > 0 {
                    self.templates.get(i - 1).map(|t| t.content.clone())
                } else {
                    None
                };
                let body_ref = body.as_deref();
                self.init_create_form(body_ref);
                self.screen = Screen::CreateIssue;
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_create_issue(&mut self, key: KeyEvent) -> Result<()> {
        if self.input_mode == InputMode::Insert {
            match key.code {
                KeyCode::Esc => self.input_mode = InputMode::Normal,
                KeyCode::Tab => self.cycle_create_focus(true),
                _ => {
                    let input = tui_textarea::Input::from(key);
                    match self.create_focus {
                        CreateFocus::Title => { self.create_title.input(input); }
                        CreateFocus::Body => { self.create_body.input(input); }
                        CreateFocus::Labels => { self.create_labels.input(input); }
                    }
                }
            }
        } else {
            // Ctrl+S submits from any field
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                return self.submit_create_issue().await;
            }
            // Tab/BackTab always switches fields in normal mode
            match key.code {
                KeyCode::Tab => { self.cycle_create_focus(true); return Ok(()); }
                KeyCode::BackTab => { self.cycle_create_focus(false); return Ok(()); }
                _ => {}
            }
            // Route remaining keys through vim normal mode for the focused textarea
            let mut pending = self.normal_pending.take();
            let action = match self.create_focus {
                CreateFocus::Title  => apply_vim_normal(&mut self.create_title,  key, &mut pending),
                CreateFocus::Body   => apply_vim_normal(&mut self.create_body,   key, &mut pending),
                CreateFocus::Labels => apply_vim_normal(&mut self.create_labels, key, &mut pending),
            };
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.input_mode = InputMode::Insert,
                VimAction::Cancel      => self.screen = Screen::IssueList,
                VimAction::Stay        => {}
            }
        }
        Ok(())
    }

    fn cycle_create_focus(&mut self, forward: bool) {
        self.create_focus = if forward {
            match self.create_focus {
                CreateFocus::Title => CreateFocus::Body,
                CreateFocus::Body => CreateFocus::Labels,
                CreateFocus::Labels => CreateFocus::Title,
            }
        } else {
            match self.create_focus {
                CreateFocus::Title => CreateFocus::Labels,
                CreateFocus::Body => CreateFocus::Title,
                CreateFocus::Labels => CreateFocus::Body,
            }
        };
    }

    async fn submit_create_issue(&mut self) -> Result<()> {
        let title = self.create_title.lines().join("").trim().to_string();
        if title.is_empty() {
            self.error = Some("Title cannot be empty".into());
            return Ok(());
        }
        let body = self.create_body.lines().join("\n").trim_end().to_string();
        let labels_raw = self.create_labels.lines().join("");
        let labels: Vec<String> = labels_raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let (owner, repo, project_number) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone(), r.project_number),
            None => return Ok(()),
        };

        let req = CreateIssueRequest { title, body, labels };
        let issue = match self.github.create_issue(&owner, &repo, req).await {
            Ok(i) => i,
            Err(e) => { self.error = Some(e.to_string()); return Ok(()); }
        };

        // If the repo has a project configured, add the new issue to it so
        // project fields are immediately visible in the detail view.
        if let Some(pnum) = project_number {
            // Resolve project node ID once and cache it.
            if self.project_node_id.is_none() {
                match self.github.get_project_node_id(&owner, pnum).await {
                    Ok(id) => self.project_node_id = Some(id),
                    Err(e) => self.error = Some(format!("Project lookup: {}", e)),
                }
            }
            if let Some(proj_id) = self.project_node_id.clone() {
                if let Err(e) = self.github
                    .add_issue_to_project(&proj_id, &issue.node_id)
                    .await
                {
                    self.error = Some(format!("Add to project: {}", e));
                }
            }
        }

        self.push_issue_to_cache(&issue);
        self.input_mode = InputMode::Normal;
        // Navigate directly to the detail view so project fields are visible.
        self.load_issue_detail(issue).await?;
        self.screen = self.detail_screen_for_current();
        Ok(())
    }

    async fn handle_edit_issue(&mut self, key: KeyEvent) -> Result<()> {
        if self.input_mode == InputMode::Insert {
            match key.code {
                KeyCode::Esc => self.input_mode = InputMode::Normal,
                KeyCode::Tab => {
                    self.edit_focus = match self.edit_focus {
                        EditFocus::Title => EditFocus::Body,
                        EditFocus::Body => EditFocus::Title,
                    };
                }
                _ => {
                    let input = tui_textarea::Input::from(key);
                    match self.edit_focus {
                        EditFocus::Title => { self.edit_title.input(input); }
                        EditFocus::Body => { self.edit_body.input(input); }
                    }
                }
            }
        } else {
            if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                return self.submit_edit_issue().await;
            }
            match key.code {
                KeyCode::Tab => {
                    self.edit_focus = match self.edit_focus {
                        EditFocus::Title => EditFocus::Body,
                        EditFocus::Body => EditFocus::Title,
                    };
                    return Ok(());
                }
                _ => {}
            }
            let mut pending = self.normal_pending.take();
            let action = match self.edit_focus {
                EditFocus::Title => apply_vim_normal(&mut self.edit_title, key, &mut pending),
                EditFocus::Body  => apply_vim_normal(&mut self.edit_body,  key, &mut pending),
            };
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.input_mode = InputMode::Insert,
                VimAction::Cancel => {
                    self.screen = self.detail_screen_for_current();
                    self.input_mode = InputMode::Normal;
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    async fn submit_edit_issue(&mut self) -> Result<()> {
        let title = self.edit_title.lines().join("").trim().to_string();
        if title.is_empty() {
            self.error = Some("Title cannot be empty".into());
            return Ok(());
        }
        let body = self.edit_body.lines().join("\n");
        let number = match &self.current_issue {
            Some(i) => i.number,
            None => return Ok(()),
        };
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        match self.github.update_issue(&owner, &repo, number, &title, &body).await {
            Ok(updated) => {
                self.push_issue_to_cache(&updated);
                self.current_issue = Some(updated);
                self.status = Some("Issue updated".into());
                self.input_mode = InputMode::Normal;
                self.screen = self.detail_screen_for_current();
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    async fn handle_add_comment(&mut self, key: KeyEvent) -> Result<()> {
        if self.input_mode == InputMode::Insert {
            match key.code {
                KeyCode::Esc => self.input_mode = InputMode::Normal,
                _ => { self.comment_input.input(tui_textarea::Input::from(key)); }
            }
        } else {
            match key.code {
                KeyCode::Char('q') | KeyCode::Backspace => {
                    self.screen = self.detail_screen_for_current();
                    self.input_mode = InputMode::Normal;
                }
                KeyCode::Char('i') => self.input_mode = InputMode::Insert,
                KeyCode::Enter => self.submit_comment_standalone().await?,
                _ => {}
            }
        }
        Ok(())
    }

    // ── Discussion tab ────────────────────────────────────────────────────────

    pub fn start_discussion_load(&mut self) {
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return,
        };
        let (tx, rx) = mpsc::channel::<DiscRefreshUpdate>(4);
        self.disc_refresh_rx = Some(rx);
        self.disc_loading = true;
        self.status = Some("Loading discussions…".into());
        let github = self.github.clone();
        tokio::spawn(async move {
            match github.list_discussions(&owner, &repo).await {
                Ok(items) => { let _ = tx.send(DiscRefreshUpdate::Done(items)).await; }
                Err(e) => { let _ = tx.send(DiscRefreshUpdate::Error(e.to_string())).await; }
            }
        });
    }

    pub fn apply_disc_update(&mut self, update: DiscRefreshUpdate) {
        match update {
            DiscRefreshUpdate::Done(items) => {
                self.discussion_items = items;
                self.discussion_list_state.select(
                    if self.discussion_items.is_empty() { None } else { Some(0) }
                );
                self.disc_loading = false;
                self.status = Some(format!("{} discussions", self.discussion_items.len()));
            }
            DiscRefreshUpdate::Error(e) => {
                self.error = Some(e);
                self.disc_loading = false;
            }
        }
    }

    async fn handle_discussion_list(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => {
                self.screen = Screen::Work;
                self.home_tab = HomeTab::Repos;
            }
            KeyCode::Tab => {
                if self.pull_requests.is_empty() && !self.pr_loading {
                    self.start_pr_load();
                }
                self.issue_list_tab = IssueListTab::PullRequests;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let max = self.discussion_items.len().saturating_sub(1);
                let i = self.discussion_list_state.selected().unwrap_or(0);
                self.discussion_list_state.select(Some((i + 1).min(max)));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.discussion_list_state.selected().unwrap_or(0);
                self.discussion_list_state.select(Some(i.saturating_sub(1)));
            }
            KeyCode::Char('g') => self.discussion_list_state.select(Some(0)),
            KeyCode::Char('G') => {
                self.discussion_list_state.select(
                    Some(self.discussion_items.len().saturating_sub(1))
                );
            }
            KeyCode::Enter => {
                let i = self.discussion_list_state.selected().unwrap_or(0);
                if let Some(issue) = self.discussion_items.get(i).cloned() {
                    self.open_thread_view(issue).await?;
                }
            }
            KeyCode::Char('r') => self.start_discussion_load(),
            KeyCode::Char('O') => {
                let i = self.discussion_list_state.selected().unwrap_or(0);
                if let Some(issue) = self.discussion_items.get(i) {
                    let url = issue.html_url.clone();
                    self.open_in_browser(&url);
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ── Pull Requests tab ────────────────────────────────────────────────────

    pub fn start_pr_load(&mut self) {
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return,
        };
        let (tx, rx) = mpsc::channel::<DiscRefreshUpdate>(4);
        self.pr_refresh_rx = Some(rx);
        self.pr_loading = true;
        self.status = Some("Loading pull requests…".into());
        let github = self.github.clone();
        tokio::spawn(async move {
            match github.list_pull_requests(&owner, &repo, "all").await {
                Ok(items) => { let _ = tx.send(DiscRefreshUpdate::Done(items)).await; }
                Err(e) => { let _ = tx.send(DiscRefreshUpdate::Error(e.to_string())).await; }
            }
        });
    }

    pub fn apply_pr_update(&mut self, update: DiscRefreshUpdate) {
        match update {
            DiscRefreshUpdate::Done(items) => {
                self.pull_requests = items;
                self.pr_list_state.select(
                    if self.displayed_prs().is_empty() { None } else { Some(0) }
                );
                self.pr_loading = false;
                self.status = Some(format!("{} pull requests", self.pull_requests.len()));
            }
            DiscRefreshUpdate::Error(e) => {
                self.error = Some(e);
                self.pr_loading = false;
            }
        }
    }

    pub fn displayed_prs(&self) -> Vec<&Issue> {
        self.pull_requests
            .iter()
            .filter(|i| if self.pr_show_closed { i.state != "open" } else { i.state == "open" })
            .collect()
    }

    async fn handle_pr_list(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => {
                self.screen = Screen::Work;
                self.home_tab = HomeTab::Repos;
            }
            KeyCode::Tab => self.issue_list_tab = IssueListTab::Issues,
            KeyCode::Char('j') | KeyCode::Down => {
                let max = self.displayed_prs().len().saturating_sub(1);
                let i = self.pr_list_state.selected().unwrap_or(0);
                self.pr_list_state.select(Some((i + 1).min(max)));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let i = self.pr_list_state.selected().unwrap_or(0);
                self.pr_list_state.select(Some(i.saturating_sub(1)));
            }
            KeyCode::Char('g') => self.pr_list_state.select(Some(0)),
            KeyCode::Char('G') => {
                self.pr_list_state.select(
                    Some(self.displayed_prs().len().saturating_sub(1))
                );
            }
            KeyCode::Char('o') => {
                self.pr_show_closed = !self.pr_show_closed;
                self.pr_list_state.select(
                    if self.displayed_prs().is_empty() { None } else { Some(0) }
                );
            }
            KeyCode::Enter => {
                let i = self.pr_list_state.selected().unwrap_or(0);
                if let Some(pr) = self.displayed_prs().get(i).map(|i| (*i).clone()) {
                    self.detail_history = vec![];
                    self.load_issue_detail(pr).await?;
                    self.screen = self.detail_screen_for_current();
                }
            }
            KeyCode::Char('r') => self.start_pr_load(),
            KeyCode::Char('O') => {
                let i = self.pr_list_state.selected().unwrap_or(0);
                if let Some(pr) = self.displayed_prs().get(i) {
                    let url = pr.html_url.clone();
                    self.open_in_browser(&url);
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ── Thread view ───────────────────────────────────────────────────────────

    async fn open_thread_view(&mut self, issue: Issue) -> Result<()> {
        let (owner, repo, number) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone(), issue.number),
            None => return Ok(()),
        };
        self.current_issue = Some(issue);
        self.thread_scroll = 0;
        self.thread_timeline = vec![];
        self.thread_reply = TextArea::default();
        self.thread_reply_focus = false;
        self.thread_reply_insert = false;

        match self.github.get_timeline(&owner, &repo, number).await {
            Ok(events) => {
                self.thread_timeline = events
                    .into_iter()
                    .filter(|e| matches!(e.kind, TimelineEventKind::Comment { .. }))
                    .collect();
            }
            Err(e) => self.error = Some(format!("Timeline: {}", e)),
        }
        self.screen = Screen::ThreadView;
        Ok(())
    }

    /// Counts the total rendered lines in the thread view document.
    /// Must stay in sync with `build_thread_lines` in ui/mod.rs.
    pub fn compute_thread_line_count(&self) -> u16 {
        let issue = match &self.current_issue {
            Some(i) => i,
            None => return 0,
        };
        let mut count = 0u16;
        count += 1; // header line
        let body = issue.body.as_deref().unwrap_or("");
        if body.trim().is_empty() {
            count += 1; // (no description)
        } else {
            count += 1; // blank before body
            count += word_wrap(body, BODY_WRAP_WIDTH).len() as u16;
        }
        count += 1; // blank after body
        if self.thread_timeline.is_empty() {
            count += 1; // "No comments yet."
        } else {
            count += 1; // separator
            for event in &self.thread_timeline {
                count += 1; // blank before comment
                count += 1; // comment header
                if let TimelineEventKind::Comment { body, .. } = &event.kind {
                    if body.trim().is_empty() {
                        count += 1;
                    } else {
                        count += word_wrap(body, BODY_WRAP_WIDTH).len() as u16;
                    }
                }
            }
        }
        count += 1; // trailing blank
        count
    }

    async fn handle_thread_view(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            if self.thread_reply_focus {
                return self.submit_thread_reply().await;
            }
            return Ok(());
        }

        if self.thread_reply_focus {
            if self.thread_reply_insert {
                match key.code {
                    KeyCode::Esc => self.thread_reply_insert = false,
                    _ => { self.thread_reply.input(tui_textarea::Input::from(key)); }
                }
            } else {
                let mut pending = self.normal_pending.take();
                let action = apply_vim_normal(&mut self.thread_reply, key, &mut pending);
                self.normal_pending = pending;
                match action {
                    VimAction::EnterInsert => self.thread_reply_insert = true,
                    VimAction::Cancel => {
                        // Lose focus but keep reply text so it's not lost accidentally.
                        self.thread_reply_focus = false;
                        self.thread_reply_insert = false;
                    }
                    VimAction::Stay => {}
                }
            }
            return Ok(());
        }

        // Browse mode.
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => {
                self.screen = Screen::IssueList;
                self.issue_list_tab = IssueListTab::Discussion;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let total = self.compute_thread_line_count();
                let max = total.saturating_sub(self.thread_view_height);
                self.thread_scroll = (self.thread_scroll + 1).min(max);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.thread_scroll = self.thread_scroll.saturating_sub(1);
            }
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let step = (self.thread_view_height / 2).max(1);
                let total = self.compute_thread_line_count();
                let max = total.saturating_sub(self.thread_view_height);
                self.thread_scroll = (self.thread_scroll + step).min(max);
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let step = (self.thread_view_height / 2).max(1);
                self.thread_scroll = self.thread_scroll.saturating_sub(step);
            }
            KeyCode::Char('g') => self.thread_scroll = 0,
            KeyCode::Char('G') => {
                let total = self.compute_thread_line_count();
                self.thread_scroll = total.saturating_sub(self.thread_view_height);
            }
            KeyCode::Char('r') => {
                self.thread_reply_focus = true;
                self.thread_reply_insert = true;
            }
            KeyCode::Char('O') => {
                if let Some(url) = self.current_issue.as_ref().map(|i| i.html_url.clone()) {
                    self.open_in_browser(&url);
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ── PR diff view ──────────────────────────────────────────────────────────

    async fn open_pr_diff_view(&mut self) -> Result<()> {
        let (owner, repo, number) = match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => (r.owner.clone(), r.name.clone(), i.number),
            _ => return Ok(()),
        };
        self.pr_diff_scroll = 0;
        self.pr_diff = String::new();
        self.pr_diff_files = vec![];
        self.pr_diff_focus = PrDiffFocus::Diff;
        self.pr_diff_key_buffer.clear();
        self.pr_diff_overlay = PrDiffOverlay::None;
        self.status = Some("Loading diff…".into());

        match self.github.get_pr_diff(&owner, &repo, number).await {
            Ok(diff) => {
                self.pr_diff_files = compute_pr_diff_files(&diff);
                self.pr_diff = diff;
            }
            Err(e) => self.error = Some(format!("Diff: {}", e)),
        }
        self.pr_diff_file_state.select(if self.pr_diff_files.is_empty() { None } else { Some(0) });

        if self.pr_diff_for_number != Some(number) {
            self.pr_pending_comments = vec![];
            self.pr_diff_for_number = Some(number);
        }
        match self.github.list_pr_review_comments(&owner, &repo, number).await {
            Ok(comments) => self.pr_review_comments = comments,
            Err(e) => self.error = Some(format!("Review comments: {}", e)),
        }
        match self.github.get_pr_viewed_files(&owner, &repo, number).await {
            Ok(viewed) => self.pr_viewed_files = viewed,
            Err(_) => {}
        }

        self.recompute_pr_diff_positions();
        self.screen = Screen::PrDiffView;
        Ok(())
    }

    /// Recomputes hunk line-positions for the currently-selected file and snaps
    /// the cursor/visual-selection state to it. Call whenever the selected file changes.
    fn recompute_pr_diff_positions(&mut self) {
        let idx = self.pr_diff_file_state.selected().unwrap_or(0);
        let lines = pr_diff_file_lines(&self.pr_diff, &self.pr_diff_files, idx);
        self.pr_diff_line_positions = compute_diff_line_positions(&lines);
        self.pr_diff_visual_anchor = None;
        self.pr_diff_cursor = self.first_commentable_line();
    }

    fn first_commentable_line(&self) -> u16 {
        self.pr_diff_line_positions.iter().position(|p| p.is_some()).unwrap_or(0) as u16
    }

    fn last_commentable_line(&self) -> u16 {
        self.pr_diff_line_positions.iter().rposition(|p| p.is_some()).unwrap_or(0) as u16
    }

    /// Finds the nearest commentable line from `from` moving in `dir` (+1/-1).
    /// Returns `from` unchanged if there isn't one further in that direction.
    fn next_commentable_line(&self, from: u16, dir: i32) -> u16 {
        let len = self.pr_diff_line_positions.len() as i32;
        let mut i = from as i32 + dir;
        while i >= 0 && i < len {
            if self.pr_diff_line_positions[i as usize].is_some() {
                return i as u16;
            }
            i += dir;
        }
        from
    }

    fn move_pr_diff_cursor(&mut self, dir: i32, count: u16) {
        let mut cur = self.pr_diff_cursor;
        for _ in 0..count {
            let next = self.next_commentable_line(cur, dir);
            if next == cur {
                break;
            }
            cur = next;
        }
        self.pr_diff_cursor = cur;
        self.scroll_to_pr_diff_cursor();
        self.pr_comment_panel_state.select(Some(0));
    }

    /// Builds the diff pane's rendered document for the current file: one row
    /// per real diff line, plus trailing blank padding. The single source of
    /// truth for both row-counting (here) and styling (ui/pr_diff.rs's
    /// `build_diff_rows_styled`). Comment threads are looked up separately —
    /// see `pr_diff_comments_by_line` — since they're shown in the side panel
    /// rather than inlined into this document.
    pub fn pr_diff_rows(&self) -> Vec<PrDiffRow> {
        let idx = self.pr_diff_file_state.selected().unwrap_or(0);
        let lines = pr_diff_file_lines(&self.pr_diff, &self.pr_diff_files, idx);
        let mut rows: Vec<PrDiffRow> = (0..lines.len() as u16).map(PrDiffRow::Source).collect();
        for _ in 0..DETAIL_BOTTOM_PADDING {
            rows.push(PrDiffRow::Blank);
        }
        rows
    }

    /// Resolves a (line, side) target — the same shape GitHub's review
    /// comment API and our local notes both use — to the diff row index it
    /// falls on in the currently selected file, if any.
    fn resolve_diff_target_row(&self, line: u32, side: &str) -> Option<u16> {
        self.pr_diff_line_positions
            .iter()
            .position(|p| {
                p.map(|pos| if side == "LEFT" { pos.old_line == Some(line) } else { pos.new_line == Some(line) })
                    .unwrap_or(false)
            })
            .map(|i| i as u16)
    }

    /// Resolves a multi-line anchor (`start_line`/`start_side` through
    /// `line`/`side`) to an inclusive display-row range. Each endpoint is
    /// resolved independently via `resolve_diff_target_row` so the range
    /// still tracks correctly if the diff is re-fetched at a different
    /// width; falls back to a single-row range when there's no start side
    /// (single-line note/comment) or the start side fails to resolve.
    fn resolve_diff_target_range(
        &self,
        start_line: Option<u32>,
        start_side: Option<&str>,
        line: u32,
        side: &str,
    ) -> Option<(u16, u16)> {
        let end_row = self.resolve_diff_target_row(line, side)?;
        let start_row = match (start_line, start_side) {
            (Some(sl), Some(ss)) => self.resolve_diff_target_row(sl, ss).unwrap_or(end_row),
            _ => end_row,
        };
        Some((start_row.min(end_row), start_row.max(end_row)))
    }

    /// Resolves existing (posted) review comment threads, pending (queued,
    /// not yet submitted) comments, and local notes for the currently
    /// selected file, keyed by every diff row index they span — a
    /// multi-line entry appears under each row in its range, not just the
    /// last one, so the gutter highlight and side panel both cover the full
    /// selection. Existing comments for a row come before pending ones,
    /// matching display order.
    pub fn pr_diff_comments_by_line(&self) -> HashMap<u16, Vec<PrDiffCommentEntry<'_>>> {
        let idx = self.pr_diff_file_state.selected().unwrap_or(0);
        let path = self.pr_diff_files.get(idx).map(|f| f.path.clone()).unwrap_or_default();

        // Group existing comments into threads (root id -> comments), this file only.
        let mut threads: HashMap<u64, Vec<&PrReviewComment>> = HashMap::new();
        for c in &self.pr_review_comments {
            if c.path != path {
                continue;
            }
            threads.entry(c.in_reply_to_id.unwrap_or(c.id)).or_default().push(c);
        }
        // Resolve each thread to the source line its root comment targets.
        let mut by_line: HashMap<u16, Vec<PrDiffCommentEntry>> = HashMap::new();
        for (root_id, mut comments) in threads {
            comments.sort_by(|a, b| a.created_at.cmp(&b.created_at));
            let root = comments.iter().find(|c| c.id == root_id).or(comments.first());
            let Some(root) = root else { continue };
            let Some(line) = root.line.or(root.original_line) else { continue };
            let side = root.side.as_deref().unwrap_or("RIGHT");
            if let Some((start_row, end_row)) =
                self.resolve_diff_target_range(root.start_line, root.start_side.as_deref(), line, side)
            {
                for row in start_row..=end_row {
                    by_line.entry(row).or_default().extend(comments.iter().copied().map(PrDiffCommentEntry::Existing));
                }
            }
        }

        for p in &self.pr_pending_comments {
            if p.path == path {
                for row in p.display_start..=p.display_end {
                    by_line.entry(row).or_default().push(PrDiffCommentEntry::Pending(p));
                }
            }
        }

        let (owner, repo, number) = match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => (r.owner.as_str(), r.name.as_str(), i.number),
            _ => ("", "", 0),
        };
        for (note_idx, n) in self.diff_notes.iter().enumerate() {
            if n.owner != owner || n.repo != repo || n.pr_number != number || n.path.as_deref() != Some(path.as_str()) {
                continue;
            }
            let (Some(line), Some(side)) = (n.line, n.side.as_deref()) else { continue };
            if let Some((start_row, end_row)) = self.resolve_diff_target_range(n.start_line, n.start_side.as_deref(), line, side) {
                for row in start_row..=end_row {
                    by_line.entry(row).or_default().push(PrDiffCommentEntry::Note(note_idx, n));
                }
            }
        }

        by_line
    }

    fn pr_diff_row_of_cursor(&self) -> u16 {
        // `pr_diff_rows()` is `Source(0), Source(1), ..., Blank...`, so the
        // cursor's source-line index is also its row index.
        self.pr_diff_cursor
    }

    fn scroll_to_pr_diff_cursor(&mut self) {
        let row = self.pr_diff_row_of_cursor();
        self.pr_diff_scroll = clamp_scroll_for_cursor(row, self.pr_diff_scroll, self.pr_diff_view_height);
    }

    /// Selects file `idx` and resets scroll/cursor/positions — only one file's diff is shown at a time.
    fn jump_to_pr_diff_file(&mut self, idx: usize) {
        if idx >= self.pr_diff_files.len() {
            return;
        }
        self.pr_diff_file_state.select(Some(idx));
        self.pr_diff_scroll = 0;
        self.recompute_pr_diff_positions();
    }

    /// Toggles the selected file's "viewed" state on GitHub (GraphQL-only feature).
    async fn toggle_pr_file_viewed(&mut self) -> Result<()> {
        let idx = self.pr_diff_file_state.selected().unwrap_or(0);
        let Some(file) = self.pr_diff_files.get(idx).cloned() else { return Ok(()) };
        let currently_viewed = self.pr_viewed_files.get(&file.path).copied().unwrap_or(false);
        let new_viewed = !currently_viewed;
        match self.github.mark_pr_file_viewed(&self.pr_node_id, &file.path, new_viewed).await {
            Ok(()) => {
                self.pr_viewed_files.insert(file.path.clone(), new_viewed);
                self.status = Some(format!(
                    "{} marked {}",
                    file.path,
                    if new_viewed { "viewed" } else { "unviewed" }
                ));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    /// Moves to the file `delta` positions away from the current one, wrapping
    /// around at either end (used by the `[[q` / `]]q` sequences).
    fn go_to_pr_diff_file_relative(&mut self, delta: i32) {
        if self.pr_diff_files.is_empty() {
            return;
        }
        let len = self.pr_diff_files.len() as i32;
        let cur = self.pr_diff_file_state.selected().unwrap_or(0) as i32;
        let next = ((cur + delta) % len + len) % len;
        self.jump_to_pr_diff_file(next as usize);
    }

    /// Maps a source-line index's diff position to a (line, side) pair for the
    /// GitHub review-comment API, preferring the new side.
    fn pr_diff_api_line_side(&self, idx: u16) -> Option<(u32, String)> {
        let pos = (*self.pr_diff_line_positions.get(idx as usize)?)?;
        if let Some(nl) = pos.new_line {
            Some((nl, "RIGHT".to_string()))
        } else {
            pos.old_line.map(|ol| (ol, "LEFT".to_string()))
        }
    }

    /// Index into `self.diff_notes` of the local annotation (if any) sitting
    /// on the cursor's current line, for `D` to delete.
    fn pr_diff_note_at_cursor(&self) -> Option<usize> {
        let idx = self.pr_diff_file_state.selected().unwrap_or(0);
        let path = self.pr_diff_files.get(idx).map(|f| f.path.clone())?;
        let (owner, repo, number) = match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => (r.owner.as_str(), r.name.as_str(), i.number),
            _ => return None,
        };
        let cursor = self.pr_diff_cursor;
        self.diff_notes.iter().position(|n| {
            n.owner == owner && n.repo == repo && n.pr_number == number && n.path.as_deref() == Some(path.as_str())
                && match (n.line, n.side.as_deref()) {
                    (Some(line), Some(side)) => self
                        .resolve_diff_target_range(n.start_line, n.start_side.as_deref(), line, side)
                        .is_some_and(|(start, end)| cursor >= start && cursor <= end),
                    _ => false,
                }
        })
    }

    /// Number of side-panel entries (existing/pending comments + notes)
    /// attached to the row the cursor is currently on — drives clamping for
    /// `move_pr_comment_panel_selection` and the `G` jump-to-last handler.
    fn pr_diff_panel_entry_count(&self) -> usize {
        self.pr_diff_comments_by_line().get(&self.pr_diff_cursor).map(|v| v.len()).unwrap_or(0)
    }

    /// Moves the Comments-panel selection by `delta`, clamped to the
    /// current row's entry list (which can be empty or shrink/grow as the
    /// cursor moves between rows).
    fn move_pr_comment_panel_selection(&mut self, delta: i32) {
        let len = self.pr_diff_panel_entry_count();
        if len == 0 {
            self.pr_comment_panel_state.select(Some(0));
            return;
        }
        let cur = self.pr_comment_panel_state.selected().unwrap_or(0) as i32;
        let next = (cur + delta).clamp(0, len as i32 - 1);
        self.pr_comment_panel_state.select(Some(next as usize));
    }

    /// Opens the Note overlay pre-filled for editing whichever entry is
    /// selected in the Comments panel, if it's a local note — existing
    /// (posted) and pending review comments aren't editable from here.
    fn edit_selected_panel_note(&mut self) {
        let cursor = self.pr_diff_cursor;
        let selected = self.pr_comment_panel_state.selected().unwrap_or(0);
        let by_line = self.pr_diff_comments_by_line();
        let target = match by_line.get(&cursor).and_then(|entries| entries.get(selected)) {
            Some(PrDiffCommentEntry::Note(idx, n)) => Some((*idx, n.text.clone())),
            _ => None,
        };
        drop(by_line);
        let Some((idx, text)) = target else {
            self.status = Some("Only local notes can be edited here".into());
            return;
        };
        self.start_editing_note(idx, text);
    }

    /// Opens the Note overlay pre-filled with `text`, editing `diff_notes[idx]`
    /// in place on save rather than creating a new note. Editing never
    /// repositions a note — only its text changes — so this works the same
    /// for line-anchored and general PR-level notes.
    fn start_editing_note(&mut self, idx: usize, text: String) {
        self.pr_note_input = TextArea::new(text.lines().map(String::from).collect());
        self.pr_note_insert = false;
        self.pr_note_editing = Some(idx);
        self.pr_note_target = None;
        self.pr_note_is_general = false;
        self.pr_diff_overlay = PrDiffOverlay::Note;
        self.pr_diff_focus = PrDiffFocus::Diff;
    }

    /// All `diff_notes` indices for the current PR (line-anchored and
    /// general), sorted with general notes first, then file notes grouped
    /// by path and ordered by line — the order the `AllNotes` browser
    /// displays them in.
    pub fn pr_diff_all_note_indices(&self) -> Vec<usize> {
        let (owner, repo, number) = match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => (r.owner.clone(), r.name.clone(), i.number),
            _ => return vec![],
        };
        let mut indices: Vec<usize> = self
            .diff_notes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.owner == owner && n.repo == repo && n.pr_number == number)
            .map(|(i, _)| i)
            .collect();
        indices.sort_by(|&a, &b| {
            let (na, nb) = (&self.diff_notes[a], &self.diff_notes[b]);
            match (&na.path, &nb.path) {
                (None, None) => na.created_at.cmp(&nb.created_at),
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (Some(pa), Some(pb)) => pa.cmp(pb).then(na.line.cmp(&nb.line)),
            }
        });
        indices
    }

    /// Switches to `diff_notes[note_idx]`'s file and scrolls its cursor to
    /// the note's start line — used by `AllNotes` to jump from a note to
    /// where it's anchored. No-ops (with a status message) if the note's
    /// file isn't part of this diff or it's a general note with no line.
    fn jump_to_note(&mut self, note_idx: usize) {
        let Some(note) = self.diff_notes.get(note_idx).cloned() else { return };
        let Some(path) = note.path.clone() else { return };
        let Some(file_idx) = self.pr_diff_files.iter().position(|f| f.path == path) else {
            self.status = Some("File not found in this diff".into());
            return;
        };
        self.jump_to_pr_diff_file(file_idx);
        if let (Some(line), Some(side)) = (note.line, note.side.as_deref())
            && let Some((start_row, _)) = self.resolve_diff_target_range(note.start_line, note.start_side.as_deref(), line, side)
        {
            self.pr_diff_cursor = start_row;
            self.scroll_to_pr_diff_cursor();
        }
        self.pr_diff_focus = PrDiffFocus::Diff;
        self.pr_diff_overlay = PrDiffOverlay::None;
    }

    fn handle_pr_notes_browser(&mut self, key: KeyEvent) -> Result<()> {
        let indices = self.pr_diff_all_note_indices();
        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace | KeyCode::Esc => {
                self.pr_diff_overlay = PrDiffOverlay::None;
            }
            KeyCode::Char('j') | KeyCode::Down if !indices.is_empty() => {
                let cur = self.pr_notes_browser_state.selected().unwrap_or(0);
                self.pr_notes_browser_state.select(Some((cur + 1).min(indices.len() - 1)));
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let cur = self.pr_notes_browser_state.selected().unwrap_or(0);
                self.pr_notes_browser_state.select(Some(cur.saturating_sub(1)));
            }
            KeyCode::Char('g') => self.pr_notes_browser_state.select(Some(0)),
            KeyCode::Char('G') if !indices.is_empty() => {
                self.pr_notes_browser_state.select(Some(indices.len() - 1));
            }
            KeyCode::Enter => {
                if let Some(&note_idx) = indices.get(self.pr_notes_browser_state.selected().unwrap_or(0)) {
                    if self.diff_notes.get(note_idx).is_some_and(|n| n.path.is_some()) {
                        self.jump_to_note(note_idx);
                    } else if let Some(text) = self.diff_notes.get(note_idx).map(|n| n.text.clone()) {
                        self.start_editing_note(note_idx, text);
                    }
                }
            }
            KeyCode::Char('e') => {
                if let Some(&note_idx) = indices.get(self.pr_notes_browser_state.selected().unwrap_or(0))
                    && let Some(text) = self.diff_notes.get(note_idx).map(|n| n.text.clone())
                {
                    self.start_editing_note(note_idx, text);
                }
            }
            KeyCode::Char('D') => {
                if let Some(&note_idx) = indices.get(self.pr_notes_browser_state.selected().unwrap_or(0)) {
                    self.diff_notes.remove(note_idx);
                    let _ = diff_notes::save(&self.diff_notes);
                    let new_len = self.pr_diff_all_note_indices().len();
                    let cur = self.pr_notes_browser_state.selected().unwrap_or(0);
                    self.pr_notes_browser_state.select(Some(if new_len == 0 { 0 } else { cur.min(new_len - 1) }));
                    self.status = Some("Note removed".into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn submit_pending_comment(&mut self) -> Result<()> {
        let body = self.pr_comment_input.lines().join("\n");
        if body.trim().is_empty() {
            self.error = Some("Comment cannot be empty".into());
            return Ok(());
        }
        let Some((start, end)) = self.pr_comment_target else {
            self.pr_diff_overlay = PrDiffOverlay::None;
            return Ok(());
        };
        let idx = self.pr_diff_file_state.selected().unwrap_or(0);
        let Some(path) = self.pr_diff_files.get(idx).map(|f| f.path.clone()) else {
            self.pr_diff_overlay = PrDiffOverlay::None;
            return Ok(());
        };
        let Some((line, side)) = self.pr_diff_api_line_side(end) else {
            self.error = Some("Cannot comment on this line".into());
            self.pr_diff_overlay = PrDiffOverlay::None;
            return Ok(());
        };
        let (start_line, start_side) = if start != end {
            match self.pr_diff_api_line_side(start) {
                Some((sl, ss)) => (Some(sl), Some(ss)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        self.pr_pending_comments.push(PendingReviewComment {
            path,
            line,
            side,
            start_line,
            start_side,
            body,
            display_start: start,
            display_end: end,
        });
        self.pr_diff_overlay = PrDiffOverlay::None;
        self.pr_comment_insert = false;
        self.pr_comment_input = TextArea::default();
        self.pr_comment_target = None;
        self.status = Some("Comment queued — press R to submit review".into());
        Ok(())
    }

    async fn handle_pr_comment_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.submit_pending_comment();
        }
        if self.pr_comment_insert {
            match key.code {
                KeyCode::Esc => self.pr_comment_insert = false,
                _ => { self.pr_comment_input.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.pr_comment_input, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.pr_comment_insert = true,
                VimAction::Cancel => {
                    self.pr_diff_overlay = PrDiffOverlay::None;
                    self.pr_comment_insert = false;
                    self.pr_comment_input = TextArea::default();
                    self.pr_comment_target = None;
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    /// Saves the in-progress local annotation — never sent to GitHub, just
    /// kept in `diff_notes.json` alongside the review. Editing an existing
    /// note (`pr_note_editing` set) only ever updates its text, regardless
    /// of whether it's line-anchored or general — its position never moves.
    /// Otherwise creates either a general PR-level note (`pr_note_is_general`,
    /// no file/line) or a line-anchored one resolved from `pr_note_target`,
    /// mirroring `submit_pending_comment`'s line/side resolution.
    fn submit_pr_note(&mut self) -> Result<()> {
        let text = self.pr_note_input.lines().join("\n");
        if text.trim().is_empty() {
            self.error = Some("Annotation cannot be empty".into());
            return Ok(());
        }

        if let Some(edit_idx) = self.pr_note_editing.take() {
            if let Some(existing) = self.diff_notes.get_mut(edit_idx) {
                existing.text = text;
            }
            let _ = diff_notes::save(&self.diff_notes);
            self.status = Some("Annotation updated".into());
            self.pr_diff_overlay = PrDiffOverlay::None;
            self.pr_note_insert = false;
            self.pr_note_input = TextArea::default();
            self.pr_note_target = None;
            self.pr_note_is_general = false;
            return Ok(());
        }

        let Some((owner, repo, number)) = (match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => Some((r.owner.clone(), r.name.clone(), i.number)),
            _ => None,
        }) else {
            self.pr_diff_overlay = PrDiffOverlay::None;
            return Ok(());
        };

        let note = if self.pr_note_is_general {
            DiffNote {
                owner,
                repo,
                pr_number: number,
                path: None,
                line: None,
                side: None,
                start_line: None,
                start_side: None,
                text,
                created_at: diff_notes::now(),
            }
        } else {
            let Some((start, end)) = self.pr_note_target else {
                self.pr_diff_overlay = PrDiffOverlay::None;
                return Ok(());
            };
            let idx = self.pr_diff_file_state.selected().unwrap_or(0);
            let Some(path) = self.pr_diff_files.get(idx).map(|f| f.path.clone()) else {
                self.pr_diff_overlay = PrDiffOverlay::None;
                return Ok(());
            };
            let Some((line, side)) = self.pr_diff_api_line_side(end) else {
                self.error = Some("Cannot annotate this line".into());
                self.pr_diff_overlay = PrDiffOverlay::None;
                return Ok(());
            };
            let (start_line, start_side) = if start != end {
                match self.pr_diff_api_line_side(start) {
                    Some((sl, ss)) => (Some(sl), Some(ss)),
                    None => (None, None),
                }
            } else {
                (None, None)
            };
            DiffNote {
                owner,
                repo,
                pr_number: number,
                path: Some(path),
                line: Some(line),
                side: Some(side),
                start_line,
                start_side,
                text,
                created_at: diff_notes::now(),
            }
        };
        let is_general = self.pr_note_is_general;
        self.diff_notes.push(note);
        let _ = diff_notes::save(&self.diff_notes);
        self.status = Some(if is_general { "PR note saved".into() } else { "Annotation saved".into() });
        self.pr_diff_overlay = PrDiffOverlay::None;
        self.pr_note_insert = false;
        self.pr_note_input = TextArea::default();
        self.pr_note_target = None;
        self.pr_note_is_general = false;
        Ok(())
    }

    async fn handle_pr_note_overlay(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.submit_pr_note();
        }
        if self.pr_note_insert {
            match key.code {
                KeyCode::Esc => self.pr_note_insert = false,
                _ => { self.pr_note_input.input(tui_textarea::Input::from(key)); }
            }
        } else {
            let mut pending = self.normal_pending.take();
            let action = apply_vim_normal(&mut self.pr_note_input, key, &mut pending);
            self.normal_pending = pending;
            match action {
                VimAction::EnterInsert => self.pr_note_insert = true,
                VimAction::Cancel => {
                    self.pr_diff_overlay = PrDiffOverlay::None;
                    self.pr_note_insert = false;
                    self.pr_note_input = TextArea::default();
                    self.pr_note_target = None;
                    self.pr_note_editing = None;
                }
                VimAction::Stay => {}
            }
        }
        Ok(())
    }

    async fn submit_pr_review_modal(&mut self) -> Result<()> {
        let (owner, repo, number) = match (self.current_repo(), &self.current_issue) {
            (Some(r), Some(i)) => (r.owner.clone(), r.name.clone(), i.number),
            _ => return Ok(()),
        };
        let event = match self.pr_review_event_state.selected().unwrap_or(0) {
            1 => "APPROVE",
            2 => "REQUEST_CHANGES",
            _ => "COMMENT",
        };
        let body = self.pr_review_body.lines().join("\n");
        let comments: Vec<ReviewCommentInput> =
            self.pr_pending_comments.iter().map(ReviewCommentInput::from).collect();
        match self
            .github
            .submit_pr_review(&owner, &repo, number, &self.pr_head_sha, event, &body, &comments)
            .await
        {
            Ok(()) => {
                self.pr_pending_comments = vec![];
                self.pr_diff_overlay = PrDiffOverlay::None;
                self.pr_review_body_focused = false;
                self.pr_review_body_insert = false;
                self.status = Some("Review submitted".into());
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    async fn handle_pr_review_modal(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.submit_pr_review_modal().await;
        }
        if self.pr_review_body_focused {
            if self.pr_review_body_insert {
                match key.code {
                    KeyCode::Esc => self.pr_review_body_insert = false,
                    _ => { self.pr_review_body.input(tui_textarea::Input::from(key)); }
                }
            } else {
                match key.code {
                    KeyCode::Tab => self.pr_review_body_focused = false,
                    _ => {
                        let mut pending = self.normal_pending.take();
                        let action = apply_vim_normal(&mut self.pr_review_body, key, &mut pending);
                        self.normal_pending = pending;
                        match action {
                            VimAction::EnterInsert => self.pr_review_body_insert = true,
                            VimAction::Cancel => self.pr_diff_overlay = PrDiffOverlay::None,
                            VimAction::Stay => {}
                        }
                    }
                }
            }
        } else {
            match key.code {
                KeyCode::Tab => self.pr_review_body_focused = true,
                KeyCode::Char('j') | KeyCode::Down => {
                    let i = self.pr_review_event_state.selected().unwrap_or(0);
                    self.pr_review_event_state.select(Some((i + 1).min(2)));
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    let i = self.pr_review_event_state.selected().unwrap_or(0);
                    self.pr_review_event_state.select(Some(i.saturating_sub(1)));
                }
                KeyCode::Backspace | KeyCode::Esc => {
                    self.pr_diff_overlay = PrDiffOverlay::None;
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn handle_pr_diff_view(&mut self, key: KeyEvent) -> Result<()> {
        match self.pr_diff_overlay {
            PrDiffOverlay::Comment => return self.handle_pr_comment_overlay(key).await,
            PrDiffOverlay::Review => return self.handle_pr_review_modal(key).await,
            PrDiffOverlay::Note => return self.handle_pr_note_overlay(key).await,
            PrDiffOverlay::AllNotes => return self.handle_pr_notes_browser(key),
            PrDiffOverlay::None => {}
        }

        // Accumulate `[[q` / `]]q` file-navigation sequences.
        if let KeyCode::Char(c) = key.code {
            if c == '[' || c == ']' || !self.pr_diff_key_buffer.is_empty() {
                let mut buf = std::mem::take(&mut self.pr_diff_key_buffer);
                buf.push(c);
                if buf == "[[q" {
                    self.go_to_pr_diff_file_relative(-1);
                    return Ok(());
                }
                if buf == "]]q" {
                    self.go_to_pr_diff_file_relative(1);
                    return Ok(());
                }
                if "[[q".starts_with(&buf) || "]]q".starts_with(&buf) {
                    self.pr_diff_key_buffer = buf;
                    return Ok(());
                }
                // Not a valid prefix — abandon the sequence and handle `c` normally below.
            }
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Backspace => {
                self.screen = self.detail_screen_for_current();
            }
            KeyCode::Tab => {
                self.pr_diff_focus = match self.pr_diff_focus {
                    PrDiffFocus::Diff if self.pr_diff_files.is_empty() => PrDiffFocus::Comments,
                    PrDiffFocus::Diff => PrDiffFocus::Files,
                    PrDiffFocus::Files => PrDiffFocus::Comments,
                    PrDiffFocus::Comments => PrDiffFocus::Diff,
                };
                if self.pr_diff_focus == PrDiffFocus::Comments {
                    self.pr_comment_panel_state.select(Some(0));
                }
            }
            KeyCode::Enter if self.pr_diff_focus == PrDiffFocus::Files => {
                self.pr_diff_focus = PrDiffFocus::Diff;
            }
            KeyCode::Enter if self.pr_diff_focus == PrDiffFocus::Comments => {
                self.edit_selected_panel_note();
            }
            KeyCode::Char('j') | KeyCode::Down => match self.pr_diff_focus {
                PrDiffFocus::Files => {
                    let max = self.pr_diff_files.len().saturating_sub(1);
                    let i = self.pr_diff_file_state.selected().unwrap_or(0);
                    self.jump_to_pr_diff_file((i + 1).min(max));
                }
                PrDiffFocus::Comments => self.move_pr_comment_panel_selection(1),
                PrDiffFocus::Diff => self.move_pr_diff_cursor(1, 1),
            },
            KeyCode::Char('k') | KeyCode::Up => match self.pr_diff_focus {
                PrDiffFocus::Files => {
                    let i = self.pr_diff_file_state.selected().unwrap_or(0);
                    self.jump_to_pr_diff_file(i.saturating_sub(1));
                }
                PrDiffFocus::Comments => self.move_pr_comment_panel_selection(-1),
                PrDiffFocus::Diff => self.move_pr_diff_cursor(-1, 1),
            },
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.pr_diff_focus == PrDiffFocus::Files {
                    let max = self.pr_diff_files.len().saturating_sub(1);
                    let i = self.pr_diff_file_state.selected().unwrap_or(0);
                    self.jump_to_pr_diff_file((i + 5).min(max));
                } else if self.pr_diff_focus == PrDiffFocus::Diff {
                    let step = (self.pr_diff_view_height / 2).max(1);
                    self.move_pr_diff_cursor(1, step);
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.pr_diff_focus == PrDiffFocus::Files {
                    let i = self.pr_diff_file_state.selected().unwrap_or(0);
                    self.jump_to_pr_diff_file(i.saturating_sub(5));
                } else if self.pr_diff_focus == PrDiffFocus::Diff {
                    let step = (self.pr_diff_view_height / 2).max(1);
                    self.move_pr_diff_cursor(-1, step);
                }
            }
            KeyCode::Char('g') => match self.pr_diff_focus {
                PrDiffFocus::Files => self.jump_to_pr_diff_file(0),
                PrDiffFocus::Comments => self.pr_comment_panel_state.select(Some(0)),
                PrDiffFocus::Diff => {
                    self.pr_diff_cursor = self.first_commentable_line();
                    self.scroll_to_pr_diff_cursor();
                    self.pr_comment_panel_state.select(Some(0));
                }
            },
            KeyCode::Char('G') => match self.pr_diff_focus {
                PrDiffFocus::Files => self.jump_to_pr_diff_file(self.pr_diff_files.len().saturating_sub(1)),
                PrDiffFocus::Comments => {
                    let last = self.pr_diff_panel_entry_count().saturating_sub(1);
                    self.pr_comment_panel_state.select(Some(last));
                }
                PrDiffFocus::Diff => {
                    self.pr_diff_cursor = self.last_commentable_line();
                    self.scroll_to_pr_diff_cursor();
                    self.pr_comment_panel_state.select(Some(0));
                }
            },
            KeyCode::Char('v') if self.pr_diff_focus == PrDiffFocus::Files => {
                self.toggle_pr_file_viewed().await?;
            }
            KeyCode::Char('v') if self.pr_diff_focus == PrDiffFocus::Diff => {
                self.pr_diff_visual_anchor = match self.pr_diff_visual_anchor {
                    Some(_) => None,
                    None => Some(self.pr_diff_cursor),
                };
            }
            KeyCode::Esc if self.pr_diff_focus == PrDiffFocus::Diff && self.pr_diff_visual_anchor.is_some() => {
                self.pr_diff_visual_anchor = None;
            }
            KeyCode::Char('c') if self.pr_diff_focus == PrDiffFocus::Diff => {
                let (start, end) = match self.pr_diff_visual_anchor {
                    Some(anchor) => (anchor.min(self.pr_diff_cursor), anchor.max(self.pr_diff_cursor)),
                    None => (self.pr_diff_cursor, self.pr_diff_cursor),
                };
                self.pr_diff_visual_anchor = None;
                self.pr_comment_target = Some((start, end));
                self.pr_comment_input = TextArea::default();
                self.pr_comment_insert = true;
                self.pr_diff_overlay = PrDiffOverlay::Comment;
            }
            KeyCode::Char('a') if self.pr_diff_focus == PrDiffFocus::Diff => {
                let (start, end) = match self.pr_diff_visual_anchor {
                    Some(anchor) => (anchor.min(self.pr_diff_cursor), anchor.max(self.pr_diff_cursor)),
                    None => (self.pr_diff_cursor, self.pr_diff_cursor),
                };
                self.pr_diff_visual_anchor = None;
                self.pr_note_target = Some((start, end));
                self.pr_note_input = TextArea::default();
                self.pr_note_insert = true;
                self.pr_note_editing = None;
                self.pr_note_is_general = false;
                self.pr_diff_overlay = PrDiffOverlay::Note;
            }
            KeyCode::Char('A') => {
                self.pr_diff_visual_anchor = None;
                self.pr_note_target = None;
                self.pr_note_input = TextArea::default();
                self.pr_note_insert = true;
                self.pr_note_editing = None;
                self.pr_note_is_general = true;
                self.pr_diff_overlay = PrDiffOverlay::Note;
            }
            KeyCode::Char('n') => {
                self.pr_notes_browser_state.select(Some(0));
                self.pr_diff_overlay = PrDiffOverlay::AllNotes;
            }
            KeyCode::Char('D') if self.pr_diff_focus == PrDiffFocus::Diff => {
                let cursor = self.pr_diff_cursor;
                let idx = self.pr_diff_file_state.selected().unwrap_or(0);
                let path = self.pr_diff_files.get(idx).map(|f| f.path.clone()).unwrap_or_default();
                if let Some(pos) = self.pr_pending_comments.iter().position(|p| {
                    p.path == path && p.display_start <= cursor && cursor <= p.display_end
                }) {
                    self.pr_pending_comments.remove(pos);
                    self.status = Some("Pending comment removed".into());
                } else if let Some(pos) = self.pr_diff_note_at_cursor() {
                    self.diff_notes.remove(pos);
                    let _ = diff_notes::save(&self.diff_notes);
                    self.status = Some("Annotation removed".into());
                }
            }
            KeyCode::Char('R') => {
                self.pr_review_body = TextArea::default();
                self.pr_review_body_focused = false;
                self.pr_review_body_insert = false;
                self.pr_review_event_state.select(Some(0));
                self.pr_diff_overlay = PrDiffOverlay::Review;
            }
            KeyCode::Char('O') => {
                if let Some(url) = self.current_issue.as_ref().map(|i| i.html_url.clone()) {
                    self.open_in_browser(&url);
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn submit_thread_reply(&mut self) -> Result<()> {
        let body = self.thread_reply.lines().join("\n").trim_end().to_string();
        if body.trim().is_empty() {
            self.error = Some("Reply cannot be empty".into());
            return Ok(());
        }
        let number = match &self.current_issue {
            Some(i) => i.number,
            None => return Ok(()),
        };
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        match self.github.add_comment(&owner, &repo, number, body).await {
            Ok(comment) => {
                self.thread_timeline.push(TimelineEvent::from_comment(comment));
                self.thread_reply = TextArea::default();
                self.thread_reply_focus = false;
                self.thread_reply_insert = false;
                self.status = Some("Reply posted".into());
                let total = self.compute_thread_line_count();
                self.thread_scroll = total.saturating_sub(self.thread_view_height);
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }

    async fn submit_comment_standalone(&mut self) -> Result<()> {
        let body = self.comment_input.lines().join("\n");
        if body.trim().is_empty() {
            self.error = Some("Comment cannot be empty".into());
            return Ok(());
        }
        let number = match &self.current_issue { Some(i) => i.number, None => return Ok(()) };
        let (owner, repo) = match self.current_repo() {
            Some(r) => (r.owner.clone(), r.name.clone()),
            None => return Ok(()),
        };
        match self.github.add_comment(&owner, &repo, number, body).await {
            Ok(comment) => {
                self.timeline.push(TimelineEvent::from_comment(comment));
                self.detail_layout = self.compute_layout();
                self.status = Some("Comment added".into());
                self.screen = self.detail_screen_for_current();
                self.input_mode = InputMode::Normal;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        Ok(())
    }
}

// ── Tree view helpers ─────────────────────────────────────────────────────────

/// Depth-first traversal: appends rows for `issue_num` and all its descendants.
fn add_tree_subtree(
    issue_num: u64,
    issues: &[Issue],
    children_map: &HashMap<u64, Vec<u64>>,
    depth: u8,
    is_last: bool,
    parent_continues: Vec<bool>,
    rows: &mut Vec<TreeRow>,
) {
    let idx = match issues.iter().position(|i| i.number == issue_num) {
        Some(i) => i,
        None => return,  // issue not in local cache — skip
    };
    let children = children_map.get(&issue_num).map(|v| v.as_slice()).unwrap_or(&[]);
    rows.push(TreeRow {
        issue_idx: idx,
        depth,
        is_last_child: is_last,
        parent_continues: parent_continues.clone(),
        has_children: !children.is_empty(),
    });

    // The continuation lines visible under THIS node's children:
    // For depth=0 (root) we don't draw vertical continuation lines above depth-1.
    // For depth>0 we carry forward whether this node itself continues.
    let mut child_parent_continues = parent_continues;
    if depth > 0 {
        child_parent_continues.push(!is_last);
    }

    for (ci, &child_num) in children.iter().enumerate() {
        let child_is_last = ci == children.len() - 1;
        add_tree_subtree(
            child_num,
            issues,
            children_map,
            depth + 1,
            child_is_last,
            child_parent_continues.clone(),
            rows,
        );
    }
}

// ── Sub-issue tree helper ─────────────────────────────────────────────────────

fn add_sub_issue_subtree(
    issue_num: u64,
    issues: &[Issue],
    children_map: &HashMap<u64, Vec<u64>>,
    depth: u8,
    is_last: bool,
    parent_continues: Vec<bool>,
    rows: &mut Vec<SubIssueRow>,
) {
    let issue = match issues.iter().find(|i| i.number == issue_num) {
        Some(i) => i,
        None => return,
    };
    let children = children_map.get(&issue_num).map(|v| v.as_slice()).unwrap_or(&[]);
    rows.push(SubIssueRow {
        number: issue_num,
        title: issue.title.clone(),
        state: issue.state.clone(),
        depth,
        is_last_child: is_last,
        parent_continues: parent_continues.clone(),
        has_children: !children.is_empty(),
    });

    let mut child_parent_continues = parent_continues;
    child_parent_continues.push(!is_last);

    for (ci, &child_num) in children.iter().enumerate() {
        let child_is_last = ci == children.len() - 1;
        add_sub_issue_subtree(
            child_num,
            issues,
            children_map,
            depth + 1,
            child_is_last,
            child_parent_continues.clone(),
            rows,
        );
    }
}

// ── GroupedListRow navigation helpers ────────────────────────────────────────

fn first_issue_row(rows: &[GroupedListRow]) -> Option<usize> {
    rows.iter().position(|r| matches!(r, GroupedListRow::Issue(_)))
}

fn last_issue_row(rows: &[GroupedListRow]) -> Option<usize> {
    rows.iter().rposition(|r| matches!(r, GroupedListRow::Issue(_)))
}

fn next_issue_row(rows: &[GroupedListRow], from: usize) -> usize {
    for i in (from + 1)..rows.len() {
        if matches!(rows[i], GroupedListRow::Issue(_)) {
            return i;
        }
    }
    from
}

fn prev_issue_row(rows: &[GroupedListRow], from: usize) -> usize {
    for i in (0..from).rev() {
        if matches!(rows[i], GroupedListRow::Issue(_)) {
            return i;
        }
    }
    from
}

fn is_selectable_work_row(row: &WorkListRow) -> bool {
    matches!(row, WorkListRow::AssignedIssue(_) | WorkListRow::Task(_) | WorkListRow::CompletedTask(_))
}

fn first_work_row(rows: &[WorkListRow]) -> Option<usize> {
    rows.iter().position(is_selectable_work_row)
}

fn next_work_row(rows: &[WorkListRow], from: usize) -> usize {
    for i in (from + 1)..rows.len() {
        if is_selectable_work_row(&rows[i]) {
            return i;
        }
    }
    from
}

fn prev_work_row(rows: &[WorkListRow], from: usize) -> usize {
    for i in (0..from).rev() {
        if is_selectable_work_row(&rows[i]) {
            return i;
        }
    }
    from
}

/// Finds a selectable row at or near `from` — used to keep the cursor sane
/// after a row disappears (e.g. a task is deleted) and `from` may now be out
/// of range or land on a header.
fn nearest_work_row(rows: &[WorkListRow], from: usize) -> Option<usize> {
    if from < rows.len() && is_selectable_work_row(&rows[from]) {
        return Some(from);
    }
    let fwd = next_work_row(rows, from);
    if fwd != from {
        return Some(fwd);
    }
    let bwd = prev_work_row(rows, from.min(rows.len()));
    if bwd != from {
        return Some(bwd);
    }
    first_work_row(rows)
}

pub fn build_task_detail_rows(task: &Task) -> Vec<TaskDetailRow> {
    let mut rows = vec![TaskDetailRow::Title, TaskDetailRow::Status, TaskDetailRow::Labels, TaskDetailRow::AnnotationsHeader];
    for i in 0..task.annotations.len() {
        rows.push(TaskDetailRow::Annotation(i));
    }
    rows
}

fn today_date_string() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// `base` minus `days_ago` days, both as `YYYY-MM-DD` strings.
fn date_offset_string(base: &str, days_ago: i64) -> String {
    use chrono::NaiveDate;
    let d = NaiveDate::parse_from_str(base, "%Y-%m-%d").unwrap_or_else(|_| chrono::Utc::now().date_naive());
    (d - chrono::Duration::days(days_ago)).format("%Y-%m-%d").to_string()
}

// ── Vim normal-mode engine ────────────────────────────────────────────────────

#[derive(PartialEq)]
enum VimAction {
    Stay,
    EnterInsert,
    Cancel,
}

/// Process one keypress in vim normal mode against a TextArea.
/// Returns what should happen next: stay in normal mode, enter insert mode, or cancel/close.
fn apply_vim_normal(
    ta: &mut TextArea<'static>,
    key: KeyEvent,
    pending: &mut Option<char>,
) -> VimAction {
    use tui_textarea::CursorMove;

    // Ctrl+R → redo
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('r') => { ta.redo(); return VimAction::Stay; }
            _ => {}
        }
    }

    // Handle second key of multi-key sequences (gg, dd)
    if let Some(p) = pending.take() {
        match (p, key.code) {
            ('g', KeyCode::Char('g')) => ta.move_cursor(CursorMove::Top),
            ('d', KeyCode::Char('d')) => {
                ta.move_cursor(CursorMove::Head);
                ta.delete_line_by_end();
                ta.delete_next_char(); // remove the now-empty line
            }
            _ => {} // unknown sequence — swallow silently
        }
        return VimAction::Stay;
    }

    match key.code {
        // ── Motions ──────────────────────────────────────────────────────────
        KeyCode::Char('h') | KeyCode::Left  => ta.move_cursor(CursorMove::Back),
        KeyCode::Char('j') | KeyCode::Down  => ta.move_cursor(CursorMove::Down),
        KeyCode::Char('k') | KeyCode::Up    => ta.move_cursor(CursorMove::Up),
        KeyCode::Char('l') | KeyCode::Right => ta.move_cursor(CursorMove::Forward),
        KeyCode::Char('w')  => ta.move_cursor(CursorMove::WordForward),
        KeyCode::Char('b')  => ta.move_cursor(CursorMove::WordBack),
        KeyCode::Char('e')  => ta.move_cursor(CursorMove::WordEnd),
        KeyCode::Char('{')  => ta.move_cursor(CursorMove::ParagraphBack),
        KeyCode::Char('}')  => ta.move_cursor(CursorMove::ParagraphForward),
        KeyCode::Char('0') | KeyCode::Home  => ta.move_cursor(CursorMove::Head),
        KeyCode::Char('$') | KeyCode::End   => ta.move_cursor(CursorMove::End),
        KeyCode::Char('G')  => ta.move_cursor(CursorMove::Bottom),
        KeyCode::Char('g')  => { *pending = Some('g'); }

        // ── Enter insert mode ─────────────────────────────────────────────
        KeyCode::Char('i')  => return VimAction::EnterInsert,
        KeyCode::Char('a')  => { ta.move_cursor(CursorMove::Forward); return VimAction::EnterInsert; }
        KeyCode::Char('A')  => { ta.move_cursor(CursorMove::End);     return VimAction::EnterInsert; }
        KeyCode::Char('I')  => { ta.move_cursor(CursorMove::Head);    return VimAction::EnterInsert; }
        KeyCode::Char('o')  => {
            ta.move_cursor(CursorMove::End);
            ta.insert_newline();
            return VimAction::EnterInsert;
        }
        KeyCode::Char('O')  => {
            ta.move_cursor(CursorMove::Head);
            ta.insert_newline();
            ta.move_cursor(CursorMove::Up);
            return VimAction::EnterInsert;
        }

        // ── Edit (stay in normal mode) ────────────────────────────────────
        KeyCode::Char('x')  => { ta.delete_next_char(); }
        KeyCode::Char('X')  => { ta.delete_char(); }
        KeyCode::Char('D')  => { ta.delete_line_by_end(); }
        KeyCode::Char('d')  => { *pending = Some('d'); }
        KeyCode::Char('p')  => { ta.paste(); }
        KeyCode::Char('u')  => { ta.undo(); }

        // ── Cancel ────────────────────────────────────────────────────────
        KeyCode::Backspace  => return VimAction::Cancel,

        _ => {}
    }
    VimAction::Stay
}

#[cfg(test)]
mod word_wrap_tests {
    use super::word_wrap;

    #[test]
    fn normal_text_wraps_on_word_boundaries() {
        let text = "the quick brown fox jumps over the lazy dog";
        let wrapped = word_wrap(text, 20);
        assert_eq!(wrapped, vec!["the quick brown fox", "jumps over the lazy", "dog"]);
        for l in &wrapped {
            assert!(l.len() <= 20);
        }
    }

    #[test]
    fn preserves_indentation_and_blank_lines() {
        let text = "  indented line that is long enough to wrap around\n\nnext paragraph";
        let wrapped = word_wrap(text, 20);
        assert!(wrapped.iter().all(|l| l.len() <= 20));
        assert!(wrapped.contains(&String::new()));
    }

    #[test]
    fn hard_breaks_unbreakable_long_word() {
        let long = "a".repeat(50);
        let wrapped = word_wrap(&long, 20);
        assert_eq!(wrapped.iter().map(|l| l.len()).collect::<Vec<_>>(), vec![20, 20, 10]);
        assert_eq!(wrapped.concat(), long);
    }

    #[test]
    fn empty_text_yields_one_empty_line() {
        assert_eq!(word_wrap("", 78), vec![String::new()]);
    }
}

#[cfg(test)]
mod strip_html_comments_tests {
    use super::strip_html_comments;

    #[test]
    fn removes_single_line_comment() {
        assert_eq!(strip_html_comments("before <!-- hidden --> after"), "before  after");
    }

    #[test]
    fn removes_multi_line_comment() {
        let text = "Summary\n<!--\nPlease describe your changes here.\nThanks!\n-->\nDetails";
        assert_eq!(strip_html_comments(text), "Summary\n\nDetails");
    }

    #[test]
    fn removes_multiple_comments() {
        assert_eq!(strip_html_comments("<!--a-->one<!--b-->two<!--c-->"), "onetwo");
    }

    #[test]
    fn leaves_text_without_comments_untouched() {
        assert_eq!(strip_html_comments("just plain text"), "just plain text");
    }

    #[test]
    fn drops_unterminated_comment_to_end_of_string() {
        assert_eq!(strip_html_comments("keep this <!-- never closed"), "keep this ");
    }

    #[test]
    fn collapses_blank_lines_left_behind_by_a_removed_comment_block() {
        // A common PR/issue template shape: a comment block on its own lines,
        // surrounded by blank lines on either side. Stripping the comment
        // leaves three consecutive blank lines, which should collapse to one.
        let text = "Summary\n\n<!--\nPlease describe your changes here.\n-->\n\n\nDetails";
        assert_eq!(strip_html_comments(text), "Summary\n\nDetails");
    }

    #[test]
    fn collapses_pre_existing_blank_line_runs_unrelated_to_comments() {
        assert_eq!(strip_html_comments("one\n\n\n\ntwo"), "one\n\ntwo");
    }
}

#[cfg(test)]
mod diff_line_positions_tests {
    use super::compute_diff_line_positions;

    /// A hunk header whose trailing context contains a `->` (e.g. a Python
    /// function signature) must not have its old-line-number token
    /// clobbered by that `->` also matching a `-` prefix scan.
    #[test]
    fn hunk_header_with_arrow_in_context_keeps_correct_line_numbers() {
        let lines = vec![
            "@@ -266,15 +275,28 @@ def add_max_valid_to_date(df: pl.DataFrame) -> pl.DataFrame:",
            "context line",
            "+added line",
            "-removed line",
        ];
        let positions = compute_diff_line_positions(&lines);
        assert!(positions[0].is_none());
        assert_eq!(positions[1].unwrap().old_line, Some(266));
        assert_eq!(positions[1].unwrap().new_line, Some(275));
        assert_eq!(positions[2].unwrap().new_line, Some(276));
        assert_eq!(positions[2].unwrap().old_line, None);
        assert_eq!(positions[3].unwrap().old_line, Some(267));
        assert_eq!(positions[3].unwrap().new_line, None);
    }
}
