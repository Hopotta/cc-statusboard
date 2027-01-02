use super::*;

fn extract_claude_content(
    content: &Value,
    seen: &mut std::collections::HashSet<String>,
) -> (String, Vec<ToolCall>) {
    let mut texts: Vec<String> = Vec::new();
    let mut tools: Vec<ToolCall> = Vec::new();
    match content {
        Value::String(s) => {
            if !s.trim().is_empty() {
                texts.push(s.to_string());
            }
        }
        Value::Array(items) => {
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            if !t.trim().is_empty() {
                                texts.push(t.to_string());
                            }
                        }
                    }
                    Some("tool_use") => {
                        if item
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| !seen.insert(id.to_owned()))
                        {
                            continue;
                        }
                        if let Some(name) = item.get("name").and_then(Value::as_str) {
                            if !name.is_empty() {
                                tools.push(ToolCall::parse(name, item));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    (texts.join("\n"), tools)
}

pub(super) fn parse_claude_turns(path: &Path) -> Vec<RawTurn> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut turns: Vec<RawTurn> = Vec::new();
    let mut calls = HashMap::<String, (usize, usize)>::new();
    let mut seen_tools = std::collections::HashSet::new();
    let mut seen_msg_ids: HashMap<String, usize> = HashMap::new();

    for_each_jsonl_line(reader, |entry| {
        let ts = entry
            .get("timestamp")
            .and_then(Value::as_str)
            .map(String::from);
        match entry.get("type").and_then(Value::as_str) {
            Some("user") => {
                if let Some(items) = entry["message"]["content"].as_array() {
                    for item in items {
                        if let Some(id) = item["tool_use_id"].as_str() {
                            if let Some(&(i, j)) = calls.get(id) {
                                let call = &mut turns[i].tools[j];
                                call.complete(item);
                            }
                        }
                    }
                }
                if entry.get("toolUseResult").is_some()
                    || entry
                        .get("isMeta")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                {
                    return;
                }
                let Some(content) = entry.get("message").and_then(|m| m.get("content")) else {
                    return;
                };
                let (text, _) = extract_claude_content(content, &mut seen_tools);
                if text.trim_start().starts_with("[Request interrupted") {
                    turns.push(RawTurn {
                        phase: Phase::Interrupted,
                        timestamp: ts,
                        role: "status".into(),
                        text,
                        tools: vec![],
                        model: None,
                    });
                    return;
                }
                if text.trim().is_empty() || has_injected_prefix(&text) {
                    return;
                }
                turns.push(RawTurn {
                    phase: Phase::Unknown,
                    model: None,
                    timestamp: ts,
                    role: "user".to_string(),
                    text,
                    tools: Vec::new(),
                });
            }
            Some("assistant") => {
                let Some(msg) = entry.get("message") else {
                    return;
                };
                let Some(content) = msg.get("content") else {
                    return;
                };
                let phase = if entry["isApiErrorMessage"] == true {
                    Phase::Error
                } else {
                    Phase::from_event(msg)
                };
                let (text, tools) = extract_claude_content(content, &mut seen_tools);
                if text.is_empty() && tools.is_empty() {
                    return;
                }
                // Claude streams multiple JSONL lines per assistant message.id; merge into one logical turn.
                if let Some(mid) = msg
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if let Some(&existing_idx) = seen_msg_ids.get(mid) {
                        if let Some(prev) = turns.get_mut(existing_idx) {
                            prev.model = prev.model.take().or_else(|| model_id(msg));
                            if !text.is_empty() {
                                if prev.text.is_empty() {
                                    prev.text = text;
                                } else if !prev.text.contains(&text) {
                                    prev.text.push('\n');
                                    prev.text.push_str(&text);
                                }
                            }
                            index_calls(&mut calls, &tools, existing_idx, prev.tools.len());
                            prev.tools.extend(tools);
                            if phase != Phase::Unknown {
                                prev.phase = phase;
                            }
                            if prev.role == "tool" && !prev.text.is_empty() {
                                prev.role = "assistant".to_string();
                            }
                            return;
                        }
                    }
                    seen_msg_ids.insert(mid.to_string(), turns.len());
                }
                index_calls(&mut calls, &tools, turns.len(), 0);
                let role = if text.is_empty() && !tools.is_empty() {
                    "tool"
                } else {
                    "assistant"
                };
                turns.push(RawTurn {
                    phase,
                    model: model_id(msg),
                    timestamp: ts,
                    role: role.to_string(),
                    text,
                    tools,
                });
            }
            _ => {}
        }
    });

    turns
}
