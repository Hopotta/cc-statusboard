use crate::{actions, style::*, workspace::Page, Board, Message};
use eframe::egui::*;
use statusboard_application::Analysis;
use statusboard_domain::{
    LiveSessionState as State, PricingStatus, SessionRecord, TelemetrySnapshot,
};
use statusboard_scanner::{
    self as scanner, LocalSearchResponse, Phase, SessionTranscriptResponse, ToolCall,
    TranscriptTurn,
};

mod conversation;
mod flow;
mod markdown;
mod outline;
pub use conversation::Conversation;
mod reader;
mod search;
pub use reader::Reader;
pub use search::Search;
pub fn key(s: &SessionRecord) -> String {
    format!("{}:{}", s.agent_id.as_str(), s.id)
}

impl Board {
    pub fn session_link(&mut self, ui: &mut Ui, s: &SessionRecord) {
        let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::click());
        let p = ui.painter();
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &s.project));
        if resp.hovered() || resp.has_focus() {
            p.rect_filled(row, 7, ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let left = row.left_center();
        Icon::Agent(s.agent_id).paint(p, left + vec2(8., 0.), 17., agent_color(s.agent_id));
        let name = if row.width() > 350. {
            format!("{}   ·   {}", s.agent_id.short_name(), s.project)
        } else {
            s.project.clone()
        };
        clipped_text(
            p,
            left + vec2(20., 0.),
            row.width() - 117.,
            &name,
            weight(14.),
            ui.visuals().text_color(),
        );
        p.text(
            row.right_center() - vec2(24., 0.),
            Align2::RIGHT_CENTER,
            num(s.tokens.total()),
            weight(13.),
            dim(ui),
        );
        Icon::Right.paint(p, row.right_center() - vec2(8., 0.), 13., dim(ui));
        if resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(&s.project_path)
            .clicked()
        {
            self.open(key(s), String::new(), None);
        }
    }

    pub fn sessions(
        &mut self,
        ui: &mut Ui,
        snap: &TelemetrySnapshot,
        data: &Analysis,
        split: bool,
    ) {
        let l = self.lang;
        ui.horizontal_wrapped(|ui| {
            symbol(ui, Icon::Filter, dim(ui));
            if ui
                .add(
                    TextEdit::singleline(&mut self.work.query)
                        .margin(Margin::symmetric(10, 6))
                        .id(Id::new("session-filter"))
                        .desired_width(205.)
                        .hint_text(l.t("项目、模型、工具或 ID", "Project, model, tool or ID")),
                )
                .changed()
            {
                self.work.list.reset();
            }
            segments(ui, |ui| {
                for state in [
                    None,
                    Some(State::Running),
                    Some(State::Waiting),
                    Some(State::Idle),
                ] {
                    let title = state.map_or(l.t("全部", "All"), |s| l.state(s).0);
                    if segment(ui, self.work.state == state, title) {
                        self.work.state = state;
                        self.work.list.reset();
                    }
                }
            });
            if action(ui, Icon::Search, l.t("搜索原文", "Search logs")) {
                self.begin_search(true);
            }
        });
        let (rows, mut selected) = self.work.list.rows(
            snap,
            &data.sessions,
            &self.live,
            &self.work.query,
            self.work.state,
        );
        ui.horizontal(|ui| {
            label(ui, format!("{} {}", rows.len(), l.t("条会话", "sessions")));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                label(
                    ui,
                    if split {
                        l.t("双击或 Enter 打开", "Double-click or Enter to open")
                    } else {
                        l.t("Enter  打开", "Enter  Open")
                    },
                );
                label(ui, l.t("选择", "Select"));
                symbol(ui, Icon::Down, dim(ui));
                symbol(ui, Icon::Up, dim(ui));
            });
        });
        if rows.is_empty() {
            self.no_results(
                ui,
                Icon::Sessions,
                l.t("没有符合条件的会话", "No matching sessions"),
            );
            return;
        }
        let mut jump = false;
        if self.search.is_none() && self.preferences.is_none() && !ui.ctx().wants_keyboard_input() {
            ui.input(|i| {
                if i.key_pressed(Key::ArrowUp) {
                    selected = selected.saturating_sub(1);
                    jump = true;
                }
                if i.key_pressed(Key::ArrowDown) {
                    selected = (selected + 1).min(rows.len() - 1);
                    jump = true;
                }
                if i.key_pressed(Key::Enter) {
                    self.open(key(&snap.sessions[rows[selected].0]), String::new(), None);
                }
            });
        }
        if split {
            SidePanel::right("preview")
                .default_width(238.)
                .width_range(195. ..=340.)
                .frame(group(ui))
                .show_inside(ui, |ui| {
                    let s = &snap.sessions[rows[selected].0];
                    ScrollArea::vertical().show(ui, |ui| {
                        line(ui, RichText::new(&s.project).font(weight(16.)))
                            .on_hover_text(&s.project);
                        ui.horizontal(|ui| {
                            symbol(ui, Icon::Agent(s.agent_id), agent_color(s.agent_id));
                            ui.label(s.agent_id.display_name());
                        });
                        for text in [&s.model_id, &s.project_path] {
                            line(ui, RichText::new(text).size(13.).color(dim(ui)))
                                .on_hover_text(text);
                        }
                        ui.add_space(3.);
                        if ui
                            .add(
                                Control::new(l.t("打开会话", "Inspect"))
                                    .icon(Icon::Sessions)
                                    .end(Icon::Right)
                                    .width(ui.available_width())
                                    .kind(Kind::Primary),
                            )
                            .clicked()
                        {
                            self.open(key(s), String::new(), None);
                        }
                        self.actions(ui, s, false);
                        ui.separator();
                        ui.heading(format!("{} tokens", num(s.tokens.total())));
                        label(
                            ui,
                            format!(
                                "{} {}   ·   {}",
                                s.tasks,
                                l.t("项任务", "tasks"),
                                duration(s.active_seconds)
                            ),
                        );
                        if !s.top_tools.is_empty() {
                            ui.add_space(4.);
                            label(ui, l.t("常用工具", "Top tools"));
                        }
                        for t in s.top_tools.iter().take(6) {
                            let (row, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 20.),
                                Sense::hover(),
                            );
                            clipped_text(
                                ui.painter(),
                                row.left_center(),
                                row.width() - 52.,
                                tool_name(&t.name, l),
                                FontId::proportional(14.),
                                ui.visuals().text_color(),
                            );
                            ui.painter().text(
                                row.right_center(),
                                Align2::RIGHT_CENTER,
                                t.count,
                                weight(13.),
                                dim(ui),
                            );
                            resp.on_hover_text(&t.name);
                        }
                    });
                });
        }
        ui.spacing_mut().item_spacing.y = 3.;
        let mut list = ScrollArea::vertical()
            .id_salt("rows")
            .auto_shrink([false, false]);
        if jump {
            list = list.vertical_scroll_offset(
                (selected as f32 * 67. - ui.available_height() / 2.).max(0.),
            );
        }
        list.show_rows(ui, 64., rows.len(), |ui, range| {
            for i in range {
                let s = &snap.sessions[rows[i].0];
                let (rect, resp) = ui.allocate_exact_size(
                    vec2(ui.available_width() - if split { 9. } else { 0. }, 64.),
                    Sense::click(),
                );
                resp.widget_info(|| {
                    WidgetInfo::selected(WidgetType::Button, true, selected == i, &s.project)
                });
                if resp.clicked() {
                    selected = i;
                    if !split || resp.double_clicked() || !resp.clicked_by(PointerButton::Primary) {
                        self.open(key(s), String::new(), None);
                    }
                }
                let fill = if selected == i {
                    ui.visuals().selection.bg_fill
                } else if resp.hovered() || resp.has_focus() {
                    surface(ui).lerp_to_gamma(ui.visuals().selection.bg_fill, 0.5)
                } else {
                    surface(ui)
                };
                resp.on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(format!("{}\n{}\n{}", s.project, s.project_path, s.model_id));
                let p = ui.painter();
                p.rect_filled(rect, 9, fill);
                if i == selected {
                    p.rect_filled(
                        Rect::from_center_size(rect.left_center() + vec2(2., 0.), vec2(3., 32.)),
                        2,
                        accent(ui),
                    );
                }
                let at = |x, y| rect.min + vec2(x, y);
                let w = rect.width();
                let (title, color) = l.state(rows[i].1);
                let agent = agent_color(s.agent_id);
                let center = at(30., 32.);
                p.rect_filled(
                    Rect::from_center_size(center, Vec2::splat(35.)),
                    10,
                    agent.gamma_multiply(0.14),
                );
                Icon::Agent(s.agent_id).paint(
                    p,
                    center,
                    19.,
                    if ui.visuals().dark_mode {
                        agent.lerp_to_gamma(Color32::WHITE, 0.35)
                    } else {
                        agent
                    },
                );
                let fg = ui.visuals().text_color();
                clipped_text(p, at(60., 20.), w - 266., &s.project, weight(15.), fg);
                clipped_text(
                    p,
                    at(60., 43.),
                    w - 260.,
                    &format!("{}    ·    {}", s.agent_id.short_name(), s.model_id),
                    FontId::proportional(13.),
                    dim(ui),
                );
                let state = Rect::from_center_size(at(w - 153., 20.), vec2(78., 22.));
                p.rect_filled(state, 11, color.gamma_multiply(0.14));
                p.circle_filled(state.left_center() + vec2(12., 0.), 3., color);
                p.text(
                    state.center() + vec2(6., 0.),
                    Align2::CENTER_CENTER,
                    title,
                    weight(12.),
                    fg,
                );
                p.text(
                    at(w - 16., 20.),
                    Align2::RIGHT_CENTER,
                    num(s.tokens.total()),
                    weight(15.),
                    fg,
                );
                p.text(
                    at(w - 16., 43.),
                    Align2::RIGHT_CENTER,
                    format!(
                        "{}    ·    {}",
                        duration(s.active_seconds),
                        local_time(&s.last_active_at, "%m-%d %H:%M")
                    ),
                    FontId::proportional(13.),
                    dim(ui),
                );
            }
        });
        self.work
            .list
            .select(selected, &snap.sessions[rows[selected].0]);
    }

    fn actions(&mut self, ui: &mut Ui, s: &SessionRecord, toolbar: bool) {
        let l = self.lang;
        let mut run = |ui: &mut Ui| -> Result<(), String> {
            let pinned = self.watch.as_deref() == Some(&key(s));
            let name = if pinned {
                l.t("取消置顶", "Unpin")
            } else {
                l.t("置顶观察", "Pin")
            };
            let pin = if toolbar {
                Control::new(name).icon(Icon::Pin)
            } else {
                Control::glyph(Icon::Pin, name)
            };
            if ui.add(pin.selected(pinned)).clicked() {
                self.tx.send(Message::Pin((!pinned).then(|| key(s))));
            }
            if glyph(ui, Icon::Folder, l.t("目录", "Folder")) {
                actions::open_directory_in_explorer(&s.project_path)?;
            }
            if glyph(ui, Icon::Editor, l.t("编辑器", "Editor")) {
                actions::open_directory_in_editor(
                    &s.project_path,
                    &self.settings.preferred_editor,
                    Some(s.agent_id),
                )?;
            }
            if glyph(ui, Icon::Terminal, l.t("终端", "Terminal")) {
                actions::open_directory_in_terminal(
                    &s.project_path,
                    &self.settings.preferred_terminal,
                )?;
            }
            if let Some(path) = &s.source_path {
                if glyph(ui, Icon::File, l.t("日志", "Source")) {
                    actions::reveal_file_in_explorer(path)?;
                }
            }
            if scanner::supports_cli_resume(s.agent_id) {
                if action(ui, Icon::Play, l.t("继续会话", "Resume")) {
                    let r = actions::resume_agent_session(
                        s.agent_id,
                        &s.id,
                        &s.project_path,
                        &self.settings.preferred_terminal,
                        &self.settings.preferred_editor,
                    )?;
                    if !r.ok {
                        if let Some(cmd) = r.command {
                            ui.ctx().copy_text(cmd);
                        }
                    }
                    self.notice = r.message;
                }
                if copy_button(ui, l.t("复制命令", "Copy command")) {
                    ui.ctx().copy_text(actions::build_resume_command_preview(
                        s.agent_id,
                        &s.id,
                        &s.project_path,
                    )?);
                }
            }
            Ok(())
        };
        let result = if toolbar {
            run(ui)
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.;
                run(ui)
            })
            .inner
        };
        if let Err(e) = result {
            self.notice = e;
        }
    }
}
