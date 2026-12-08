//! Gitea transport for `crafty provision labels`, through `tea api` with the isolated admin login
//! from [`crate::tea`]. Every write goes through one `tea api` subprocess; a dry-run never calls a
//! mutating method (the orchestration decides). Label colours come back as `#rrggbb`, descriptions
//! may be absent, and archive support depends on the instance (`is_archived`), so archiving is
//! verified by reading the label back.

use serde_json::Value;

use super::percent_encode;
use crate::host;
use crate::provision::labels::{ManifestLabel, RetireScope};
use crate::provision::lifecycle::{ObjectRef, RemoteLabel};
use crate::tea::TeaSession;

pub(crate) struct GiteaHost {
    slug: String,
    session: TeaSession,
}

impl GiteaHost {
    pub(crate) fn new(slug: String, session: TeaSession) -> Self {
        GiteaHost { slug, session }
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        payload: Option<&str>,
    ) -> Result<Option<Value>, String> {
        let mut command = vec![
            "tea".to_string(),
            "api".to_string(),
            "--include".to_string(),
            path.to_string(),
        ];
        if method != "GET" {
            command.push("-X".to_string());
            command.push(method.to_string());
        }
        if let Some(body) = payload {
            command.push("-d".to_string());
            command.push(body.to_string());
        }
        let output = self.session.run(&command).map_err(tea_error)?;
        if let Some(status) = host::tea_http_status(&output.stdout, &output.stderr) {
            if status >= 400 {
                return Err(format!(
                    "{method} {path} -> {}",
                    host::tea_status_error(status, &output.stdout, &output.stderr)
                ));
            }
        }
        if output.code != 0 {
            let message = host::last_output_line(&output.stdout, &output.stderr)
                .unwrap_or_else(|| format!("exit {}", output.code));
            return Err(format!("{method} {path} -> {message}"));
        }
        let text = crate::pyjson::python_strip(&output.stdout).to_string();
        if text.is_empty() {
            return Ok(Some(Value::Object(Default::default())));
        }
        serde_json::from_str::<Value>(&text)
            .map(Some)
            .map_err(|error| {
                format!(
                    "{method} {path} returned invalid JSON: {}",
                    crate::pyjson::python_json_error(&error, &text)
                )
            })
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        Ok(self.request("GET", path, None)?.unwrap_or(Value::Null))
    }

    fn require(&self, method: &str, path: &str, payload: Option<&str>) -> Result<Value, String> {
        Ok(self
            .request(method, path, payload)?
            .unwrap_or(Value::Object(Default::default())))
    }

    fn label_json(label: &ManifestLabel) -> String {
        serde_json::json!({
            "name": label.name,
            "color": label.color,
            "description": label.description,
        })
        .to_string()
    }

    fn labels_page(&self, page: usize) -> Result<Vec<Value>, String> {
        let path = format!("/repos/{}/labels?limit=50&page={page}", self.slug);
        match self.get(&path)? {
            Value::Array(items) => Ok(items),
            _ => Ok(Vec::new()),
        }
    }

    fn labels(&self) -> Result<Vec<RemoteLabel>, String> {
        let mut labels = Vec::new();
        for page in 1..=40 {
            let items = self.labels_page(page)?;
            if items.is_empty() {
                break;
            }
            let count = items.len();
            for item in items {
                labels.push(remote_label(&item));
            }
            if count < 50 {
                break;
            }
        }
        Ok(labels)
    }

    fn issue_page(&self, state: &str, label: &str, page: usize) -> Result<Vec<Value>, String> {
        let path = format!(
            "/repos/{}/issues?state={state}&type=all&labels={}&limit=50&page={page}",
            self.slug,
            percent_encode(label)
        );
        match self.get(&path)? {
            Value::Array(items) => Ok(items),
            _ => Ok(Vec::new()),
        }
    }
}

impl crate::provision::lifecycle::LabelHost for GiteaHost {
    fn list_labels(&self) -> Result<Vec<RemoteLabel>, String> {
        self.labels()
    }

    fn create_label(&self, label: &ManifestLabel) -> Result<(), String> {
        self.require(
            "POST",
            &format!("/repos/{}/labels", self.slug),
            Some(&Self::label_json(label)),
        )?;
        Ok(())
    }

    fn update_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String> {
        let body = serde_json::json!({
            "color": label.color,
            "description": label.description,
            "is_archived": false,
        })
        .to_string();
        self.require(
            "PATCH",
            &format!("/repos/{}/labels/{}", self.slug, remote.id),
            Some(&body),
        )?;
        Ok(())
    }

    fn rename_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String> {
        let body = serde_json::json!({
            "name": label.name,
            "color": label.color,
            "description": label.description,
            "is_archived": false,
        })
        .to_string();
        self.require(
            "PATCH",
            &format!("/repos/{}/labels/{}", self.slug, remote.id),
            Some(&body),
        )?;
        Ok(())
    }

    fn archive_label(&self, remote: &RemoteLabel) -> Result<bool, String> {
        let path = format!("/repos/{}/labels/{}", self.slug, remote.id);
        let body = serde_json::json!({"is_archived": true}).to_string();
        self.require("PATCH", &path, Some(&body))?;
        // Instances without `is_archived` ignore the field; read the label back before claiming it
        // was archived (an unsupported archive must become an owner action, never a silent no-op).
        let after = self.get(&path)?;
        Ok(after.get("is_archived").and_then(Value::as_bool) == Some(true))
    }

    fn delete_label(&self, remote: &RemoteLabel) -> Result<(), String> {
        self.require(
            "DELETE",
            &format!("/repos/{}/labels/{}", self.slug, remote.id),
            None,
        )?;
        Ok(())
    }

    fn objects_with_label(&self, name: &str, scope: RetireScope) -> Result<Vec<ObjectRef>, String> {
        let state = match scope {
            RetireScope::Open => "open",
            RetireScope::All => "all",
        };
        let mut objects: Vec<ObjectRef> = Vec::new();
        for page in 1..=40 {
            let items = self.issue_page(state, name, page)?;
            if items.is_empty() {
                break;
            }
            let count = items.len();
            for item in &items {
                let number = item.get("number").and_then(Value::as_u64).unwrap_or(0);
                if number == 0 {
                    continue;
                }
                let labels = item
                    .get("labels")
                    .and_then(Value::as_array)
                    .map(|labels| {
                        labels
                            .iter()
                            .filter_map(|label| label.get("name").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                if !objects.iter().any(|existing| existing.number == number) {
                    objects.push(ObjectRef { number, labels });
                }
            }
            if count < 50 {
                break;
            }
        }
        Ok(objects)
    }

    fn add_label(&self, object: &ObjectRef, name: &str) -> Result<(), String> {
        let body = serde_json::json!({"labels": [name]}).to_string();
        self.require(
            "POST",
            &format!("/repos/{}/issues/{}/labels", self.slug, object.number),
            Some(&body),
        )?;
        Ok(())
    }

    fn remove_label(&self, object: &ObjectRef, remote: &RemoteLabel) -> Result<(), String> {
        self.require(
            "DELETE",
            &format!(
                "/repos/{}/issues/{}/labels/{}",
                self.slug, object.number, remote.id
            ),
            None,
        )?;
        Ok(())
    }
}

fn remote_label(item: &Value) -> RemoteLabel {
    RemoteLabel {
        id: host::json_value_to_str(item.get("id")),
        name: host::json_value_to_str(item.get("name")),
        color: host::json_value_to_str(item.get("color"))
            .trim_start_matches('#')
            .to_lowercase(),
        description: host::json_value_to_str(item.get("description")),
        archived: item
            .get("is_archived")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn tea_error(error: host::RunError) -> String {
    match error {
        host::RunError::NotFound(program) => format!("command not found: {program}"),
        host::RunError::Timeout { program, seconds } => {
            format!("command timed out after {seconds}s: {program}")
        }
        host::RunError::Spawn { program, error } => format!("cannot run {program}: {error}"),
    }
}
