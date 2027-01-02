#![windows_subsystem = "windows"]
#![deny(unsafe_code)]
mod actions;
mod app;
mod calendar;
mod charts;
mod platform;
mod preferences;
mod sessions;
mod style;
mod windows;
mod workspace;

use app::{Board, Message, Sender};
use chrono::Utc;
use eframe::egui;
use statusboard_storage::{AppPaths, ConfigStore};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    platform::init_dpi();
    let Some(event) = platform::instance()? else {
        return Ok(());
    };
    let paths = AppPaths::resolve_default();
    let _log = init_logging(&paths);
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icons/128x128.png"))?;
    let viewport = egui::ViewportBuilder::default()
        .with_title("Statusboard")
        .with_min_inner_size([980., 650.])
        .with_inner_size([1260., 810.])
        .with_icon(icon.clone());
    let run = |renderer| -> Result<(), eframe::Error> {
        let options = eframe::NativeOptions {
            viewport: viewport.clone(),
            renderer,
            ..Default::default()
        };
        let icon = icon.clone();
        let store = ConfigStore::new(paths.clone());
        let event = event
            .try_clone()
            .map_err(|e| eframe::Error::AppCreation(Box::new(e)))?;
        eframe::run_native(
            "Statusboard",
            options,
            Box::new(move |cc| {
                Ok(Box::new(Board::new(
                    cc.egui_ctx.clone(),
                    platform::Wake::new(cc, &store)?,
                    store,
                    event,
                    icon,
                )))
            }),
        )
    };
    let result = match run(eframe::Renderer::Glow) {
        Err(
            e @ (eframe::Error::Glutin(_)
            | eframe::Error::NoGlutinConfigs(..)
            | eframe::Error::OpenGL(_)),
        ) => {
            tracing::warn!("OpenGL initialization failed ({e}), trying Direct3D 12");
            run(eframe::Renderer::Wgpu)
        }
        other => other,
    };
    if let Err(e) = result {
        tracing::error!("window: {e}");
        rfd::MessageDialog::new()
            .set_title("Statusboard")
            .set_description(e.to_string())
            .set_level(rfd::MessageLevel::Error)
            .show();
        return Err(e.into());
    }
    Ok(())
}
fn init_logging(paths: &AppPaths) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let _ = std::fs::create_dir_all(&paths.log_dir);
    let file_appender = tracing_appender::rolling::daily(&paths.log_dir, "statusboard.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    let _ = tracing_subscriber::fmt()
        .with_writer(non_blocking)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    // Global panic hook ensures unexpected errors are logged to disk without silent death
    let log_dir = paths.log_dir.clone();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("UNHANDLED PANIC: {info}");
        let panic_file = log_dir.join("last-panic.txt");
        let _ = std::fs::write(
            panic_file,
            format!("[{}] {info}\n", Utc::now().to_rfc3339()),
        );
    }));

    Some(guard)
}
