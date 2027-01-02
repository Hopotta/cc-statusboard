use super::*;

pub(super) fn parse_antigravity_turns(path: &Path) -> Vec<RawTurn> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut turns: Vec<RawTurn> = Vec::new();
    for_each_jsonl_line(reader, |val| {
        let ts = val
            .get("timestamp")
            .or_else(|| val.get("created_at"))
            .and_then(Value::as_str)
            .map(String::from);
        let kind = val
            .get("type")
            .or_else(|| val.get("event_type"))
            .or_else(|| val.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind.contains("USER_INPUT") || kind == "user" {
            let text = val
                .get("content")
                .or_else(|| val.get("text"))
                .or_else(|| val.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !text.trim().is_empty() {
                turns.push(RawTurn {
                    phase: Phase::from_event(&val),
                    model: model_id(&val),
                    timestamp: ts,
                    role: "user".to_string(),
                    text: text.to_string(),
                    tools: Vec::new(),
                });
            }
        } else if kind.contains("PLANNER_RESPONSE") {
            let text = val
                .get("content")
                .or_else(|| val.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut tools = Vec::new();
            if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    if let Some(name) = call
                        .get("name")
                        .or_else(|| call.get("tool"))
                        .and_then(Value::as_str)
                    {
                        tools.push(ToolCall::parse(name, call));
                    }
                }
            }
            if !text.trim().is_empty() || !tools.is_empty() {
                let role = if text.trim().is_empty() {
                    "tool"
                } else {
                    "assistant"
                };
                turns.push(RawTurn {
                    phase: Phase::from_event(&val),
                    model: model_id(&val),
                    timestamp: ts,
                    role: role.to_string(),
                    text,
                    tools,
                });
            }
        }
    });
    turns
}
