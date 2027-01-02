mod models;
mod overview;
mod reports;
use crate::{
    charts::{self, Metric},
    style::*,
    Board, Message,
};
use chrono::{NaiveDate, Utc};
use eframe::egui::*;
use statusboard_application::{Analysis, Filter, Range};
use statusboard_domain::{settings::LayoutScheme, AgentId, LiveSessionState, TelemetrySnapshot};
use statusboard_pricing::parse_model_identity;
use statusboard_scanner::{self as scanner, DeepInsightsReport};
use std::sync::Arc;

#[derive(Default, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Overview,
    Trends,
    Models,
    Sessions,
    Insights,
}
impl Page {
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Trends,
        Self::Models,
        Self::Sessions,
        Self::Insights,
    ];
    pub fn icon(self) -> Icon {
        match self {
            Self::Overview => Icon::Overview,
            Self::Trends => Icon::Trends,
            Self::Models => Icon::Models,
            Self::Sessions => Icon::Sessions,
            Self::Insights => Icon::Insights,
        }
    }
    pub fn title(self, l: Lang) -> &'static str {
        match self {
            Self::Overview => l.t("概览", "Overview"),
            Self::Trends => l.t("趋势", "Trends"),
            Self::Models => l.t("模型", "Models"),
            Self::Sessions => l.t("会话", "Sessions"),
            Self::Insights => l.t("洞察", "Insights"),
        }
    }
}

#[derive(Default)]
pub struct Workspace {
    pub page: Page,
    pub filter: Filter,
    cached: Option<(Filter, NaiveDate)>,
    data: Arc<Analysis>,
    metric: Metric,
    dates: crate::calendar::Calendar,
    model: String,
    pub query: String,
    pub state: Option<LiveSessionState>,
    pub list: statusboard_application::SessionList,
    insights: Option<DeepInsightsReport>,
}
impl Workspace {
    pub fn invalidate(&mut self) {
        self.cached = None;
        self.insights = None;
    }
}

impl Board {
    fn refresh_analysis(&mut self, snap: &TelemetrySnapshot, today: chrono::NaiveDate) {
        let key = (self.work.filter.clone(), today);
        if self.work.cached.as_ref() != Some(&key) {
            self.work.data = Arc::new(self.work.filter.analyze(snap, &self.catalog, today));
            self.work.cached = Some(key);
            self.work.insights = None;
            self.work.list.invalidate();
        }
    }

    pub fn no_results(&mut self, ui: &mut Ui, icon: Icon, title: &str) {
        let l = self.lang;
        let no_sources = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.sessions.is_empty() && s.daily_series.is_empty());
        let help = if no_sources {
            l.t(
                "请检查本机日志目录，或在完成首次对话后刷新。",
                "Check your log folders or refresh after your first conversation.",
            )
        } else {
            l.t(
                "试试其他时间范围、来源或关键词。",
                "Try a different time range, source or keyword.",
            )
        };
        empty(ui, icon, title, help);
        ui.vertical_centered(|ui| {
            if no_sources {
                if primary(ui, Icon::Sources, l.t("设置数据来源", "Set up sources")) {
                    self.configure_sources();
                }
                if action(ui, Icon::Refresh, l.t("重新扫描", "Scan again")) {
                    self.runtime.refresh();
                }
            } else if primary(ui, Icon::Filter, l.t("清除筛选", "Clear filters")) {
                self.work.filter = Filter {
                    range: Range::All,
                    ..Default::default()
                };
                self.work.query.clear();
                self.work.state = None;
                self.work.list.reset();
            }
        });
    }
    fn navigation(&mut self, ui: &mut Ui, rail: bool) {
        let compact = !rail && ui.available_width() < 710.;
        for page in Page::ALL {
            let name = page.title(self.lang);
            let mut btn = if compact {
                Control::glyph(page.icon(), name)
            } else {
                Control::new(name).icon(page.icon())
            };
            if rail {
                btn = btn.width(ui.available_width()).height(36.);
            }
            if ui.add(btn.selected(self.work.page == page)).clicked() {
                self.work.page = page;
            }
        }
    }
    fn dates(&mut self, ui: &mut Ui) {
        let l = self.lang;
        let f = &mut self.work.filter;
        segments(ui, |ui| {
            for (r, name) in [
                (Range::Today, l.t("今日", "Today")),
                (Range::Days(7), "7D"),
                (Range::Days(30), "30D"),
                (Range::Days(90), "90D"),
                (Range::All, l.t("全部", "All")),
            ] {
                if segment(ui, f.range == r, name) {
                    f.range = r;
                }
            }
        });
        let text = if let Range::Custom(a, b) = f.range {
            format!("{a} – {b}")
        } else {
            l.t("自定义", "Custom").into()
        };
        let calendar = ui.add(
            Control::new(&text)
                .icon(Icon::Calendar)
                .end(Icon::Down)
                .selected(matches!(f.range, Range::Custom(..))),
        );
        Popup::menu(&calendar)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.work.dates.show(ui, l, &mut f.range));
    }
    fn sources(&mut self, ui: &mut Ui) {
        let f = &mut self.work.filter;
        ui.horizontal(|ui| {
            label(ui, self.lang.t("数据来源", "Sources"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(Control::new(self.lang.t("全选", "Select all")).height(26.))
                    .clicked()
                {
                    f.agents = AgentId::ALL.into();
                }
            });
        });
        for id in AgentId::ALL {
            let checked = f.agents.contains(&id);
            let name = id.display_name();
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 30.), Sense::click());
            resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, checked, name));
            let ink = if checked {
                ui.visuals().text_color()
            } else {
                dim(ui)
            };
            let p = ui.painter();
            if resp.hovered() || resp.has_focus() {
                p.rect_filled(rect, 7, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            Icon::Agent(id).paint(
                p,
                rect.left_center() + vec2(10., 0.),
                18.,
                if checked { agent_color(id) } else { dim(ui) },
            );
            p.text(
                rect.left_center() + vec2(25., 0.),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(13.5),
                ink,
            );
            if checked {
                Icon::Check.paint(p, rect.right_center() - vec2(12., 0.), 16., accent(ui));
            }
            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                if !checked {
                    f.agents.insert(id);
                } else if f.agents.len() > 1 {
                    f.agents.remove(&id);
                }
            }
        }
    }
    pub fn workspace(&mut self, ctx: &Context) {
        let l = self.lang;
        let scheme = self.settings.scheme;
        let top = scheme == LayoutScheme::B;
        let split = scheme == LayoutScheme::C;
        let panel = Frame::new()
            .fill(ctx.style().visuals.window_fill)
            .inner_margin(Margin::symmetric(14, 8));
        TopBottomPanel::top("title").frame(panel).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                let (brand, _) = ui.allocate_exact_size(vec2(30., 34.), Sense::hover());
                let p = ui.painter();
                p.rect_filled(
                    Rect::from_center_size(brand.center(), Vec2::splat(29.)),
                    8,
                    Color32::from_rgb(32, 37, 62),
                );
                for (i, (h, color)) in [
                    (8., AMBER),
                    (13., GREEN),
                    (18., Color32::from_rgb(144, 147, 255)),
                ]
                .into_iter()
                .enumerate()
                {
                    let pos = brand.center() + vec2(i as f32 * 6. - 6., 9. - h / 2.);
                    p.rect_filled(Rect::from_center_size(pos, vec2(4., h)), 1, color);
                }
                ui.add_space(4.);
                ui.label(RichText::new("Statusboard").font(weight(19.)));
                ui.add_space(13.);
                ui.separator();
                ui.add_space(9.);
                if top || split {
                    self.navigation(ui, false);
                } else {
                    symbol(ui, self.work.page.icon(), accent(ui));
                    heading(ui, self.work.page.title(l));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if glyph(
                        ui,
                        Icon::Settings,
                        l.t("设置  Ctrl + ,", "Settings  Ctrl + ,"),
                    ) {
                        self.configure();
                    }
                    if glyph(ui, Icon::Refresh, l.t("刷新  F5", "Refresh  F5")) {
                        self.runtime.refresh();
                    }
                    ui.add_space(4.);
                    let button = if ui.available_width() > 200. {
                        Control::new(l.t("搜索", "Search"))
                            .icon(Icon::Search)
                            .kind(Kind::Field)
                            .key("Ctrl K")
                            .width(184.)
                    } else {
                        Control::glyph(Icon::Search, l.t("搜索  Ctrl + K", "Search  Ctrl + K"))
                    };
                    if ui.add(button).clicked() {
                        self.begin_search(false);
                    }
                });
            });
        });
        TopBottomPanel::bottom("status")
            .frame(panel.inner_margin(Margin::symmetric(14, 3)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    dot(
                        ui,
                        if self.scanning || self.snapshot.is_none() {
                            AMBER
                        } else {
                            GREEN
                        },
                    );
                    if !self.notice.is_empty() {
                        if glyph(ui, Icon::Close, l.t("关闭", "Dismiss")) {
                            self.notice.clear();
                        }
                        line(ui, &self.notice).on_hover_text(&self.notice);
                        return;
                    }
                    if self.scanning {
                        label(ui, l.t("扫描中", "Scanning"));
                    } else if let Some(s) = &self.snapshot {
                        label(
                            ui,
                            format!(
                                "{}   ·   {} ms   ·   {} {}",
                                local_time(&s.generated_at, "%Y-%m-%d %H:%M:%S"),
                                s.scan_duration_ms,
                                s.sessions.len(),
                                l.t("条会话", "sessions")
                            ),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                Control::new(l.t("速览", "Quick peek"))
                                    .icon(Icon::Peek)
                                    .height(26.),
                            )
                            .clicked()
                        {
                            self.tx.send(Message::Peek(None));
                        }
                        label(
                            ui,
                            format!(
                                "{} {}    {} {}",
                                self.live.running_count,
                                l.t("运行中", "running"),
                                self.live.waiting_count,
                                l.t("等待中", "waiting")
                            ),
                        );
                    });
                });
            });
        let Some(snap) = self.snapshot.clone() else {
            CentralPanel::default().show(ctx, |ui| {
                if self.scanning {
                    empty(
                        ui,
                        Icon::Activity,
                        l.t("正在读取本地记录", "Reading local activity"),
                        l.t(
                            "首次读取可能需要一些时间",
                            "The first scan may take a moment",
                        ),
                    );
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                    });
                } else {
                    empty(
                        ui,
                        Icon::Alert,
                        l.t("读取失败", "Scan failed"),
                        l.t(
                            "检查日志路径和读取权限后重试",
                            "Check log locations and read permissions before retrying",
                        ),
                    );
                    ui.vertical_centered(|ui| {
                        if primary(ui, Icon::Refresh, l.t("重试", "Retry")) {
                            self.runtime.refresh();
                        }
                        if action(ui, Icon::Sources, l.t("数据来源", "Sources")) {
                            self.configure_sources();
                        }
                    });
                }
            });
            return;
        };
        let today = Utc::now().date_naive();
        self.refresh_analysis(&snap, today);
        if !top {
            SidePanel::left("rail")
                .default_width(if split { 210. } else { 196. })
                .width_range(192. ..=265.)
                .frame(panel.inner_margin(12))
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.;
                    if !split {
                        ui.add_space(4.);
                        self.navigation(ui, true);
                        ui.add_space(14.);
                        ui.separator();
                    }
                    self.sources(ui);
                    if split {
                        ui.separator();
                        label(ui, l.t("项目", "Projects"));
                        if ui
                            .add(
                                Control::new(l.t("全部项目", "All projects"))
                                    .icon(Icon::Folder)
                                    .width(ui.available_width())
                                    .selected(self.work.filter.project.is_none()),
                            )
                            .clicked()
                        {
                            self.work.filter.project = None;
                        }
                        ScrollArea::vertical().show(ui, |ui| {
                            for (project, n) in &self.work.data.projects {
                                let selected = self.work.filter.project.as_ref() == Some(project);
                                let button = Control::new(&self.work.data.project_labels[project])
                                    .icon(Icon::Folder)
                                    .selected(selected)
                                    .height(29.);
                                let row = ui
                                    .add(button.width(ui.available_width() - 32.))
                                    .on_hover_text(project);
                                ui.painter().text(
                                    row.rect.right_center() + vec2(26., 0.),
                                    Align2::RIGHT_CENTER,
                                    n,
                                    weight(12.),
                                    dim(ui),
                                );
                                if row.clicked() {
                                    self.work.filter.project = Some(project.clone());
                                }
                            }
                        });
                    }
                });
        }
        TopBottomPanel::top("filters")
            .frame(panel.inner_margin(Margin::symmetric(14, 6)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if top {
                        let text = format!(
                            "{}  {} / {}",
                            l.t("来源", "Sources"),
                            self.work.filter.agents.len(),
                            AgentId::ALL.len()
                        );
                        let sources =
                            ui.add(Control::new(&text).icon(Icon::Sources).end(Icon::Down));
                        Popup::menu(&sources)
                            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| {
                                ui.set_width(205.);
                                self.sources(ui);
                            });
                        ui.separator();
                    }
                    self.dates(ui);
                    label(ui, "UTC");
                    if let Some(project) = &self.work.filter.project {
                        let name = self
                            .work
                            .data
                            .project_labels
                            .get(project)
                            .unwrap_or(project);
                        let clear = Control::new(name)
                            .icon(Icon::Folder)
                            .width(140.)
                            .end(Icon::Close)
                            .selected(true);
                        if ui.add(clear).clicked() {
                            self.work.filter.project = None;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let name = l.t("导出", "Export");
                        let export = ui.add(if ui.available_width() < 108. {
                            Control::glyph(Icon::Export, name)
                        } else {
                            Control::new(name).icon(Icon::Export).end(Icon::Down)
                        });
                        Popup::menu(&export).show(|ui| {
                            for ext in ["CSV", "Markdown"] {
                                if ui.button(ext).clicked() {
                                    self.export(ext == "CSV");
                                    ui.close();
                                }
                            }
                        });
                    });
                });
            });
        if self
            .work
            .cached
            .as_ref()
            .is_none_or(|(filter, _)| filter != &self.work.filter)
        {
            self.refresh_analysis(&snap, today);
            if split {
                // The project rail precedes the filters in panel order.
                ctx.request_discard("refresh project rail after filter change");
            }
        }
        let data = self.work.data.clone();
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(ctx.style().visuals.panel_fill)
                    .inner_margin(17),
            )
            .show(ctx, |ui| {
                let page = self.work.page;
                if data.sessions.is_empty()
                    && data.current.agents.is_empty()
                    && page != Page::Sessions
                    && (page != Page::Trends
                        || data.previous.as_ref().is_none_or(|p| p.agents.is_empty()))
                {
                    self.no_results(ui, page.icon(), l.t("暂无活动记录", "No activity found"));
                    return;
                }
                if self.work.page == Page::Sessions {
                    self.sessions(ui, &snap, &data, split);
                    return;
                }
                ScrollArea::vertical()
                    .id_salt(self.work.page)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(11., 10.);
                        if self.work.filter.project.is_some() {
                            label(
                                ui,
                                l.t(
                                    "按 UTC 日汇总，缺少明细的记录按最后活跃日归集",
                                    "UTC days · aggregate-only records use the last active day",
                                ),
                            );
                        }
                        if data.current.total.unpriced
                            && !matches!(self.work.page, Page::Overview | Page::Trends)
                        {
                            ui.horizontal(|ui| {
                                symbol(ui, Icon::Alert, dim(ui));
                                label(
                                    ui,
                                    format!(
                                        "{} {}   ·   {}",
                                        l.t("已定价部分", "Priced subtotal"),
                                        money(
                                            Some(data.current.total.cost.to_usd()),
                                            self.settings.approx_usd_prefix
                                        ),
                                        l.t(
                                            "部分模型缺价，完整费用未知",
                                            "Some rates missing. Total unavailable."
                                        )
                                    ),
                                );
                            });
                        }
                        match self.work.page {
                            Page::Overview => self.overview(ui, &data, &snap, today),
                            Page::Trends => self.trends(ui, &data),
                            Page::Models => self.models(ui, &data, &snap),
                            Page::Insights => self.insights(ui, &snap),
                            Page::Sessions => {}
                        }
                    });
            });
    }
}
