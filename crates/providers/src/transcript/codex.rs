use super::*;

pub(super) fn parse_codex_turns_from_reader<R: BufRead>(reader: R) -> Vec<RawTurn> {
    let mut turns: Vec<RawTurn> = Vec::new();
    let mut model = None;
    let mut previous_source = None;
    let mut calls = HashMap::<String, usize>::new();
    for_each_jsonl_line(reader, |v| {
        let Some(payload) = v.get("payload") else {
            return;
        };
        let timestamp = v.get("timestamp").and_then(Value::as_str).map(String::from);
        let source = v.get("type").and_then(Value::as_str).unwrap_or_default();
        let kind = payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let phase = Phase::from_event(payload);
        let (role, text) = match (source, kind) {
            ("event_msg", "turn_aborted" | "error" | "turn_failed") => {
                let detail = payload["message"]
                    .as_str()
                    .or_else(|| payload["reason"].as_str())
                    .or_else(|| payload["error"]["message"].as_str())
                    .unwrap_or_default();
                ("status", detail.into())
            }
            ("event_msg", "task_complete" | "turn_complete") => {
                let Some(answer) = payload["last_agent_message"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                else {
                    return;
                };
                if let Some(last) = turns
                    .iter_mut()
                    .rev()
                    .take_while(|t| t.role != "user")
                    .find(|t| t.role == "assistant" && t.text.trim() == answer.trim())
                {
                    last.phase = Phase::Final;
                } else {
                    turns.push(RawTurn {
                        timestamp,
                        role: "assistant".into(),
                        text: answer.into(),
                        tools: vec![],
                        phase: Phase::Final,
                        model: model.clone(),
                    });
                }
                return;
            }
            ("response_item", "function_call_output" | "custom_tool_call_output") => {
                if let Some(i) = payload["call_id"].as_str().and_then(|id| calls.remove(id)) {
                    turns[i].tools[0].complete(payload);
                }
                return;
            }
            ("turn_context", _) => {
                model = model_id(payload).or_else(|| model.take());
                return;
            }
            ("event_msg", "user_message" | "agent_message") => {
                let role = if kind == "user_message" {
                    "user"
                } else {
                    "assistant"
                };
                let Some(msg) = payload
                    .get("message")
                    .or_else(|| payload.get("text"))
                    .and_then(Value::as_str)
                else {
                    return;
                };
                (role, msg.to_string())
            }
            ("response_item", "function_call" | "custom_tool_call") => {
                if let Some(name) = payload.get("name").and_then(Value::as_str) {
                    if let Some(id) = payload["call_id"].as_str() {
                        calls.insert(id.into(), turns.len());
                    }
                    turns.push(RawTurn {
                        phase: Phase::Unknown,
                        timestamp,
                        role: "tool".into(),
                        text: String::new(),
                        tools: vec![ToolCall::parse(name, payload)],
                        model: model.clone(),
                    });
                }
                return;
            }
            ("response_item", "message") => {
                let Some(role @ ("user" | "assistant")) =
                    payload.get("role").and_then(Value::as_str)
                else {
                    return;
                };
                let Some(parts) = payload.get("content").and_then(Value::as_array) else {
                    return;
                };
                let text = parts
                    .iter()
                    .filter_map(|item| {
                        item.get("text")
                            .or_else(|| item.get("input_text"))
                            .or_else(|| item.get("output_text"))
                            .and_then(Value::as_str)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (role, text)
            }
            _ => return,
        };
        if role != "status" && text.trim().is_empty()
            || role == "user" && has_injected_prefix(&text)
        {
            return;
        }
        // Codex emits the same message on two channels, in either order.
        let event = source == "event_msg";
        if previous_source == Some(!event) {
            if let Some(prev) = turns
                .last_mut()
                .filter(|p| p.role == role && p.text.trim() == text.trim())
            {
                if phase != Phase::Unknown {
                    prev.phase = phase;
                }
                if let Some(id) = model_id(payload) {
                    prev.model = Some(id);
                }
                previous_source = None;
                return;
            }
        }
        previous_source = Some(event);
        turns.push(RawTurn {
            phase,
            timestamp,
            role: role.into(),
            text,
            tools: Vec::new(),
            model: model_id(payload).or_else(|| model.clone()),
        });
    });
    turns
}

pub(super) fn parse_codex_turns(path: &Path) -> Vec<RawTurn> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let is_zst = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zst") || ext.eq_ignore_ascii_case("zstd"));
    if is_zst {
        let zstd = MultiFrameZstdReader::new(file);
        parse_codex_turns_from_reader(BufReader::with_capacity(64 * 1024, zstd))
    } else {
        parse_codex_turns_from_reader(BufReader::with_capacity(64 * 1024, file))
    }
}
