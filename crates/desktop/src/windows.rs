use crate::{style::*, Board, Message};
use eframe::egui::*;
use statusboard_domain::LiveSessionState;

impl Board {
    pub fn companions(&mut self, ctx: &Context) {
        let l = self.lang;
        if let Some(pos) = self.peek {
            let live = self.live.clone();
            let approx = self.settings.approx_usd_prefix;
            let id = ViewportId::from_hash_of("peek");
            let builder = ViewportBuilder::default()
                .with_title("Statusboard · Quick peek")
                .with_position(pos / ctx.pixels_per_point())
                .with_inner_size([380., 425.])
                .with_resizable(false)
                .with_taskbar(false)
                .with_always_on_top();
            let tx = self.tx.clone();
            ctx.show_viewport_deferred(id, builder, move |ctx, _| {
                let scale = ctx.pixels_per_point();
                let key = Id::new("peek-placement");
                let placement = (pos, scale);
                if ctx.data(|d| d.get_temp::<(Pos2, f32)>(key)) != Some(placement) {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos / scale));
                    ctx.data_mut(|d| d.insert_temp(key, placement));
                }
                if ctx.input(|i| {
                    i.viewport().close_requested()
                        || i.key_pressed(Key::Escape)
                        || i.events.contains(&Event::WindowFocused(false))
                }) {
                    ctx.data_mut(|d| d.remove::<(Pos2, f32)>(key));
                    tx.send(Message::ClosePeek);
                }
                CentralPanel::default()
                    .frame(
                        Frame::new()
                            .inner_margin(12)
                            .fill(ctx.style().visuals.window_fill),
                    )
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            section(ui, Icon::Calendar, l.t("今日   UTC", "Today   UTC"));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if action(ui, Icon::Overview, l.t("打开主窗", "Dashboard")) {
                                    tx.send(Message::Show);
                                }
                                if glyph(ui, Icon::Refresh, l.t("刷新", "Refresh")) {
                                    tx.send(Message::Refresh);
                                }
                            });
                        });
                        ui.heading(
                            RichText::new(format!(
                                "{} tokens    {}",
                                num(live.today_tokens),
                                money(Some(live.today_cost_usd), approx)
                            ))
                            .monospace(),
                        );
                        if let Some(r) = live.daily_budget_ratio {
                            bar(ui, r as f32, if r >= 1. { AMBER } else { GREEN });
                        }
                        label(
                            ui,
                            format!(
                                "{} {}    ·    {} {}",
                                live.running_count,
                                l.t("运行中", "running"),
                                live.waiting_count,
                                l.t("等待中", "waiting")
                            ),
                        );
                        ScrollArea::vertical().show(ui, |ui| {
                            if live.active_sessions.is_empty() {
                                label(ui, l.t("当前没有活跃会话", "No active sessions"));
                            }
                            for s in &live.active_sessions {
                                ui.horizontal(|ui| {
                                    let (title, color) = l.state(s.status);
                                    dot(ui, color);
                                    if ui
                                        .add(
                                            Control::new(&s.project)
                                                .icon(Icon::Agent(s.agent_id))
                                                .width(205.)
                                                .height(30.),
                                        )
                                        .on_hover_text(s.agent_id.display_name())
                                        .clicked()
                                    {
                                        tx.send(Message::Inspect(s.session_key.clone()));
                                    }
                                    ui.label(title);
                                    if glyph(ui, Icon::Pin, l.t("置顶", "Pin")) {
                                        tx.send(Message::Pin(Some(s.session_key.clone())));
                                    }
                                });
                                if let Some(r) = s.context_fill_ratio {
                                    bar(ui, r as f32, BLUE);
                                }
                            }
                            ui.separator();
                            ui.horizontal(|ui| {
                                section(ui, Icon::Bell, l.t("通知", "Alerts"));
                                if live.muted_until.is_some() {
                                    if action(ui, Icon::Bell, l.t("恢复", "Unmute")) {
                                        tx.send(Message::Mute(false));
                                    }
                                } else if action(ui, Icon::Clock, l.t("静音 1 小时", "Mute 1h"))
                                {
                                    tx.send(Message::Mute(true));
                                }
                                if glyph(ui, Icon::Close, l.t("清空通知", "Clear alerts")) {
                                    tx.send(Message::Clear);
                                }
                            });
                            if live.recent_alerts.is_empty() {
                                label(ui, l.t("暂无通知", "No recent alerts"));
                            }
                            for a in &live.recent_alerts {
                                if ui.link(&a.title).clicked() {
                                    if let (Some(agent), Some(id)) = (a.agent_id, &a.session_id) {
                                        tx.send(Message::Inspect(format!(
                                            "{}:{}",
                                            agent.as_str(),
                                            id
                                        )));
                                    }
                                }
                                label(ui, &a.body);
                            }
                        });
                    });
            });
        }
        if let Some(session) = self.watch.clone() {
            let live_data = self.live.clone();
            let snapshot = self.snapshot.clone();
            let id = ViewportId::from_hash_of("watch");
            let builder = ViewportBuilder::default()
                .with_title("Statusboard · Watch")
                .with_always_on_top()
                .with_taskbar(false)
                .with_inner_size([345., 138.])
                .with_resizable(false)
                .with_decorations(false);
            let tx = self.tx.clone();
            ctx.show_viewport_deferred(id, builder, move |ctx, _| {
                if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                    tx.send(Message::Pin(None));
                }
                CentralPanel::default()
                    .frame(
                        Frame::new()
                            .inner_margin(12)
                            .stroke(Stroke::new(1_f32, ctx.style().visuals.hyperlink_color))
                            .fill(ctx.style().visuals.window_fill),
                    )
                    .show(ctx, |ui| {
                        let live = live_data
                            .active_sessions
                            .iter()
                            .find(|s| s.session_key == session);
                        let s = snapshot
                            .as_ref()
                            .and_then(|snap| statusboard_application::find_session(snap, &session));
                        let (title, color) =
                            l.state(live.map_or(LiveSessionState::Idle, |s| s.status));
                        ui.horizontal(|ui| {
                            dot(ui, color);
                            let heading = format!(
                                "{}    ·    {}",
                                title,
                                s.map_or("Statusboard", |s| s.agent_id.display_name())
                            );
                            let drag = ui
                                .add_sized([255., 22.], Label::new(heading).sense(Sense::drag()))
                                .on_hover_cursor(CursorIcon::Grab);
                            if drag.drag_started() {
                                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                            }
                            if glyph(ui, Icon::Close, l.t("取消置顶", "Unpin")) {
                                tx.send(Message::Pin(None));
                            }
                        });
                        if let Some(s) = s {
                            let title = format!("{}    ·    {}", s.project, num(s.tokens.total()));
                            if ui
                                .add(
                                    Control::new(&title)
                                        .icon(Icon::Agent(s.agent_id))
                                        .end(Icon::Right)
                                        .width(ui.available_width())
                                        .kind(Kind::Soft),
                                )
                                .clicked()
                            {
                                tx.send(Message::Inspect(session.clone()));
                            }
                            if let Some(v) = live {
                                let value = v
                                    .context_fill_ratio
                                    .map_or(String::new(), |r| format!("   ·   {:.0}%", r * 100.));
                                line(
                                    ui,
                                    format!(
                                        "{}    ·    {}{}",
                                        s.model_id,
                                        tool_name(&v.activity_label, l),
                                        value
                                    ),
                                );
                                if let Some(r) = v.context_fill_ratio {
                                    bar(ui, r as f32, BLUE);
                                }
                            } else {
                                line(ui, &s.model_id);
                            }
                        } else {
                            label(ui, l.t("会话已不可用", "Session unavailable"));
                        }
                    });
            });
        }
    }
}
