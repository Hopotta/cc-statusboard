use super::*;
impl Board {
    pub(super) fn models(&mut self, ui: &mut Ui, data: &Analysis, snap: &TelemetrySnapshot) {
        let l = self.lang;
        if data.models.is_empty() {
            self.no_results(
                ui,
                Icon::Models,
                l.t("当前范围没有模型用量", "No model usage in this range"),
            );
            return;
        }
        let approx = self.settings.approx_usd_prefix;
        let active = data
            .models
            .iter()
            .position(|(n, _)| *n == self.work.model)
            .unwrap_or(0);
        ui.columns(2, |cols| {
            group(&cols[0]).show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                section(ui, Icon::Models, l.t("模型用量占比", "Model share"));
                ui.spacing_mut().item_spacing.y = 4.;
                for (i, (name, model)) in data.models.iter().enumerate() {
                    let t = model.usage;
                    let ratio =
                        t.tokens.total() as f32 / data.current.total.tokens.total().max(1) as f32;
                    let (row, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 69.), Sense::click());
                    response.widget_info(|| {
                        WidgetInfo::selected(WidgetType::Button, true, i == active, name)
                    });
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let p = ui.painter();
                    if i == active || response.hovered() || response.has_focus() {
                        p.rect_filled(
                            row,
                            9,
                            if i == active {
                                ui.visuals().selection.bg_fill
                            } else {
                                ui.visuals().extreme_bg_color
                            },
                        );
                    }
                    let inner = row.shrink(11.);
                    let ink = if i == active {
                        accent(ui)
                    } else {
                        ui.visuals().text_color()
                    };
                    clipped_text(
                        p,
                        inner.left_top() + vec2(0., 8.),
                        inner.width() - 70.,
                        name,
                        weight(15.),
                        ink,
                    );
                    p.text(
                        inner.right_top() + vec2(0., 8.),
                        Align2::RIGHT_CENTER,
                        format!("{:.1}%", ratio * 100.),
                        weight(14.),
                        ink,
                    );
                    let color = if i == active { accent(ui) } else { GRAY };
                    let track = Rect::from_min_size(
                        inner.left_bottom() - vec2(0., 4.),
                        vec2(inner.width(), 4.),
                    );
                    p.rect_filled(track, 2, dim(ui).gamma_multiply(0.13));
                    p.rect_filled(
                        Rect::from_min_size(
                            track.min,
                            vec2(track.width() * ratio.clamp(0., 1.), 4.),
                        ),
                        2,
                        color,
                    );
                    let sub = format!(
                        "{} tokens    ·    {}",
                        num(t.tokens.total()),
                        money(t.usd(), approx)
                    );
                    clipped_text(
                        p,
                        inner.left_top() + vec2(0., 28.),
                        inner.width(),
                        &sub,
                        FontId::proportional(13.),
                        dim(ui),
                    );
                    if response
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(name)
                        .clicked()
                    {
                        self.work.model = name.clone();
                    }
                }
            });
            let (name, model) = &data.models[active];
            group(&cols[1]).show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 7.;
                ui.horizontal(|ui| {
                    symbol(ui, Icon::Chart, accent(ui));
                    line(ui, RichText::new(name).font(weight(16.))).on_hover_text(name);
                });
                label(
                    ui,
                    model
                        .agents
                        .iter()
                        .map(|a| a.display_name())
                        .chain(model.efforts.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join(" · "),
                );
                let t = model.usage.tokens;
                let breakdown = [
                    (l.t("输入", "Input"), t.input, BLUE),
                    (l.t("输出", "Output"), t.output, VIOLET),
                    (l.t("缓存读取", "Cache read"), t.cache_read, GREEN),
                    (l.t("缓存写入", "Cache write"), t.cache_write, AMBER),
                    (l.t("推理", "Reasoning"), t.reasoning, GRAY),
                ];
                let (band, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 10.), Sense::hover());
                let mut start = band.left();
                for (_, v, color) in breakdown {
                    let width = band.width() * (v as f64 / t.total().max(1) as f64) as f32;
                    if width > 0. {
                        ui.painter().rect_filled(
                            Rect::from_min_size(
                                pos2(start, band.top()),
                                vec2(width, band.height()),
                            ),
                            2,
                            color,
                        );
                    }
                    start += width;
                }
                for (title, v, color) in breakdown {
                    ui.horizontal(|ui| {
                        dot(ui, color);
                        ui.label(title);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(v.to_string()).font(weight(14.)));
                        });
                    });
                }
                ui.separator();
                if let Some(rate) = self.catalog.resolve(name) {
                    label(
                        ui,
                        format!(
                            "{}   ·   ${} / ${}   {}",
                            rate.vendor,
                            rate.input_per_m,
                            rate.output_per_m,
                            l.t("每百万输入 / 输出", "per M in / out")
                        ),
                    );
                } else {
                    label(ui, l.t("未定价", "Unpriced"));
                }
                if action(ui, Icon::Spend, l.t("编辑价格", "Edit pricing")) {
                    self.edit_rate(name);
                }
                ui.separator();
                section(ui, Icon::Sessions, l.t("关联会话", "Related sessions"));
                for s in data
                    .sessions
                    .iter()
                    .map(|i| &snap.sessions[*i])
                    .filter(|s| parse_model_identity(&s.model_id).base_model == *name)
                    .take(10)
                {
                    self.session_link(ui, s);
                }
            });
        });
    }
}
