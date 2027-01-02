use super::*;

pub(super) fn parse_gemini_turns(path: &Path) -> Vec<RawTurn> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let mut turns = Vec::new();
    if let Some(messages) = doc.get("messages").and_then(Value::as_array) {
        for msg in messages {
            let ts = msg
                .get("timestamp")
                .and_then(Value::as_str)
                .map(String::from);
            let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
            let text = match msg.get("content") {
                Some(Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|v| v.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n"),
                Some(Value::String(body)) => body.clone(),
                _ => String::new(),
            };
            let mut tools = Vec::new();
            if let Some(calls) = msg.get("toolCalls").and_then(Value::as_array) {
                for call in calls {
                    if let Some(name) = call.get("name").and_then(Value::as_str) {
                        tools.push(ToolCall::parse(name, call));
                    }
                }
            }
            if !text.trim().is_empty() || !tools.is_empty() {
                let role = if kind == "user" {
                    "user"
                } else if text.trim().is_empty() {
                    "tool"
                } else {
                    "assistant"
                };
                turns.push(RawTurn {
                    phase: Phase::from_event(msg),
                    model: model_id(msg),
                    timestamp: ts,
                    role: role.to_string(),
                    text,
                    tools,
                });
            }
        }
    }
    turns
}
