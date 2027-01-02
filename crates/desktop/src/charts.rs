use crate::style::*;
use chrono::{Datelike, Days, NaiveDate};
use eframe::egui::*;
use statusboard_application::{Analysis, Period, Totals};

#[derive(Default, Clone, Copy, PartialEq)]
pub enum Metric {
    #[default]
    Tokens,
    Spend,
    Tasks,
    Time,
    Cache,
    PerTask,
}

impl Metric {
    pub const ALL: [Self; 6] = [
        Self::Tokens,
        Self::Spend,
        Self::Tasks,
        Self::Time,
        Self::Cache,
        Self::PerTask,
    ];
    pub fn title(self, l: Lang) -> &'static str {
        match self {
            Self::Tokens => "Tokens",
            Self::Spend => l.t("预估费用", "Spend"),
            Self::Tasks => l.t("任务", "Tasks"),
            Self::Time => l.t("活跃时长", "Active time"),
            Self::Cache => l.t("缓存命中率", "Cache hit"),
            Self::PerTask => l.t("单任务费用", "Cost / task"),
        }
    }
    pub(crate) fn value(self, x: Totals) -> Option<f64> {
        match self {
            Self::Tokens => Some(x.tokens.total() as f64),
            Self::Spend => x.usd(),
            Self::Tasks => Some(x.tasks as f64),
            Self::Time => Some(x.seconds as f64),
            Self::Cache => x.cache_pct(),
            Self::PerTask => x.usd().filter(|_| x.tasks > 0).map(|v| v / x.tasks as f64),
        }
    }
    pub fn text(self, x: Totals, approx: bool) -> String {
        let Some(v) = self.value(x) else {
            return "—".into();
        };
        match self {
            Self::Spend | Self::PerTask => money(Some(v), approx),
            Self::Time => duration(x.seconds),
            Self::Cache => format!("{v:.1}%"),
            _ => num(v as u64),
        }
    }
    pub fn delta(self, now: Totals, prev: Totals) -> String {
        match (self.value(now), self.value(prev)) {
            (Some(a), Some(b)) if self == Self::Cache => format!("{:+.1} pp", a - b),
            (Some(a), Some(b)) if b > 0. => format!("{:+.1}%", 100. * (a / b - 1.)),
            _ => "—".into(),
        }
    }
}

// Four equally spaced intervals, rounded up so adjacent labels never collapse.
fn axis_max(metric: Metric, peak: f64) -> f64 {
    if metric == Metric::Cache {
        return peak.max(100.);
    }
    let floor = match metric {
        Metric::Spend | Metric::PerTask => 0.01,
        Metric::Time if peak >= 60. => 60.,
        _ => 1.,
    };
    let step = (peak / 4.).max(floor);
    let factor = 10_f64.powf(step.log10().floor());
    let nice = ([1., 1.25, 1.5, 2., 2.5, 3., 4., 5., 6., 8., 10.]
        .into_iter()
        .find(|v| v * factor >= step)
        .unwrap_or(10.))
        * factor;
    4. * (nice / floor).ceil() * floor
}

pub fn plot(ui: &mut Ui, data: &Analysis, metric: Metric, h: f32, l: Lang, approx: bool) {
    let days = &data.current.days;
    let period = data.period.or_else(|| {
        Some(Period {
            start: *days.keys().next()?,
            end: *days.keys().next_back()?,
        })
    });
    let Some(period) = period else {
        label(ui, l.t("当前范围没有记录", "No records in this period"));
        return;
    };
    let count = (period.end - period.start).num_days() as usize + 1;
    let prev = period.previous().zip(data.previous.as_ref());
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let peak = days
        .values()
        .chain(data.previous.iter().flat_map(|s| s.days.values()))
        .filter_map(|v| metric.value(*v))
        .fold(0.0f64, f64::max);
    let max = axis_max(metric, peak);
    let font = FontId::monospace(12.);
    let axes: [_; 5] = std::array::from_fn(|n| {
        let v = max * n as f64 / 4.;
        match metric {
            Metric::Time if v >= 3600. => format!("{:.1}h", v / 3600.),
            Metric::Time if v >= 60. => format!("{:.0}m", v / 60.),
            Metric::Time => format!("{v:.0}s"),
            Metric::Spend | Metric::PerTask => money(Some(v), approx),
            Metric::Cache => format!("{v:.1}%"),
            _ => num(v.round() as u64),
        }
    });
    let margin = axes
        .iter()
        .map(|axis| {
            ui.painter()
                .layout_no_wrap(axis.clone(), font.clone(), dim(ui))
                .size()
                .x
                + 12.
        })
        .fold(66.0, f32::max);
    let rect = Rect::from_min_max(r.min + vec2(margin, 10.), r.max - vec2(12., 25.));
    let width = rect.width();
    let p = ui.painter();
    let step = count.div_ceil(width.max(1.) as usize).max(1);
    let x = |i: usize| {
        if count == 1 {
            rect.center().x
        } else {
            rect.left() + width * i as f32 / (count - 1) as f32
        }
    };
    let y = |v: f64| rect.bottom() - rect.height() * (v / max) as f32;
    for (n, axis) in axes.into_iter().enumerate() {
        let v = max * n as f64 / 4.;
        p.text(
            pos2(rect.left() - 11., y(v)),
            Align2::RIGHT_CENTER,
            axis,
            font.clone(),
            dim(ui),
        );
        p.hline(
            rect.x_range(),
            rect.bottom() - rect.height() * n as f32 / 4.,
            border(ui),
        );
    }
    let ticks = (width / 110.).floor().clamp(2., 8.) as usize;
    for n in 0..ticks.min(count) {
        let i = n * (count - 1) / (ticks.min(count) - 1).max(1);
        let align = if count == 1 {
            Align2::CENTER_BOTTOM
        } else if n == 0 {
            Align2::LEFT_BOTTOM
        } else if n + 1 == ticks.min(count) {
            Align2::RIGHT_BOTTOM
        } else {
            Align2::CENTER_BOTTOM
        };
        p.text(
            pos2(x(i), r.bottom()),
            align,
            (period.start + Days::new(i as u64)).format("%m-%d"),
            font.clone(),
            dim(ui),
        );
    }
    let draw =
        |start: NaiveDate, series: &statusboard_application::Series, color: Color32, fill: bool| {
            let mut last: Option<Pos2> = None;
            let mut area = Mesh::default();
            let mut stroke = Vec::new();
            for i in (0..count - 1)
                .step_by(step)
                .chain(std::iter::once(count - 1))
            {
                let v = series
                    .days
                    .get(&(start + Days::new(i as u64)))
                    .copied()
                    .unwrap_or_default();
                let Some(val) = metric.value(v) else {
                    last = None;
                    continue;
                };
                let point = pos2(x(i), y(val));
                if let Some(a) = last {
                    if fill {
                        let base = area.vertices.len() as u32;
                        for q in [a, point] {
                            let alpha = 0.035 + 0.22 * (rect.bottom() - q.y) / rect.height();
                            area.colored_vertex(q, color.gamma_multiply(alpha));
                            area.colored_vertex(pos2(q.x, rect.bottom()), Color32::TRANSPARENT);
                        }
                        area.add_triangle(base, base + 1, base + 2);
                        area.add_triangle(base + 1, base + 2, base + 3);
                        stroke.push(Shape::line_segment(
                            [a, point],
                            Stroke::new(2.35_f32, color),
                        ));
                    } else {
                        stroke.extend(Shape::dashed_line(
                            &[a, point],
                            Stroke::new(1.5_f32, color),
                            5.,
                            4.,
                        ));
                    }
                }
                if last.is_none() || count <= 10 || i + 1 == count {
                    stroke.push(Shape::circle_filled(
                        point,
                        if count == 1 { 5. } else { 3. },
                        color,
                    ));
                }
                last = Some(point);
            }
            if !area.is_empty() {
                p.add(area);
            }
            p.extend(stroke);
        };
    if let Some((prior, series)) = prev {
        draw(prior.start, series, GRAY, false);
    }
    draw(period.start, &data.current, accent(ui), true);
    if let Some(pos) = resp.hover_pos() {
        let i =
            (((pos.x - rect.left()) / width * (count - 1) as f32).round() as usize).min(count - 1);
        p.vline(x(i), rect.y_range(), Stroke::new(1_f32, accent(ui)));
        let date = period.start + Days::new(i as u64);
        let v = days.get(&date).copied().unwrap_or_default();
        if let Some(val) = metric.value(v) {
            p.circle_filled(pos2(x(i), y(val)), 6., surface(ui));
            p.circle_filled(pos2(x(i), y(val)), 4., accent(ui));
        }
        resp.on_hover_ui_at_pointer(|ui| {
            ui.label(format!("{date}    {}", metric.text(v, approx)));
            if let Some((prior, series)) = prev {
                let d = prior.start + Days::new(i as u64);
                ui.label(format!(
                    "{d}    {}",
                    metric.text(series.days.get(&d).copied().unwrap_or_default(), approx)
                ));
            }
        });
    }
}

pub fn heatmap(ui: &mut Ui, data: &Analysis, today: NaiveDate) -> Option<NaiveDate> {
    let last = data
        .heat
        .keys()
        .next_back()
        .copied()
        .unwrap_or(today)
        .max(today);
    let start = last - Days::new(51 * 7 + last.weekday().num_days_from_monday() as u64);
    let cell = (ui.available_width() / 52.).min(18.);
    let (r, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), cell * 7. + 19.), Sense::click());
    let max = (*data.heat.values().max().unwrap_or(&1)).max(1) as f32;
    let mut hover = None;
    let mut next_label = r.left();
    for n in 0..364 {
        let d = start + Days::new(n);
        if d > last {
            break;
        }
        let v = data.heat.get(&d).copied().unwrap_or(0);
        let pos = pos2(
            r.left() + (n / 7) as f32 * r.width() / 52.,
            r.top() + (n % 7) as f32 * cell + 19.,
        );
        let tile = Rect::from_min_size(pos, vec2(r.width() / 52. - 2., cell - 2.));
        let color = if v == 0 {
            ui.visuals().extreme_bg_color
        } else {
            GREEN.gamma_multiply(0.2 + 0.8 * (v as f32 / max).powf(0.32))
        };
        ui.painter().rect_filled(tile, 2, color);
        if n % 7 == 0 && (n == 0 || d.day() <= 7) {
            let label = if n == 0 || d.month() == 1 {
                d.format("%Y-%m")
            } else {
                d.format("%m")
            };
            let galley =
                ui.painter()
                    .layout_no_wrap(label.to_string(), FontId::monospace(11.), dim(ui));
            let end = pos.x + galley.size().x;
            if pos.x >= next_label && end <= r.right() {
                ui.painter().galley(pos2(pos.x, r.top()), galley, dim(ui));
                next_label = end + 6.;
            }
        }
        if resp.hover_pos().is_some_and(|p| tile.contains(p)) {
            hover = Some(d);
            resp.clone()
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(format!("{d}   {} tokens", num(v)));
        }
    }
    hover.filter(|_| resp.clicked())
}

pub fn hours(ui: &mut Ui, hours: &[u64; 24]) {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 120.), Sense::hover());
    let max = (*hours.iter().max().unwrap()).max(1) as f32;
    let step = r.width() / 24.;
    for (i, n) in hours.iter().enumerate() {
        let left = r.left() + i as f32 * step;
        let rect = Rect::from_min_max(
            pos2(left, r.bottom() - 20. - 98. * (*n as f32 / max)),
            pos2(left + step - 3., r.bottom() - 19.),
        );
        ui.painter().rect_filled(rect, 2, BLUE);
        if i % 3 == 0 {
            ui.painter().text(
                pos2(left, r.bottom()),
                Align2::LEFT_BOTTOM,
                format!("{i:02}"),
                FontId::monospace(11.),
                dim(ui),
            );
        }
        if response
            .hover_pos()
            .is_some_and(|p| (left..left + step).contains(&p.x))
        {
            response.clone().on_hover_text(format!("{i:02}:00    {n}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scale_covers_peak_even_for_empty_or_single_day_series() {
        for metric in Metric::ALL {
            for peak in [0., 0.001, 1., 1.5, 59., 60., 105., 411_456_999.] {
                let top = axis_max(metric, peak);
                assert!(top.is_finite() && top > 0. && top >= peak);
            }
        }
        assert_eq!(axis_max(Metric::Tasks, 1.), 4.);
        assert_eq!(axis_max(Metric::Cache, 43.), 100.);
        assert_eq!(axis_max(Metric::Time, 90.), 240.);
    }
    #[test]
    fn missing_rates_are_not_zero_changes() {
        let unknown = Totals {
            unpriced: true,
            ..Default::default()
        };
        for metric in [Metric::Spend, Metric::PerTask] {
            assert_eq!(metric.text(unknown, true), "—");
            assert_eq!(metric.delta(unknown, Totals::default()), "—");
        }
    }
}
