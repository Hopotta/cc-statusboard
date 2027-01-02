use crate::style::*;
use chrono::{Datelike, Days, Months, NaiveDate, Utc};
use eframe::egui::*;
use statusboard_application::Range;

#[derive(Default)]
pub struct Calendar {
    source: Option<Range>,
    left: Option<NaiveDate>,
    fields: [String; 2],
    picking_end: bool,
}

impl Calendar {
    fn sync(&mut self, range: Range) {
        if self.source == Some(range) {
            return;
        }
        self.source = Some(range);
        self.picking_end = false;
        if let Range::Custom(a, b) = range {
            self.fields = [a.to_string(), b.to_string()];
            self.left = a.with_day(1);
        } else {
            self.fields = Default::default();
            self.left = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, l: Lang, range: &mut Range) {
        self.sync(*range);
        let today = Utc::now().date_naive();
        let month = today.with_day(1).unwrap();
        let left = self
            .left
            .get_or_insert_with(|| month.checked_sub_months(Months::new(1)).unwrap_or(month));
        ui.set_width(505.);
        ui.horizontal(|ui| {
            if glyph(ui, Icon::Left, l.t("上个月", "Previous month")) {
                *left = left.checked_sub_months(Months::new(1)).unwrap_or(*left);
            }
            if ui.button(l.t("本月", "This month")).clicked() {
                *range = Range::Custom(month, today);
                ui.close();
            }
            if glyph(ui, Icon::Right, l.t("下个月", "Next month")) {
                *left = left.checked_add_months(Months::new(1)).unwrap_or(*left);
            }
            label(
                ui,
                if self.picking_end {
                    l.t("选择结束日期", "Choose end date")
                } else {
                    l.t("选择起始日期", "Choose start date")
                },
            );
        });
        let parse = |fields: &[String; 2]| {
            fields
                .each_ref()
                .map(|s| s.trim().parse::<NaiveDate>().ok())
        };
        let bounds = parse(&self.fields);
        ui.columns(2, |cols| {
            for (i, col) in cols.iter_mut().enumerate() {
                let Some(first) = left.checked_add_months(Months::new(i as u32)) else {
                    continue;
                };
                if let Some(day) = calendar_month(col, l, first, bounds) {
                    if self.picking_end {
                        self.fields[1] = day.to_string();
                    } else {
                        self.fields = [day.to_string(), String::new()];
                    }
                    self.picking_end = !self.picking_end;
                }
            }
        });
        ui.horizontal(|ui| {
            for s in &mut self.fields {
                ui.add(
                    TextEdit::singleline(s)
                        .desired_width(148.)
                        .hint_text("YYYY-MM-DD"),
                );
            }
            if let [Some(a), Some(b)] = parse(&self.fields) {
                if primary(ui, Icon::Check, l.t("应用", "Apply")) {
                    *range = Range::Custom(a.min(b), a.max(b));
                    ui.close();
                }
            }
        });
    }
}

fn calendar_month(
    ui: &mut Ui,
    l: Lang,
    first: NaiveDate,
    bounds: [Option<NaiveDate>; 2],
) -> Option<NaiveDate> {
    let mut pick = None;
    ui.label(RichText::new(first.format("%Y / %m").to_string()).strong());
    let week = if l.0 {
        ["一", "二", "三", "四", "五", "六", "日"]
    } else {
        ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
    };
    ui.spacing_mut().button_padding = vec2(2., 2.);
    Grid::new(first)
        .min_col_width(30.)
        .spacing(vec2(3., 2.))
        .show(ui, |ui| {
            for d in week {
                ui.add_sized([30., 22.], Label::new(d));
            }
            ui.end_row();
            let offset = first.weekday().num_days_from_monday() as u64;
            for n in 0..42u64 {
                let day = n
                    .checked_sub(offset)
                    .and_then(|d| first.checked_add_days(Days::new(d)))
                    .filter(|d| d.month() == first.month());
                if let Some(day) = day {
                    let selected = match bounds {
                        [Some(a), Some(b)] => (a.min(b)..=a.max(b)).contains(&day),
                        [Some(a), None] => day == a,
                        _ => false,
                    };
                    if ui
                        .add_sized(
                            [30., 26.],
                            Button::selectable(selected, day.day().to_string()),
                        )
                        .clicked()
                    {
                        pick = Some(day);
                    }
                } else {
                    ui.label("");
                }
                if n % 7 == 6 {
                    ui.end_row();
                }
            }
        });
    pick
}

#[test]
fn external_dates_update_without_overwriting_an_edit() {
    let mut picker = Calendar::default();
    let day = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
    let range = Range::Custom(day, day.succ_opt().unwrap());
    picker.sync(range);
    assert_eq!(picker.fields, ["2026-12-31", "2027-01-01"]);
    picker.fields[0].clear();
    picker.sync(range);
    assert!(picker.fields[0].is_empty());
    picker.sync(Range::Today);
    picker.sync(range);
    assert_eq!(picker.fields[0], "2026-12-31");
}
