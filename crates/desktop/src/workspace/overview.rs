use super::*;
impl Board {
    fn totals(&mut self, ui: &mut Ui, data: &Analysis, n: usize) {
        let l = self.lang;
        let (band, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), if n == 4 { 108. } else { 98. }),
            Sense::hover(),
        );
        let p = ui.painter();
        p.rect(band, 13, surface(ui), border(ui), StrokeKind::Inside);
        let width = band.width() / n as f32;
        for (i, m) in Metric::ALL.into_iter().take(n).enumerate() {
            let left = band.left() + i as f32 * width;
            let slot = Rect::from_min_size(pos2(left, band.top()), vec2(width, band.height()));
            let resp = ui.interact(slot, ui.id().with(("metric", i)), Sense::click());
            let selected = self.work.page == Page::Trends && self.work.metric == m;
            resp.widget_info(|| {
                WidgetInfo::selected(WidgetType::Button, true, selected, m.title(l))
            });
            if i > 0 {
                p.vline(left, slot.shrink(18.).y_range(), border(ui));
            }
            if selected || resp.has_focus() || resp.hovered() {
                p.rect_filled(
                    slot.shrink(5.),
                    9,
                    if selected {
                        ui.visuals().selection.bg_fill
                    } else {
                        ui.visuals().extreme_bg_color
                    },
                );
            }
            let pad = if width < 160. { 11. } else { 19. };
            let at = |y| pos2(left + pad, slot.top() + y);
            let icon = match m {
                Metric::Spend | Metric::PerTask => Icon::Spend,
                Metric::Tokens => Icon::Chart,
                Metric::Tasks => Icon::Tasks,
                Metric::Time => Icon::Clock,
                Metric::Cache => Icon::Models,
            };
            let color = match m {
                Metric::Tasks => GREEN,
                Metric::Time => VIOLET,
                Metric::Spend => AMBER,
                _ => accent(ui),
            };
            icon.paint(p, at(23.) + vec2(8., 0.), 17., color);
            p.text(
                at(23.) + vec2(23., 0.),
                Align2::LEFT_CENTER,
                m.title(l),
                FontId::proportional(13.),
                dim(ui),
            );
            let total = data.current.total;
            let val = m.text(total, self.settings.approx_usd_prefix);
            let size = if n == 4 { 27. } else { 21. };
            let draw = |value: &str, y: f32, max_size: f32, color| {
                let w = p
                    .layout_no_wrap(value.into(), FontId::monospace(max_size), color)
                    .size()
                    .x;
                let size = max_size * ((width - 2. * pad) / w).min(1.);
                p.text(
                    at(y),
                    Align2::LEFT_CENTER,
                    value,
                    FontId::monospace(size),
                    color,
                );
            };
            draw(
                &val,
                slot.height() / 2.,
                size,
                if selected {
                    accent(ui)
                } else {
                    ui.visuals().text_color()
                },
            );
            let mut resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            if m == Metric::Spend && total.unpriced {
                let subtotal = money(Some(total.cost.to_usd()), self.settings.approx_usd_prefix);
                let text = format!("{}  {}", l.t("已定价", "Priced"), subtotal);
                draw(&text, slot.height() - 21., 13., dim(ui));
                resp = resp.on_hover_text(l.t(
                    "部分模型缺少价格，完整费用和环比未知",
                    "Some models lack rates. Total spend and change unavailable.",
                ));
            } else if let Some(prev) = &data.previous {
                let delta = m.delta(total, prev.total);
                let text = format!("{}  {}", l.t("环比", "vs prior"), delta);
                draw(&text, slot.height() - 21., 12.5, dim(ui));
            }
            if resp.clicked() {
                self.work.metric = m;
                self.work.page = Page::Trends;
            }
        }
    }

    pub(super) fn overview(
        &mut self,
        ui: &mut Ui,
        data: &Analysis,
        snap: &TelemetrySnapshot,
        today: NaiveDate,
    ) {
        let l = self.lang;
        self.totals(ui, data, 4);
        group(ui).show(ui, |ui| {
            ui.horizontal(|ui| {
                section(ui, Icon::Trends, l.t("每日用量", "Daily usage"));
                if let Some(p) = data.period {
                    label(ui, format!("{}  –  {}", p.start, p.end));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            Control::new(l.t("查看趋势", "Trends"))
                                .end(Icon::Right)
                                .height(28.),
                        )
                        .clicked()
                    {
                        self.work.metric = Metric::Tokens;
                        self.work.page = Page::Trends;
                    }
                    if data.previous.is_some() {
                        label(ui, l.t("上期", "Prior"));
                        dot(ui, GRAY);
                    }
                    label(ui, l.t("本期", "Current"));
                    dot(ui, accent(ui));
                });
            });
            charts::plot(ui, data, Metric::Tokens, 165., l, false);
        });
        ui.columns(2, |cols| {
            group(&cols[0]).show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.;
                section(ui, Icon::Sources, l.t("来源分布", "Usage by source"));
                let mut rows: Vec<_> = data.current.agents.iter().collect();
                rows.sort_by_key(|(_, v)| std::cmp::Reverse(v.tokens.total()));
                if rows.is_empty() {
                    label(
                        ui,
                        l.t(
                            "暂无记录，请检查数据来源",
                            "No activity · check data sources",
                        ),
                    );
                }
                for (&agent, t) in rows {
                    ui.horizontal(|ui| {
                        symbol(ui, Icon::Agent(agent), agent_color(agent));
                        if ui.selectable_label(false, agent.display_name()).clicked() {
                            self.work.filter.agents = [agent].into();
                            self.work.page = Page::Sessions;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(num(t.tokens.total())).monospace());
                            label(ui, money(t.usd(), self.settings.approx_usd_prefix));
                        });
                    });
                    bar(
                        ui,
                        t.tokens.total() as f32 / data.current.total.tokens.total().max(1) as f32,
                        agent_color(agent),
                    );
                }
            });
            group(&cols[1]).show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.;
                section(ui, Icon::Sessions, l.t("最近会话", "Recent sessions"));
                for &idx in data.sessions.iter().take(5) {
                    self.session_link(ui, &snap.sessions[idx]);
                }
                if ui
                    .add(
                        Control::new(l.t("所有会话", "All sessions"))
                            .end(Icon::Right)
                            .height(26.),
                    )
                    .clicked()
                {
                    self.work.page = Page::Sessions;
                }
            });
        });
        group(ui).show(ui, |ui| {
            section(
                ui,
                Icon::Calendar,
                l.t("来源历史   ·   52 周", "Source history   ·   52 weeks"),
            );
            if let Some(d) = charts::heatmap(ui, data, today) {
                self.work.filter.range = Range::Custom(d, d);
            }
        });
        ui.columns(2, |cols| {
            for (i, rows) in [&data.tools, &data.categories].into_iter().enumerate() {
                let ui = &mut cols[i];
                group(ui).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.;
                    section(
                        ui,
                        if i == 0 { Icon::Tool } else { Icon::Tasks },
                        if i == 0 {
                            l.t("常用工具", "Top tools")
                        } else {
                            l.t("任务类型  ·  来源全历史", "Task mix · full source history")
                        },
                    );
                    if rows.is_empty() {
                        label(ui, l.t("暂无记录", "No records"));
                    }
                    let labels = statusboard_domain::prompt_category_definitions();
                    for (name, count) in rows.iter().take(8) {
                        ui.horizontal(|ui| {
                            if i == 0 {
                                if ui
                                    .add(
                                        Control::new(tool_name(name, l))
                                            .icon(Icon::Tool)
                                            .width(ui.available_width() - 75.)
                                            .height(27.),
                                    )
                                    .on_hover_text(name)
                                    .clicked()
                                {
                                    self.work.page = Page::Sessions;
                                    self.work.query = name.clone();
                                    self.work.state = None;
                                    self.work.list.reset();
                                }
                            } else {
                                let en = labels
                                    .iter()
                                    .find(|(k, _)| k == name)
                                    .map_or(name.as_str(), |(_, v)| *v);
                                ui.label(l.t(category(name), en));
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.monospace(count.to_string());
                            });
                        });
                    }
                });
            }
        });
    }
    pub(super) fn trends(&mut self, ui: &mut Ui, data: &Analysis) {
        let l = self.lang;
        self.totals(ui, data, 6);
        let m = self.work.metric;
        let approx = self.settings.approx_usd_prefix;
        group(ui).show(ui, |ui| {
            ui.horizontal(|ui| {
                section(ui, Icon::Trends, m.title(l));
                if let Some(p) = data.period {
                    dot(ui, accent(ui));
                    label(ui, format!("{} – {}", p.start, p.end));
                    if let (Some(_), Some(prev)) = (&data.previous, p.previous()) {
                        dot(ui, GRAY);
                        label(ui, format!("{} – {}", prev.start, prev.end));
                    }
                }
            });
            charts::plot(ui, data, m, 205., l, approx);
        });
        group(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.;
            let mut rows = Vec::new();
            let mut peak = 0_f64;
            for agent in AgentId::ALL {
                let current = data.current.agents.get(&agent);
                let prior = data.previous.as_ref().and_then(|p| p.agents.get(&agent));
                if current.is_none() && prior.is_none() {
                    continue;
                }
                let now = current.copied().unwrap_or_default();
                let prev = data
                    .previous
                    .as_ref()
                    .map(|_| prior.copied().unwrap_or_default());
                for t in [Some(now), prev].into_iter().flatten() {
                    peak = peak.max(m.value(t).unwrap_or_default());
                }
                rows.push((agent, now, prev));
            }
            ui.columns(4, |cols| {
                for (col, name) in cols.iter_mut().zip([
                    l.t("来源", "Source"),
                    l.t("本期", "Current"),
                    l.t("上期", "Previous"),
                    l.t("变化", "Change"),
                ]) {
                    label(col, name);
                }
            });
            ui.separator();
            for (agent, now, prev) in rows {
                ui.columns(4, |cols| {
                    cols[0].horizontal(|ui| {
                        symbol(ui, Icon::Agent(agent), agent_color(agent));
                        line(ui, agent.display_name());
                    });
                    for (i, period, color) in [(1, Some(now), accent(&cols[1])), (2, prev, GRAY)] {
                        let col = &mut cols[i];
                        col.spacing_mut().item_spacing.y = 3.;
                        col.label(
                            RichText::new(period.map_or("—".into(), |v| m.text(v, approx)))
                                .font(weight(14.)),
                        );
                        if let Some(v) = period.and_then(|v| m.value(v)) {
                            bar(col, (v / peak.max(f64::EPSILON)) as f32, color);
                        }
                    }
                    cols[3].label(
                        RichText::new(prev.map_or("—".into(), |v| m.delta(now, v)))
                            .font(weight(14.)),
                    );
                });
            }
        });
        group(ui).show(ui, |ui| {
            section(
                ui,
                Icon::Clock,
                l.t(
                    "任务分布   ·   本地时间，来源全历史",
                    "Tasks by local hour · full source history",
                ),
            );
            charts::hours(ui, &data.hours);
        });
    }
}
fn category(slug: &str) -> &str {
    match slug {
        "debug" => "调试与修复",
        "continue" => "继续与确认",
        "git" => "版本管理",
        "run" => "运行与验证",
        "ui" => "界面设计",
        "maintain" => "维护",
        "report" => "报告",
        "refactor" => "重构",
        "feature" => "新功能",
        "explain" => "解释",
        "plan" => "规划",
        "review" => "审查",
        "config" => "配置",
        "explore" => "探索",
        "other" => "其他",
        s => s,
    }
}
