use super::*;

impl Table {
    pub(super) fn prepare(&mut self) {
        // Use one set of widths across rows. Wide tables scroll inside the message.
        let mut widths = vec![96_f32; self.align.len()];
        for row in &self.rows {
            for (w, cell) in widths.iter_mut().zip(row) {
                let content: f32 = cell
                    .spans
                    .iter()
                    .flat_map(|(s, _)| s.chars())
                    .take(40)
                    .map(|c| if c.is_ascii() { 8. } else { 16. })
                    .sum();
                *w = w.max((content + 28.).min(320.));
            }
        }
        self.widths = widths;
    }
    pub(super) fn show(&mut self, ui: &mut Ui, l: Lang, selected: bool) {
        let available = ui.available_width();
        let layout = (available, ui.ctx().pixels_per_point());
        if self.layout != layout || self.offsets.is_empty() {
            self.layout = layout;
            self.offsets = (0..=self.rows.len()).map(|i| i as f32 * 37.).collect();
        }
        let widths = &self.widths;
        let total = widths.iter().sum::<f32>();
        let extra = (available - total).max(0.) / widths.len().max(1) as f32;
        ScrollArea::horizontal()
            .id_salt("gfm-table")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(total.max(available));
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let origin = ui.next_widget_position().y;
                let clip = ui.clip_rect();
                let start = self
                    .offsets
                    .partition_point(|y| origin + *y <= clip.top())
                    .saturating_sub(1)
                    .min(self.rows.len());
                ui.add_space(self.offsets[start]);
                ui.skip_ahead_auto_ids(start);
                let mut shift = 0.;
                let mut end = start;
                for (i, row) in self.rows.iter().enumerate().skip(start) {
                    if ui.next_widget_position().y > clip.bottom() + 40. {
                        break;
                    }
                    let previous = self.offsets[i + 1];
                    let bg = if i == 0 {
                        ui.visuals().faint_bg_color
                    } else {
                        Color32::TRANSPARENT
                    };
                    let response = Frame::new()
                        .fill(bg)
                        .show(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                for ((cell, w), a) in row.iter().zip(widths).zip(&self.align) {
                                    let align = match a {
                                        Alignment::Center => Align::Center,
                                        Alignment::Right => Align::Max,
                                        _ => Align::Min,
                                    };
                                    ui.allocate_ui_with_layout(
                                        vec2(w + extra, 32.),
                                        Layout::top_down(align),
                                        |ui| {
                                            Frame::new()
                                                .inner_margin(Margin::symmetric(10, 6))
                                                .show(ui, |ui| {
                                                    ui.set_width((w + extra - 20.).max(1.));
                                                    cell.body(ui, l, false);
                                                });
                                        },
                                    );
                                }
                            });
                        })
                        .response;
                    end = i + 1;
                    self.offsets[end] = self.offsets[i] + response.rect.height();
                    shift = self.offsets[end] - previous;
                    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
                    ui.painter()
                        .hline(response.rect.x_range(), response.rect.bottom(), stroke);
                }
                if shift.abs() > 0.01 {
                    for y in &mut self.offsets[end + 1..] {
                        *y += shift;
                    }
                }
                let rest = self.offsets[self.rows.len()] - self.offsets[end];
                ui.add_space(rest.max(0.));
                if let Some(i) = self.matched.filter(|_| selected) {
                    ui.scroll_to_rect(
                        Rect::from_min_size(
                            pos2(ui.min_rect().left(), origin + self.offsets[i]),
                            vec2(1., 37.),
                        ),
                        Some(Align::Center),
                    );
                }
            });
    }
}

impl Block {
    pub(super) fn show(&mut self, ui: &mut Ui, l: Lang, selected: bool) {
        if self.rule {
            ui.separator();
            return;
        }
        if self.heading > 0 {
            ui.add_space(4.);
        }
        if let (Some(speaker), Some(doc)) = (self.dialogue, &mut self.chunks) {
            if selected {
                doc.jump_to_match();
            }
            ui.add_space(4.);
            let user = speaker == Speaker::User;
            let (title, icon, ink) = match speaker {
                Speaker::Agent(i, n) => {
                    let mut name = l.t("Agent 提问", "Agent question").to_owned();
                    if n > 1 {
                        name.push_str(&format!("   {i} / {n}"));
                    }
                    (name, Icon::Sessions, dim(ui))
                }
                Speaker::User => (
                    l.t("你的答复", "Your reply").into(),
                    Icon::Person,
                    accent(ui),
                ),
                Speaker::Invalid => (
                    l.t(
                        "问答记录不完整，可复制原文查看",
                        "Incomplete exchange · copy source to inspect",
                    )
                    .into(),
                    Icon::Alert,
                    dim(ui),
                ),
            };
            let layout = if user {
                Layout::right_to_left(Align::Center)
            } else {
                Layout::left_to_right(Align::Center)
            };
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 22.), layout, |ui| {
                symbol(ui, icon, ink);
                ui.label(RichText::new(title).font(weight(13.)).color(ink));
            });
            if doc.blocks.is_empty() {
                match speaker {
                    Speaker::User => {
                        ui.with_layout(Layout::top_down(Align::RIGHT), |ui| {
                            label(ui, l.t("未记录答复", "No reply recorded"))
                        });
                    }
                    Speaker::Agent(..) => label(ui, l.t("未记录问题", "Question unavailable")),
                    Speaker::Invalid => {}
                }
            } else if user {
                doc.show_user(ui, l);
            } else {
                doc.show(ui, l);
            }
            return;
        }
        let indent = self.indent();
        let row = Frame::new()
            .inner_margin(Margin {
                left: indent,
                ..Default::default()
            })
            .show(ui, |ui| {
                let start = ui.next_widget_position();
                if matches!(self.marker.as_str(), "✓" | "○") {
                    let done = self.marker == "✓";
                    let center = start + vec2(-15., 12.);
                    ui.painter().rect(
                        Rect::from_center_size(center, Vec2::splat(14.)),
                        3,
                        if done {
                            accent(ui)
                        } else {
                            Color32::TRANSPARENT
                        },
                        Stroke::new(1.3_f32, if done { accent(ui) } else { dim(ui) }),
                        StrokeKind::Inside,
                    );
                    if done {
                        Icon::Check.paint(ui.painter(), center, 14., ui.visuals().window_fill);
                    }
                } else if !self.marker.is_empty() {
                    ui.painter().text(
                        start + vec2(-8., 12.),
                        Align2::RIGHT_CENTER,
                        &self.marker,
                        weight(14.),
                        accent(ui),
                    );
                }
                if let Some(kind) = self.alert {
                    let (text, icon) = match kind {
                        BlockQuoteKind::Note => (l.t("备注", "Note"), Icon::File),
                        BlockQuoteKind::Tip => (l.t("提示", "Tip"), Icon::Insights),
                        BlockQuoteKind::Important => (l.t("重要", "Important"), Icon::Alert),
                        BlockQuoteKind::Warning => (l.t("警告", "Warning"), Icon::Alert),
                        BlockQuoteKind::Caution => (l.t("注意", "Caution"), Icon::Alert),
                    };
                    ui.horizontal(|ui| {
                        symbol(
                            ui,
                            icon,
                            if matches!(icon, Icon::Alert) {
                                AMBER
                            } else {
                                accent(ui)
                            },
                        );
                        ui.label(RichText::new(text).font(weight(15.)));
                    });
                } else if let Some(table) = &mut self.table {
                    table.show(ui, l, selected);
                } else if let Some(language) = self.code.clone() {
                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 9))
                        .corner_radius(7)
                        .fill(ui.visuals().extreme_bg_color)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                symbol(ui, Icon::Terminal, dim(ui));
                                label(
                                    ui,
                                    if language.is_empty() {
                                        l.t("代码", "Code")
                                    } else {
                                        &language
                                    },
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if copy_button(ui, l.t("复制代码", "Copy code")) {
                                        ui.ctx().copy_text(if let Some(parts) = &self.chunks {
                                            parts
                                                .blocks
                                                .iter()
                                                .flat_map(|b| &b.spans)
                                                .map(|(s, _)| s.as_str())
                                                .collect()
                                        } else {
                                            self.spans.iter().map(|(s, _)| s.as_str()).collect()
                                        });
                                    }
                                });
                            });
                            if let Some(parts) = &mut self.chunks {
                                if selected {
                                    parts.jump_to_match();
                                }
                                ui.spacing_mut().item_spacing.y = 0.;
                                parts.show(ui, l);
                            } else {
                                self.body(ui, l, selected);
                            }
                        });
                } else {
                    self.body(ui, l, selected);
                }
            });
        if self.quoted {
            let r = row.response.rect;
            ui.painter().vline(
                r.left() + 2.,
                r.y_range(),
                Stroke::new(3_f32, accent(ui).gamma_multiply(0.55)),
            );
        }
    }
    pub(super) fn indent(&self) -> i8 {
        (self.depth.min(4) * 24 + usize::from(self.quoted) * 15) as i8
    }

    pub(super) fn job(&self, ui: &Ui) -> text::LayoutJob {
        let mut job = text::LayoutJob::default();
        let size = match self.heading {
            0 => 16.,
            1 => 23.,
            2 => 20.,
            _ => 17.,
        };
        for (i, (text, style)) in self.spans.iter().enumerate() {
            let fenced = self.code.is_some() || self.literal;
            let font_id = if fenced || style.code {
                FontId::monospace(14.)
            } else if self.heading > 0 || style.strong {
                weight(size)
            } else {
                FontId::proportional(size)
            };
            let color = if style.link && !style.code {
                accent(ui)
            } else if self.quoted {
                dim(ui)
            } else {
                ui.visuals().text_color()
            };
            let value = if fenced && i + 1 == self.spans.len() {
                text.strip_suffix('\n').unwrap_or(text)
            } else {
                text
            };
            job.append(
                value,
                0.,
                TextFormat {
                    font_id,
                    color,
                    italics: style.italic,
                    background: if style.matched {
                        if ui.visuals().dark_mode {
                            Color32::from_rgb(114, 75, 12)
                        } else {
                            Color32::from_rgb(255, 227, 145)
                        }
                    } else if style.code {
                        if ui.visuals().dark_mode {
                            Color32::from_white_alpha(18)
                        } else {
                            Color32::from_black_alpha(13)
                        }
                    } else {
                        Color32::TRANSPARENT
                    },
                    strikethrough: if style.strike {
                        Stroke::new(1_f32, color)
                    } else {
                        Stroke::NONE
                    },
                    line_height: Some(if fenced { 21. } else { size + 9. }),
                    ..Default::default()
                },
            );
        }
        job
    }

    fn body(&self, ui: &mut Ui, l: Lang, selected: bool) {
        let mut job = self.job(ui);
        let matched = if selected {
            let index = self
                .spans
                .iter()
                .take_while(|(_, style)| !style.matched)
                .map(|(s, _)| s.chars().count())
                .sum();
            job.wrap.max_width = ui.available_width();
            let galley = ui.painter().layout_job(job.clone());
            Some(galley.pos_from_cursor(text::CCursor::new(index)))
        } else {
            None
        };
        let response = ui.add(Label::new(job).wrap().selectable(true));
        if let Some(rect) = matched {
            ui.scroll_to_rect(
                rect.translate(response.rect.min.to_vec2()),
                Some(Align::Center),
            );
        }
        if !self.links.is_empty() {
            response
                .on_hover_text(format!(
                    "{}\n{}",
                    l.t("右键复制地址", "Right-click to copy address"),
                    self.links.join("\n")
                ))
                .context_menu(|ui| {
                    for url in &self.links {
                        if ui
                            .button(format!(
                                "{}  {}",
                                l.t("复制地址", "Copy address"),
                                short(url, 60)
                            ))
                            .clicked()
                        {
                            ui.ctx().copy_text(url.clone());
                            ui.close();
                        }
                    }
                });
        }
    }
}
