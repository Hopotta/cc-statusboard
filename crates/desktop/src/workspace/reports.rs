use super::*;
impl Board {
    pub(super) fn insights(&mut self, ui: &mut Ui, snap: &TelemetrySnapshot) {
        let l = self.lang;
        let approx = self.settings.approx_usd_prefix;
        let f = &self.work.filter;
        let period = self.work.data.period;
        let r = self.work.insights.get_or_insert_with(|| {
            let source = f.report_source(snap);
            scanner::compute_deep_insights(
                &source,
                &self.catalog,
                period.map(|p| p.start.to_string()).as_deref(),
                period.map(|p| p.end.to_string()).as_deref(),
                Some(&f.agents.iter().copied().collect::<Vec<_>>()),
            )
        });
        let c = &r.cache_economics;
        let mut open = None;
        group(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            section(ui, Icon::Activity, l.t("缓存经济性", "Cache economics"));
            ui.columns(3, |cols| {
                for (col, (name, value)) in cols.iter_mut().zip([
                    (
                        l.t("净节省", "Net savings"),
                        money(Some(c.net_cache_savings_usd), approx),
                    ),
                    (
                        l.t("回报倍数", "Return"),
                        c.cache_roi_multiple
                            .map_or("—".into(), |v| format!("{v:.2}×")),
                    ),
                    (
                        l.t("缓存命中率", "Cache hit"),
                        format!("{:.1}%", c.cache_hit_ratio * 100.),
                    ),
                ]) {
                    label(col, name);
                    col.heading(value);
                }
            });
            ui.separator();
            label(
                ui,
                format!(
                    "{} {}     {} {}     {} {}",
                    l.t("低复用", "Low reuse"),
                    c.thrash_sessions.len(),
                    l.t("接近长上下文阈值", "Near limit"),
                    r.long_context.near_limit_count,
                    l.t("超过阈值", "Above limit"),
                    r.long_context.exceeded_count
                ),
            );
            ui.spacing_mut().item_spacing.y = 2.;
            for s in c.thrash_sessions.iter().take(8) {
                let detail = format!(
                    "{} {:.1}%    {}",
                    l.t("命中率", "Hit"),
                    s.hit_ratio * 100.,
                    money(Some(s.net_savings_usd), approx)
                );
                if insight_row(ui, s.agent_id, &s.project, &s.model_id, &detail) {
                    open = Some(s.session_key.clone());
                }
            }
            for s in r.long_context.sessions.iter().take(8) {
                let detail = format!(
                    "{} {:.1}%    ×{}",
                    l.t("上下文", "Context"),
                    s.fill_ratio * 100.,
                    s.input_multiplier
                );
                if insight_row(ui, s.agent_id, &s.project, &s.model_id, &detail) {
                    open = Some(s.session_key.clone());
                }
            }
        });
        group(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            section(
                ui,
                Icon::Tasks,
                l.t("每项任务的平均消耗", "Per-task averages"),
            );
            ui.spacing_mut().item_spacing.y = 5.;
            ui.columns(4, |cols| {
                for (col, title) in cols.iter_mut().zip([
                    l.t("来源", "Source"),
                    "Tokens",
                    l.t("费用", "Spend"),
                    l.t("耗时", "Duration"),
                ]) {
                    label(col, title);
                }
            });
            for a in &r.agent_efficiency {
                efficiency(
                    ui,
                    a.agent_id,
                    a.tokens_per_task,
                    a.cost_per_task_usd,
                    a.avg_task_seconds,
                    approx,
                );
            }
            for p in &r.project_comparisons {
                ui.separator();
                ui.label(RichText::new(&p.project).font(weight(14.)))
                    .on_hover_text(&p.project_path);
                for a in &p.agents {
                    efficiency(
                        ui,
                        a.agent_id,
                        a.tokens_per_task,
                        a.cost_per_task_usd,
                        a.avg_task_seconds,
                        approx,
                    );
                }
            }
        });
        if let Some(session) = open {
            self.open(session, String::new(), None);
        }
    }
    pub(super) fn export(&self, csv: bool) {
        let Some(snap) = self.snapshot.clone() else {
            return;
        };
        let f = self.work.filter.clone();
        let project_label = f
            .project
            .as_ref()
            .and_then(|k| self.work.data.project_labels.get(k))
            .cloned()
            .unwrap_or_default();
        let period = f.range.bounds(&snap.max_date, Utc::now().date_naive());
        let (cat, tx, settings) = (self.catalog.clone(), self.tx.clone(), self.settings.clone());
        std::thread::spawn(move || {
            let ext = if csv { "csv" } else { "md" };
            let Some(path) = rfd::FileDialog::new()
                .set_file_name(format!("Statusboard-{}.{}", Utc::now().date_naive(), ext))
                .save_file()
            else {
                return;
            };
            let source = f.report_source(&snap);
            let ids: Vec<_> = f.agents.iter().copied().collect();
            let start = period.map(|p| p.start.to_string());
            let end = period.map(|p| p.end.to_string());
            let (a, b) = (start.as_deref(), end.as_deref());
            let body = if csv {
                scanner::build_csv_report(&source, &cat, a, b, Some(&ids))
            } else {
                let report = scanner::compute_deep_insights(&source, &cat, a, b, Some(&ids));
                let title = format!(
                    "{}  {} – {}",
                    project_label,
                    a.unwrap_or(&snap.min_date),
                    b.unwrap_or(&snap.max_date)
                );
                scanner::build_markdown_report(
                    &source,
                    &cat,
                    &report,
                    &title,
                    a,
                    b,
                    Some(&ids),
                    &settings.locale,
                    settings.approx_usd_prefix,
                )
            };
            tx.send(Message::Notice(match std::fs::write(&path, body) {
                Ok(()) => path.display().to_string(),
                Err(e) => e.to_string(),
            }));
        });
    }
}

fn insight_row(ui: &mut Ui, id: AgentId, project: &str, model: &str, detail: &str) -> bool {
    let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), 33.), Sense::click());
    row.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, project));
    let p = ui.painter();
    if row.hovered() || row.has_focus() {
        p.rect_filled(rect, 6, ui.visuals().selection.bg_fill);
    }
    let at = |dx| rect.left_center() + vec2(dx, 0.);
    Icon::Agent(id).paint(p, at(8.), 17., agent_color(id));
    let compact = rect.width() < 480.;
    let start = if compact { 22. } else { 120. };
    let w = ((rect.width() - start - 205.) / 2.).max(0.);

    for (x, width, text) in [
        (19., if compact { 0. } else { 96. }, id.short_name()),
        (start, w, project),
        (start + 8. + w, w, model),
    ] {
        if width <= 0. {
            continue;
        }
        clipped_text(
            p,
            at(x),
            width,
            text,
            FontId::proportional(14.),
            ui.visuals().text_color(),
        );
    }
    p.text(
        rect.right_center() - vec2(25., 0.),
        Align2::RIGHT_CENTER,
        detail,
        weight(13.),
        dim(ui),
    );
    Icon::Right.paint(p, rect.right_center() - vec2(8., 0.), 14., dim(ui));
    row.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(format!("{project} · {model}"))
        .clicked()
}
fn efficiency(ui: &mut Ui, id: AgentId, tokens: f64, cost: f64, seconds: f64, approx: bool) {
    ui.columns(4, |cols| {
        cols[0].horizontal(|ui| {
            symbol(ui, Icon::Agent(id), agent_color(id));
            ui.label(id.display_name());
        });
        for (ui, val) in cols[1..].iter_mut().zip([
            num(tokens as u64),
            format!("{}${cost:.3}", if approx { "≈" } else { "" }),
            format!("{seconds:.0}s"),
        ]) {
            ui.label(RichText::new(val).font(weight(14.)));
        }
    });
}
