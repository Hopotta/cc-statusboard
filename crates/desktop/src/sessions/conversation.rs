use super::markdown::Document;
use super::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Entry {
    Message(usize),
    Progress(usize),
    Process(usize),
    Tool(usize, usize),
    Details(usize, usize),
    Status(usize),
    Activity(usize),
}

pub struct Process {
    pub range: Range<usize>,
    pub updates: usize,
    pub calls: usize,
    pub failed: usize,
    pub unfinished: bool,
    pub matched: bool,
}

impl Process {
    pub fn label(&self, l: Lang) -> String {
        let mut parts = vec![];
        if self.unfinished {
            parts.push(l.t("暂无最终答复", "No final reply yet").to_owned());
        }
        if self.failed > 0 {
            parts.push(format!("{} {}", self.failed, l.t("次失败", "failed")));
        }
        if self.updates > 0 {
            parts.push(format!(
                "{} {}",
                self.updates,
                l.t(
                    "条进展",
                    if self.updates == 1 {
                        "update"
                    } else {
                        "updates"
                    }
                )
            ));
        }
        if self.calls > 0 {
            parts.push(format!(
                "{} {}",
                self.calls,
                l.t(
                    "次调用",
                    if self.calls == 1 {
                        "tool call"
                    } else {
                        "tool calls"
                    }
                )
            ));
        }
        parts.join("   ·   ")
    }
}

pub struct Conversation {
    pub data: std::sync::Arc<SessionTranscriptResponse>,
    pub matches: Vec<usize>,
    pub activity: bool,
    pub rows: Vec<Entry>,
    pub groups: Vec<Process>,
    pub expanded: HashSet<Entry>,
    pub visible: Vec<Entry>,
    pub offsets: Vec<f32>,
    pub heights: HashMap<Entry, f32>,
    pub layout: (f32, f32),
    pub anchor: Option<(Entry, f32)>,
    pub docs: HashMap<Entry, Document>,
    pending: HashMap<Entry, std::sync::mpsc::Receiver<Document>>,
    pub pending_jump: Option<Entry>,
    pub pattern: Option<regex::Regex>,
    pub(super) outline: outline::Outline,
}

impl Conversation {
    pub fn new(mut data: SessionTranscriptResponse, s: &SessionRecord, query: &str) -> Self {
        let activity = data.turns.is_empty();
        if activity {
            data.turns = s
                .timeline
                .iter()
                .enumerate()
                .map(|(i, t)| TranscriptTurn {
                    index: i + 1,
                    timestamp: Some(t.t.clone()),
                    role: t.kind.clone(),
                    model: None,
                    text: if t.kind == "tool" {
                        String::new()
                    } else {
                        t.label.clone()
                    },
                    tools: if t.kind == "tool" {
                        t.label.split(", ").map(ToolCall::named).collect()
                    } else {
                        vec![]
                    },
                    phase: Phase::Unknown,
                    matched: false,
                })
                .collect();
        }
        Self::build(data, activity, query)
    }

    pub(super) fn build(data: SessionTranscriptResponse, activity: bool, query: &str) -> Self {
        let matches = data.matches.clone();
        Self::with_matches(std::sync::Arc::new(data), matches, activity, query)
    }

    pub fn matched(&self, turn: &TranscriptTurn) -> bool {
        self.matches.binary_search(&turn.index).is_ok()
    }

    pub(super) fn with_matches(
        data: std::sync::Arc<SessionTranscriptResponse>,
        matches: Vec<usize>,
        activity: bool,
        query: &str,
    ) -> Self {
        let pattern = if matches.is_empty() {
            None
        } else {
            let escaped = query
                .split_whitespace()
                .map(regex::escape)
                .collect::<Vec<_>>()
                .join("|");
            regex::RegexBuilder::new(&escaped)
                .case_insensitive(true)
                .build()
                .ok()
        };
        let mut view = Self {
            data,
            matches,
            activity,
            pattern,
            rows: vec![],
            groups: vec![],
            visible: vec![],
            expanded: HashSet::new(),
            offsets: vec![],
            heights: HashMap::new(),
            docs: HashMap::new(),
            pending: HashMap::new(),
            pending_jump: None,
            layout: (0., 0.),
            anchor: None,
            outline: Default::default(),
        };
        let mut i = 0;
        while i < view.data.turns.len() {
            let t = &view.data.turns[i];
            if (activity && t.tools.is_empty()) || t.role == "user" {
                view.rows.push(if activity {
                    Entry::Activity(i)
                } else {
                    Entry::Message(i)
                });
                i += 1;
                continue;
            }
            if matches!(t.phase, Phase::Interrupted | Phase::Error) {
                if !t.tools.is_empty() {
                    view.rows.push(Entry::Process(view.groups.len()));
                    view.groups.push(Process {
                        range: i..i + 1,
                        updates: 0,
                        calls: t.tools.len(),
                        failed: t.tools.iter().filter(|c| c.failed).count(),
                        unfinished: false,
                        matched: view.matched(t),
                    });
                }
                view.rows.push(Entry::Status(i));
                i += 1;
                continue;
            }
            let start = i;
            while let Some(turn) = view.data.turns.get(i) {
                if turn.role == "user"
                    || (activity && turn.tools.is_empty())
                    || matches!(turn.phase, Phase::Interrupted | Phase::Error)
                {
                    break;
                }
                i += 1;
                if turn.phase == Phase::Final && !turn.text.is_empty() {
                    break;
                }
            }
            let turns = &view.data.turns[start..i];
            let last = &turns[turns.len() - 1];
            let aborted = view
                .data
                .turns
                .get(i)
                .is_some_and(|t| matches!(t.phase, Phase::Interrupted | Phase::Error));
            let answer = !activity
                && last.role == "assistant"
                && !last.text.trim().is_empty()
                && (last.phase == Phase::Final
                    || (last.phase == Phase::Unknown && last.tools.is_empty() && !aborted));
            let calls = turns.iter().map(|t| t.tools.len()).sum::<usize>();
            let failed = turns
                .iter()
                .flat_map(|t| &t.tools)
                .filter(|c| c.failed)
                .count();
            let steps =
                calls + turns.iter().filter(|t| !t.text.is_empty()).count() - usize::from(answer);
            if steps > 0 {
                view.rows.push(Entry::Process(view.groups.len()));
                view.groups.push(Process {
                    range: start..i,
                    updates: steps - calls,
                    calls,
                    failed,
                    unfinished: !answer
                        && !activity
                        && !aborted
                        && !view.data.turns.get(i).is_some_and(markdown::is_reply),
                    matched: turns.iter().enumerate().any(|(j, t)| {
                        view.matched(t) && (!answer || j + 1 < turns.len() || !t.tools.is_empty())
                    }),
                });
            }
            if answer {
                view.rows.push(Entry::Message(i - 1));
            }
        }
        view.outline = outline::Outline::new(&view);
        view.rebuild();
        view
    }

    #[cfg(test)]
    fn find(self, query: &str) -> Self {
        let mut view = Self::with_matches(
            self.data.clone(),
            self.data.matching_indices(query),
            self.activity,
            query,
        );
        self.transfer_state(&mut view);
        view
    }

    pub(super) fn transfer_state(self, view: &mut Self) {
        view.anchor = self.anchor;
        if self.pattern.is_none() && view.pattern.is_none() {
            view.docs = self.docs;
            view.pending = self.pending;
        }
        view.outline.open = self.outline.open;
        view.outline.show_intro = self.outline.show_intro;
        view.outline.rebuild(view.rows.len());
        view.expanded = self.expanded;
        view.heights = self.heights;
        view.layout = self.layout;
        view.rebuild();
    }

    // Poll only jobs that have already finished. Closing the reader drops the
    // receivers and all completed documents along with the conversation.
    pub fn receive(&mut self) {
        self.pending.retain(|&entry, rx| match rx.try_recv() {
            Ok(doc) => {
                self.docs.insert(entry, doc);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
    }

    pub fn prepare(&mut self, entry: Entry, l: Lang, ctx: &Context) -> bool {
        if self.docs.contains_key(&entry) {
            return true;
        }
        if self.pending.contains_key(&entry) {
            return false;
        }
        let turn = &self.data.turns[self.source(entry)];
        let tool = match entry {
            Entry::Details(_, j) => Some(&turn.tools[j]),
            _ => None,
        };
        let reply = markdown::is_reply(turn);
        let pattern = self.pattern.as_ref().filter(|_| self.matched(turn));
        if tool.map_or(turn.text.len() > 32768, |call| {
            call.has_output() || call.input.len() > 32768
        }) {
            if self.pending.len() >= 2 {
                return false;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ctx.clone();
            let pattern = pattern.cloned();
            let tool = tool.cloned();
            let text = tool.is_none().then(|| turn.text.clone());
            std::thread::spawn(move || {
                let mut doc = match tool {
                    Some(call) => Document::literal(&call.input, call.output().as_deref(), l),
                    None => Document::message(text.as_deref().unwrap_or_default(), reply),
                };
                if let Some(re) = pattern {
                    doc.highlight(&re);
                }
                if tx.send(doc).is_ok() {
                    ctx.request_repaint();
                }
            });
            self.pending.insert(entry, rx);
            return false;
        }
        let mut doc = match tool {
            Some(call) => Document::literal(&call.input, None, l),
            None => Document::message(&turn.text, reply),
        };
        if let Some(re) = pattern {
            doc.highlight(re);
        }
        self.docs.insert(entry, doc);
        true
    }

    pub fn source(&self, row: Entry) -> usize {
        match row {
            Entry::Process(g) => self.groups[g].range.start,
            Entry::Message(i)
            | Entry::Progress(i)
            | Entry::Activity(i)
            | Entry::Status(i)
            | Entry::Tool(i, _)
            | Entry::Details(i, _) => i,
        }
    }

    pub fn toggle(&mut self, row: Entry) {
        if !self.expanded.remove(&row) {
            self.expanded.insert(row);
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.visible.clear();
        for (index, &row) in self.rows.iter().enumerate() {
            self.visible.push(row);
            let Entry::Process(group) = row else {
                continue;
            };
            if !self.expanded.contains(&row) {
                continue;
            }
            for i in self.groups[group].range.clone() {
                let t = &self.data.turns[i];
                if !t.text.is_empty()
                    && !matches!(self.rows.get(index+1),Some(Entry::Message(n)|Entry::Status(n)) if *n==i)
                {
                    self.visible.push(Entry::Progress(i));
                }
                for j in 0..t.tools.len() {
                    let tool = Entry::Tool(i, j);
                    self.visible.push(tool);
                    if self.expanded.contains(&tool) {
                        self.visible.push(Entry::Details(i, j));
                    }
                }
            }
        }
        self.measure();
    }

    // Heights of unvisited entries are estimates. Only a changing measurement
    // or an explicit disclosure rebuilds the prefix sums.
    pub fn measure(&mut self) {
        self.offsets.clear();
        let mut y = 8.;
        for entry in &self.visible {
            self.offsets.push(y);
            y += self.heights.get(entry).copied().unwrap_or(match entry {
                Entry::Message(_) | Entry::Progress(_) => 96.,
                Entry::Details(..) => 128.,
                _ => 40.,
            });
        }
        self.offsets.push(y);
    }

    pub fn reflow(&mut self, layout: (f32, f32)) -> Option<f32> {
        if self.layout == layout {
            return None;
        }
        self.layout = layout;
        self.heights.clear();
        self.measure();
        let (entry, within) = self.anchor?;
        let i = self.visible.iter().position(|&r| r == entry)?;
        // Use the same entry when the viewport changes, even deep inside a tool.
        self.heights.insert(entry, within + 96.);
        self.measure();
        Some(self.offsets[i] + within)
    }

    pub fn locate(&mut self, index: usize) -> Option<usize> {
        let i = index.checked_sub(1)?;
        let t = self.data.turns.get(i)?;
        if self.matched(t) {
            let row = self.rows.partition_point(|&r| self.source(r) < i);
            let mut changed = false;
            if row < self.outline.intro && !self.outline.show_intro {
                self.outline.show_intro = true;
                changed = true;
            }
            if let Some(&owner) = self.outline.parent.get(&row) {
                changed |= self.outline.open.insert(owner);
            }
            if changed {
                self.outline.rebuild(self.rows.len());
            }
        }
        let mut target = if matches!(t.phase, Phase::Error | Phase::Interrupted) {
            Entry::Status(i)
        } else {
            Entry::Message(i)
        };
        if let Some(group) = self.groups.iter().position(|g| g.range.contains(&i)) {
            let parent = Entry::Process(group);
            if self.matched(t) {
                let call = self.pattern.as_ref().and_then(|re| {
                    t.tools
                        .iter()
                        .position(|c| re.is_match(&c.input) || re.is_match(&c.name))
                });
                if call.is_none() && self.rows.contains(&target) {
                    return self.visible.iter().position(|r| *r == target);
                }
                target = Entry::Progress(i);
                self.expanded.insert(parent);
                if let Some(j) = call {
                    self.expanded.insert(Entry::Tool(i, j));
                    target = if self
                        .pattern
                        .as_ref()
                        .is_some_and(|re| re.is_match(&t.tools[j].input))
                    {
                        Entry::Details(i, j)
                    } else {
                        Entry::Tool(i, j)
                    };
                }
                self.rebuild();
            } else if !self.rows.contains(&target) {
                target = parent;
            }
        }
        self.visible
            .iter()
            .position(|r| *r == target)
            .or_else(|| self.visible.iter().position(|r| self.source(*r) == i))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use Entry::*;
    fn turn(role: &str, phase: Phase, text: &str, calls: usize) -> TranscriptTurn {
        TranscriptTurn {
            index: 0,
            timestamp: None,
            role: role.into(),
            phase,
            text: text.into(),
            model: None,
            matched: false,
            tools: (0..calls).map(|_| ToolCall::named("exec")).collect(),
        }
    }
    fn build(mut turns: Vec<TranscriptTurn>) -> Conversation {
        let mut matches = vec![];
        for (i, t) in turns.iter_mut().enumerate() {
            t.index = i + 1;
            if t.matched {
                matches.push(t.index);
            }
        }
        Conversation::build(
            SessionTranscriptResponse {
                agent_id: statusboard_domain::AgentId::Codex,
                session_id: String::new(),
                source_path: None,
                total_turns: turns.len(),
                matches,
                turns,
                note: None,
            },
            false,
            "needle",
        )
    }
    #[test]
    fn outline_folds_only_leading_context_and_groups_replies_without_renumbering() {
        let user = |text: &str| turn("user", Phase::Unknown, text, 0);
        let reply = r#"<send_user_message_question_reply>[{"question":"Pick","answer":"needle"}]</send_user_message_question_reply>"#;
        let mut c = build(vec![
            user("# AGENTS.md instructions for D:/project\n<INSTRUCTIONS>"),
            user("# CLAUDE.md\nrules"),
            user("GEMINI.md\nrules"),
            user("<environment_context>"),
            user("first"),
            turn("tool", Phase::Unknown, "", 1),
            user(reply),
            user(reply),
            turn("assistant", Phase::Final, "done", 0),
            user("AGENTS.md instructions for a later task"),
            user(reply),
        ]);
        assert_eq!(c.outline.visible, [4, 5, 8, 9]);
        assert_eq!(c.outline.counts[&4], 2);
        assert_eq!(c.outline.questions[&6], "Pick");
        assert_eq!(c.outline.selected(&c, 7), Some(0));
        assert!(!c.groups[0].unfinished);
        assert_eq!(c.visible.len(), 11);
        c = c.find("needle");
        assert_eq!(c.locate(7), Some(6));
        assert_eq!(c.outline.visible, [4, 6, 7, 5, 8, 9]);
        assert_eq!(c.outline.selected(&c, 8), Some(2));
        c = c.find("CLAUDE");
        assert_eq!(c.locate(2), Some(1));
        assert_eq!(c.outline.selected(&c, 2), Some(1));
        assert_eq!(c.outline.visible.len(), 10);
    }

    #[test]
    fn groups_follow_user_requests_and_keep_nested_disclosures_independent() {
        let mut c = build(vec![
            turn("user", Phase::Unknown, "start", 0),
            turn("assistant", Phase::Progress, "first", 2),
            turn("assistant", Phase::Progress, "second", 0),
            turn("tool", Phase::Unknown, "", 1),
            turn("assistant", Phase::Final, "done", 0),
            turn("user", Phase::Unknown, "again", 0),
            turn("assistant", Phase::Unknown, "reply", 0),
        ]);
        assert_eq!(
            c.visible,
            [Message(0), Process(0), Message(4), Message(5), Message(6)]
        );
        assert_eq!((c.groups[0].updates, c.groups[0].calls), (2, 3));
        c.toggle(Process(0));
        let expected = [Progress(1), Tool(1, 0), Tool(1, 1), Progress(2), Tool(3, 0)];
        assert_eq!(c.visible[2..7], expected);
        c.toggle(Tool(1, 1));
        assert_eq!(c.visible[5], Details(1, 1));
        c.toggle(Process(0));
        assert_eq!(c.visible, c.rows);
        c.toggle(Process(0));
        assert_eq!(c.visible[5], Details(1, 1));
        c.toggle(Tool(1, 1));
        assert_eq!(c.visible[2..7], expected);
    }
    #[test]
    fn incomplete_failed_interrupted_and_progress_only_turns_keep_status() {
        let mut tool = turn("tool", Phase::Unknown, "", 1);
        tool.tools[0].failed = true;
        let mut c = build(vec![
            tool,
            turn("user", Phase::Unknown, "next", 0),
            turn("assistant", Phase::Progress, "checking", 0),
            turn("status", Phase::Interrupted, "interrupted", 0),
            turn("assistant", Phase::Error, "failed", 0),
            turn("assistant", Phase::Progress, "waiting", 0),
        ]);
        assert_eq!(
            c.visible,
            [
                Process(0),
                Message(1),
                Process(1),
                Status(3),
                Status(4),
                Process(2)
            ]
        );
        assert_eq!(c.groups[0].failed, 1);
        assert!(c.groups[0].unfinished && c.groups[2].unfinished);
        assert_eq!(c.locate(6), Some(5));
        assert!(c.expanded.is_empty());
    }
    #[test]
    fn missed_search_preserves_loaded_content_and_expanded_tool_position() {
        let mut c = build(vec![turn("tool", Phase::Unknown, "", 2)]);
        c.toggle(Process(0));
        c.toggle(Tool(0, 1));
        let entry = Details(0, 1);
        c.anchor = Some((entry, 71.));
        c.docs.insert(entry, Document::parse("log"));
        let source = c.data.clone();
        let after = c.find("does-not-exist");
        assert!(after.matches.is_empty());
        assert!(std::sync::Arc::ptr_eq(&source, &after.data));
        assert_eq!(after.anchor, Some((entry, 71.)));
        assert!(after.visible.contains(&entry) && after.docs.contains_key(&entry));
    }

    #[test]
    fn resizing_preserves_a_specific_tool_and_offset_without_new_disclosures() {
        let mut c = build(vec![turn("tool", Phase::Unknown, "", 2)]);
        c.toggle(Process(0));
        c.toggle(Tool(0, 1));
        c.anchor = Some((Details(0, 1), 827.));
        let y = c.reflow((450., 1.25)).unwrap();
        let i = c.offsets.partition_point(|v| *v <= y) - 1;
        assert_eq!(c.visible[i], Details(0, 1));
        assert_eq!(y - c.offsets[i], 827.);
        assert_eq!(c.expanded.len(), 2);
    }

    #[test]
    fn failed_turn_still_offers_its_tools() {
        let mut c = build(vec![turn("assistant", Phase::Error, "failure", 1)]);
        assert_eq!(c.visible, [Process(0), Status(0)]);
        c.toggle(Process(0));
        c.toggle(Tool(0, 0));
        assert_eq!(
            c.visible,
            [Process(0), Tool(0, 0), Details(0, 0), Status(0)]
        );
    }

    #[test]
    fn search_reveals_only_target_call_and_preserves_other_turns() {
        let mut mixed = turn("assistant", Phase::Progress, "plan", 2);
        mixed.matched = true;
        mixed.tools[1].input = "needle".into();
        let mut c = build(vec![mixed, turn("assistant", Phase::Final, "done", 0)]);
        let index = c.locate(1).unwrap();
        assert_eq!(c.visible[index - 1], Tool(0, 1));
        assert_eq!(c.expanded, HashSet::from([Process(0), Tool(0, 1)]));
        assert_eq!(c.visible[index], Details(0, 1));
        let mut other = c.find("done");
        assert_eq!(other.matches, [2]);
        assert!(other.locate(2).is_some());
        assert!(other.visible.contains(&Details(0, 1)));
    }

    #[test]
    fn large_documents_use_a_bounded_background_queue() {
        let mut c = build(
            (0..3)
                .map(|_| turn("assistant", Phase::Final, &"line\n".repeat(9000), 0))
                .collect(),
        );
        let ctx = Context::default();
        for n in 0..3 {
            assert!(!c.prepare(Message(n), Lang(false), &ctx));
        }
        assert_eq!(c.pending.len(), 2);
        for (entry, rx) in c.pending.drain() {
            let doc = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            c.docs.insert(entry, doc);
        }
        assert!(c.prepare(Message(0), Lang(false), &ctx));
    }

    #[test]
    fn long_conversation_only_lays_out_visible_messages_in_both_themes() {
        use statusboard_domain::{AgentId, TokenCompleteness};
        let s = SessionRecord {
            additional_sources: Vec::new(),
            activity: Default::default(),
            usage: Default::default(),
            id: "demo".into(),
            agent_id: AgentId::Codex,
            project: "demo".into(),
            project_path: String::new(),
            source_path: None,
            model_id: "gpt".into(),
            started_at: String::new(),
            last_active_at: String::new(),
            tasks: 0,
            active_seconds: 0,
            subagent_files: 0,
            tokens: Default::default(),
            token_completeness: TokenCompleteness::Exact,
            latest_context_tokens: None,
            last_event_kind: None,
            last_event_label: None,
            top_tools: vec![],
            prompt_category: String::new(),
            timeline: vec![],
        };
        let mut c = build(
            (0..10000)
                .map(|_| {
                    turn(
                        "assistant",
                        Phase::Final,
                        "**Title**\n| Area | Value |\n|---|---:|\n| Example | 5 |",
                        0,
                    )
                })
                .collect(),
        );
        let ctx = Context::default();
        setup(&ctx, None);
        let mut current = 0;
        for (theme, width, n) in [
            (Theme::Dark, 500., 1),
            (Theme::Light, 820., 5000),
            (Theme::Dark, 600., 10000),
        ] {
            ctx.set_theme(theme);
            let mut target = Some(n);
            for _ in 0..3 {
                let _ = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 480.))),
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default().show(ctx, |ui| {
                            flow::conversation(
                                ui,
                                &mut c,
                                &s,
                                Lang(false),
                                1,
                                &mut current,
                                &mut target,
                            );
                        });
                    },
                );
            }
            assert_eq!(current, n);
            assert!(c.docs.contains_key(&Message(n - 1)));
            assert!(c.docs.len() <= 24 && c.heights.len() < 30);
            assert_eq!(c.offsets.len(), 10001);
        }
    }
}
