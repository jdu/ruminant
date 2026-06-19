use anyhow::Result;
use reqwest::{header, Client, Response};
use serde_json::Value;
use std::collections::HashMap;

use super::types::*;

#[derive(Clone)]
pub struct GitHubClient {
    client: Client,
}

impl GitHubClient {
    pub fn new(token: String) -> Result<Self> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_str(&format!("Bearer {}", token))?,
        );
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            header::HeaderName::from_static("x-github-api-version"),
            header::HeaderValue::from_static("2022-11-28"),
        );
        let client = Client::builder()
            .user_agent("ruminant/0.1.0")
            .default_headers(headers)
            .build()?;
        Ok(Self { client })
    }

    pub async fn list_issues(
        &self,
        owner: &str,
        repo: &str,
        page: u64,
        per_page: u64,
        state: &str,
        since: Option<&str>,
    ) -> Result<(Vec<Issue>, bool)> {
        let mut url = format!(
            "https://api.github.com/repos/{}/{}/issues?state={}&page={}&per_page={}",
            owner, repo, state, page, per_page
        );
        if let Some(ts) = since {
            url.push_str("&since=");
            url.push_str(ts);
        }
        let resp = self.client.get(&url).send().await?;
        let has_next = link_has_next(&resp);
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("GitHub API error {}: {}", status, resp.text().await?);
        }
        let issues: Vec<Issue> = resp.json().await?;
        let issues = issues.into_iter().filter(|i| !i.is_pr()).collect();
        Ok((issues, has_next))
    }

    pub async fn get_issue(&self, owner: &str, repo: &str, number: u64) -> Result<Issue> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}",
            owner, repo, number
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("GitHub API error {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    pub async fn get_timeline(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<TimelineEvent>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}/timeline?per_page=100",
            owner, repo, number
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Timeline API error {}: {}", status, resp.text().await?);
        }
        let events: Vec<Value> = resp.json().await?;

        let mut result = vec![];
        for ev in &events {
            let event_type = match ev["event"].as_str() {
                Some(e) => e,
                None => continue,
            };
            let actor = ev["actor"]["login"]
                .as_str()
                .or_else(|| ev["user"]["login"].as_str())
                .unwrap_or("ghost")
                .to_string();
            let created_at = ev["created_at"]
                .as_str()
                .or_else(|| ev["submitted_at"].as_str())
                .unwrap_or("")
                .to_string();

            let kind = match event_type {
                "commented" => {
                    let id = ev["id"].as_u64().unwrap_or(0);
                    let body = ev["body"].as_str().unwrap_or("").to_string();
                    TimelineEventKind::Comment { id, body }
                }
                "cross-referenced" => {
                    let src = &ev["source"]["issue"];
                    let number = src["number"].as_u64().unwrap_or(0);
                    let title = src["title"].as_str().unwrap_or("").to_string();
                    let is_pr = src.get("pull_request")
                        .map(|v| !v.is_null())
                        .unwrap_or(false);
                    TimelineEventKind::CrossReferenced { number, title, is_pr }
                }
                "connected" => {
                    let src = &ev["source"]["issue"];
                    let number = src["number"].as_u64().unwrap_or(0);
                    let title = src["title"].as_str().unwrap_or("").to_string();
                    TimelineEventKind::Connected { number, title }
                }
                "closed" => TimelineEventKind::Closed,
                "reopened" => TimelineEventKind::Reopened,
                "merged" => TimelineEventKind::Merged,
                "assigned" => {
                    let to = ev["assignee"]["login"].as_str().unwrap_or("").to_string();
                    TimelineEventKind::Assigned { to }
                }
                "unassigned" => {
                    let from = ev["assignee"]["login"].as_str().unwrap_or("").to_string();
                    TimelineEventKind::Unassigned { from }
                }
                "labeled" => {
                    let name = ev["label"]["name"].as_str().unwrap_or("").to_string();
                    let color = ev["label"]["color"].as_str().unwrap_or("ffffff").to_string();
                    TimelineEventKind::Labeled { name, color }
                }
                "unlabeled" => {
                    let name = ev["label"]["name"].as_str().unwrap_or("").to_string();
                    TimelineEventKind::Unlabeled { name }
                }
                "reviewed" => {
                    let state = ev["state"].as_str().unwrap_or("COMMENTED").to_string();
                    let body = ev["body"].as_str().unwrap_or("").to_string();
                    TimelineEventKind::Reviewed { state, body }
                }
                "review_requested" => {
                    let reviewer = ev["requested_reviewer"]["login"]
                        .as_str()
                        .or_else(|| ev["requested_team"]["name"].as_str())
                        .unwrap_or("unknown")
                        .to_string();
                    TimelineEventKind::ReviewRequested { reviewer }
                }
                _ => continue,
            };

            result.push(TimelineEvent { kind, actor, created_at });
        }

        Ok(result)
    }

    pub async fn update_issue(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        title: &str,
        body: &str,
    ) -> Result<Issue> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}",
            owner, repo, number
        );
        let payload = serde_json::json!({ "title": title, "body": body });
        let resp = self.client.patch(&url).json(&payload).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Update issue failed {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    pub async fn create_issue(
        &self,
        owner: &str,
        repo: &str,
        req: CreateIssueRequest,
    ) -> Result<Issue> {
        let url = format!("https://api.github.com/repos/{}/{}/issues", owner, repo);
        let resp = self.client.post(&url).json(&req).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Create issue failed {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    #[allow(dead_code)]
    pub async fn search_issues(
        &self,
        owner: &str,
        repo: &str,
        query: &str,
        state: &str,
    ) -> Result<(Vec<Issue>, bool)> {
        let q = format!("{} repo:{}/{} is:issue state:{}", query, owner, repo, state);
        let resp = self
            .client
            .get("https://api.github.com/search/issues")
            .query(&[("q", q.as_str()), ("page", "1"), ("per_page", "25")])
            .send()
            .await?;
        let has_next = link_has_next(&resp);
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Search API error {}: {}", status, resp.text().await?);
        }
        let data: Value = resp.json().await?;
        let issues: Vec<Issue> = serde_json::from_value(data["items"].clone())?;
        Ok((issues, has_next))
    }

    pub async fn add_comment(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        body: String,
    ) -> Result<Comment> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}/comments",
            owner, repo, number
        );
        let req = CreateCommentRequest { body };
        let resp = self.client.post(&url).json(&req).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Add comment failed {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    pub async fn get_templates(&self, owner: &str, repo: &str) -> Result<Vec<IssueTemplate>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/contents/.github/ISSUE_TEMPLATE",
            owner, repo
        );
        let resp = self.client.get(&url).send().await?;
        if resp.status().is_success() {
            let files: Vec<Value> = resp.json().await?;
            let mut templates = vec![];
            for f in &files {
                let name = f["name"].as_str().unwrap_or("").to_string();
                if !name.ends_with(".md") && !name.ends_with(".yml") && !name.ends_with(".yaml") {
                    continue;
                }
                if let Some(url) = f["download_url"].as_str() {
                    if let Ok(resp2) = self.client.get(url).send().await {
                        if let Ok(content) = resp2.text().await {
                            templates.push(IssueTemplate { name, content });
                        }
                    }
                }
            }
            return Ok(templates);
        }
        let url = format!(
            "https://api.github.com/repos/{}/{}/contents/.github/issue_template.md",
            owner, repo
        );
        let resp = self.client.get(&url).send().await?;
        if resp.status().is_success() {
            let f: Value = resp.json().await?;
            if let Some(dl_url) = f["download_url"].as_str() {
                let content = self.client.get(dl_url).send().await?.text().await?;
                return Ok(vec![IssueTemplate {
                    name: "issue_template.md".into(),
                    content,
                }]);
            }
        }
        Ok(vec![])
    }

    pub async fn get_project_fields(
        &self,
        owner: &str,
        repo: &str,
        issue_number: u64,
    ) -> Result<Vec<ProjectField>> {
        // Fetch both the project's field schema AND the current field values for
        // this issue in a single query. Merging the two lets us show every field
        // (not only those with a value set), so the user can edit unset fields.
        let query = r#"
        query($owner: String!, $repo: String!, $number: Int!) {
          repository(owner: $owner, name: $repo) {
            issue(number: $number) {
              projectItems(first: 10) {
                nodes {
                  id
                  project {
                    id
                    fields(first: 30) {
                      nodes {
                        ... on ProjectV2Field {
                          id name dataType
                        }
                        ... on ProjectV2SingleSelectField {
                          id name
                          options { id name }
                        }
                        ... on ProjectV2IterationField {
                          id name
                          configuration {
                            iterations { id title }
                            completedIterations { id title }
                          }
                        }
                      }
                    }
                  }
                  fieldValues(first: 30) {
                    nodes {
                      ... on ProjectV2ItemFieldTextValue {
                        text
                        field { ... on ProjectV2Field { id } }
                      }
                      ... on ProjectV2ItemFieldSingleSelectValue {
                        name optionId
                        field { ... on ProjectV2SingleSelectField { id } }
                      }
                      ... on ProjectV2ItemFieldNumberValue {
                        number
                        field { ... on ProjectV2Field { id } }
                      }
                      ... on ProjectV2ItemFieldDateValue {
                        date
                        field { ... on ProjectV2Field { id } }
                      }
                      ... on ProjectV2ItemFieldIterationValue {
                        title iterationId
                        field { ... on ProjectV2IterationField { id } }
                      }
                    }
                  }
                }
              }
            }
          }
        }"#;

        let body = serde_json::json!({
            "query": query,
            "variables": { "owner": owner, "repo": repo, "number": issue_number as i64 }
        });

        let resp = self
            .client
            .post("https://api.github.com/graphql")
            .json(&body)
            .send()
            .await?;

        let data: Value = resp.json().await?;

        // Built-in field types that are already shown elsewhere in the UI.
        const SKIP_DATA_TYPES: &[&str] = &[
            "TITLE", "ASSIGNEES", "LABELS", "MILESTONE",
            "LINKED_PULL_REQUESTS", "REVIEWERS", "REPOSITORY",
        ];

        let mut fields = vec![];

        let items = data["data"]["repository"]["issue"]["projectItems"]["nodes"]
            .as_array()
            .cloned()
            .unwrap_or_default();

        for item in &items {
            let item_id = item["id"].as_str().unwrap_or("").to_string();
            let project_id = item["project"]["id"].as_str().unwrap_or("").to_string();

            // Build a map from field_id → current value node.
            let mut value_map: std::collections::HashMap<String, &Value> =
                std::collections::HashMap::new();
            let empty_vec = vec![];
            for fv in item["fieldValues"]["nodes"].as_array().unwrap_or(&empty_vec) {
                // The field id is nested one level regardless of field type.
                if let Some(fid) = fv["field"]["id"].as_str() {
                    value_map.insert(fid.to_string(), fv);
                }
            }

            // Walk the project schema; emit one ProjectField per schema entry.
            for schema_field in item["project"]["fields"]["nodes"]
                .as_array()
                .unwrap_or(&empty_vec)
            {
                let field_id = match schema_field["id"].as_str() {
                    Some(id) => id.to_string(),
                    None => continue,
                };
                let fname = schema_field["name"].as_str().unwrap_or("").to_string();
                if fname.is_empty() {
                    continue;
                }

                // Determine field type from schema.
                let (ftype, options) = if schema_field["options"].is_array() {
                    // ProjectV2SingleSelectField
                    let opts: Vec<ProjectFieldOption> = schema_field["options"]
                        .as_array()
                        .unwrap_or(&empty_vec)
                        .iter()
                        .map(|o| ProjectFieldOption {
                            id: o["id"].as_str().unwrap_or("").to_string(),
                            name: o["name"].as_str().unwrap_or("").to_string(),
                        })
                        .collect();
                    (ProjectFieldType::SingleSelect, opts)
                } else if schema_field["configuration"].is_object() {
                    // ProjectV2IterationField — options are the configured iterations
                    // (current + completed), so the user can pick one to assign.
                    let mut opts: Vec<ProjectFieldOption> = vec![];
                    for key in ["iterations", "completedIterations"] {
                        for it in schema_field["configuration"][key]
                            .as_array()
                            .unwrap_or(&empty_vec)
                        {
                            opts.push(ProjectFieldOption {
                                id: it["id"].as_str().unwrap_or("").to_string(),
                                name: it["title"].as_str().unwrap_or("").to_string(),
                            });
                        }
                    }
                    (ProjectFieldType::Iteration, opts)
                } else {
                    // ProjectV2Field (dataType)
                    let data_type = schema_field["dataType"].as_str().unwrap_or("");
                    if SKIP_DATA_TYPES.contains(&data_type) {
                        continue;
                    }
                    let ft = match data_type {
                        "NUMBER" => ProjectFieldType::Number,
                        "DATE"   => ProjectFieldType::Date,
                        _        => ProjectFieldType::Text,
                    };
                    (ft, vec![])
                };

                // Look up the current value from the value map (may be absent).
                let fv_opt = value_map.get(&field_id).copied();
                let (value, current_option_id) = match ftype {
                    ProjectFieldType::SingleSelect => {
                        let display = fv_opt
                            .and_then(|fv| fv["name"].as_str())
                            .unwrap_or("")
                            .to_string();
                        let opt_id = fv_opt
                            .and_then(|fv| fv["optionId"].as_str())
                            .map(String::from);
                        (display, opt_id)
                    }
                    ProjectFieldType::Number => {
                        let s = fv_opt
                            .and_then(|fv| fv["number"].as_f64())
                            .map(|n| {
                                if n.fract() == 0.0 { format!("{}", n as i64) } else { n.to_string() }
                            })
                            .unwrap_or_default();
                        (s, None)
                    }
                    ProjectFieldType::Date => {
                        let s = fv_opt
                            .and_then(|fv| fv["date"].as_str())
                            .unwrap_or("")
                            .to_string();
                        (s, None)
                    }
                    ProjectFieldType::Iteration => {
                        let s = fv_opt
                            .and_then(|fv| fv["title"].as_str())
                            .unwrap_or("")
                            .to_string();
                        let opt_id = fv_opt
                            .and_then(|fv| fv["iterationId"].as_str())
                            .map(String::from);
                        (s, opt_id)
                    }
                    ProjectFieldType::Text => {
                        let s = fv_opt
                            .and_then(|fv| fv["text"].as_str())
                            .unwrap_or("")
                            .to_string();
                        (s, None)
                    }
                };

                fields.push(ProjectField {
                    name: fname,
                    value,
                    field_id,
                    field_type: ftype,
                    options,
                    current_option_id,
                    item_id: item_id.clone(),
                    project_id: project_id.clone(),
                });
            }
        }

        Ok(fields)
    }

    pub async fn update_project_field(
        &self,
        project_id: &str,
        item_id: &str,
        field_id: &str,
        value: serde_json::Value,
    ) -> Result<()> {
        let query = r#"
        mutation($projectId: ID!, $itemId: ID!, $fieldId: ID!, $value: ProjectV2FieldValue!) {
          updateProjectV2ItemFieldValue(input: {
            projectId: $projectId
            itemId: $itemId
            fieldId: $fieldId
            value: $value
          }) {
            projectV2Item { id }
          }
        }"#;

        let body = serde_json::json!({
            "query": query,
            "variables": {
                "projectId": project_id,
                "itemId": item_id,
                "fieldId": field_id,
                "value": value
            }
        });

        let resp = self
            .client
            .post("https://api.github.com/graphql")
            .json(&body)
            .send()
            .await?;

        let data: Value = resp.json().await?;
        if let Some(errors) = data["errors"].as_array() {
            if !errors.is_empty() {
                let msg = errors[0]["message"].as_str().unwrap_or("GraphQL error");
                anyhow::bail!("{}", msg);
            }
        }
        Ok(())
    }

    /// Resolves a project number (the integer in the URL) to the opaque GraphQL node ID.
    /// Tries organization first, then user.
    pub async fn get_project_node_id(
        &self,
        owner: &str,
        project_number: u64,
    ) -> Result<String> {
        let query = r#"
        query($owner: String!, $number: Int!) {
          repositoryOwner(login: $owner) {
            ... on ProjectV2Owner {
              projectV2(number: $number) { id }
            }
          }
        }"#;
        let body = serde_json::json!({
            "query": query,
            "variables": { "owner": owner, "number": project_number as i64 }
        });
        let resp = self
            .client
            .post("https://api.github.com/graphql")
            .json(&body)
            .send()
            .await?;
        let data: Value = resp.json().await?;
        if let Some(id) = data["data"]["repositoryOwner"]["projectV2"]["id"].as_str() {
            return Ok(id.to_string());
        }
        anyhow::bail!("Could not resolve project #{} for owner {}", project_number, owner)
    }

    /// Adds an issue (by its GraphQL node ID) to a project and returns the new item ID.
    pub async fn add_issue_to_project(
        &self,
        project_id: &str,
        issue_node_id: &str,
    ) -> Result<String> {
        let query = r#"
        mutation($projectId: ID!, $contentId: ID!) {
          addProjectV2ItemById(input: { projectId: $projectId, contentId: $contentId }) {
            item { id }
          }
        }"#;
        let body = serde_json::json!({
            "query": query,
            "variables": { "projectId": project_id, "contentId": issue_node_id }
        });
        let resp = self
            .client
            .post("https://api.github.com/graphql")
            .json(&body)
            .send()
            .await?;
        let data: Value = resp.json().await?;
        if let Some(errors) = data["errors"].as_array() {
            if !errors.is_empty() {
                let msg = errors[0]["message"].as_str().unwrap_or("GraphQL error");
                anyhow::bail!("{}", msg);
            }
        }
        let item_id = data["data"]["addProjectV2ItemById"]["item"]["id"]
            .as_str()
            .unwrap_or("")
            .to_string();
        Ok(item_id)
    }

    /// Returns the authenticated user's login.
    pub async fn get_current_user(&self) -> Result<String> {
        let resp = self
            .client
            .get("https://api.github.com/user")
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Get user failed {}: {}", status, resp.text().await?);
        }
        let data: Value = resp.json().await?;
        Ok(data["login"].as_str().unwrap_or("").to_string())
    }

    /// Returns the logins of all users eligible to be assigned to issues in the repo.
    pub async fn list_assignees(&self, owner: &str, repo: &str) -> Result<Vec<String>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/assignees?per_page=100",
            owner, repo
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("List assignees failed {}: {}", status, resp.text().await?);
        }
        let users: Vec<serde_json::Value> = resp.json().await?;
        Ok(users
            .into_iter()
            .filter_map(|u| u["login"].as_str().map(|s| s.to_string()))
            .collect())
    }

    /// Replaces the full assignee list for an issue and returns the updated issue.
    pub async fn update_issue_assignees(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        assignees: &[String],
    ) -> Result<Issue> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}",
            owner, repo, number
        );
        let payload = serde_json::json!({ "assignees": assignees });
        let resp = self.client.patch(&url).json(&payload).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Update assignees failed {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// Fetches open issues AND pull requests sorted by most-recently-updated.
    /// Unlike `list_issues`, does not filter out PRs.
    pub async fn list_discussions(&self, owner: &str, repo: &str) -> Result<Vec<Issue>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues?state=open&sort=updated&direction=desc&per_page=100",
            owner, repo
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("GitHub API error {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// Fetches pull requests (via the issues endpoint, then filtered to PRs only) for the
    /// given state ("open", "closed", or "all"), sorted by most-recently-updated.
    pub async fn list_pull_requests(&self, owner: &str, repo: &str, state: &str) -> Result<Vec<Issue>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues?state={}&sort=updated&direction=desc&per_page=100",
            owner, repo, state
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("GitHub API error {}: {}", status, resp.text().await?);
        }
        let issues: Vec<Issue> = resp.json().await?;
        Ok(issues.into_iter().filter(|i| i.is_pr()).collect())
    }

    /// Returns the direct sub-issues of a given issue (GitHub Sub-Issues API, GA 2024).
    /// Returns an empty list for issues that have no sub-issues or for API errors (e.g. 404).
    pub async fn list_sub_issues(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<Issue>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}/sub_issues?per_page=100",
            owner, repo, number
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Ok(vec![]);
        }
        if !status.is_success() {
            anyhow::bail!("Sub-issues API error {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// Fetches the unified diff for a pull request via the Accept header override
    /// (the default client headers request `application/vnd.github+json`).
    pub async fn get_pr_diff(&self, owner: &str, repo: &str, number: u64) -> Result<String> {
        let url = format!("https://api.github.com/repos/{}/{}/pulls/{}", owner, repo, number);
        let resp = self
            .client
            .get(&url)
            .header(header::ACCEPT, "application/vnd.github.v3.diff")
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Diff API error {}: {}", status, resp.text().await?);
        }
        Ok(resp.text().await?)
    }

    /// Returns the reviews submitted on a pull request. Returns an empty list for
    /// issues that aren't PRs (404) or have no reviews yet.
    pub async fn get_pr_reviews(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<PrReview>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/pulls/{}/reviews?per_page=100",
            owner, repo, number
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Ok(vec![]);
        }
        if !status.is_success() {
            anyhow::bail!("PR reviews API error {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// Returns the line/range review comments on a pull request. Returns an empty
    /// list for issues that aren't PRs (404) or have no review comments yet.
    pub async fn list_pr_review_comments(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<PrReviewComment>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/pulls/{}/comments?per_page=100",
            owner, repo, number
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Ok(vec![]);
        }
        if !status.is_success() {
            anyhow::bail!("PR review comments API error {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// Fetches the PR's head commit SHA (needed as `commit_id` when submitting a
    /// review) and its GraphQL node ID (the true `PullRequest` type — distinct
    /// from the `Issue` node ID returned by the `/issues` endpoint — needed for
    /// the viewed-file mutations).
    pub async fn get_pr_meta(&self, owner: &str, repo: &str, number: u64) -> Result<(String, String)> {
        let url = format!("https://api.github.com/repos/{}/{}/pulls/{}", owner, repo, number);
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("PR API error {}: {}", status, resp.text().await?);
        }
        let data: Value = resp.json().await?;
        let sha = data["head"]["sha"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("PR response missing head.sha"))?
            .to_string();
        let node_id = data["node_id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("PR response missing node_id"))?
            .to_string();
        Ok((sha, node_id))
    }

    /// Fetches modern Checks API results for a commit.
    pub async fn list_check_runs(&self, owner: &str, repo: &str, sha: &str) -> Result<Vec<CheckRun>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/commits/{}/check-runs?per_page=100",
            owner, repo, sha
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Check runs API error {}: {}", status, resp.text().await?);
        }
        let data: Value = resp.json().await?;
        let runs = data["check_runs"].clone();
        Ok(serde_json::from_value(runs).unwrap_or_default())
    }

    /// Fetches legacy commit statuses for a commit (some older CI integrations
    /// only report through this API instead of the modern Checks API).
    pub async fn list_commit_statuses(&self, owner: &str, repo: &str, sha: &str) -> Result<Vec<CommitStatus>> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/commits/{}/status",
            owner, repo, sha
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Commit status API error {}: {}", status, resp.text().await?);
        }
        let data: Value = resp.json().await?;
        let statuses = data["statuses"].clone();
        Ok(serde_json::from_value(statuses).unwrap_or_default())
    }

    /// Fetches per-file "viewed" state for a PR (GraphQL-only — no REST equivalent).
    pub async fn get_pr_viewed_files(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> Result<HashMap<String, bool>> {
        let query = r#"
        query($owner: String!, $repo: String!, $number: Int!) {
          repository(owner: $owner, name: $repo) {
            pullRequest(number: $number) {
              files(first: 100) {
                nodes { path viewerViewedState }
              }
            }
          }
        }"#;
        let body = serde_json::json!({
            "query": query,
            "variables": { "owner": owner, "repo": repo, "number": number as i64 }
        });
        let resp = self.client.post("https://api.github.com/graphql").json(&body).send().await?;
        let data: Value = resp.json().await?;
        let mut map = HashMap::new();
        if let Some(nodes) = data["data"]["repository"]["pullRequest"]["files"]["nodes"].as_array() {
            for n in nodes {
                if let Some(path) = n["path"].as_str() {
                    map.insert(path.to_string(), n["viewerViewedState"].as_str() == Some("VIEWED"));
                }
            }
        }
        Ok(map)
    }

    /// Marks (or unmarks) a file as viewed on a PR. `pull_request_id` must be the
    /// PR's GraphQL node ID (see `get_pr_meta`), not the Issue node ID.
    pub async fn mark_pr_file_viewed(&self, pull_request_id: &str, path: &str, viewed: bool) -> Result<()> {
        let mutation_name = if viewed { "markFileAsViewed" } else { "unmarkFileAsViewed" };
        let query = format!(
            r#"mutation($pullRequestId: ID!, $path: String!) {{
              {mutation_name}(input: {{pullRequestId: $pullRequestId, path: $path}}) {{
                clientMutationId
              }}
            }}"#,
            mutation_name = mutation_name
        );
        let body = serde_json::json!({
            "query": query,
            "variables": { "pullRequestId": pull_request_id, "path": path }
        });
        let resp = self.client.post("https://api.github.com/graphql").json(&body).send().await?;
        let data: Value = resp.json().await?;
        if let Some(errors) = data["errors"].as_array() {
            if !errors.is_empty() {
                let msg = errors[0]["message"].as_str().unwrap_or("GraphQL error");
                anyhow::bail!("{}", msg);
            }
        }
        Ok(())
    }

    /// Submits a full PR review (with optional inline comments) in a single call.
    /// `event` is one of COMMENT, APPROVE, REQUEST_CHANGES.
    pub async fn submit_pr_review(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        commit_id: &str,
        event: &str,
        body: &str,
        comments: &[ReviewCommentInput],
    ) -> Result<()> {
        let url = format!(
            "https://api.github.com/repos/{}/{}/pulls/{}/reviews",
            owner, repo, number
        );
        let comments_json: Vec<Value> = comments
            .iter()
            .map(|c| {
                let mut obj = serde_json::json!({
                    "path": c.path,
                    "line": c.line,
                    "side": c.side,
                    "body": c.body,
                });
                if let Some(start_line) = c.start_line {
                    obj["start_line"] = serde_json::json!(start_line);
                    obj["start_side"] = serde_json::json!(c.start_side.as_deref().unwrap_or(&c.side));
                }
                obj
            })
            .collect();
        let payload = serde_json::json!({
            "commit_id": commit_id,
            "body": body,
            "event": event,
            "comments": comments_json,
        });
        let resp = self.client.post(&url).json(&payload).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Submit review API error {}: {}", status, resp.text().await?);
        }
        Ok(())
    }

    /// Posts an optional comment then closes the issue in a single PATCH call.
    /// GitHub's PATCH issues endpoint accepts `state` + `state_reason` so we
    /// can close and comment atomically: post the comment first (if non-empty),
    /// then close.
    pub async fn close_issue(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        comment: &str,
    ) -> Result<Issue> {
        if !comment.trim().is_empty() {
            let url = format!(
                "https://api.github.com/repos/{}/{}/issues/{}/comments",
                owner, repo, number
            );
            let body = serde_json::json!({ "body": comment });
            let resp = self.client.post(&url).json(&body).send().await?;
            let status = resp.status();
            if !status.is_success() {
                anyhow::bail!("Add comment failed {}: {}", status, resp.text().await?);
            }
        }

        let url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}",
            owner, repo, number
        );
        let payload = serde_json::json!({ "state": "closed", "state_reason": "completed" });
        let resp = self.client.patch(&url).json(&payload).send().await?;
        let status = resp.status();
        if !status.is_success() {
            anyhow::bail!("Close issue failed {}: {}", status, resp.text().await?);
        }
        Ok(resp.json().await?)
    }

    /// List every repository the authenticated user has access to (own,
    /// collaborator, and organization-member), across all pages. Sorted by
    /// `full_name` so results are already grouped by owner.
    pub async fn list_accessible_repos(&self) -> Result<Vec<AccessibleRepo>> {
        const MAX_PAGES: u64 = 50; // safety cap (~5000 repos)
        let mut out: Vec<AccessibleRepo> = Vec::new();
        let mut page = 1u64;
        loop {
            let url = format!(
                "https://api.github.com/user/repos?affiliation=owner,collaborator,organization_member&per_page=100&sort=full_name&page={}",
                page
            );
            let resp = self.client.get(&url).send().await?;
            let has_next = link_has_next(&resp);
            let status = resp.status();
            if !status.is_success() {
                anyhow::bail!("List repos failed {}: {}", status, resp.text().await?);
            }
            let mut batch: Vec<AccessibleRepo> = resp.json().await?;
            out.append(&mut batch);
            if !has_next || page >= MAX_PAGES {
                break;
            }
            page += 1;
        }
        Ok(out)
    }
}

fn link_has_next(resp: &Response) -> bool {
    resp.headers()
        .get("link")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains(r#"rel="next""#))
        .unwrap_or(false)
}
