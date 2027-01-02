mod brands;
mod controls;
pub mod fonts;
mod icons;
pub use controls::*;
use eframe::egui::*;
pub use icons::Icon;
use statusboard_domain::{AgentId, LiveSessionState, ThemePreference};

#[derive(Clone, Copy)]
pub struct Lang(pub bool);
impl Lang {
    pub fn t<'a>(self, cn: &'a str, en: &'a str) -> &'a str {
        if self.0 {
            cn
        } else {
            en
        }
    }
    pub fn state(self, state: LiveSessionState) -> (&'static str, Color32) {
        match state {
            LiveSessionState::Running => (self.t("运行中", "Running"), GREEN),
            LiveSessionState::Waiting => (self.t("等待中", "Waiting"), AMBER),
            LiveSessionState::Idle => (self.t("空闲", "Idle"), GRAY),
        }
    }
}

pub const GREEN: Color32 = Color32::from_rgb(18, 164, 130);
pub const AMBER: Color32 = Color32::from_rgb(215, 144, 46);
pub const GRAY: Color32 = Color32::from_rgb(137, 148, 164);
pub const BLUE: Color32 = Color32::from_rgb(78, 91, 224);
pub const VIOLET: Color32 = Color32::from_rgb(142, 111, 226);
pub fn agent_color(id: AgentId) -> Color32 {
    Color32::from_hex(id.accent_color()).unwrap_or(BLUE)
}
pub fn accent(ui: &Ui) -> Color32 {
    ui.visuals().hyperlink_color
}
pub fn dim(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}
pub fn surface(ui: &Ui) -> Color32 {
    ui.visuals().window_fill
}
pub fn border(ui: &Ui) -> Stroke {
    ui.visuals().widgets.noninteractive.bg_stroke
}
pub fn group(ui: &Ui) -> Frame {
    Frame::new()
        .fill(surface(ui))
        .stroke(border(ui))
        .corner_radius(13)
        .inner_margin(17)
}
pub fn setup(
    ctx: &Context,
    choice: Option<&statusboard_domain::settings::SystemFont>,
) -> (bool, bool) {
    let mut fonts = FontDefinitions::default();
    let dir = std::path::PathBuf::from(
        std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()),
    )
    .join("Fonts");
    let mut semibold = fonts.families[&FontFamily::Proportional].clone();
    for (file, name) in [("segoeui.ttf", "Segoe"), ("seguisb.ttf", "Semibold")] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts
                .font_data
                .insert(name.into(), FontData::from_owned(bytes).into());
            if name == "Segoe" {
                fonts
                    .families
                    .get_mut(&FontFamily::Proportional)
                    .unwrap()
                    .insert(0, name.into());
            } else {
                semibold.insert(0, name.into());
            }
        }
    }
    fonts.families.insert(weight(14.).family, semibold);
    let (chinese, available) = fonts::initialize(&mut fonts, choice);
    ctx.set_fonts(fonts);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            let dark = theme == Theme::Dark;
            let c = |light: u32, night: u32| {
                let rgb = if dark { night } else { light };
                Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
            };
            let v = &mut style.visuals;
            v.panel_fill = c(0xf4f6fa, 0x101219);
            v.window_fill = c(0xffffff, 0x1a1d26);
            v.extreme_bg_color = c(0xeff2f7, 0x10131b);
            v.hyperlink_color = c(0x404fc9, 0xa5b1ff);
            v.selection.bg_fill = c(0xe9edff, 0x303858);
            v.selection.stroke = Stroke::new(1_f32, v.hyperlink_color);
            v.widgets.noninteractive.fg_stroke.color = c(0x192037, 0xe7ebf5);
            v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, c(0xe2e6ef, 0x2d3343));
            v.window_stroke = v.widgets.noninteractive.bg_stroke;
            v.menu_corner_radius = 11.into();
            v.window_corner_radius = 15.into();
            v.interact_cursor = Some(CursorIcon::PointingHand);
            v.text_edit_bg_color = Some(v.extreme_bg_color);
            v.weak_text_color = Some(c(0x606d85, 0x9faac0));
            let w = &mut v.widgets;
            for (widget, fill, fg) in [
                (
                    &mut w.inactive,
                    c(0xeff2f8, 0x282e3c),
                    c(0x33405b, 0xdce2ef),
                ),
                (&mut w.hovered, c(0xe6ebfb, 0x333b54), v.hyperlink_color),
                (&mut w.active, c(0xdbe3ff, 0x414c73), v.hyperlink_color),
                (&mut w.open, v.selection.bg_fill, v.hyperlink_color),
            ] {
                widget.weak_bg_fill = fill;
                widget.bg_fill = fill;
                widget.fg_stroke = Stroke::new(1.5_f32, fg);
                widget.bg_stroke = Stroke::NONE;
                widget.corner_radius = 7.into();
                widget.expansion = 0.;
            }
            w.active.bg_stroke = Stroke::new(1_f32, v.hyperlink_color);
            style.spacing.item_spacing = vec2(8., 6.);
            style.spacing.button_padding = vec2(11., 5.);
            style.spacing.interact_size.y = 29.;
            style.spacing.menu_margin = Margin::same(9);
            style.spacing.window_margin = Margin::same(18);
            style.animation_time = 0.12;
            for (ty, size) in [
                (TextStyle::Body, 14.),
                (TextStyle::Small, 12.),
                (TextStyle::Button, 14.),
                (TextStyle::Heading, 20.),
            ] {
                let font = if ty == TextStyle::Heading {
                    weight(size)
                } else {
                    FontId::proportional(size)
                };
                style.text_styles.insert(ty, font);
            }
        });
    }
    (chinese, available)
}

pub fn theme(ctx: &Context, pref: ThemePreference) {
    ctx.set_theme(match pref {
        ThemePreference::System => eframe::egui::ThemePreference::System,
        ThemePreference::Light => eframe::egui::ThemePreference::Light,
        ThemePreference::Dark => eframe::egui::ThemePreference::Dark,
    });
}

pub fn num(n: u64) -> String {
    for (size, suffix) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")] {
        if n >= size {
            return format!("{:.2}{}", n as f64 / size as f64, suffix);
        }
    }
    n.to_string()
}
pub fn money(usd: Option<f64>, approx: bool) -> String {
    usd.map_or_else(
        || "—".into(),
        |x| format!("{}${x:.2}", if approx { "≈" } else { "" }),
    )
}
pub fn duration(s: u64) -> String {
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else {
        format!("{}h {:02}m", s / 3600, s / 60 % 60)
    }
}
pub fn short(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.into(),
    }
}
pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(9., 16.), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.7, color);
}
pub fn bar(ui: &mut Ui, frac: f32, color: Color32) {
    let (mut r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.), Sense::hover());
    ui.painter()
        .rect_filled(r, 3, ui.visuals().extreme_bg_color);
    r.max.x = r.left() + r.width() * frac.clamp(0., 1.);
    ui.painter().rect_filled(r, 3, color);
}
pub fn weight(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Semibold".into()))
}
pub fn heading(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).font(weight(16.)));
}
pub fn label(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(13.).color(dim(ui)));
}
pub fn line(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    ui.add(Label::new(text).truncate())
}
pub fn clipped_text(p: &Painter, left: Pos2, width: f32, text: &str, font: FontId, color: Color32) {
    let mut job = text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = text::TextWrapping::truncate_at_width(width.max(1.));
    let text = p.layout_job(job);
    p.galley(left - vec2(0., text.size().y / 2.), text, color);
}

pub fn local_time(raw: &str, fmt: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&chrono::Local).format(fmt).to_string())
        .unwrap_or_else(|_| "—".into())
}

pub fn empty(ui: &mut Ui, icon: Icon, title: &str, help: &str) {
    ui.add_space(42.);
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(58.), Sense::hover());
        let p = ui.painter();
        p.circle_filled(r.center(), 29., ui.visuals().selection.bg_fill);
        icon.paint(p, r.center(), 27., accent(ui));
        ui.add_space(6.);
        ui.label(RichText::new(title).font(weight(19.)));
        label(ui, help);
        ui.add_space(9.);
    });
}

pub fn tool_name(raw: &str, l: Lang) -> &str {
    match raw {
        "exec" | "exec_command" | "shell" | "shell_command" | "Bash" => {
            l.t("执行命令", "Run command")
        }
        "apply_patch" => l.t("应用补丁", "Apply patch"),
        "write_stdin" => l.t("终端交互", "Terminal input"),
        "Read" | "read_file" => l.t("读取文件", "Read file"),
        "Edit" | "edit_file" => l.t("编辑文件", "Edit file"),
        "Write" | "write_file" => l.t("写入文件", "Write file"),
        "Glob" => l.t("查找文件", "Find files"),
        "Grep" => l.t("搜索内容", "Search text"),
        "update_plan" => l.t("更新计划", "Update plan"),
        "view_image" => l.t("查看图片", "View image"),
        _ => raw,
    }
}
