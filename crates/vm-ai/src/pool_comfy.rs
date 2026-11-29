use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::{network_error, response_bytes, response_json, Error, Provider, MAX_IMAGE_RESPONSE};

const HISTORY_LIMIT: usize = 2 * 1024 * 1024;
const WORKFLOW_LIMIT: usize = 512 * 1024;

pub(super) fn valid_workflow(graph: &Value) -> bool {
    let Some(nodes) = graph.as_object() else {
        return false;
    };
    !nodes.is_empty()
        && nodes.len() <= 256
        && graph.to_string().len() <= WORKFLOW_LIMIT
        && nodes.values().all(|node| {
            node.get("class_type").and_then(Value::as_str).is_some()
                && node.get("inputs").and_then(Value::as_object).is_some()
        })
        && nodes
            .values()
            .any(|node| node.get("inputs").is_some_and(contains_prompt))
}

fn contains_prompt(value: &Value) -> bool {
    contains_token(value, "{{prompt}}")
}

fn contains_token(value: &Value, token: &str) -> bool {
    match value {
        Value::String(text) => text.contains(token),
        Value::Object(fields) => fields.values().any(|value| contains_token(value, token)),
        Value::Array(items) => items.iter().any(|value| contains_token(value, token)),
        _ => false,
    }
}

fn insert_prompt(value: &mut Value, prompt: &str, negative_prompt: &str) {
    match value {
        Value::String(text) => {
            *text = text
                .replace("{{prompt}}", prompt)
                .replace("{{negative_prompt}}", negative_prompt);
        }
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|value| insert_prompt(value, prompt, negative_prompt)),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|value| insert_prompt(value, prompt, negative_prompt)),
        _ => {}
    }
}

#[derive(Deserialize)]
struct Job {
    prompt_id: String,
}

#[derive(Deserialize)]
struct ImageFile {
    filename: String,
    #[serde(default)]
    subfolder: String,
    #[serde(rename = "type")]
    kind: String,
}

fn workflow_prompt(prompt: &str, negative_prompt: &str) -> String {
    if negative_prompt.is_empty() {
        prompt.to_owned()
    } else {
        format!("{prompt}\nAvoid: {negative_prompt}")
    }
}

pub(crate) fn render(
    provider: &Provider,
    workflow: &Value,
    prompt: &str,
    negative_prompt: &str,
    timeout: Duration,
) -> Result<Vec<u8>, Error> {
    let deadline = Instant::now() + timeout;
    let mut graph = workflow.clone();
    let prompt = workflow_prompt(prompt, negative_prompt);
    if let Some(nodes) = graph.as_object_mut() {
        for node in nodes.values_mut() {
            if let Some(inputs) = node.get_mut("inputs") {
                insert_prompt(inputs, &prompt, negative_prompt);
            }
        }
    }
    let job: Job = provider.post(
        "prompt",
        json!({"prompt": graph}),
        64 * 1024,
        remaining(deadline)?,
    )?;
    if job.prompt_id.is_empty()
        || job.prompt_id.len() > 64
        || !job
            .prompt_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(Error::Response);
    }
    let history_url = provider
        .endpoint
        .join(&format!("history/{}", job.prompt_id))
        .map_err(|_| Error::Endpoint)?;
    loop {
        let response = request(provider, history_url.clone(), deadline)?;
        let history: Value = response_json(response, HISTORY_LIMIT)?;
        if let Some(entry) = history.get(&job.prompt_id) {
            if entry.pointer("/status/status_str").and_then(Value::as_str) == Some("error") {
                return Err(Error::ImageBackend);
            }
            let file: ImageFile = entry
                .get("outputs")
                .and_then(Value::as_object)
                .and_then(|nodes| {
                    nodes
                        .values()
                        .filter_map(|node| node.get("images")?.as_array())
                        .flatten()
                        .next()
                })
                .and_then(|image| serde_json::from_value(image.clone()).ok())
                .ok_or(Error::Image)?;
            if !matches!(file.kind.as_str(), "output" | "temp")
                || file.filename.is_empty()
                || file.filename.contains(['/', '\\', '\0'])
                || file
                    .subfolder
                    .split(['/', '\\'])
                    .any(|part| part == ".." || part.contains([':', '\0']))
                || file.subfolder.starts_with(['/', '\\'])
            {
                return Err(Error::Image);
            }
            let mut url = provider
                .endpoint
                .join("view")
                .map_err(|_| Error::Endpoint)?;
            url.query_pairs_mut()
                .append_pair("filename", &file.filename)
                .append_pair("subfolder", &file.subfolder)
                .append_pair("type", &file.kind);
            return response_bytes(request(provider, url, deadline)?, MAX_IMAGE_RESPONSE);
        }
        std::thread::sleep(Duration::from_millis(350).min(remaining(deadline)?));
    }
}

fn remaining(deadline: Instant) -> Result<Duration, Error> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|timeout| !timeout.is_zero())
        .ok_or(Error::Timeout)
}

fn request(
    provider: &Provider,
    url: reqwest::Url,
    deadline: Instant,
) -> Result<reqwest::blocking::Response, Error> {
    let mut request = provider.client.get(url).timeout(remaining(deadline)?);
    if !provider.key.is_empty() {
        request = request.bearer_auth(provider.key.as_str());
    }
    let response = request.send().map_err(|error| {
        // A submitted job can still finish if its history or result becomes unreachable.
        match network_error(error) {
            Error::Timeout => Error::Timeout,
            _ => Error::Network,
        }
    })?;
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(Error::Network)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_prompt_is_always_present_in_the_main_prompt() {
        assert_eq!(
            workflow_prompt("A quiet lake", "blurry hands"),
            "A quiet lake\nAvoid: blurry hands"
        );
        assert_eq!(workflow_prompt("A quiet lake", ""), "A quiet lake");
        let native = json!({
            "1":{"class_type":"CLIPTextEncode","inputs":{"text":"{{prompt}}"}},
            "2":{"class_type":"CLIPTextEncode","inputs":{"text":"{{negative_prompt}}"}}
        });
        let mut inputs = native["1"]["inputs"].clone();
        insert_prompt(
            &mut inputs,
            &workflow_prompt("A quiet lake", "blurry hands"),
            "blurry hands",
        );
        assert_eq!(inputs["text"], "A quiet lake\nAvoid: blurry hands");
        let mut inputs = native["2"]["inputs"].clone();
        insert_prompt(&mut inputs, "A quiet lake", "blurry hands");
        assert_eq!(inputs["text"], "blurry hands");
    }
}
