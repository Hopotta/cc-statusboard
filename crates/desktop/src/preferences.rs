use crate::{actions, platform, style::*, Board, Message};
use chrono::Utc;
use eframe::egui::*;
use statusboard_domain::{
    settings::LayoutScheme, AgentId, AppSettings, CloseBehavior, ModelRateCard, PricingStatus,
    RefreshMode, ThemePreference as ThemeMode,
};
use statusboard_pricing::{parse_model_identity, PricingCatalog};
use std::collections::BTreeMap;
type Overrides = BTreeMap<String, ModelRateCard>;
use statusboard_scanner::build_redacted_diagnostics;

type Dialog = Option<std::sync::mpsc::Receiver<(AgentId, std::path::PathBuf)>>;

fn launch(
    ctx: &Context,
    dialog: &mut Dialog,
    task: impl FnOnce() -> Option<(AgentId, std::path::PathBuf)> + Send + 'static,
) {
    let ctx = ctx.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    *dialog = Some(rx);
    std::thread::spawn(move || {
        if let Some(result) = task() {
            let _ = tx.send(result);
        }
        drop(tx);
        ctx.request_repaint();
    });
}

pub struct Preferences {
    draft: AppSettings,
    dialog: Dialog,
    tab: usize,
    error: String,
    model: String,
    rate: Option<ModelRateCard>,
    overrides: Overrides,
    tools: actions::LocalToolsStatus,
}
impl Preferences {
    pub(crate) fn set_error(&mut self, error: String) {
        self.error = error;
    }
}
impl Board {
    pub fn configure(&mut self) {
        self.preferences = Some(Preferences {
            draft: self.settings.clone(),
            dialog: None,
            tab: 0,
            error: String::new(),
            model: String::new(),
            rate: None,
            overrides: self.catalog.user_overrides().clone(),
            tools: actions::detect_local_tools(),
        });
    }
    pub fn configure_sources(&mut self) {
        self.configure();
        if let Some(p) = &mut self.preferences {
            p.tab = 1;
        }
    }
    pub fn edit_rate(&mut self, name: &str) {
        self.configure();
        let rate = Self::rate(&self.catalog, name);
        if let Some(p) = &mut self.preferences {
            p.tab = 3;
            p.model = name.into();
            p.rate = Some(rate);
        }
    }
    fn rate(catalog: &PricingCatalog, name: &str) -> ModelRateCard {
        let model_id = parse_model_identity(name).base_model;
        if let Some(card) = catalog.resolve(name) {
            return ModelRateCard {
                model_id,
                ..card.clone()
            };
        }
        ModelRateCard {
            model_id,
            vendor: "Local".into(),
            input_per_m: 0.,
            output_per_m: 0.,
            cache_read_per_m: 0.,
            cache_write_per_m: 0.,
            reasoning_per_m: None,
            cache_write_1h_per_m: None,
            long_context_threshold: None,
            long_context_input_multiplier: None,
            long_context_output_multiplier: None,
            status: PricingStatus::UserOverride,
            effective_from: Utc::now().date_naive().to_string(),
            discount_multiplier: None,
        }
    }
    fn save(
        &mut self,
        ctx: &Context,
        next: AppSettings,
        overrides: &Overrides,
    ) -> Result<(), String> {
        let fonts = if next.main_font != self.settings.main_font {
            Some(
                fonts::changed(ctx, next.main_font.as_deref()).ok_or_else(|| {
                    self.lang
                        .t(
                            "此字体已不可用，请重新选择",
                            "Font unavailable. Choose another family.",
                        )
                        .to_owned()
                })?,
            )
        } else {
            None
        };
        self.shell.bind(&next)?;
        let startup = next.autostart != self.settings.autostart;
        if startup {
            if let Err(e) = platform::autostart(next.autostart) {
                let _ = self.shell.bind(&self.settings);
                return Err(e);
            }
        }
        let rates_changed = overrides != self.catalog.user_overrides();
        let persist = || -> std::io::Result<()> {
            if rates_changed {
                self.store.save_pricing_overrides(overrides)?;
            }
            if let Err(error) = self.store.save_settings(&next) {
                if rates_changed {
                    let _ = self
                        .store
                        .save_pricing_overrides(self.catalog.user_overrides());
                }
                return Err(error);
            }
            Ok(())
        };
        if let Err(e) = persist() {
            if startup {
                let _ = platform::autostart(self.settings.autostart);
            }
            let _ = self.shell.bind(&self.settings);
            return Err(e.to_string());
        }
        if rates_changed {
            let mut catalog = (*self.catalog).clone();
            catalog.set_user_overrides(overrides.clone());
            self.set_catalog(catalog);
        }
        self.lang = Lang(next.locale.starts_with("zh"));
        self.shell.menu(self.lang.0);
        self.shell
            .update(&self.live, self.lang.0, next.approx_usd_prefix);
        self.runtime.settings(next.clone());
        theme(ctx, next.theme);
        if let Some(fonts) = fonts {
            ctx.set_fonts(fonts);
            if let Some(reader) = &mut self.reader {
                reader.invalidate_layout();
            }
        }
        self.settings = next;
        self.notice.clear();
        Ok(())
    }
    pub fn preferences_window(&mut self, ctx: &Context) {
        let Some(mut p) = self.preferences.take() else {
            return;
        };
        let l = self.lang;
        if let Some(rx) = p.dialog.take() {
            match rx.try_recv() {
                Ok((id, path)) => {
                    p.draft.custom_paths.insert(id, path.display().to_string());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => p.dialog = Some(rx),
                Err(_) => {}
            }
        }
        let mut close = false;
        let modal = Modal::new(Id::new("preferences"))
            .frame(Frame::window(&ctx.style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.set_width(752.);
                ui.horizontal(|ui| {
                    section(ui, Icon::Settings, l.t("设置", "Settings"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if glyph(ui, Icon::Close, l.t("关闭  Esc", "Close  Esc")) {
                            close = true;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    for (i, title) in [
                        l.t("外观与系统", "Desktop"),
                        l.t("数据来源", "Sources"),
                        l.t("提醒", "Alerts"),
                        l.t("价格", "Prices"),
                        l.t("诊断与关于", "Diagnostics"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let icon = [
                            Icon::Display,
                            Icon::Sources,
                            Icon::Bell,
                            Icon::Spend,
                            Icon::Activity,
                        ][i];
                        if ui
                            .add(Control::new(title).icon(icon).selected(p.tab == i))
                            .clicked()
                        {
                            p.tab = i;
                            p.error.clear();
                        }
                    }
                });
                ui.separator();
                ScrollArea::vertical()
                    .id_salt(p.tab)
                    .auto_shrink([false,false])
                    .max_height(385.)
                    .min_scrolled_height(325.)
                    .show(ui, |ui| {
                        ui.set_min_height(365.);
                        ui.spacing_mut().item_spacing.y = 10.;
                        let d = &mut p.draft;
                        match p.tab {
                            0 => {
                                layout_picker(ui, &mut d.scheme, l);
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [88., 28.],
                                        Label::new(l.t("主题", "Theme")).halign(Align::LEFT),
                                    );
                                    ui.selectable_value(
                                        &mut d.theme,
                                        ThemeMode::System,
                                        l.t("跟随系统", "System"),
                                    );
                                    ui.selectable_value(
                                        &mut d.theme,
                                        ThemeMode::Light,
                                        l.t("浅色", "Light"),
                                    );
                                    ui.selectable_value(
                                        &mut d.theme,
                                        ThemeMode::Dark,
                                        l.t("深色", "Dark"),
                                    );
                                    ui.separator();
                                    ui.selectable_value(&mut d.locale, "zh-CN".into(), "简体中文");
                                    ui.selectable_value(&mut d.locale, "en".into(), "English");
                                });
                                self.fonts.show(ui, &mut d.main_font, l);
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [88., 28.],
                                        Label::new(l.t("关闭窗口时", "On close"))
                                            .halign(Align::LEFT),
                                    );
                                    ui.selectable_value(
                                        &mut d.close_behavior,
                                        CloseBehavior::Tray,
                                        l.t("隐藏到托盘", "Hide to tray"),
                                    );
                                    ui.selectable_value(
                                        &mut d.close_behavior,
                                        CloseBehavior::Quit,
                                        l.t("退出", "Quit"),
                                    );
                                });
                                switch(
                                    ui,
                                    &mut d.autostart,
                                    l.t("登录时启动", "Launch at sign-in"),
                                );
                                ui.horizontal(|ui| {
                                    switch(
                                        ui,
                                        &mut d.global_shortcut_enabled,
                                        l.t("全局速览快捷键", "Quick peek hotkey"),
                                    );
                                    ui.add_enabled(
                                        d.global_shortcut_enabled,
                                        TextEdit::singleline(&mut d.global_shortcut)
                                            .margin(Margin::symmetric(9, 5)),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [88., 28.],
                                        Label::new(l.t("编辑器", "Editor")).halign(Align::LEFT),
                                    );
                                    for (name, title) in [
                                        ("auto", l.t("自动", "Auto")),
                                        ("vscode", "VS Code"),
                                        ("cursor", "Cursor"),
                                        ("antigravity", "Antigravity"),
                                        ("explorer", l.t("文件资源管理器", "Explorer")),
                                    ] {
                                        ui.selectable_value(
                                            &mut d.preferred_editor,
                                            name.into(),
                                            title,
                                        );
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [88., 28.],
                                        Label::new(l.t("终端", "Terminal")).halign(Align::LEFT),
                                    );
                                    for (name, title) in [
                                        ("auto", l.t("自动", "Auto")),
                                        ("wt", "Windows Terminal"),
                                        ("pwsh", "PowerShell 7"),
                                        ("powershell", "Windows PowerShell"),
                                    ] {
                                        ui.selectable_value(
                                            &mut d.preferred_terminal,
                                            name.into(),
                                            title,
                                        );
                                    }
                                });
                            }
                            1 => {
                                ui.horizontal(|ui| {
                                    ui.selectable_value(
                                        &mut d.mode,
                                        RefreshMode::Smart,
                                        l.t("智能", "Smart"),
                                    );
                                    ui.selectable_value(
                                        &mut d.mode,
                                        RefreshMode::Poll,
                                        l.t("定时", "Poll"),
                                    );
                                    ui.selectable_value(
                                        &mut d.mode,
                                        RefreshMode::Manual,
                                        l.t("手动", "Manual"),
                                    );
                                    ui.add(
                                        DragValue::new(&mut d.interval_seconds)
                                            .range(2..=3600)
                                            .suffix(" s"),
                                    );
                                    switch(
                                        ui,
                                        &mut d.tray_eco_mode,
                                        l.t("托盘节能", "Tray eco mode"),
                                    );
                                });
                                label(ui,l.t("留空自动检测。仅从所选目录读取记录。","Leave blank to detect automatically. Sources are read-only."));
                                for id in AgentId::ALL{
                                    let path=d.custom_paths.entry(id).or_default();
                                    let detected=self.snapshot.as_ref().and_then(|s|s.agents.iter().find(|a|a.id==id)).map_or("",|a|a.detected_path.as_str());
                                    source_path(ui,id,path,detected,l,&mut p.dialog,self.exporting_diagnostics);
                                }
                            }
                            2 => {
                                switch(
                                    ui,
                                    &mut d.notifications_enabled,
                                    l.t("桌面通知", "Desktop notifications"),
                                );
                                ui.horizontal(|ui| {
                                    switch(
                                        ui,
                                        &mut d.notify_task_complete,
                                        l.t("长任务完成", "Task complete"),
                                    );
                                    ui.add(
                                        DragValue::new(&mut d.task_complete_min_secs)
                                            .range(1..=86400)
                                            .suffix(" s"),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    let mut enabled = d.daily_budget_usd.is_some();
                                    if switch(ui, &mut enabled, l.t("每日预算", "Daily budget"))
                                        .changed()
                                    {
                                        d.daily_budget_usd = enabled.then_some(10.);
                                    }
                                    if let Some(v) = &mut d.daily_budget_usd {
                                        ui.add(DragValue::new(v).range(0.01..=1e6).prefix("$"));
                                    }
                                });
                                ui.horizontal(|ui| {
                                    switch(
                                        ui,
                                        &mut d.notify_burn_spike,
                                        l.t("五分钟费用突增", "Spend spike in 5 min"),
                                    );
                                    ui.add(
                                        DragValue::new(&mut d.burn_spike_usd_5m)
                                            .speed(0.1)
                                            .range(0.01..=1e6)
                                            .prefix("$"),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    switch(
                                        ui,
                                        &mut d.notify_context_high,
                                        l.t("上下文占用", "Context usage"),
                                    );
                                    ui.add(
                                        DragValue::new(&mut d.context_alert_pct)
                                            .range(statusboard_domain::settings::CONTEXT_ALERT_RANGE)
                                            .suffix("%"),
                                    );
                                });
                                switch(
                                    ui,
                                    &mut d.export_live_status_json,
                                    l.t("写入终端状态文件", "Write terminal status file"),
                                );
                                label(
                                    ui,
                                    self.store.paths().live_status_file().display().to_string(),
                                );
                                if action(ui, Icon::Bell, l.t("测试通知", "Test notification"))
                                {
                                    self.shell.notify(
                                        "Statusboard".into(),
                                        l.t("桌面提醒已送达", "Desktop alerts enabled").into(),None,
                                    );
                                }
                            }
                            3 => self.prices(ui, &mut p),
                            _ => {
                                ui.strong(format!(
                                    "Statusboard   {}    ·    Windows x64",
                                    env!("CARGO_PKG_VERSION")
                                ));
                                if let Some(snap) = &self.snapshot {
                                    for a in &snap.agents {
                                        diagnostic_row(ui,a,l);
                                    }
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_enabled_ui(
                                                !self.exporting_diagnostics && p.dialog.is_none(),
                                                |ui| {
                                                    action(
                                                        ui,
                                                        Icon::Export,
                                                        l.t("导出脱敏诊断", "Export diagnostics"),
                                                    )
                                                },
                                            )
                                            .inner
                                        {
                                            let (snap, catalog, tx) = (
                                                snap.clone(),
                                                self.catalog.clone(),
                                                self.tx.clone(),
                                            );
                                            self.exporting_diagnostics = true;
                                            std::thread::spawn(move || {
                                                let result = rfd::FileDialog::new()
                                                    .set_file_name("Statusboard-diagnostics.json")
                                                    .save_file()
                                                    .map(|path| {
                                                        let bundle = build_redacted_diagnostics(
                                                            env!("CARGO_PKG_VERSION"),
                                                            &snap,
                                                            &catalog,
                                                        );
                                                        statusboard_storage::atomic_write_json(
                                                            &path, &bundle,
                                                        )
                                                        .map_err(|e| e.to_string())
                                                    });
                                                tx.send(Message::DiagnosticsExported(result));
                                            });
                                        }
                                        if action(
                                            ui,
                                            Icon::Refresh,
                                            l.t("重建缓存", "Rebuild cache"),
                                        ) {
                                            self.runtime.rebuild();
                                            close = true;
                                        }
                                        if action(
                                            ui,
                                            Icon::Folder,
                                            l.t("打开数据目录", "Data folder"),
                                        ) {
                                            if let Err(e) = actions::open_directory_in_explorer(
                                                &self.store.paths().cache_dir.to_string_lossy(),
                                            ) {
                                                p.error = e;
                                            }
                                        }
                                    });
                                }
                                label(
                                    ui,
                                    p.tools
                                        .editors
                                        .iter()
                                        .filter(|e| e.available)
                                        .map(|e| e.name.as_str())
                                        .chain(
                                            [
                                                (p.tools.has_windows_terminal, "Windows Terminal"),
                                                (p.tools.has_pwsh, "PowerShell"),
                                                (p.tools.has_claude_cli, "Claude CLI"),
                                                (p.tools.has_codex_cli, "Codex CLI"),
                                                (p.tools.has_opencode_cli, "OpenCode CLI"),
                                            ]
                                            .into_iter()
                                            .filter_map(|(available, name)| {
                                                available.then_some(name)
                                            }),
                                        )
                                        .collect::<Vec<_>>()
                                        .join(" · "),
                                );
                                label(
                                ui,
                                l.t(
                                    "对话只在内存中读取。诊断导出不含原文。",
                                    "Transcripts are read in memory and excluded from diagnostics.",
                                ),
                            );
                            }
                        }
                    });
                ui.separator();
                if !p.error.is_empty() {
                    ui.colored_label(AMBER, &p.error);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if primary(ui, Icon::Check, l.t("保存", "Save")) {
                        p.draft.custom_paths.retain(|_, v| !v.trim().is_empty());
                        match self.save(ctx, p.draft.clone(), &p.overrides) {
                            Ok(()) => close = true,
                            Err(e) => p.error = e,
                        }
                    }
                    if ui.button(l.t("取消", "Cancel")).clicked() {
                        close = true;
                    }
                });
            });
        if !close && !modal.should_close() {
            self.preferences = Some(p);
        }
    }
    fn prices(&mut self, ui: &mut Ui, p: &mut Preferences) {
        let l = self.lang;
        ui.horizontal(|ui| {
            switch(
                ui,
                &mut p.draft.auto_daily_pricing_sync,
                l.t("每日同步 OpenRouter", "Daily OpenRouter sync"),
            );
            if ui
                .add_enabled(!self.syncing, Button::new(l.t("立即同步", "Sync now")))
                .clicked()
            {
                self.sync();
            }
            label(ui, &self.catalog.updated_at);
        });
        switch(
            ui,
            &mut p.draft.approx_usd_prefix,
            l.t("标注预估费用 ≈", "Mark estimates ≈"),
        );
        let draft_catalog = || {
            let mut cat = (*self.catalog).clone();
            cat.set_user_overrides(p.overrides.clone());
            cat
        };
        ui.horizontal(|ui| {
            if ui
                .add(TextEdit::singleline(&mut p.model).hint_text(l.t("模型 ID", "Model ID")))
                .changed()
            {
                p.rate = None;
            }
            ui.menu_button(l.t("价格目录", "Catalog"), |ui| {
                ScrollArea::vertical().max_height(230.).show(ui, |ui| {
                    let cat = draft_catalog();
                    for name in cat.merged_map().keys() {
                        if ui.button(name).clicked() {
                            p.model = name.clone();
                            p.rate = Some(Self::rate(&cat, name));
                            ui.close();
                        }
                    }
                });
            });
            if ui.button(l.t("读取价格", "Load rate")).clicked() && !p.model.trim().is_empty() {
                p.rate = Some(Self::rate(&draft_catalog(), &p.model));
            }
        });
        if let Some(r) = &mut p.rate {
            label(
                ui,
                l.t(
                    "每百万令牌的美元单价。推理按输出计价。点击底部保存后生效。",
                    "USD per million tokens. Reasoning follows output. Save below to apply edits.",
                ),
            );
            let before = r.clone();
            ui.horizontal_wrapped(|ui| {
                for (title, v) in [
                    (l.t("输入", "Input"), &mut r.input_per_m),
                    (l.t("输出", "Output"), &mut r.output_per_m),
                    (l.t("缓存读", "Cache read"), &mut r.cache_read_per_m),
                    (l.t("缓存写", "Cache write"), &mut r.cache_write_per_m),
                ] {
                    ui.label(title);
                    ui.add(DragValue::new(v).range(0. ..=1e6).speed(0.01));
                }
            });
            let mut free = r.status == PricingStatus::ExplicitZero;
            if switch(ui, &mut free, l.t("明确免费", "Explicit zero")).changed() {
                r.status = if free {
                    PricingStatus::ExplicitZero
                } else {
                    PricingStatus::UserOverride
                };
            }
            if *r != before {
                stage_rate(&mut p.overrides, r);
            }
            if ui
                .add_enabled(
                    p.overrides.contains_key(&r.model_id),
                    Button::new(l.t("恢复默认", "Reset rate")),
                )
                .clicked()
            {
                p.overrides.remove(&r.model_id);
                let mut cat = (*self.catalog).clone();
                cat.set_user_overrides(p.overrides.clone());
                *r = Self::rate(&cat, &p.model);
            }
        }
        if &p.overrides != self.catalog.user_overrides() {
            label(ui, l.t("单价已修改，尚未保存", "Unsaved rate changes"));
        }
    }
}

fn layout_picker(ui: &mut Ui, scheme: &mut LayoutScheme, l: Lang) {
    use LayoutScheme::*;
    ui.horizontal(|ui| {
        let width = (ui.available_width() - ui.spacing().item_spacing.x * 2.) / 3.;
        for (value, name) in [
            (A, l.t("侧边栏", "Sidebar")),
            (B, l.t("控制中心", "Control center")),
            (C, l.t("工作台", "Workbench")),
        ] {
            let selected = *scheme == value;
            let (rect, resp) = ui.allocate_exact_size(vec2(width, 76.), Sense::click());
            resp.widget_info(|| {
                WidgetInfo::selected(WidgetType::RadioButton, true, selected, name)
            });
            let p = ui.painter();
            let fill = if selected {
                ui.visuals().selection.bg_fill
            } else if resp.hovered() {
                ui.visuals().widgets.hovered.weak_bg_fill
            } else {
                surface(ui)
            };
            let stroke = if selected || resp.has_focus() {
                Stroke::new(1.5_f32, accent(ui))
            } else {
                border(ui)
            };
            p.rect(rect, 10, fill, stroke, StrokeKind::Inside);
            let x = rect.min + vec2(13., 15.);
            let ink = if selected { accent(ui) } else { dim(ui) };
            let block = |dx, dy, w, h, color| {
                p.rect_filled(Rect::from_min_size(x + vec2(dx, dy), vec2(w, h)), 3, color);
            };
            let soft = ink.gamma_multiply(0.20);
            match value {
                A => {
                    block(0., 0., 14., 46., ink);
                    block(18., 0., 52., 12., soft);
                    block(18., 16., 52., 30., soft);
                }
                B => {
                    block(0., 0., 70., 10., ink);
                    block(0., 14., 70., 14., soft);
                    block(0., 32., 33., 14., soft);
                    block(37., 32., 33., 14., soft);
                }
                C => {
                    block(0., 0., 70., 9., ink);
                    block(0., 13., 14., 33., soft);
                    block(18., 13., 30., 33., soft);
                    block(52., 13., 18., 33., ink.gamma_multiply(0.5));
                }
            }
            p.text(
                rect.left_center() + vec2(97., 0.),
                Align2::LEFT_CENTER,
                name,
                weight(14.),
                ui.visuals().text_color(),
            );
            if selected {
                Icon::Check.paint(p, rect.right_center() - vec2(18., 0.), 17., accent(ui));
            }
            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                *scheme = value;
            }
        }
    });
}

fn source_path(
    ui: &mut Ui,
    id: AgentId,
    path: &mut String,
    detected: &str,
    l: Lang,
    dialog: &mut Dialog,
    exporting_diagnostics: bool,
) {
    ui.horizontal(|ui| {
        ui.allocate_ui(vec2(164., 32.), |ui| {
            ui.set_width(164.);
            symbol(ui, Icon::Agent(id), agent_color(id));
            ui.label(id.display_name());
        });
        let hint = if detected.is_empty() {
            l.t("自动检测", "Auto-detect")
        } else {
            detected
        };
        let width = (ui.available_width() - 72.).max(120.);
        let field = ui.add(
            TextEdit::singleline(path)
                .id_salt(id)
                .margin(Margin::symmetric(9, 6))
                .desired_width(width)
                .hint_text(hint),
        );
        field.on_hover_text(if path.is_empty() { hint } else { path.as_str() });
        if ui
            .add_enabled_ui(!exporting_diagnostics && dialog.is_none(), |ui| {
                glyph(ui, Icon::Folder, l.t("选择目录", "Choose folder"))
            })
            .inner
        {
            launch(ui.ctx(), dialog, move || {
                rfd::FileDialog::new().pick_folder().map(|p| (id, p))
            });
        }
    });
}

fn diagnostic_row(ui: &mut Ui, a: &statusboard_domain::AgentProfile, l: Lang) {
    use statusboard_domain::AgentConnectionState::*;
    let (status, color) = match a.state {
        Connected => (l.t("已连接", "Connected"), GREEN),
        Partial => (l.t("部分可用", "Partial"), AMBER),
        NotDetected => (l.t("未检测到", "Not detected"), GRAY),
    };
    let row = ui.horizontal(|ui| {
        ui.allocate_ui(vec2(160., 28.), |ui| {
            ui.set_width(160.);
            symbol(ui, Icon::Agent(a.id), agent_color(a.id));
            ui.label(&a.name);
        });
        ui.allocate_ui(vec2(125., 28.), |ui| {
            ui.set_width(125.);
            dot(ui, color);
            label(ui, status);
        });
        label(
            ui,
            format!(
                "{} {}    ·    {} {}    ·    {} ms",
                a.parsed_records,
                l.t("已读取", "read"),
                a.skipped_records,
                l.t("跳过", "skipped"),
                a.last_scan_ms
            ),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !a.detected_path.is_empty()
                && copy_button(ui, l.t("复制来源路径", "Copy source path"))
            {
                ui.ctx().copy_text(a.detected_path.clone());
            }
        });
    });
    if !a.detected_path.is_empty() || a.note.is_some() {
        row.response.on_hover_text(
            format!(
                "{}\n{}",
                a.detected_path,
                a.note.as_deref().unwrap_or_default()
            )
            .trim(),
        );
    }
}

fn stage_rate(overrides: &mut Overrides, rate: &mut ModelRateCard) {
    rate.reasoning_per_m = None;
    if rate.status != PricingStatus::ExplicitZero {
        rate.status = PricingStatus::UserOverride;
    }
    overrides.insert(rate.model_id.clone(), rate.clone());
}

#[test]
fn rate_changes_stay_in_the_draft_and_reasoning_follows_output() {
    let catalog = PricingCatalog::load_bundled();
    let mut card = Board::rate(&catalog, "gpt-5");
    let mut draft = catalog.user_overrides().clone();
    card.reasoning_per_m = Some(7.);
    card.output_per_m = 12.;
    stage_rate(&mut draft, &mut card);
    assert_eq!(draft["gpt-5"].reasoning_per_m, None);
    assert_eq!(draft["gpt-5"].status, PricingStatus::UserOverride);
    card.status = PricingStatus::ExplicitZero;
    stage_rate(&mut draft, &mut card);
    assert_eq!(draft["gpt-5"].status, PricingStatus::ExplicitZero);
    assert!(catalog.user_overrides().is_empty());
}
