use super::*;

#[derive(Clone, Copy)]
pub enum Kind {
    Quiet,
    Soft,
    Primary,
    Selected,
    Segment,
    Field,
}

/// A single hit target for label, icon and optional trailing affordance.
pub struct Control<'a> {
    name: &'a str,
    icon: Option<Icon>,
    kind: Kind,
    icon_only: bool,
    width: Option<f32>,
    height: f32,
    trailing: Option<Icon>,
    key: Option<&'a str>,
}
impl<'a> Control<'a> {
    pub fn new(name: &'a str) -> Self {
        Self {
            name,
            icon: None,
            kind: Kind::Quiet,
            icon_only: false,
            width: None,
            height: 32.,
            trailing: None,
            key: None,
        }
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn end(mut self, icon: Icon) -> Self {
        self.trailing = Some(icon);
        self
    }
    pub fn key(mut self, key: &'a str) -> Self {
        self.key = Some(key);
        self
    }
    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }
    pub fn selected(self, selected: bool) -> Self {
        if selected {
            self.kind(Kind::Selected)
        } else {
            self
        }
    }
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }
    pub fn glyph(icon: Icon, name: &'a str) -> Self {
        Self {
            icon_only: true,
            ..Self::new(name).icon(icon)
        }
    }
}

impl Widget for Control<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let selected = matches!(self.kind, Kind::Selected | Kind::Segment);
        let font = weight(14.);
        let galley = ui.painter().layout_no_wrap(
            if self.icon_only {
                String::new()
            } else {
                self.name.into()
            },
            font,
            Color32::WHITE,
        );
        let pad = if self.height < 30. { 8. } else { 11. };
        let lead = if self.icon.is_some() { 24. } else { 0. };
        let trail = if self.trailing.is_some() {
            20.
        } else if self.key.is_some() {
            55.
        } else {
            0.
        };
        let w = self.width.unwrap_or_else(|| {
            if self.icon_only {
                self.height
            } else {
                galley.size().x.ceil() + pad * 2. + lead + trail
            }
        });
        let (rect, response) = ui.allocate_exact_size(vec2(w, self.height), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), selected, self.name)
        });
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let fg = ui.visuals().text_color();
        let (base, ink) = match self.kind {
            Kind::Quiet => (Color32::TRANSPARENT, fg),
            Kind::Soft => (ui.visuals().widgets.inactive.weak_bg_fill, fg),
            Kind::Field => (ui.visuals().extreme_bg_color, dim(ui)),
            Kind::Primary => (BLUE, Color32::WHITE),
            Kind::Selected => (ui.visuals().selection.bg_fill, accent(ui)),
            Kind::Segment => (surface(ui), accent(ui)),
        };
        let p = ui.painter();
        let active = response.is_pointer_button_down_on();
        let h = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.1);
        let tint = if matches!(self.kind, Kind::Primary) {
            Color32::BLACK
        } else {
            accent(ui)
        };
        let fill = base.blend(tint.gamma_multiply(if active { 0.18 } else { 0.08 * h }));
        let stroke = if response.has_focus() {
            Stroke::new(1.5_f32, accent(ui))
        } else if matches!(self.kind, Kind::Segment | Kind::Field) {
            border(ui)
        } else {
            Stroke::NONE
        };
        p.rect(rect, 7, fill, stroke, StrokeKind::Inside);
        let y = rect.center().y;
        if let Some(icon) = self.icon {
            let x = if self.icon_only {
                rect.center().x
            } else {
                rect.left() + pad + 8.
            };
            icon.paint(
                p,
                pos2(x, y),
                if self.height >= 32. { 18. } else { 16. },
                ink,
            );
        }
        if self.icon_only {
            return response.on_hover_text(self.name);
        }
        let x = rect.left() + pad + lead;
        let right = rect.right() - pad - trail;
        let clipped = galley.size().x > right - x + 1.;
        let start =
            if self.width.is_some() && self.icon.is_none() && self.trailing.is_none() && !clipped {
                rect.center().x - galley.size().x / 2.
            } else {
                x
            };
        let galley = if clipped {
            let mut job = text::LayoutJob::simple_singleline(
                self.name.into(),
                FontId::proportional(14.),
                ink,
            );
            job.wrap = text::TextWrapping::truncate_at_width((right - x).max(1.));
            p.layout_job(job)
        } else {
            galley
        };
        p.galley_with_override_text_color(pos2(start, y - galley.size().y / 2.), galley, ink);
        if let Some(icon) = self.trailing {
            icon.paint(p, pos2(rect.right() - pad - 6., y), 14., ink);
        }
        if let Some(key) = self.key {
            let key_rect = Rect::from_center_size(pos2(rect.right() - 30., y), vec2(46., 21.));
            p.rect(key_rect, 4, surface(ui), border(ui), StrokeKind::Inside);
            p.text(
                key_rect.center(),
                Align2::CENTER_CENTER,
                key,
                weight(11.5),
                dim(ui),
            );
        }
        if clipped {
            response.on_hover_text(self.name)
        } else {
            response
        }
    }
}

pub fn glyph(ui: &mut Ui, icon: Icon, name: &str) -> bool {
    ui.add(Control::glyph(icon, name)).clicked()
}
pub fn action(ui: &mut Ui, icon: Icon, name: &str) -> bool {
    ui.add(Control::new(name).icon(icon).kind(Kind::Soft))
        .clicked()
}
pub fn primary(ui: &mut Ui, icon: Icon, name: &str) -> bool {
    ui.add(Control::new(name).icon(icon).kind(Kind::Primary))
        .clicked()
}
pub fn segments(ui: &mut Ui, items: impl FnOnce(&mut Ui)) {
    Frame::new()
        .inner_margin(3)
        .corner_radius(9)
        .fill(ui.visuals().extreme_bg_color)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.;
                items(ui);
            });
        });
}
pub fn segment(ui: &mut Ui, selected: bool, text: &str) -> bool {
    let k = if selected { Kind::Segment } else { Kind::Quiet };
    ui.add(Control::new(text).kind(k).height(27.)).clicked()
}

pub fn symbol(ui: &mut Ui, icon: Icon, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(18., 18.), Sense::hover());
    icon.paint(ui.painter(), rect.center(), 18., color);
}

pub fn section(ui: &mut Ui, icon: Icon, title: &str) {
    ui.horizontal(|ui| {
        symbol(ui, icon, accent(ui));
        heading(ui, title);
    });
}

pub fn switch(ui: &mut Ui, value: &mut bool, name: &str) -> Response {
    let text = ui.painter().layout_no_wrap(
        name.into(),
        FontId::proportional(14.),
        ui.visuals().text_color(),
    );
    let (rect, mut resp) = ui.allocate_exact_size(vec2(45. + text.size().x, 28.), Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *value, name));
    let t = ui.ctx().animate_bool_with_time(resp.id, *value, 0.12);
    let track = Rect::from_center_size(rect.left_center() + vec2(18., 0.), vec2(35., 20.));
    let stroke = if resp.has_focus() {
        Stroke::new(1.5_f32, accent(ui))
    } else {
        Stroke::NONE
    };
    let p = ui.painter();
    p.rect(
        track,
        10,
        if *value { BLUE } else { GRAY },
        stroke,
        StrokeKind::Outside,
    );
    p.circle_filled(
        track.left_center() + vec2(10. + 15. * t, 0.),
        if resp.hovered() { 8. } else { 7. },
        Color32::WHITE,
    );
    p.galley(
        rect.left_center() + vec2(45., -text.size().y / 2.),
        text,
        Color32::WHITE,
    );
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Give clipboard actions local feedback without replacing unrelated status messages.
pub fn copy_button(ui: &mut Ui, title: &str) -> bool {
    let id = ui.next_auto_id().with("copied");
    let now = ui.input(|i| i.time);
    let copied = ui
        .data(|d| d.get_temp::<f64>(id))
        .is_some_and(|end| now < end);
    let hit = ui
        .add(
            Control::glyph(if copied { Icon::Check } else { Icon::Copy }, title)
                .height(26.)
                .selected(copied),
        )
        .clicked();
    if hit {
        ui.data_mut(|d| d.insert_temp(id, now + 1.4));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(1450));
    }
    hit
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_label_and_track_share_one_target() {
        let ctx = Context::default();
        let mut value = false;
        let mut frame = |events| {
            let mut rect = Rect::NOTHING;
            let mut changed = false;
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let resp = switch(ui, &mut value, "Notifications");
                        rect = resp.rect;
                        changed = resp.changed();
                    });
                },
            );
            (rect, changed, value)
        };
        let (rect, _, _) = frame(vec![]);
        for (pos, expected) in [
            (rect.right_center() - vec2(6., 0.), true),
            (rect.left_center() + vec2(10., 0.), false),
        ] {
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            assert!(!frame(vec![Event::PointerMoved(pos), click(true)]).1);
            let (_, changed, after) = frame(vec![click(false)]);
            assert!(changed);
            assert_eq!(after, expected);
        }
    }
}
