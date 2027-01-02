use super::*;

pub(super) fn read_opencode_turns_from_snapshot(
    snapshot: &SqliteSnapshot,
    session_id: &str,
) -> Vec<RawTurn> {
    let conn = snapshot.conn();
    let mut turns = Vec::new();

    // Prefer `part` rows (text / tool) joined with `message` role when available, falling back to `message` summaries
    if let Ok(mut stmt) = conn.prepare(
        "SELECT m.time_created, m.data, p.data, m.id
         FROM message m
         LEFT JOIN part p ON p.message_id = m.id
         WHERE m.session_id = ?1
         ORDER BY m.time_created, m.id, p.rowid",
    ) {
        let mut by_msg: BTreeMap<(i64, String), RawTurn> = BTreeMap::new();
        if let Ok(rows) = stmt.query_map([session_id], |row| {
            Ok((
                row.get::<_, i64>(0).unwrap_or(0),
                row.get::<_, String>(1).unwrap_or_default(),
                row.get::<_, Option<String>>(2).ok().flatten(),
                row.get::<_, String>(3)?,
            ))
        }) {
            for (tc, msg_json, part_json, mid) in rows.flatten() {
                if crate::cancel::cancelled() {
                    break;
                }
                let Ok(m) = serde_json::from_str::<Value>(&msg_json) else {
                    continue;
                };
                let role = m
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("assistant")
                    .to_string();
                let ts = parse_epoch_utc(tc).map(|d| d.to_rfc3339());
                let entry = by_msg.entry((tc, mid)).or_insert_with(|| RawTurn {
                    phase: Phase::from_event(&m),
                    model: model_id(&m),
                    timestamp: ts,
                    role,
                    text: if let Some(error) = m.get("error").filter(|e| !e.is_null()) {
                        error["data"]["message"]
                            .as_str()
                            .or_else(|| error["message"].as_str())
                            .or_else(|| error.as_str())
                            .or_else(|| error["name"].as_str())
                            .unwrap_or_default()
                            .to_owned()
                    } else if part_json.is_some() {
                        String::new()
                    } else {
                        m.get("summary")
                            .and_then(|s| s.get("title"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string()
                    },
                    tools: Vec::new(),
                });
                if let Some(p_raw) = part_json {
                    if let Ok(p) = serde_json::from_str::<Value>(&p_raw) {
                        match p.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(txt) = p.get("text").and_then(Value::as_str) {
                                    if !txt.is_empty() {
                                        if !entry.text.is_empty() {
                                            entry.text.push('\n');
                                        }
                                        entry.text.push_str(txt);
                                    }
                                }
                            }
                            Some("tool") | Some("tool-invocation") => {
                                if let Some(name) = p
                                    .get("tool")
                                    .or_else(|| p.get("toolName"))
                                    .and_then(Value::as_str)
                                {
                                    entry.tools.push(ToolCall::parse(name, &p));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        for (_, turn) in by_msg {
            if !turn.text.trim().is_empty()
                || !turn.tools.is_empty()
                || matches!(turn.phase, Phase::Error | Phase::Interrupted)
            {
                turns.push(turn);
            }
        }
    }

    turns
}

pub(super) fn read_cursor_turns_from_snapshot(
    snapshot: &SqliteSnapshot,
    session_id: &str,
) -> Vec<RawTurn> {
    let conn = snapshot.conn();
    let mut turns = Vec::new();
    let key = format!("composerData:{session_id}");
    if let Ok(mut stmt) = conn.prepare("SELECT value FROM cursorDiskKV WHERE key = ?1") {
        if let Ok(raw) = stmt.query_row([&key], |row| row.get::<_, String>(0)) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(conv) = v.get("conversation").and_then(Value::as_array) {
                    for item in conv {
                        let text = item
                            .get("text")
                            .or_else(|| item.get("rawText"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if text.trim().is_empty() {
                            continue;
                        }
                        let role = match item.get("type").and_then(Value::as_i64) {
                            Some(1) => "user",
                            _ => "assistant",
                        };
                        turns.push(RawTurn {
                            phase: Phase::from_event(item),
                            model: model_id(item),
                            timestamp: None,
                            role: role.to_string(),
                            text: text.to_string(),
                            tools: Vec::new(),
                        });
                    }
                }
                if turns.is_empty() {
                    if let Some(title) = v
                        .get("name")
                        .or_else(|| v.get("text"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        turns.push(RawTurn {
                            phase: Phase::Unknown,
                            model: None,
                            timestamp: None,
                            role: "user".to_string(),
                            text: title.to_string(),
                            tools: Vec::new(),
                        });
                    }
                }
            }
        }
    }
    turns
}
