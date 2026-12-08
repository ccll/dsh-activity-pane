//! GitHub transport for `crafty provision labels`, through `gh api`.
//!
//! `gh auth status` must pass before any write and before the first read; the token never touches
//! this crate. The API accepts `new_name` on a label PATCH (a rename keeps the label id, so issue
//! associations survive) and an `archived` field; archiving is read back because older GitHub
//! Enterprise versions may ignore the field.

use serde_json::Value;

use super::percent_encode;
use crate::host;
use crate::provision::labels::{ManifestLabel, RetireScope};
use crate::provision::lifecycle::{ObjectRef, RemoteLabel};

pub(crate) struct GithubHost {
    slug: String,
}

impl GithubHost {
    pub(crate) fn new(slug: String) -> Result<Self, String> {
        let output =
            host::run_command(&["gh".to_string(), "auth".to_string(), "status".to_string()])
                .map_err(gh_error)?;
        if output.code != 0 {
            return Err("gh is not authenticated (run: gh auth login)".to_string());
        }
        Ok(GithubHost { slug })
    }

    fn api(&self, method: &str, path: &str, body: Option<&str>) -> Result<Value, String> {
        let mut command = vec!["gh".to_string(), "api".to_string(), path.to_string()];
        if method != "GET" {
            command.push("-X".to_string());
            command.push(method.to_string());
        }
        if body.is_some() {
            command.push("--input".to_string());
            command.push("-".to_string());
        }
        let output = if body.is_some() {
            host::run_command_with_stdin(&command, body).map_err(gh_error)?
        } else {
            host::run_command(&command).map_err(gh_error)?
        };
        if output.code != 0 {
            let message = host::last_output_line(&output.stdout, &output.stderr)
                .unwrap_or_else(|| format!("exit {}", output.code));
            return Err(format!("{method} {path} -> {message}"));
        }
        let text = crate::pyjson::python_strip(&output.stdout).to_string();
        if text.is_empty() {
            return Ok(Value::Object(Default::default()));
        }
        serde_json::from_str::<Value>(&text).map_err(|error| {
            format!(
                "{method} {path} returned invalid JSON: {}",
                crate::pyjson::python_json_error(&error, &text)
            )
        })
    }

    fn labels_page(&self, page: usize) -> Result<Vec<Value>, String> {
        let path = format!("repos/{}/labels?per_page=100&page={page}", self.slug);
        match self.api("GET", &path, None)? {
            Value::Array(items) => Ok(items),
            _ => Ok(Vec::new()),
        }
    }
}

impl crate::provision::lifecycle::LabelHost for GithubHost {
    fn list_labels(&self) -> Result<Vec<RemoteLabel>, String> {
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
            if count < 100 {
                break;
            }
        }
        Ok(labels)
    }

    fn create_label(&self, label: &ManifestLabel) -> Result<(), String> {
        let body = serde_json::json!({
            "name": label.name,
            "color": label.color,
            "description": label.description,
        })
        .to_string();
        self.api("POST", &format!("repos/{}/labels", self.slug), Some(&body))?;
        Ok(())
    }

    fn update_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String> {
        let mut body = serde_json::json!({
            "color": label.color,
            "description": label.description,
        });
        if remote.archived {
            body["archived"] = Value::Bool(false);
        }
        self.api(
            "PATCH",
            &format!(
                "repos/{}/labels/{}",
                self.slug,
                percent_encode(&remote.name)
            ),
            Some(&body.to_string()),
        )?;
        Ok(())
    }

    fn rename_label(&self, remote: &RemoteLabel, label: &ManifestLabel) -> Result<(), String> {
        let mut body = serde_json::json!({
            "new_name": label.name,
            "color": label.color,
            "description": label.description,
        });
        if remote.archived {
            body["archived"] = Value::Bool(false);
        }
        self.api(
            "PATCH",
            &format!(
                "repos/{}/labels/{}",
                self.slug,
                percent_encode(&remote.name)
            ),
            Some(&body.to_string()),
        )?;
        Ok(())
    }

    fn archive_label(&self, remote: &RemoteLabel) -> Result<bool, String> {
        let path = format!(
            "repos/{}/labels/{}",
            self.slug,
            percent_encode(&remote.name)
        );
        self.api("PATCH", &path, Some("{\"archived\": true}"))?;
        let after = self.api("GET", &path, None)?;
        Ok(after.get("archived").and_then(Value::as_bool) == Some(true))
    }

    fn delete_label(&self, remote: &RemoteLabel) -> Result<(), String> {
        self.api(
            "DELETE",
            &format!(
                "repos/{}/labels/{}",
                self.slug,
                percent_encode(&remote.name)
            ),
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
            let path = format!(
                "repos/{}/issues?state={state}&labels={}&per_page=100&page={page}",
                self.slug,
                percent_encode(name)
            );
            let items = match self.api("GET", &path, None)? {
                Value::Array(items) => items,
                _ => Vec::new(),
            };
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
            if count < 100 {
                break;
            }
        }
        Ok(objects)
    }

    fn add_label(&self, object: &ObjectRef, name: &str) -> Result<(), String> {
        let body = serde_json::json!({"labels": [name]}).to_string();
        self.api(
            "POST",
            &format!("repos/{}/issues/{}/labels", self.slug, object.number),
            Some(&body),
        )?;
        Ok(())
    }

    fn remove_label(&self, object: &ObjectRef, remote: &RemoteLabel) -> Result<(), String> {
        self.api(
            "DELETE",
            &format!(
                "repos/{}/issues/{}/labels/{}",
                self.slug,
                object.number,
                percent_encode(&remote.name)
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
            .get("archived")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn gh_error(error: host::RunError) -> String {
    match error {
        host::RunError::NotFound(program) => format!("command not found: {program}"),
        host::RunError::Timeout { program, seconds } => {
            format!("command timed out after {seconds}s: {program}")
        }
        host::RunError::Spawn { program, error } => format!("cannot run {program}: {error}"),
    }
}
