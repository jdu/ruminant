# TODOs

## Pending

- [ ] On a per-repo basis, you should be able to configure what info is shown on
      the issue list view, including labels, assignees, and other metadata, as well
      as project information.
- [ ] Fix the padding underneath text in the issue descriptions
- [ ] Review mode, you can start a review of open tickets, and work through
      them, marking each off one by one as you check it over, update it. Helps with
      structuring a review process periodically. A review can be saved, dropped, and
      resumed later. Not all items need to be ticked off as reviewed in order to close.
- [ ] I want to manage my own todos alongside the github issues, so I want to be
      able to create my own personal todo items intermingled with the github issues
      but stored locally.

## Done

- [x] Shift+? on any screen should show the available keyboard commands
- [x] On refresh, or initial refresh, the screen should show a progress indicator, and indicate that it's doing work
- [x] `r` on the issue detail view should refresh the content of the issue
- [x] The issue view, should be a single view, not tabbed. It should feel like it's a document. With issue details, project details, then the description of the issue, then under that the comments and activity from the issue including any linked PRs or references from other issues / PRS.
  - [x] You should be able to navigate it like a vim document with h/j/k/l and use `i` to enter insert mode to edit the page.
- [x] Toggle between open/closed issues
- [x] Edit screens should operate like a modal editor (vim-like) with normal and insert mode.
- [x] Escape exist insert mode back to normal mode
- [x] Remap navigating back through screens to `q` and not `Escape`
- [x] Add a command Shift+o to open a given issue in firefox to that issue. this should work on the list view of issues, as well as in the issue detail page
- [x] The main issue view, you should be able to toggle showing only issues
      assigned to yourself.
- [x] Can we optimize the list view refresh to only get things that have changed since the last refresh?
- [x] Need to be able to close an issue with a comment
- [x] Need to be able to edit the assignees for a task from the main list view
- [x] Need to be able to edit the assignees on a given issue from issue detail view
- [x] In the issue list view, If an issue has children, it should render the top-level issue, with the children nested underneath
- [x] Add a view / toggle to view issues grouped by who they are assigned to
- [x] Text wrapping
- [x] Edit screens should start in normal mode, not insert mode.
- [x] Add a discussion view, that focuses on the _discussions_ happening, not on the issues themselves, so that you can see comments ordered by occurence across the issues, and respond to recent ones.
- [x] Is it possible to make the text edit view automatically word-wrap?
- [x] On an issue detail page, it should show any child issues that this is a parent of, and for those it should render their children as well, so that under the description portion of the issue detail view there's a tree of related issues which the currently viewed issue is an ancestor of.
