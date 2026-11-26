// Release builds are GUI applications without a console window; debug builds keep the
// console for development.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub use lilt_core::{
    ambient, app_meta, appearance, clock, dialogs, fonts, hotkey, identity, instance, logging, paths, settings,
    settings_ipc, startup, updates, weather, window,
};

mod actions;
mod app;
mod artwork;
mod calendar;
mod clipboard;
mod controls;
mod media;
#[cfg(test)]
#[allow(dead_code)]
mod settings_bridge;
#[cfg(test)]
mod snapshots;
mod system;
mod tasks;

mod ui {
    #![allow(clippy::all)]
    include!(concat!(env!("OUT_DIR"), "/app.rs"));
}

#[cfg(test)]
pub(crate) mod settings_ui {
    #![allow(clippy::all, dead_code)]
    include!(concat!(env!("OUT_DIR"), "/settings_app.rs"));
}

use std::process::ExitCode;

fn main() -> ExitCode {
    logging::init(&paths::local_data_dir().join("logs"));

    let Some(_instance) = instance::acquire() else {
        tracing::info!("another instance is already running");
        window::signal_running_instance();
        return ExitCode::SUCCESS;
    };

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Lilt started");
    match app::run() {
        Ok(()) => {
            tracing::info!("Lilt exited");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(%err, "Lilt stopped because of an error");
            ExitCode::FAILURE
        }
    }
}
