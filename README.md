# Ruminant

_Yes_ it was built by a coding agent primarily. But I don't have time to fully
code a tool for this myself, so I just used Claude. Gotta pick your battles, and
I needed a better way to review issues, discussions, and PRs in GitHub. And no,
it's not particularly well-tested, or even good code, but it does what I need it
to do, and I can fix bugs as they come up.

This is only useful for GitHub, I don't have any plans to support other
platforms. It's also not a general purpose tool, it's very specific to how I
wanted to be able to review issues, discussions and PRs.

## What it does

A single-binary terminal UI for working a GitHub repo's issues and pull
requests without leaving the terminal, built around three tabs in the main
list view:

- **Issues** — open/closed/assigned-to-me filters, grouped-by-assignee view,
  a hierarchical tree view for issues with sub-issues, and search.
- **Discussion** — open issues and PRs sorted by most recent activity, for
  catching up on what's moving rather than browsing the full backlog.
- **Pull Requests** — open/closed PRs, opening into the same detail view as
  issues.

The issue/PR detail view is a single scrollable document (title, metadata,
GitHub Projects v2 fields, description, sub-issue tree, activity feed) you
navigate and edit like a Vim buffer — `j/k`/`g`/`G` to move, `i`/`Enter` to
edit whatever's under the cursor, normal/insert modes throughout.

For PRs specifically, the detail view also shows review approval status and
CI check status (merged from both the modern Checks API and legacy commit
statuses), and pressing `v` opens a dedicated diff view:

- One file at a time, with a pinned "files changed" panel you can jump
  between files from (`Tab` to focus it, or `[[q`/`]]q` to step
  prev/next file without leaving the diff).
- Mark files as viewed (GitHub's per-file review-progress tracking).
- Comment on a single line or a visually-selected range (`v` to select,
  `c` to comment) — comments queue locally and submit together as one
  GitHub review (with a comment/approve/request-changes verdict) via `R`.
  Existing review comment threads render inline under their lines too.

Every screen has a `?` key that shows the full set of bindings for that
screen — that's the source of truth for keybindings, not this file.

## Install

Requires Rust/Cargo.

```sh
cargo build --release
```

The binary is at `target/release/ruminant`.

## Configuration

Ruminant reads `~/.config/ruminant/config.toml`:

```toml
github_token = "ghp_..."

[[repos]]
owner = "myorg"
name = "myrepo"
# project_number = 1  # optional GitHub Projects v2 integration
```

You can also set the `GITHUB_TOKEN` environment variable instead of putting
the token in the config file. Either way, you still need the `[[repos]]`
entries in `config.toml` to tell it which repos to show.

A personal access token with `repo` scope (and `read:project` if you use the
`project_number` integration) is enough.
