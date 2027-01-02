use super::*;
fn palette_enter_active(focused: Option<Id>, input_id: Id, enter_pressed: bool) -> bool {
    enter_pressed && !focused.is_some_and(|id| id != input_id)
}

enum Command {
    Page(Page),
    Send(Message),
    Session(String),
}
pub struct Search {
    pub id: u64,
    job: Option<scanner::ReadJob>,
    logs: bool,
    selected: usize,
    focus: bool,
    query: String,
    pub result: Option<LocalSearchResponse>,
}

impl Board {
    pub fn keys(&mut self, ctx: &Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if Popup::is_any_open(ctx) {
                Popup::close_all(ctx);
                return;
            }
            if self.preferences.take().is_none() && self.search.take().is_none() {
                self.reader = None;
            }
            return;
        }
        if self.preferences.is_some() || self.search.is_some() {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            self.runtime.refresh();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Comma)) {
            self.configure();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::K)) {
            self.begin_search(false);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::F)) {
            self.begin_search(true);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
            if let Some(reader) = &mut self.reader {
                reader.focus = true;
            } else {
                self.work.page = Page::Sessions;
                ctx.memory_mut(|m| m.request_focus(Id::new("session-filter")));
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::I)) {
            self.reader = None;
            self.work.page = Page::Insights;
        }
    }

    pub fn begin_search(&mut self, logs: bool) {
        self.search = Some(Search {
            id: 0,
            job: None,
            logs,
            selected: 0,
            focus: true,
            query: String::new(),
            result: None,
        });
    }
    pub fn search_window(&mut self, ctx: &Context) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        let l = self.lang;
        let mut close = false;
        let Some(snap) = self.snapshot.clone() else {
            return;
        };
        let modal = Modal::new(Id::new("search"))
            .frame(Frame::window(&ctx.style()).inner_margin(18))
            .show(ctx, |ui| {
                ui.set_width(620.);
                ui.horizontal(|ui| {
                    segments(ui, |ui| {
                        for (logs, title) in [
                            (false, l.t("命令与会话", "Commands & sessions")),
                            (true, l.t("搜索本地原文", "Search local logs")),
                        ] {
                            if segment(ui, search.logs == logs, title) && logs != search.logs {
                                search.logs = logs;
                                search.focus = true;
                                search.selected = 0;
                            }
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if glyph(ui, Icon::Close, l.t("关闭  Esc", "Close  Esc")) {
                            close = true;
                        }
                    });
                });
                let text = ui.add(
                    TextEdit::singleline(&mut search.query)
                        .margin(Margin::symmetric(12, 9))
                        .desired_width(f32::INFINITY)
                        .hint_text(l.t("输入关键词", "Type to search")),
                );
                if text.changed() {
                    search.selected = 0;
                    search.result = None;
                    search.id = 0;
                    search.job = None;
                }
                if search.focus {
                    search.focus = false;
                    text.request_focus();
                }
                let enter = palette_enter_active(
                    ui.ctx().memory(|m| m.focused()),
                    text.id,
                    ui.input(|i| i.key_pressed(Key::Enter)),
                );
                let movement = {
                    ui.input_mut(|i| {
                        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                            1
                        } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                            -1
                        } else {
                            0
                        }
                    })
                };
                ScrollArea::vertical()
                    .id_salt(("results", search.logs, search.id))
                    .min_scrolled_height(354.)
                    .max_height(354.)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.;
                        if search.logs {
                            close |= self.search_logs(ui, &mut search, &snap, enter, movement);
                        } else {
                            let q = search.query.to_lowercase();
                            let mut list = Vec::new();
                            for page in Page::ALL {
                                if page.title(l).to_lowercase().contains(&q) {
                                    list.push((
                                        page.icon(),
                                        page.title(l).to_owned(),
                                        Command::Page(page),
                                    ));
                                }
                            }
                            for (icon, title, msg) in [
                                (Icon::Settings, l.t("设置", "Settings"), Message::Settings),
                                (Icon::Refresh, l.t("刷新数据", "Refresh"), Message::Refresh),
                                (Icon::Peek, l.t("速览", "Quick peek"), Message::Peek(None)),
                            ] {
                                if title.to_lowercase().contains(&q) {
                                    list.push((icon, title.to_owned(), Command::Send(msg)));
                                }
                            }
                            for s in snap
                                .sessions
                                .iter()
                                .filter(|s| {
                                    q.is_empty()
                                        || [&s.id, &s.project, &s.model_id]
                                            .iter()
                                            .any(|v| v.to_lowercase().contains(&q))
                                })
                                .take(40)
                            {
                                list.push((
                                    Icon::Agent(s.agent_id),
                                    format!(
                                        "{}    {}   ·   {}   ·   {}",
                                        s.agent_id.short_name(),
                                        s.project,
                                        s.model_id,
                                        short(&s.id, 12)
                                    ),
                                    Command::Session(key(s)),
                                ));
                            }
                            if list.is_empty() {
                                label(
                                    ui,
                                    l.t("没有匹配的命令或会话", "No commands or sessions found"),
                                );
                            }
                            search.selected = search
                                .selected
                                .saturating_add_signed(movement)
                                .min(list.len().saturating_sub(1));
                            for (i, (icon, name, cmd)) in list.into_iter().enumerate() {
                                let selected = i == search.selected;
                                let row = ui.add(
                                    Control::new(&name)
                                        .icon(icon)
                                        .width(ui.available_width())
                                        .height(34.)
                                        .selected(selected),
                                );
                                if selected && (movement != 0 || text.changed()) {
                                    row.scroll_to_me(None);
                                }
                                if row.clicked() || enter && selected {
                                    match cmd {
                                        Command::Page(page) => {
                                            self.work.page = page;
                                            self.reader = None;
                                        }
                                        Command::Send(msg) => {
                                            self.tx.send(msg);
                                        }
                                        Command::Session(key) => {
                                            self.open(key, String::new(), None)
                                        }
                                    }
                                    close = true;
                                    break;
                                }
                            }
                        }
                    });
            });
        if !close && !modal.should_close() {
            self.search = Some(search);
        }
    }
    fn search_logs(
        &mut self,
        ui: &mut Ui,
        search: &mut Search,
        snap: &std::sync::Arc<TelemetrySnapshot>,
        enter: bool,
        movement: isize,
    ) -> bool {
        let l = self.lang;
        let ready = search.id == 0 || search.result.is_some();
        let clicked = ui
            .add_enabled(
                ready && !search.query.trim().is_empty(),
                Control::new(l.t("搜索全部来源", "Search all sources"))
                    .icon(Icon::Search)
                    .kind(Kind::Primary),
            )
            .clicked();
        if ready
            && (enter && search.result.as_ref().is_none_or(|r| r.hits.is_empty()) || clicked)
            && !search.query.trim().is_empty()
        {
            self.request += 1;
            search.id = self.request;
            search.focus = true;
            search.selected = 0;
            search.result = None;
            let (id, q, tx, snapshot) = (
                search.id,
                search.query.clone(),
                self.tx.clone(),
                snap.clone(),
            );
            search.job = Some(self.jobs.submit(move |store| {
                tx.send(Message::Search(
                    id,
                    store.search(&snapshot.sessions, &q, None, Some(80)),
                ));
            }));
        }
        if let Some(result) = &search.result {
            let hits = &result.hits;
            let shown = if result.total_hits > hits.len() {
                format!("{}/{}", hits.len(), result.total_hits)
            } else {
                result.total_hits.to_string()
            };
            ui.add_space(6.);
            label(
                ui,
                format!(
                    "{} {}   ·   {} {}   ·   {} ms",
                    shown,
                    l.t("条会话匹配", "matching sessions"),
                    result.scanned_sessions,
                    l.t("条已检索", "scanned"),
                    result.elapsed_ms
                ),
            );
            if hits.is_empty() {
                ui.add_space(16.);
                section(
                    ui,
                    Icon::Search,
                    l.t("没有找到匹配的对话", "No matching conversations"),
                );
                label(
                    ui,
                    l.t(
                        "尝试减少关键词，或确认原始日志仍在本机。",
                        "Try fewer keywords or check that the logs are still available.",
                    ),
                );
            }
            search.selected = search
                .selected
                .saturating_add_signed(movement)
                .min(hits.len().saturating_sub(1));
            for (i, h) in hits.iter().enumerate() {
                let selected = search.selected == i;
                let (r, response) =
                    ui.allocate_exact_size(vec2(ui.available_width() - 9., 60.), Sense::click());
                let p = ui.painter();
                response.widget_info(|| {
                    WidgetInfo::selected(WidgetType::Button, true, selected, &h.project)
                });
                if selected || response.hovered() || response.has_focus() {
                    p.rect_filled(
                        r,
                        8,
                        if selected {
                            ui.visuals().selection.bg_fill
                        } else {
                            ui.visuals().extreme_bg_color
                        },
                    );
                }
                Icon::Agent(h.agent_id).paint(
                    p,
                    r.min + vec2(20., 18.),
                    20.,
                    agent_color(h.agent_id),
                );
                let header = format!("{}   ·   {}", h.project, h.model_id);
                clipped_text(
                    p,
                    r.min + vec2(40., 18.),
                    r.width() - 132.,
                    &header,
                    weight(14.),
                    ui.visuals().text_color(),
                );
                p.text(
                    r.right_top() + vec2(-12., 18.),
                    Align2::RIGHT_CENTER,
                    format!("#{}", h.turn_index),
                    weight(12.),
                    dim(ui),
                );
                clipped_text(
                    p,
                    r.min + vec2(40., 41.),
                    r.width() - 58.,
                    &h.snippet,
                    FontId::proportional(14.),
                    dim(ui),
                );
                if selected && movement != 0 {
                    response.scroll_to_me(None);
                }
                if response
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(&h.snippet)
                    .clicked()
                    || enter && selected
                {
                    self.open(
                        format!("{}:{}", h.agent_id.as_str(), h.session_id),
                        result.query.clone(),
                        Some(h.turn_index),
                    );
                    return true;
                }
            }
        } else if search.id > 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                label(ui, l.t("正在检索本地会话", "Searching local conversations"));
            });
        } else {
            ui.add_space(12.);
            label(
                ui,
                l.t(
                    "用空格分隔多个关键词，查找同时包含它们的消息。",
                    "Separate keywords with spaces to find messages containing all of them.",
                ),
            );
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_enter_defers_to_other_focused_controls() {
        let input = Id::new("search-input");
        let close_btn = Id::new("search-close");
        assert!(palette_enter_active(Some(input), input, true));
        assert!(palette_enter_active(None, input, true));
        assert!(!palette_enter_active(Some(close_btn), input, true));
        assert!(!palette_enter_active(Some(input), input, false));
    }
}
