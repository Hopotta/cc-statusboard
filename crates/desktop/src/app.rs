use crate::{
    platform,
    preferences::Preferences,
    sessions::{Conversation, Reader, Search},
    style::{self, Lang},
    workspace::Workspace,
};
use chrono::{NaiveDate, Utc};
use eframe::egui::*;
use statusboard_application::{load_catalog, Runtime, Update};
use statusboard_domain::{
    AppSettings, CloseBehavior, LiveTelemetryState, TelemetrySnapshot, WindowGeometry,
};
use statusboard_pricing::{sync_remote_catalog, PricingCatalog, PricingSyncResult};
use statusboard_scanner::LocalSearchResponse;
use statusboard_storage::{ConfigStore, StoredPricingCache};
use std::{
    os::windows::io::OwnedHandle,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

const PEEK_REOPEN_DEBOUNCE: Duration = Duration::from_millis(200);

fn should_ignore_peek_reopen(pos: Option<Pos2>, closed_at: Option<Instant>, now: Instant) -> bool {
    pos.is_some()
        && closed_at
            .is_some_and(|closed| now.saturating_duration_since(closed) < PEEK_REOPEN_DEBOUNCE)
}

pub enum Message {
    Show,
    Refresh,
    Settings,
    Quit,
    Peek(Option<Pos2>),
    ClosePeek,
    Pin(Option<String>),
    Inspect(String),
    Mute(bool),
    Clear,
    Data(Update),
    Sync(PricingSyncResult),
    Search(u64, LocalSearchResponse),
    Read(u64, Box<Conversation>),
    DiagnosticsExported(Option<Result<(), String>>),
    Notice(String),
}

#[derive(Clone)]
pub struct Sender(mpsc::Sender<Message>, Context, platform::Wake);
impl Sender {
    pub fn send(&self, msg: Message) -> bool {
        let activate = matches!(msg, Message::Show | Message::Settings | Message::Inspect(_));
        if self.0.send(msg).is_err() {
            return false;
        }
        self.1.request_repaint_of(ViewportId::ROOT);
        self.2.wake(activate);
        true
    }
}

pub struct Board {
    pub tx: Sender,
    rx: mpsc::Receiver<Message>,
    pub store: ConfigStore,
    pub settings: AppSettings,
    pub lang: Lang,
    pub catalog: Arc<PricingCatalog>,
    pub shell: platform::Shell,
    pub runtime: Runtime,
    pub snapshot: Option<Arc<TelemetrySnapshot>>,
    pub live: Arc<LiveTelemetryState>,
    pub work: Workspace,
    pub fonts: style::fonts::Picker,
    pub preferences: Option<Preferences>,
    pub jobs: statusboard_scanner::ReaderJobs,
    pub reader: Option<Reader>,
    pub search: Option<Search>,
    pub watch: Option<String>,
    pub peek: Option<Pos2>,
    peek_closed_at: Option<Instant>,
    pub exporting_diagnostics: bool,
    pub notice: String,
    pub scanning: bool,
    pub syncing: bool,
    pub request: u64,
    last_sync: Option<NaiveDate>,
    retry_sync_at: Option<Instant>,
    geometry: Option<WindowGeometry>,
    hidden: bool,
    minimized: bool,
    quit: bool,
}

impl Board {
    pub fn new(
        ctx: Context,
        wake: platform::Wake,
        store: ConfigStore,
        event: OwnedHandle,
        icon: IconData,
    ) -> Self {
        let mut settings = store.load_settings();
        let (chinese, available) = style::setup(&ctx, settings.main_font.as_deref());
        if !available {
            settings.main_font = None;
        }
        if !chinese && settings.locale.starts_with("zh") {
            settings.locale = "en".into();
        }
        style::theme(&ctx, settings.theme);
        let catalog = Arc::new(load_catalog(&store));
        let last_sync = store.load_remote_pricing_cache().and_then(|s| {
            statusboard_scanner::extract_utc_day(&s.meta.last_synced_at)?
                .parse()
                .ok()
        });
        let (send, rx) = mpsc::channel();
        let tx = Sender(send, ctx, wake);
        let mut shell =
            platform::Shell::new(tx.clone(), event, &icon, &settings, store.paths().clone());
        let notice = shell.bind(&settings).err().unwrap_or_default();
        let runtime = Runtime::start(store.paths().clone(), settings.clone(), catalog.clone(), {
            let tx = tx.clone();
            move |data| {
                tx.send(Message::Data(data));
            }
        });
        Self {
            geometry: store.load_window_geometry(),
            lang: Lang(settings.locale.starts_with("zh")),
            store,
            settings,
            tx,
            rx,
            shell,
            runtime,
            catalog,
            last_sync,
            retry_sync_at: None,
            notice,
            snapshot: None,
            live: Default::default(),
            work: Default::default(),
            fonts: Default::default(),
            preferences: None,
            jobs: Default::default(),
            reader: None,
            search: None,
            watch: None,
            peek: None,
            peek_closed_at: None,
            exporting_diagnostics: false,
            scanning: true,
            syncing: false,
            hidden: false,
            minimized: false,
            quit: false,
            request: 0,
        }
    }
    pub fn sync(&mut self) {
        if self.syncing {
            return;
        }
        self.syncing = true;
        self.retry_sync_at = None;
        let cat = self.catalog.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            tx.send(Message::Sync(sync_remote_catalog(&cat)));
        });
    }
    pub fn set_catalog(&mut self, next: PricingCatalog) {
        if let Some(reader) = &mut self.reader {
            reader.price = None;
        }
        self.catalog = Arc::new(next);
        self.runtime.pricing(self.catalog.clone());
        self.work.invalidate();
    }
    pub fn show(&mut self, ctx: &Context) {
        self.hidden = false;
        self.peek = None;
        self.peek_closed_at = None;
        for cmd in [
            ViewportCommand::Visible(true),
            ViewportCommand::Minimized(false),
            ViewportCommand::Focus,
        ] {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, cmd);
        }
    }
    fn redraw_companions(&self, ctx: &Context) {
        if self.peek.is_some() {
            ctx.request_repaint_of(ViewportId::from_hash_of("peek"));
        }
        if self.watch.is_some() {
            ctx.request_repaint_of(ViewportId::from_hash_of("watch"));
        }
    }
    fn handle(&mut self, ctx: &Context, msg: Message) {
        match msg {
            Message::Show => self.show(ctx),
            Message::ClosePeek => {
                if self.peek.take().is_some() {
                    self.peek_closed_at = Some(Instant::now());
                }
            }
            Message::Inspect(key) => {
                self.show(ctx);
                if self
                    .snapshot
                    .as_ref()
                    .is_some_and(|snap| statusboard_application::find_session(snap, &key).is_some())
                {
                    self.open(key, String::new(), None);
                }
            }
            Message::Pin(key) => {
                self.watch = key;
                self.redraw_companions(ctx);
            }
            Message::Mute(value) => self
                .runtime
                .mute(value.then(|| Utc::now() + chrono::Duration::hours(1))),
            Message::Clear => self.runtime.clear_alerts(),
            Message::Refresh => self.runtime.refresh(),
            Message::Settings => {
                self.show(ctx);
                self.configure();
            }
            Message::Quit => {
                self.quit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                // eframe consumes Close as input on the following root frame.
                // A tray-hidden window receives no automatic paint for it.
                self.tx.2.wake(false);
            }
            Message::Peek(pos) => {
                let now = Instant::now();
                if self.peek.take().is_some() {
                    self.peek_closed_at = Some(now);
                } else if !should_ignore_peek_reopen(pos, self.peek_closed_at, now) {
                    self.peek_closed_at = None;
                    self.peek = Some(platform::peek_position(pos, ctx.zoom_factor()));
                }
            }
            Message::DiagnosticsExported(result) => {
                self.exporting_diagnostics = false;
                match result {
                    Some(Ok(())) => {
                        self.notice = self.lang.t("诊断已导出", "Diagnostics exported").into();
                    }
                    Some(Err(e)) => {
                        if let Some(p) = &mut self.preferences {
                            p.set_error(e);
                        } else {
                            self.notice = e;
                        }
                    }
                    None => {}
                }
            }
            Message::Notice(text) => self.notice = text,
            Message::Data(Update::Cancelled) => self.scanning = false,
            Message::Data(Update::Scanning) => self.scanning = true,
            Message::Data(Update::Snapshot(data)) => {
                if let Some(reader) = &mut self.reader {
                    reader.price = None;
                }
                self.snapshot = Some(data);
                self.work.invalidate();
            }
            Message::Data(Update::Live(live, alerts)) => {
                self.scanning = false;
                self.shell
                    .update(&live, self.lang.0, self.settings.approx_usd_prefix);
                for alert in alerts {
                    let session = alert
                        .agent_id
                        .zip(alert.session_id)
                        .map(|(a, id)| format!("{}:{id}", a.as_str()));
                    self.shell.notify(alert.title, alert.body, session);
                }
                self.work.list.invalidate();
                self.redraw_companions(ctx);
                self.live = live;
            }
            Message::Data(Update::Error(e)) => {
                self.scanning = false;
                self.notice = e;
            }
            Message::Read(id, response) => {
                if let Some(r) = self.reader.as_mut().filter(|r| r.id == id) {
                    r.loaded(*response);
                }
            }
            Message::Search(id, response) => {
                if let Some(s) = self.search.as_mut().filter(|s| s.id == id) {
                    s.result = Some(response);
                }
            }
            Message::Sync(result) => {
                self.syncing = false;
                self.retry_sync_at = Some(Instant::now() + Duration::from_secs(900));
                if result.offline_fallback || result.remote_rates.is_empty() {
                    self.notice = self
                        .lang
                        .t("同步失败，继续使用本地价格", "Offline · using local prices")
                        .into();
                } else {
                    let cache = StoredPricingCache {
                        meta: result.meta,
                        remote_rates: result.remote_rates,
                    };
                    if let Err(e) = self.store.save_remote_pricing_cache(&cache) {
                        self.notice = e.to_string();
                        return;
                    }
                    self.last_sync = Some(Utc::now().date_naive());
                    self.retry_sync_at = None;
                    self.set_catalog(load_catalog(&self.store));
                    self.notice = self.lang.t("价格已更新", "Prices updated").into();
                }
            }
        }
    }

    fn window_state(&mut self, ctx: &Context) {
        let view = ctx.input(|i| i.viewport().clone());
        if view.close_requested()
            && !self.quit
            && self.settings.close_behavior == CloseBehavior::Tray
            && self.shell.has_tray()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.hidden = true;
        }
        let minimized = self.hidden || view.minimized == Some(true);
        if minimized != self.minimized {
            self.minimized = minimized;
            self.runtime.minimized(minimized);
        }
        if !minimized {
            if view.maximized == Some(true) {
                if let Some(g) = &mut self.geometry {
                    g.maximized = true;
                }
            } else if let (Some(outer), Some(inner)) = (view.outer_rect, view.inner_rect) {
                let scale = ctx.pixels_per_point();
                self.geometry = Some(WindowGeometry {
                    x: (outer.left() * scale) as i32,
                    y: (outer.top() * scale) as i32,
                    width: (inner.width() * scale) as u32,
                    height: (inner.height() * scale) as u32,
                    maximized: false,
                });
            }
            self.tx.2.remember(self.geometry);
        }
    }
}
impl eframe::App for Board {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(ctx, msg);
        }
        self.window_state(ctx);
        let now = Utc::now();
        if self.settings.auto_daily_pricing_sync && self.last_sync != Some(now.date_naive()) {
            let delay = self
                .retry_sync_at
                .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_default();
            if delay.is_zero() {
                self.sync();
            } else {
                ctx.request_repaint_after(delay);
            }
        }
        if let Some(midnight) = now
            .date_naive()
            .succ_opt()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
        {
            ctx.request_repaint_after((midnight - now.naive_utc()).to_std().unwrap_or_default());
        }
        if !self.hidden {
            self.keys(ctx);
            if self.reader.is_some() {
                self.detail(ctx);
            } else {
                self.workspace(ctx);
            }
            self.preferences_window(ctx);
            self.search_window(ctx);
        }
        self.companions(ctx);
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.reader = None;
        self.search = None;
        self.tx.2.close();
        self.shell.shutdown();
        if let Some(g) = self.geometry {
            let _ = self.store.save_window_geometry(&g);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peek_reopen_debounce_suppresses_tray_click_only_within_window() {
        let closed = Instant::now();
        let tray_pos = Some(Pos2::new(100., 200.));
        assert!(should_ignore_peek_reopen(
            tray_pos,
            Some(closed),
            closed + Duration::from_millis(80)
        ));
        assert!(!should_ignore_peek_reopen(
            tray_pos,
            Some(closed),
            closed + PEEK_REOPEN_DEBOUNCE
        ));
        assert!(!should_ignore_peek_reopen(
            None,
            Some(closed),
            closed + Duration::from_millis(20)
        ));
        assert!(!should_ignore_peek_reopen(tray_pos, None, closed));
    }
}
