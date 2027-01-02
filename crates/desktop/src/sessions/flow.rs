use super::conversation::Entry;
use super::markdown::Document;
use super::*;

fn activity_label(label: &str, l: Lang) -> &str {
    match label {
        "user" | "user_message" => l.t("发起请求", "Request sent"),
        "assistant" | "reply" | "agent_message" => l.t("收到回复", "Reply received"),
        "end_turn" | "assistant_done" => l.t("本轮完成", "Turn complete"),
        _ => tool_name(label, l),
    }
}
fn clock(t: &TranscriptTurn) -> String {
    t.timestamp
        .as_deref()
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map(|dt| dt.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

fn message(ui: &mut Ui, t: &TranscriptTurn, doc: &mut Document, s: &SessionRecord, l: Lang) {
    let user = t.role == "user" && !doc.is_dialogue();
    let model = t
        .model
        .as_deref()
        .filter(|m| *m != "unknown")
        .unwrap_or(&s.model_id);
    let model = if model.is_empty() || model == "unknown" {
        s.agent_id.display_name()
    } else {
        model
    };
    let gap = (ui.available_width() * if user { 0.21 } else { 0.11 }).min(120.) as i8;
    let margin = Margin {
        top: 10,
        bottom: 10,
        left: if user { gap } else { 0 },
        right: if user || doc.is_dialogue() { 0 } else { gap },
    };
    Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 4.;
        let layout = if user {
            Layout::right_to_left(Align::Center)
        } else {
            Layout::left_to_right(Align::Center)
        };
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 26.), layout, |ui| {
            if user {
                symbol(ui, Icon::Person, accent(ui));
                ui.label(
                    RichText::new(l.t("你", "You"))
                        .color(accent(ui))
                        .font(weight(15.)),
                );
            } else {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                Icon::Agent(s.agent_id).paint(
                    ui.painter(),
                    r.center(),
                    23.,
                    agent_color(s.agent_id),
                );
                resp.on_hover_text(s.agent_id.display_name());
                ui.add_sized(
                    [
                        ui.available_width().min(300.).min(
                            ui.painter()
                                .layout_no_wrap(model.into(), weight(15.), Color32::WHITE)
                                .size()
                                .x
                                .ceil()
                                + 1.,
                        ),
                        24.,
                    ],
                    Label::new(RichText::new(model).font(weight(15.))).truncate(),
                )
                .on_hover_text(model);
            }
            ui.label(RichText::new(clock(t)).size(12.5).color(dim(ui)))
                .on_hover_text(t.timestamp.as_deref().unwrap_or_default());
            if copy_button(ui, l.t("复制原文", "Copy source text")) {
                ui.ctx().copy_text(t.text.clone());
            }
        });
        if user {
            doc.show_user(ui, l);
        } else {
            doc.show(ui, l);
        }
    });
}

impl Conversation {
    fn draw_entry(
        &mut self,
        ui: &mut Ui,
        entry: Entry,
        s: &SessionRecord,
        l: Lang,
        hit: bool,
    ) -> bool {
        let i = self.source(entry);
        if matches!(
            entry,
            Entry::Message(_) | Entry::Progress(_) | Entry::Details(..)
        ) && !self.prepare(entry, l, ui.ctx())
        {
            if hit {
                self.pending_jump = Some(entry);
            }
            ui.set_min_height(self.heights.get(&entry).copied().unwrap_or(90.) - 6.);
            ui.horizontal(|ui| {
                ui.spinner();
                label(ui, l.t("正在排版", "Preparing content"));
            });
            return false;
        }
        let t = &self.data.turns[i];
        match entry {
            Entry::Message(_) | Entry::Progress(_) | Entry::Details(..) => {
                let doc = self.docs.get_mut(&entry).expect("prepared document");
                let delayed = self.pending_jump == Some(entry);
                if delayed {
                    self.pending_jump = None;
                }
                if (hit || delayed) && doc.has_match() {
                    doc.jump_to_match();
                }
                if let Entry::Details(_, j) = entry {
                    let call = &t.tools[j];
                    Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                line(ui, RichText::new(&call.name).monospace().color(dim(ui)));
                                if copy_button(ui, l.t("复制工具详情", "Copy tool details")) {
                                    ui.ctx().copy_text(format!(
                                        "{}\n{}",
                                        call.input,
                                        call.output().as_deref().unwrap_or_default()
                                    ));
                                }
                            });
                            if call.input.is_empty() && !call.has_output() {
                                label(
                                    ui,
                                    l.t("日志未记录参数或输出", "No arguments or output recorded"),
                                );
                            }
                            doc.show(ui, l);
                        });
                } else {
                    message(ui, t, doc, s, l);
                }
            }
            Entry::Process(g) => {
                let group = &self.groups[g];
                let title = group.label(l);
                let open = self.expanded.contains(&entry);
                let icon = if group.failed > 0 {
                    Icon::Alert
                } else {
                    Icon::Activity
                };
                let natural = ui
                    .painter()
                    .layout_no_wrap(title.clone(), weight(14.), dim(ui))
                    .size()
                    .x
                    + 76.;
                let response = ui.add(
                    Control::new(&title)
                        .icon(icon)
                        .kind(if open { Kind::Soft } else { Kind::Quiet })
                        .end(if open { Icon::Down } else { Icon::Right })
                        .width(ui.available_width().min(natural)),
                );
                if group.failed > 0 {
                    ui.painter()
                        .circle_filled(response.rect.left_center(), 3., AMBER);
                }
                return response.on_hover_text(title).clicked();
            }
            Entry::Tool(_, j) => {
                let call = &t.tools[j];
                let open = self.expanded.contains(&entry);
                let name = tool_name(&call.name, l);
                let preview = if open {
                    String::new()
                } else {
                    short(call.input.trim().lines().next().unwrap_or_default(), 90)
                };
                let title = format!(
                    "{}    {}{}    {}",
                    clock(t),
                    name,
                    if call.failed {
                        l.t(" · 失败", " · Failed")
                    } else {
                        ""
                    },
                    preview
                );
                return ui
                    .add(
                        Control::new(&title)
                            .icon(if call.failed {
                                Icon::Alert
                            } else {
                                Icon::Terminal
                            })
                            .end(if open { Icon::Down } else { Icon::Right })
                            .selected(open)
                            .width(ui.available_width()),
                    )
                    .on_hover_text(&call.name)
                    .clicked();
            }
            Entry::Activity(_) => {
                ui.horizontal_wrapped(|ui| {
                    label(ui, clock(t));
                    ui.label(activity_label(&t.text, l));
                });
            }
            Entry::Status(_) => {
                ui.horizontal_wrapped(|ui| {
                    symbol(ui, Icon::Alert, AMBER);
                    ui.label(
                        RichText::new(if t.phase == Phase::Interrupted {
                            l.t("本轮已中断", "Turn interrupted")
                        } else {
                            l.t("本轮出错", "Turn failed")
                        })
                        .font(weight(15.)),
                    );
                    label(ui, clock(t));
                });
                if !t.text.is_empty() {
                    ui.add(Label::new(&t.text).wrap().selectable(true));
                }
            }
        }
        false
    }
}

pub fn conversation(
    ui: &mut Ui,
    view: &mut Conversation,
    s: &SessionRecord,
    l: Lang,
    id: u64,
    current: &mut usize,
    target: &mut Option<usize>,
) {
    let width = (ui.available_width() - 40.).clamp(160., 920.);
    let layout = (width, ui.ctx().pixels_per_point());
    view.receive();
    if target.is_some() {
        view.pending_jump = None;
    }
    let restored = view.reflow(layout);
    let go = target.take().and_then(|n| {
        let pos = view.locate(n)?;
        *current = n;
        Some(pos)
    });
    let mut scroll = ScrollArea::vertical()
        .id_salt(("turns", id))
        .animated(false)
        .auto_shrink([false, false]);
    if let Some(y) = go.map(|pos| view.offsets[pos]).or(restored) {
        scroll = scroll.vertical_scroll_offset(y);
    }
    scroll.show_viewport(ui, |ui, viewport| {
        let start = view
            .offsets
            .partition_point(|&y| y <= viewport.top())
            .saturating_sub(1)
            .min(view.visible.len().saturating_sub(1));
        view.anchor = view
            .visible
            .get(start)
            .map(|&r| (r, (viewport.top() - view.offsets[start]).max(0.)));
        let origin = ui.max_rect().min;
        let left = origin.x + (ui.available_width() - width) * 0.5;
        let mut y = view.offsets[start];
        let mut changed = false;
        let mut toggle = None;
        let mut last = start;
        for pos in start..view.visible.len() {
            if y > viewport.bottom() + 80. && go.is_none_or(|g| g < pos) {
                break;
            }
            last = pos;
            let entry = view.visible[pos];
            let index = view.source(entry);
            let indent = match entry {
                Entry::Details(..) => 50.,
                Entry::Tool(..) | Entry::Progress(_) => 24.,
                _ => 0.,
            };
            let top = origin.y + y;
            let rect = Rect::from_min_size(pos2(left + indent, top), vec2(width - indent, 0.));
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt((id, entry))
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            child.set_width(rect.width());
            if view.draw_entry(&mut child, entry, s, l, go == Some(pos)) {
                toggle = Some(entry);
            }
            let r = child.min_rect();
            let h = (r.height() + 6.).round().max(1.);
            changed |= view.heights.insert(entry, h) != Some(h);
            let t = &view.data.turns[index];
            if view.matched(t) || matches!(entry,Entry::Process(g) if view.groups[g].matched) {
                let x = if t.role == "user" {
                    r.right() + 8.
                } else {
                    r.left() - 8.
                };
                ui.painter()
                    .vline(x, r.y_range(), Stroke::new(2_f32, AMBER));
            }
            if go.is_none()
                && y <= viewport.top() + 36.
                && ui.rect_contains_pointer(ui.clip_rect())
                && ui.input(|i| i.smooth_scroll_delta.y != 0. || i.pointer.is_decidedly_dragging())
            {
                *current = t.index;
            }
            y += h;
        }
        // Evict parsed text once it leaves the small working set. Disclosure and
        // height metadata remain independent of Markdown and decompressed output.
        let keep = &view.visible[start..(last + 1).min(view.visible.len())];
        let prune = view.docs.len() > 24;
        view.docs
            .retain(|key, _| (!prune && !matches!(key, Entry::Details(..))) || keep.contains(key));
        if let Some(row) = toggle {
            view.toggle(row);
            ui.ctx().request_repaint();
        } else if changed {
            view.measure();
            ui.ctx().request_repaint();
        }
        ui.set_height(view.offsets.last().copied().unwrap_or_default() + 24.);
    });
}

pub fn outline(
    ui: &mut Ui,
    view: &mut Conversation,
    l: Lang,
    current: usize,
    target: &mut Option<usize>,
) {
    let chosen = view.outline.selected(view, current);
    let rows = &view.outline.visible;
    let mut toggle = None;
    let mut toggle_intro = false;
    let title = |key: usize| {
        let row = view.rows[key];
        let t = &view.data.turns[view.source(row)];
        match row {
            Entry::Process(g) => view.groups[g].label(l),
            Entry::Activity(_) => activity_label(&t.text, l).to_owned(),
            Entry::Status(_) => if t.phase == Phase::Interrupted {
                l.t("已中断", "Interrupted")
            } else {
                l.t("出错", "Error")
            }
            .into(),
            _ if view.outline.questions.contains_key(&key) => {
                let label = l.t("问答", "Q&A");
                let question = &view.outline.questions[&key];
                if question.is_empty() {
                    label.to_owned()
                } else {
                    format!("{label}  ·  {question}")
                }
            }
            _ => markdown::caption(&t.text),
        }
    };
    ui.add_space(6.);
    section(
        ui,
        Icon::Sessions,
        if view.activity {
            l.t("活动记录", "Activity")
        } else {
            l.t("对话目录", "Outline")
        },
    );
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::click());
    let count = rows.len().min((rect.width() / 3.).max(1.) as usize);
    let step = rect.width() / count.max(1) as f32;
    for col in 0..count {
        let idx = col * rows.len() / count;
        let row = view.rows[rows[idx]];
        let t = &view.data.turns[view.source(row)];
        let selected = chosen.is_some_and(|i| i * count / rows.len() == col);
        let color = if view.matched(t) {
            AMBER
        } else if matches!(row, Entry::Process(_)) {
            GRAY
        } else if t.role == "user" {
            accent(ui)
        } else {
            GREEN
        };
        let x = rect.left() + step * col as f32;
        let h = if selected {
            26.
        } else if matches!(row, Entry::Process(_)) {
            7.
        } else if t.role == "user" {
            20.
        } else {
            14.
        };
        ui.painter().rect_filled(
            Rect::from_center_size(
                pos2(x + step * 0.5, rect.bottom() - h * 0.5),
                vec2((step - 1.).clamp(1., 13.), h),
            ),
            2,
            color.gamma_multiply(if selected { 1. } else { 0.65 }),
        );
        if resp
            .hover_pos()
            .is_some_and(|p| (x..x + step).contains(&p.x))
        {
            resp.clone()
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(title(rows[idx]));
            if resp.clicked() {
                *target = Some(t.index);
            }
        }
    }
    ui.add_space(6.);
    ui.spacing_mut().item_spacing.y = 3.;
    if view.outline.intro > 0 {
        let name = format!(
            "{}  ·  {}",
            l.t("项目指令", "Instructions"),
            view.outline.intro
        );
        let open = view.outline.show_intro;
        toggle_intro = ui
            .add(outline::Item {
                text: &name,
                icon: if open { Icon::Down } else { Icon::Right },
                right: false,
                selected: chosen.is_none(),
                matched: false,
                nested: true,
            })
            .clicked();
    }
    let mut scroll = ScrollArea::vertical()
        .id_salt("outline-list")
        .animated(false);
    if view.outline.current != chosen && !ui.rect_contains_pointer(ui.available_rect_before_wrap())
    {
        scroll = scroll.vertical_scroll_offset(
            (chosen.unwrap_or_default() as f32 * 38. - ui.available_height() * 0.45).max(0.),
        );
    }
    scroll.show_rows(ui, 35., rows.len(), |ui, range| {
        for idx in range {
            let key = rows[idx];
            let row = view.rows[key];
            let t = &view.data.turns[view.source(row)];
            let reply = markdown::is_reply(t);
            let intro = key < view.outline.intro;
            let icon = match row {
                Entry::Process(_) => Icon::Tool,
                Entry::Activity(_) => Icon::Activity,
                Entry::Status(_) => Icon::Alert,
                _ if intro => Icon::File,
                _ if reply => Icon::Sessions,
                _ if t.role == "user" => Icon::Person,
                _ => Icon::Agent(view.data.agent_id),
            };
            let text = title(key);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                if let Some(&n) = view.outline.counts.get(&key) {
                    let open = view.outline.open.contains(&key);
                    let tooltip = format!("{}  ·  {}", l.t("交互问答", "Exchanges"), n);
                    if ui
                        .add(
                            Control::glyph(if open { Icon::Down } else { Icon::Right }, &tooltip)
                                .height(24.),
                        )
                        .clicked()
                    {
                        toggle = Some(key);
                    }
                } else if reply || intro {
                    ui.add_space(12.);
                }
                let r = ui.add(outline::Item {
                    text: &text,
                    icon,
                    right: t.role == "user" && !intro,
                    selected: Some(idx) == chosen,
                    matched: view.matched(t)
                        || matches!(row,Entry::Process(g) if view.groups[g].matched),
                    nested: intro || reply || matches!(row, Entry::Process(_)),
                });
                if r.clicked() {
                    *target = Some(t.index);
                }
            });
        }
    });
    view.outline.current = chosen;
    if toggle_intro {
        view.outline.show_intro = !view.outline.show_intro;
    }
    if let Some(key) = toggle {
        if !view.outline.open.remove(&key) {
            view.outline.open.insert(key);
        }
    }
    if toggle_intro || toggle.is_some() {
        view.outline.rebuild(view.rows.len());
        ui.ctx().request_repaint();
    }
}
