# ruminant — agent context

Rust TUI for managing GitHub issues. Single binary, no server, reads config from `~/.config/ruminant/config.toml`.

## Stack

| Crate | Version | Role |
|---|---|---|
| ratatui | 0.29 | TUI layout + widgets |
| crossterm | 0.28 | Terminal events (`event-stream` feature) |
| tui-textarea | 0.7 | Editable text inputs inside the TUI (no word-wrap support) |
| tokio | 1 | Async runtime (`full` features) |
| reqwest | 0.12 | GitHub REST + GraphQL API calls |
| anyhow | 1 | Error handling throughout |
| futures | 0.3 | `join_all` for concurrent async requests |

Rust edition **2024**.

## Source map

```
src/
  main.rs            — tokio main, event loop, background channel drains
  config.rs          — Config / RepoConfig, reads ~/.config/ruminant/config.toml
  cache.rs           — Disk cache (JSON) for issues per repo
  app.rs             — All application state (App struct) + key handlers + business logic
  github/
    mod.rs           — re-exports GitHubClient
    client.rs        — All GitHub API calls (REST + GraphQL)
    types.rs         — Issue, User, Label, Comment, TimelineEvent, ProjectField, …
  ui/
    mod.rs           — `render()` dispatcher (Screen → screen module), module declarations
    common.rs        — shared chrome/styling helpers (layout, title/status bars, popups, labels)
    repo_select.rs   — Screen::RepoSelect
    issue_list.rs    — Screen::IssueList (flat/tree/grouped issues, Discussion + PR tabs)
    detail_common.rs — shared by issue_detail.rs + pr_detail.rs: build_issue_document,
                        inline overlay renderers. Must stay in sync with
                        App::compute_layout (see note in app.rs). Not screen-specific —
                        PR-only sections are simply absent when current_issue isn't a PR
    issue_detail.rs  — Screen::IssueDetail (plain issues): render_issue_detail only
    pr_detail.rs     — Screen::PrDetail (PRs): render_pr_detail only, adds the `v`
                        (view diff) status-bar hint
    thread_view.rs   — Screen::ThreadView (Discussion tab thread reader/reply)
    pr_diff.rs       — Screen::PrDiffView (PR diff + review comment overlays)
    forms.rs         — TemplateSelect / CreateIssue / EditIssue / AddComment screens
    modals.rs        — CloseWithComment / FilterMode / AssigneeEdit (shared by list + detail)
    help.rs          — help overlay content per screen
```

## Key enums (all in `src/app.rs`)

```rust
pub enum Screen {
    RepoSelect, IssueList, IssueDetail, PrDetail,
    TemplateSelect, CreateIssue, EditIssue, AddComment,
    ThreadView,   // inline thread reader/reply for Discussion tab
}

pub enum IssueListTab {
    Issues,      // default tab — existing issue list
    Discussion,  // PRs + issues sorted by last activity; Tab key switches
}

pub enum IssueFilterMode {
    Open, Closed, AssignedToMe, GroupedByAssignee, TreeView,
}

pub enum IssueListModal {
    None, CloseWithComment, FilterMode, AssigneeEdit,
}

pub enum DetailOverlay {
    None, Title, Body, Field, Comment,
}

pub enum DocSection {
    Title,
    Field(usize),   // index into App::project_fields
    Body,
    SubIssue(usize), // index into build_sub_issue_rows()
    Other,
}

pub enum GroupedListRow {
    AssigneeHeader(String),
    Issue(usize),  // index into App::issues
}

pub enum TreeLoadUpdate {
    Done(HashMap<u64, Vec<u64>>),  // parent number → child numbers
}

pub enum DiscRefreshUpdate {
    Done(Vec<Issue>),
    Error(String),
}

pub enum SubIssuesUpdate {
    Done { issues: Vec<Issue>, children: HashMap<u64, Vec<u64>> },
    Error(String),
}

pub struct TreeRow {
    pub issue_idx: usize,
    pub depth: u8,
    pub is_last_child: bool,
    pub parent_continues: Vec<bool>,
    pub has_children: bool,
}

pub struct SubIssueRow {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub depth: u8,
    pub is_last_child: bool,
    pub parent_continues: Vec<bool>,
    pub has_children: bool,
}

/// Saved state when drilling into a sub-issue; popped on back.
pub struct DetailSnapshot {
    pub issue: Issue,
    pub timeline: Vec<TimelineEvent>,
    pub project_fields: Vec<ProjectField>,
    pub sub_issues: Vec<Issue>,
    pub sub_issue_children: HashMap<u64, Vec<u64>>,
    pub detail_scroll: u16,
    pub detail_cursor: u16,
    pub detail_layout: DocLayout,
}

pub struct DocLayout {
    pub title_line: u16,
    pub field_lines: Vec<u16>,
    pub body_start: u16,
    pub body_end: u16,
    pub sub_issue_lines: Vec<u16>,  // one entry per sub-issue row
    pub total_lines: u16,
}
```

## App struct highlights

Notable fields — the rest are self-evident from context:

```rust
pub issues: Vec<Issue>,          // master list; all modes index into this
pub filter_mode: IssueFilterMode,
pub issue_list_modal: IssueListModal,

// Tab bar in issue list
pub issue_list_tab: IssueListTab,

// Discussion tab
pub discussion_items: Vec<Issue>,       // open PRs + issues sorted by updated_at
pub discussion_list_state: ListState,
pub disc_loading: bool,
pub disc_refresh_rx: Option<mpsc::Receiver<DiscRefreshUpdate>>,

// Thread view (opened from Discussion tab)
pub thread_timeline: Vec<TimelineEvent>,  // comment events only
pub thread_scroll: u16,
pub thread_view_height: u16,
pub thread_reply: TextArea<'static>,
pub thread_reply_focus: bool,
pub thread_reply_insert: bool,

// Assignee edit modal
pub repo_assignees: Vec<String>,           // cached once per repo, never cleared
pub assignee_modal_state: ListState,
pub assignee_modal_selected: HashSet<String>,
pub assignee_editing_number: u64,

// Tree view (issue list hierarchical mode)
pub issue_children: HashMap<u64, Vec<u64>>,  // populated by start_tree_load
pub tree_loading: bool,
pub tree_loaded: bool,
pub tree_rx: Option<mpsc::Receiver<TreeLoadUpdate>>,

// Sub-issues tree (issue detail view, between description and activity)
pub sub_issues: Vec<Issue>,                     // all recursively fetched sub-issues
pub sub_issue_children: HashMap<u64, Vec<u64>>, // parent → child numbers
pub sub_issues_loading: bool,
pub sub_issues_rx: Option<mpsc::Receiver<SubIssuesUpdate>>,

// Navigation stack for drilling into sub-issues
pub detail_history: Vec<DetailSnapshot>,  // push on Enter→SubIssue, pop on back

// Background refresh
pub refresh_rx: Option<mpsc::Receiver<RefreshUpdate>>,
```

## Navigation architecture

Key dispatch chain in `handle_key`:

```
handle_key
  └─ handle_repo_select      (Screen::RepoSelect)
  └─ handle_issue_list       (Screen::IssueList)
       └─ handle_discussion_list   (if issue_list_tab == Discussion)
       └─ handle_issue_list_modal  (if issue_list_modal != None)
  └─ handle_issue_detail     (Screen::IssueDetail)
  └─ handle_pr_detail        (Screen::PrDetail)
       Both route modal/overlay first, identically, then delegate everything
       else to the shared `handle_detail_common_key` (PrDetail additionally
       handles `v` view-diff before delegating):
       └─ handle_issue_list_modal  (if issue_list_modal != None)
       └─ handle_detail_overlay    (if detail_overlay != None)
            └─ handle_title_overlay / handle_body_overlay /
               handle_field_overlay / handle_comment_overlay
       └─ handle_detail_common_key (back/cursor/drill-into-sub-issue/etc.)
  └─ handle_template_select
  └─ handle_create_issue
  └─ handle_edit_issue
  └─ handle_add_comment
  └─ handle_thread_view      (Screen::ThreadView)
```

## Key bindings — issue list

| Key | Action |
|---|---|
| `j/k` | Move cursor (skips header rows in grouped/tree modes) |
| `g/G` | Top / bottom |
| `]/[` | Page down / up (flat mode only) |
| `Enter` | Open issue detail |
| `Tab` | Switch between Issues and Discussion tabs |
| `f` | Open filter mode modal |
| `o` | Toggle Open / Closed |
| `a` | Open assignee edit modal for selected issue |
| `d` | Close issue (opens close-with-comment modal) |
| `c` / `N` | New issue |
| `O` | Open in browser |
| `r` | Refresh from GitHub |
| `/` | Search |
| `?` | Help overlay |
| `q` | Back / quit |

## Key bindings — issue detail

| Key | Action |
|---|---|
| `j/k` | Scroll cursor |
| `Ctrl+d/u` | Half-page scroll |
| `g/G` | Top / bottom |
| `i/l/Enter` | Open inline edit overlay at cursor; if cursor is on a sub-issue row, navigate into it |
| `p` | Jump cursor to first project field |
| `c` | Add comment overlay |
| `a` | Open assignee edit modal |
| `d` | Close issue |
| `O` | Open in browser |
| `r` | Refresh |
| `Backspace/h/q` | Back to list, or back to parent issue if navigated from a sub-issue |

All of the above are shared between `Screen::IssueDetail` and `Screen::PrDetail` via `App::handle_detail_common_key`. `Screen::PrDetail` additionally binds `v` to open the PR diff view (`Screen::PrDiffView`) — see `App::handle_pr_detail`.

## Key bindings — thread view (Discussion tab)

| Key | Action |
|---|---|
| `j/k` | Scroll thread |
| `Ctrl+d/u` | Half-page scroll |
| `g/G` | Top / bottom |
| `r` | Focus reply box |
| `Ctrl+s` | Submit reply (when reply box focused) |
| `Esc` | Exit insert mode in reply box |
| `Backspace/q` | Back to Discussion tab |
| `O` | Open in browser |

## Assignee edit modal

`Space` or `Enter` toggles the highlighted assignee. `Ctrl+s` saves (calls `PATCH /repos/{owner}/{repo}/issues/{number}` with full assignees list). `Esc`/`Backspace` cancels.

`repo_assignees` is fetched once on first open via `list_assignees` and cached for the session. To force a re-fetch, clear `app.repo_assignees`.

## Tree view (issue list)

`start_tree_load` runs in a `tokio::spawn` task and sends one `TreeLoadUpdate::Done` back on `tree_rx`. The main loop drains `tree_rx` every tick in `main.rs`.

Fast path: issues whose `sub_issues_summary.total > 0` are probed first. If none, **all** issues are probed (concurrent via `join_all`). This is intentional — GitHub's list-issues endpoint often returns `sub_issues_summary.total == 0` for cached issues even when sub-issues exist.

Root nodes: open issues not present in any children set. Children: all states (open + closed).

`build_tree_rows` → DFS via `add_tree_subtree` free function → `Vec<TreeRow>`. The `parent_continues` vec drives the ASCII prefix rendering in `tree_list_item` in `ui/issue_list.rs`.

After `apply_refresh_update` (issues re-fetched), `issue_children` is cleared and `tree_loaded` reset so the tree rebuilds on next view.

## Sub-issues tree (issue detail view)

Displayed between the Description section and the Activity feed. Loaded automatically when opening any issue detail.

`start_sub_issues_load` runs a BFS in `tokio::spawn`: fetches sub-issues for `current_issue.number`, then recursively fetches sub-issues for any discovered children, until the queue is empty. All requests per BFS level run concurrently via `join_all`. Result sent as `SubIssuesUpdate::Done` on `sub_issues_rx`.

`build_sub_issue_rows` → DFS via `add_sub_issue_subtree` free function → `Vec<SubIssueRow>`.

**Navigation into sub-issues**: pressing `Enter`/`i`/`l` when the cursor is on a `DocSection::SubIssue(idx)` line (in `handle_detail_common_key`, shared by both detail screens):
1. Pushes a `DetailSnapshot` onto `detail_history` (saves full current state including scroll, cursor, timeline, sub-issues)
2. Calls `load_issue_detail(sub_issue)` to load the selected sub-issue as the current detail view, then sets `self.screen = self.detail_screen_for_current()` — a sub-issue can be a plain issue or a PR regardless of what the parent was, so the screen type is re-derived from the loaded issue, not assumed.

**Back navigation**: `Backspace`/`h`/`q` in `handle_detail_common_key` pops `detail_history` if non-empty, restores the saved state, and re-derives the screen via `detail_screen_for_current()` (same reasoning — the popped snapshot may be a different type than the screen you're leaving). With an empty history it returns to `Screen::IssueList` instead.

`detail_history` is cleared when opening an issue fresh from the issue list (`handle_issue_list` Enter handler).

**Line count sync**: `compute_layout` (in `app.rs`) and `build_issue_document` (in `ui/detail_common.rs`) must produce identical line counts for the sub-issues section. Both call `build_sub_issue_rows()` and iterate over the result identically.

## Discussion tab

Activated by pressing `Tab` from the issue list. Shows all open PRs + issues sorted by `updated_at` descending (fetched via `list_discussions` which does not filter out PRs, unlike `list_issues`).

`start_discussion_load` fires a background task sending `DiscRefreshUpdate::Done(Vec<Issue>)` on `disc_refresh_rx`. Main loop drains this channel each tick alongside the other channels.

Pressing `Enter` on a discussion item opens `Screen::ThreadView` with `current_issue` set and `thread_timeline` populated (comment events only, filtered from the full timeline).

## Thread view

Shows issue description + all comments in a scrollable pane, plus a fixed 6-line reply box at the bottom. Layout: title bar (1 line) + thread pane (scrollable) + reply box (6 lines) + status bar (1 line). `thread_view_height = terminal_height - 10`.

`compute_thread_line_count` (in `app.rs`) and `build_thread_lines` (in `ui/thread_view.rs`) must stay in sync for scroll clamping to work correctly.

## Word-wrap

`pub const BODY_WRAP_WIDTH: usize = 78` and `pub fn word_wrap(text: &str, max_width: usize) -> Vec<String>` are defined in `app.rs` and imported wherever body text is wrapped (`ui/detail_common.rs`, `ui/thread_view.rs`). `pub fn wrap_width(view_width: u16, indent: usize) -> usize` derives the actual wrap width from the real terminal width (capped at `BODY_WRAP_WIDTH`) so wrapped text never exceeds what the viewport can show — see `App::detail_view_width`.

`word_wrap` hard-breaks a single "word" that's wider than `max_width` on its own (e.g. a long file path with no spaces), since ratatui's `Paragraph` would otherwise silently split it for us at render time, producing more visual rows than `compute_layout` counted.

List-style metadata lines (assignees, labels, the PR `Reviews:`/`Checks:` summaries) use `pub fn pack_metadata_items(prefix_width: usize, item_widths: &[usize], max_width: usize) -> Vec<Vec<usize>>` (also in `app.rs`) instead of `word_wrap` — it greedily packs item indices onto lines, and `compute_layout`/the renderer both call it with the same inputs so they can't disagree on how many lines a long list needs. `review_summary_item_texts`/`check_summary_item_texts` (`app.rs`) produce the exact per-item display text shared by both sides — a PR with many reviewers or many failing checks was the most common real-world trigger for the "can't scroll to the bottom" bug (more common than an extreme title), since those lines render once per reviewer/check but were never wrapped before.

**Critical invariant**: `compute_layout` (cursor/line tracking) and `build_issue_document` (rendering) must call `word_wrap`/`pack_metadata_items` with identical arguments and iterate identically, or cursor navigation will be misaligned. The same applies to `compute_thread_line_count` vs `build_thread_lines`.

Cross-referenced/connected timeline event quoted titles are wrapped the same way (`word_wrap` at indent 3) — these can be as long as the current issue/PR's own title and were a real gap until fixed.

**Known residual gap + safety margin**: the issue/PR title line, the Metadata line (`@login  ·  opened ...  ·  updated ...  ·  state`), and a couple of other single-line fields (sub-issue titles, project field values) are *not* wrapped — doing so would require `DocLayout` to track a line range instead of a single line index for those cursor-addressable sections (Title), or isn't worth the complexity for a fixed-template line (Metadata). The Metadata line in particular overflows at any sufficiently narrow width *regardless of username length* (it's a fixed-format line, not just an edge case for unusually long values) — it's the most reliably-reproducible case of this residual gap. `pub const DETAIL_BOTTOM_PADDING: u16` (in `app.rs`) appends that many blank lines to the end of the document (and to `compute_layout`'s count) specifically to absorb this: it doesn't fix the desync, but it gives scrolling enough extra headroom that the true last line of content can still be reached. Sized against GitHub's actual title/label length limits, not arbitrarily — see the `probe_*` tests in `ui/detail_common.rs`'s `layout_sync_tests`, which use `assert_scrolls_to_true_bottom` (simulates pressing `G` with a real fixed-height viewport — *not* `assert_no_clipping`, which renders into a buffer exactly `total_lines` tall and so can never validate that padding helps, by construction).

## GitHub API methods (`src/github/client.rs`)

| Method | Endpoint |
|---|---|
| `list_issues` | `GET /repos/{o}/{r}/issues` (filters out PRs) |
| `list_discussions` | `GET /repos/{o}/{r}/issues?state=open&sort=updated` (includes PRs) |
| `get_issue` | `GET /repos/{o}/{r}/issues/{n}` |
| `get_timeline` | `GET /repos/{o}/{r}/issues/{n}/timeline` |
| `update_issue` | `PATCH /repos/{o}/{r}/issues/{n}` |
| `create_issue` | `POST /repos/{o}/{r}/issues` |
| `add_comment` | `POST /repos/{o}/{r}/issues/{n}/comments` |
| `close_issue` | `PATCH` with `state: closed` + optional comment |
| `list_assignees` | `GET /repos/{o}/{r}/assignees?per_page=100` |
| `update_issue_assignees` | `PATCH /repos/{o}/{r}/issues/{n}` with `{assignees:[...]}` |
| `list_sub_issues` | `GET /repos/{o}/{r}/issues/{n}/sub_issues?per_page=100` (404 → `[]`) |
| `get_templates` | `GET /repos/{o}/{r}/contents/.github/ISSUE_TEMPLATE` |
| `get_project_fields` | GraphQL — fetches ProjectV2 fields for `project_number` |
| `update_project_field` | GraphQL mutation |
| `get_current_user` | `GET /user` |

## Rendering (`src/ui/`)

Top-level: `render` dispatches to screen-specific functions.

`render_issue_list` renders a tab bar (Issues / Discussion) then dispatches based on `issue_list_tab`. The Issues tab has three paths based on `filter_mode`:
- `TreeView` → calls `build_tree_rows`, renders each via `tree_list_item`
- `GroupedByAssignee` → calls `grouped_by_assignee`, renders via header/issue match
- flat → `displayed_issues` → `issue_list_item`

The Discussion tab renders via `render_discussion_content` → `discussion_list_item`.

Modals rendered last (float on top):
- `render_close_with_comment_modal`
- `render_filter_mode_modal`
- `render_assignee_modal`

`render_issue_detail` renders a scrollable document built by `build_issue_document`. Document sections in order:
1. Title (editable)
2. Metadata (author, date, state, assignees, labels)
3. Project Fields (if any) — editable
4. Description — editable, word-wrapped at 78 chars
5. Sub-issues tree (if any sub-issues exist or are loading)
6. Activity feed (comments, events)

Inline overlays (`render_title_inline`, `render_body_inline`, `render_field_overlay`, `render_comment_inline`) float inside `content_area`. Issue-list modals (`CloseWithComment`, `AssigneeEdit`) float above everything.

`render_thread_view` renders the thread view with a scrollable `Paragraph` of thread lines and a `TextArea` reply box.

## Background tasks pattern

All background tasks use the same pattern:
1. `tokio::spawn` a closure that holds a cloned `GitHubClient` + `mpsc::Sender`
2. Main loop calls `app.<channel>.take()` each tick and calls `try_recv`
3. On `Empty` → put receiver back; on message → apply update; on `Disconnected` → clear loading flag

Active background channels drained in `main.rs` each tick: `tree_rx`, `disc_refresh_rx`, `sub_issues_rx`, `refresh_rx`.

Never `.await` inside `handle_key` for long-running operations — spawn a task instead.

## Config format

```toml
github_token = "ghp_..."

[[repos]]
owner = "myorg"
name = "myrepo"
# project_number = 1  # optional GitHub Projects v2 integration
```

Config path: `~/.config/ruminant/config.toml`. Also reads `GITHUB_TOKEN` env var (no repos pre-configured in that case).
