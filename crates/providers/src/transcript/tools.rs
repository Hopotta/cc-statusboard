//! Transient detail for the local reader. Outputs never enter the telemetry model.
use serde_json::Value;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Unknown,
    Progress,
    Final,
    Interrupted,
    Error,
}

impl Phase {
    pub(super) fn from_event(v: &Value) -> Self {
        if v["error"].is_object() || v["error"].is_string() {
            return if v["error"]["name"] == "MessageAbortedError" {
                Self::Interrupted
            } else {
                Self::Error
            };
        }
        let phase = v["phase"]
            .as_str()
            .or_else(|| v["stop_reason"].as_str())
            .or_else(|| v["finish"].as_str())
            .or_else(|| v["type"].as_str());
        match phase {
            Some("commentary" | "tool_use" | "tool-calls") => Self::Progress,
            Some("final_answer" | "end_turn" | "stop") => Self::Final,
            Some("turn_aborted" | "cancelled" | "interrupted") => Self::Interrupted,
            Some("error" | "failed" | "turn_failed") => Self::Error,
            _ if v["isApiErrorMessage"] == true => Self::Error,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, Default)]
enum Output {
    #[default]
    Missing,
    Plain(String),
    Deflated(Vec<u8>),
}

#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    pub name: String,
    pub input: String,
    pub failed: bool,
    pub(super) id: Option<String>,
    output: Output,
}

impl ToolCall {
    pub fn named(name: &str) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    pub(super) fn parse(name: &str, v: &Value) -> Self {
        let mut tool = Self::named(name);
        tool.id = v["call_id"]
            .as_str()
            .or_else(|| v["id"].as_str())
            .map(String::from);
        let data = v.get("state").filter(|o| o.is_object()).unwrap_or(v);
        if let Some(input) = ["input", "arguments", "args", "parameters"]
            .iter()
            .find_map(|k| data.get(k))
        {
            let decoded = input
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            let value = decoded.as_ref().unwrap_or(input);
            tool.input = if let Some(obj) = value.as_object() {
                obj.iter()
                    .filter(|(key, _)| {
                        !matches!(
                            key.to_ascii_lowercase().as_str(),
                            "env"
                                | "environment"
                                | "headers"
                                | "api_key"
                                | "token"
                                | "password"
                                | "authorization"
                        )
                    })
                    .map(|(key, value)| {
                        let text = value
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| value.to_string());
                        if matches!(key.as_str(), "cmd" | "command" | "code") {
                            text
                        } else {
                            format!("{key} = {text}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                input
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| input.to_string())
            };
        }
        tool.complete(data);
        tool
    }

    pub(super) fn complete(&mut self, data: &Value) {
        self.failed |= data["is_error"] == true
            || data["success"] == false
            || matches!(
                data["status"].as_str(),
                Some("error" | "failed" | "failure")
            )
            || data["exit_code"].as_i64().is_some_and(|code| code != 0);
        let Some(value) = ["output", "result", "resultDisplay", "error", "content"]
            .iter()
            .filter_map(|k| data.get(k))
            .find(|v| !v.is_null())
        else {
            return;
        };
        let text = match value {
            Value::String(s) => Cow::Borrowed(s.as_str()),
            Value::Array(a) => Cow::Owned(
                a.iter()
                    .map(|v| {
                        v["text"]
                            .as_str()
                            .map(String::from)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => Cow::Owned(value.to_string()),
        };
        self.failed |= text
            .lines()
            .take(6)
            .find_map(|s| s.strip_prefix("Process exited with code "))
            .and_then(|code| code.trim().parse::<i32>().ok())
            .is_some_and(|code| code != 0);
        self.output = if text.len() > 4096 {
            Output::Deflated(miniz_oxide::deflate::compress_to_vec(text.as_bytes(), 1))
        } else {
            Output::Plain(text.into_owned())
        };
    }

    pub fn has_output(&self) -> bool {
        !matches!(self.output, Output::Missing)
    }

    pub fn output(&self) -> Option<Cow<'_, str>> {
        match &self.output {
            Output::Missing => None,
            Output::Plain(t) => Some(Cow::Borrowed(t)),
            Output::Deflated(bytes) => Some(Cow::Owned(
                String::from_utf8(miniz_oxide::inflate::decompress_to_vec(bytes).ok()?).ok()?,
            )),
        }
    }
}
