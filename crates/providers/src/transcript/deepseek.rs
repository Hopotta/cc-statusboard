use super::*;

pub(super) fn parse_dsh_turns(path: &Path) -> Vec<RawTurn> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let is_zst = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zst") || ext.eq_ignore_ascii_case("zstd"));
    let mut turns: Vec<RawTurn> = Vec::new();

    let mut model = None;
    let mut calls = HashMap::<String, (usize, usize)>::new();
    let mut handle_entry = |v: Value| {
        let ts = v
            .get("ts")
            .or_else(|| v.get("timestamp"))
            .or_else(|| v.get("time"))
            .and_then(|x| {
                x.as_str()
                    .map(String::from)
                    .or_else(|| x.as_i64().and_then(parse_epoch_utc).map(|d| d.to_rfc3339()))
            });
        let data = v
            .get("data")
            .or_else(|| v.get("payload"))
            .filter(|d| d.is_object())
            .unwrap_or(&v);
        model = model_id(data)
            .or_else(|| model_id(&v))
            .or_else(|| model.take());
        let kind = v
            .get("kind")
            .or_else(|| v.get("type"))
            .or_else(|| v.get("role"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let role = match kind {
            "user/message" | "user" | "user_message"
                if data["source"]["kind"].as_str().is_none_or(|k| k == "user") =>
            {
                "user"
            }
            "assistant/message" | "assistant" => "assistant",
            "tool/call" | "tool_call" | "tool_use" => "tool",
            "tool/result" | "tool/output" | "tool" => {
                if let Some(id) = data["call_id"]
                    .as_str()
                    .or_else(|| data["tool_call_id"].as_str())
                    .or_else(|| data["id"].as_str())
                {
                    if let Some(&(i, j)) = calls.get(id) {
                        let tool = &mut turns[i].tools[j];
                        tool.complete(data);
                    }
                }
                return;
            }
            _ => return,
        };
        let mut tools = vec![];
        if role == "tool" {
            let name = data
                .get("name")
                .or_else(|| data.get("tool"))
                .or_else(|| v.get("toolName"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            tools.push(ToolCall::parse(name, data));
        } else if let Some(calls) = data["tool_calls"].as_array() {
            for call in calls {
                let inner = call.get("function").unwrap_or(call);
                if let Some(name) = inner["name"].as_str() {
                    let mut c = ToolCall::parse(name, inner);
                    c.id = c.id.or_else(|| call["id"].as_str().map(String::from));
                    tools.push(c);
                }
            }
        }
        let text = if role == "tool" {
            String::new()
        } else {
            crate::deepseek_harness::extract_dsh_text_content(
                data.get("content")
                    .or_else(|| data.get("text"))
                    .or_else(|| v.get("content")),
            )
        };
        if (text.trim().is_empty() && tools.is_empty())
            || (role == "user" && has_injected_prefix(&text))
        {
            return;
        }
        index_calls(&mut calls, &tools, turns.len(), 0);
        turns.push(RawTurn {
            model: model.clone(),
            timestamp: ts,
            phase: Phase::from_event(data),
            role: role.into(),
            text,
            tools,
        });
    };

    if is_zst {
        let zstd = MultiFrameZstdReader::new(file);
        for_each_jsonl_line(BufReader::with_capacity(64 * 1024, zstd), &mut handle_entry);
    } else {
        for_each_jsonl_line(BufReader::with_capacity(64 * 1024, file), &mut handle_entry);
    }
    turns
}
