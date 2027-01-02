use super::*;
pub struct Reader {
    pub id: u64,
    scroll_id: u64,
    job: Option<scanner::ReadJob>,
    pub(crate) price: Option<(statusboard_domain::PicoUsd, PricingStatus)>,
    session: String,
    query: String,
    conversation: Option<Conversation>,
    searched: String,
    outline: bool,
    pub(super) focus: bool,
    target: Option<usize>,
    current: usize,
    last_read: String,
}
impl Reader {
    pub fn invalidate_layout(&mut self) {
        if let Some(c) = &mut self.conversation {
            c.layout = (0., 0.);
            c.docs.clear();
        }
    }
    pub fn loaded(&mut self, mut conversation: Conversation) {
        self.job = None;
        if let Some(previous) = self.conversation.take() {
            previous.transfer_state(&mut conversation);
            self.target = conversation.matches.last().copied();
        } else if self.target.is_none() {
            self.target = conversation
                .matches
                .last()
                .copied()
                .or_else(|| conversation.data.turns.last().map(|t| t.index));
        }
        self.current = self.target.unwrap_or(self.current);
        self.conversation = Some(conversation);
    }
}
impl Board {
    pub fn open(&mut self, session: String, query: String, target: Option<usize>) {
        self.search = None;
        self.reader = Some(Reader {
            id: 0,
            scroll_id: 0,
            job: None,
            price: None,
            session,
            query,
            conversation: None,
            searched: String::new(),
            outline: true,
            focus: false,
            target,
            current: 0,
            last_read: String::new(),
        });
        self.read();
    }
    fn read(&mut self) {
        let (Some(r), Some(snap)) = (&mut self.reader, self.snapshot.clone()) else {
            return;
        };
        self.request += 1;
        r.id = self.request;
        r.scroll_id = r.id;
        r.conversation = None;
        r.searched.clone_from(&r.query);
        if let Some(s) = statusboard_application::find_session(&snap, &r.session) {
            r.last_read.clone_from(&s.last_active_at);
        }
        let (id, key_string, q, tx) = (r.id, r.session.clone(), r.query.clone(), self.tx.clone());
        r.job = Some(self.jobs.submit(move |store| {
            if let Some(s) = statusboard_application::find_session(&snap, &key_string) {
                tx.send(Message::Read(
                    id,
                    Box::new(Conversation::new(store.load(s, Some(&q)), s, &q)),
                ));
            }
        }));
    }
    pub fn detail(&mut self, ctx: &Context) {
        let Some(mut reader) = self.reader.take() else {
            return;
        };
        let l = self.lang;
        let mut back = false;
        let mut load = false;
        let mut find = false;
        let snap = self.snapshot.clone();
        let session = snap
            .as_ref()
            .and_then(|s| statusboard_application::find_session(s, &reader.session));
        let chrome = Frame::new()
            .inner_margin(Margin::symmetric(16, 9))
            .fill(ctx.style().visuals.window_fill);
        TopBottomPanel::top("detail-title")
            .frame(chrome)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    back = action(ui, Icon::Left, l.t("返回", "Back"));
                    ui.separator();
                    if let Some(s) = session {
                        symbol(ui, Icon::Agent(s.agent_id), agent_color(s.agent_id));
                        let width = (ui.available_width() - 575.).clamp(108., 320.);
                        ui.allocate_ui(vec2(width, 26.), |ui| {
                            line(ui, RichText::new(&s.project).font(weight(17.)))
                                .on_hover_text(&s.project_path);
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    Control::glyph(Icon::Sessions, l.t("对话目录", "Outline"))
                                        .selected(reader.outline),
                                )
                                .clicked()
                            {
                                reader.outline = !reader.outline;
                            }
                            if copy_button(ui, l.t("复制会话 ID", "Copy session ID")) {
                                ctx.copy_text(s.id.clone());
                            }
                            ui.separator();
                            self.actions(ui, s, true);
                        });
                    }
                });
            });
        if back {
            ctx.request_repaint();
            return;
        }
        let Some(s) = session else {
            CentralPanel::default().show(ctx, |ui| {
                label(ui, l.t("当前快照中未找到会话", "Session unavailable"));
            });
            self.reader = Some(reader);
            return;
        };
        TopBottomPanel::top("details")
            .frame(chrome)
            .show(ctx, |ui| {
                if !self.notice.is_empty() {
                    ui.horizontal(|ui| {
                        if glyph(ui, Icon::Close, l.t("关闭", "Dismiss")) {
                            self.notice.clear();
                        }
                        line(ui, &self.notice);
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    let edit = ui.add(
                        TextEdit::singleline(&mut reader.query)
                            .desired_width(208.)
                            .margin(Margin::symmetric(9, 6))
                            .hint_text(l.t("搜索对话   Ctrl F", "Find in conversation   Ctrl F")),
                    );
                    if reader.focus {
                        reader.focus = false;
                        edit.request_focus();
                    }
                    if ui
                        .add_enabled(
                            reader.conversation.is_some(),
                            Control::glyph(Icon::Search, l.t("搜索", "Find")).kind(Kind::Soft),
                        )
                        .clicked()
                        || reader.conversation.is_some()
                            && edit.lost_focus()
                            && ui.input(|i| i.key_pressed(Key::Enter))
                    {
                        find = true;
                    }
                    let title = if reader.last_read != s.last_active_at {
                        l.t("有新活动 · 读取", "New activity · reload")
                    } else {
                        l.t("重新读取", "Reload")
                    };
                    if ui
                        .add_enabled(
                            reader.conversation.is_some(),
                            Control::new(title)
                                .icon(Icon::Refresh)
                                .selected(reader.last_read != s.last_active_at),
                        )
                        .clicked()
                    {
                        reader.target = None;
                        load = true;
                    }
                    if let Some(p) = reader
                        .conversation
                        .as_ref()
                        .filter(|conversation| !conversation.activity)
                    {
                        if !p.data.turns.is_empty() {
                            label(
                                ui,
                                format!("{} {}", p.data.total_turns, l.t("条记录", "entries")),
                            );
                            if reader.job.is_some() {
                                ui.spinner();
                            } else if !reader.searched.trim().is_empty()
                                && reader.query == reader.searched
                            {
                                let count = p.matches.len();
                                if count == 0 {
                                    label(ui, l.t("没有匹配结果", "No matches"));
                                } else {
                                    let position = p
                                        .matches
                                        .binary_search(&reader.current)
                                        .map_or(0, |i| i + 1);
                                    label(
                                        ui,
                                        format!("{position} / {count}  {}", l.t("处匹配", "hits")),
                                    );
                                }
                                if !p.matches.is_empty() {
                                    for (btn, forward) in [(Icon::Up, false), (Icon::Down, true)] {
                                        if glyph(
                                            ui,
                                            btn,
                                            if forward {
                                                l.t("下一处", "Next match")
                                            } else {
                                                l.t("上一处", "Previous match")
                                            },
                                        ) {
                                            let n = if forward {
                                                p.matches
                                                    .iter()
                                                    .find(|&&n| n > reader.current)
                                                    .or(p.matches.first())
                                            } else {
                                                p.matches
                                                    .iter()
                                                    .rev()
                                                    .find(|&&n| n < reader.current)
                                                    .or(p.matches.last())
                                            };
                                            if let Some(&n) = n {
                                                reader.target = Some(n);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            });
        TopBottomPanel::bottom("reader-status")
            .frame(
                Frame::new()
                    .inner_margin(Margin::symmetric(18, 5))
                    .fill(ctx.style().visuals.panel_fill),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (cost, status) = *reader
                        .price
                        .get_or_insert_with(|| self.catalog.price_session(s));
                    for (icon, value) in [
                        (Icon::Chart, format!("{} tokens", num(s.tokens.total()))),
                        (
                            Icon::Spend,
                            money(
                                (status != PricingStatus::Unpriced).then(|| cost.to_usd()),
                                self.settings.approx_usd_prefix,
                            ),
                        ),
                        (Icon::Tasks, format!("{} {}", s.tasks, l.t("任务", "tasks"))),
                        (Icon::Clock, duration(s.active_seconds)),
                    ] {
                        symbol(ui, icon, dim(ui));
                        label(ui, value);
                        ui.add_space(8.);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        label(ui, l.t("本地只读", "Local · read only"));
                        ui.separator();
                        line(
                            ui,
                            RichText::new(format!(
                                "{}    ·    {}",
                                s.agent_id.short_name(),
                                s.model_id
                            ))
                            .size(13.)
                            .color(dim(ui)),
                        )
                        .on_hover_text(&s.id);
                    });
                });
            });
        if let Some(conversation) = reader.conversation.as_mut() {
            if reader.outline && !conversation.rows.is_empty() {
                SidePanel::right("outline")
                    .frame(
                        Frame::new()
                            .inner_margin(14)
                            .fill(ctx.style().visuals.panel_fill),
                    )
                    .default_width(257.)
                    .width_range(192. ..=350.)
                    .show(ctx, |ui| {
                        flow::outline(ui, conversation, l, reader.current, &mut reader.target);
                    });
            }
            CentralPanel::default()
                .frame(
                    Frame::new()
                        .fill(ctx.style().visuals.window_fill)
                        .inner_margin(8),
                )
                .show(ctx, |ui| {
                    if conversation.activity {
                        ui.horizontal_wrapped(|ui| {
                            symbol(ui, Icon::File, dim(ui));
                            let title =
                                match (&conversation.data.source_path, &conversation.data.note) {
                                    (None, _) => l.t(
                                        "该会话未记录本地日志路径",
                                        "No local log path recorded",
                                    ),
                                    (_, Some(_)) => {
                                        l.t("原始日志已移动或删除", "Source log moved or deleted")
                                    }
                                    _ => l.t(
                                        "日志中没有可读取的对话正文",
                                        "No readable conversation in this log",
                                    ),
                                };
                            label(ui, title);
                            if !conversation.rows.is_empty() {
                                label(ui, l.t("以下为活动记录", "Showing recorded activity"));
                            }
                        });
                    }
                    flow::conversation(
                        ui,
                        conversation,
                        s,
                        l,
                        reader.scroll_id,
                        &mut reader.current,
                        &mut reader.target,
                    );
                });
        } else {
            CentralPanel::default().show(ctx, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
            });
        }
        if find {
            if let Some(view) = &reader.conversation {
                self.request += 1;
                reader.id = self.request;
                reader.searched.clone_from(&reader.query);
                let (id, query, tx) = (reader.id, reader.query.clone(), self.tx.clone());
                let data = view.data.clone();
                let activity = view.activity;
                reader.job = Some(self.jobs.submit(move |_| {
                    let matches = data.matching_indices(&query);
                    let next = Conversation::with_matches(data, matches, activity, &query);
                    tx.send(Message::Read(id, Box::new(next)));
                }));
            }
        }
        self.reader = Some(reader);
        if load {
            self.read();
        }
    }
}
