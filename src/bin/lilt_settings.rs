//! On-demand Settings window helper executable (`lilt-settings.exe`).
//!
//! Launches only when the user opens Settings so the always-resident island process never
//! carries Settings UI trees, widgets, or asset arrays in memory. Changes sync live to
//! the running Lilt process over Win32 `WM_COPYDATA`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub use lilt_core::{
    ambient, app_meta, appearance, clock, dialogs, fonts, hotkey, identity, instance, logging, paths, settings,
    settings_ipc, startup, updates, weather, window,
};

pub(crate) mod settings_ui {
    #![allow(clippy::all, dead_code)]
    include!(concat!(env!("OUT_DIR"), "/settings_app.rs"));
}

#[path = "../settings_bridge.rs"]
mod settings_bridge;

use std::cell::{Cell, RefCell};
use std::process::ExitCode;
use std::rc::{Rc, Weak};
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use windows::Win32::Foundation::{HWND, LRESULT};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL, WM_CLOSE, WM_COPYDATA, WM_SETTINGCHANGE,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::appearance::{Fallback, Material};
use crate::settings::{AppearanceMode, LoadStatus, Settings};
use crate::settings_bridge::{from_data, reduced_motion, sync_string_model, to_data, ui_appearance};
use crate::settings_ipc::{HostState, ToMain, ToSettings};
use crate::settings_ui::{SettingsWindow, Theme, WeatherPlace};
use crate::window::{Notice, WindowKind, placement};

const SAVE_DELAY: Duration = Duration::from_millis(600);

struct SettingsApp {
    window: SettingsWindow,
    settings: RefCell<Settings>,
    host_state: RefCell<HostState>,
    save_timer: slint::Timer,
    pending_save: Cell<bool>,
}

thread_local! {
    static CURRENT: RefCell<Weak<SettingsApp>> = const { RefCell::new(Weak::new()) };
}

fn parse_section_arg() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--section"
            && let Some(val) = args.next()
            && let Ok(section) = val.parse::<i32>()
        {
            return Some(section);
        }
    }
    None
}

fn send_to_main(msg: &ToMain) {
    let main = window::main_control_window();
    if !main.is_invalid() {
        settings_ipc::send(main, msg);
    }
}

fn load_app_icon() -> slint::Image {
    let png = include_bytes!("../../assets/icons/lilt.png");
    let Ok(img) = image::load_from_memory(png) else {
        return slint::Image::default();
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, w, h);
    slint::Image::from_rgba8(buf)
}

impl SettingsApp {
    fn save_now(&self) {
        self.save_timer.stop();
        self.pending_save.set(false);
        if let Err(err) = settings::save_to(&settings::settings_path(), &self.settings.borrow()) {
            tracing::warn!(%err, "settings could not be saved");
        }
    }

    fn schedule_save(app: &Rc<Self>) {
        app.pending_save.set(true);
        let weak = Rc::downgrade(app);
        app.save_timer.start(slint::TimerMode::SingleShot, SAVE_DELAY, move || {
            if let Some(app) = weak.upgrade() {
                app.save_now();
            }
        });
    }

    fn apply_and_sync(app: &Rc<Self>, save_immediately: bool, reset_place: bool) {
        app.apply_window_appearance();
        let settings = app.settings.borrow().clone();
        if save_immediately {
            app.save_now();
        } else {
            Self::schedule_save(app);
        }
        send_to_main(&ToMain::ApplySettings { settings: Box::new(settings), save_now: save_immediately, reset_place });
    }

    fn apply_window_appearance(&self) {
        let s = self.settings.borrow();
        let env = appearance::Environment::current();
        let (material, mut fallback) = appearance::material(&s, &env);
        let wanted = material == Material::LiveBlur;
        let window_blur = wanted && appearance::window_backdrop_supported(&env);
        if wanted && !window_blur {
            fallback = fallback.or(Some(Fallback::Failed));
        }

        let theme = self.window.global::<Theme>();
        theme.set_appearance(ui_appearance(s.appearance.theme));
        theme.set_motion(if reduced_motion(s.appearance.motion) { 0.0 } else { 1.0 });

        let transparency = s.appearance.glass_transparency;
        let host = self.host_state.borrow();
        let smoked_alpha = if host.smoked_alpha > 0.0 {
            host.smoked_alpha
        } else {
            appearance::preferred_alpha(AppearanceMode::SmokedGlass, transparency)
        };
        let glass_alpha = if host.glass_alpha > 0.0 {
            host.glass_alpha
        } else {
            appearance::preferred_alpha(AppearanceMode::LiquidGlass, transparency)
        };
        theme.set_smoked_alpha(smoked_alpha);
        theme.set_glass_alpha(glass_alpha);
        theme.set_glass_transparency(transparency as f32 / 100.0);
        theme.set_hue_gradient(s.appearance.ui_hue_gradient as f32 / 100.0);
        let blur = window::find(self.window.window()).is_some_and(|native| native.set_system_backdrop(window_blur));
        theme.set_live_blur(blur);

        let note = if !host.appearance_note.is_empty() {
            host.appearance_note.clone()
        } else {
            match fallback {
                Some(Fallback::UserReduced) | None => String::new(),
                Some(reason) => reason.explanation().to_owned(),
            }
        };
        self.window.set_appearance_note(note.into());
    }

    fn apply_host_state(&self) {
        let host = self.host_state.borrow();
        self.window.set_clipboard_usage(host.clipboard_usage.as_str().into());
        self.window.set_update_checking(host.update_checking);
        self.window.set_update_available(host.update_available);
        self.window.set_update_downloading(host.update_downloading);
        self.window.set_update_progress(host.update_progress);
        self.window.set_update_ready(host.update_ready);
        self.window.set_update_message(host.update_message.as_str().into());
        if !self.window.get_recording_shortcut() {
            self.window.set_shortcut_message(host.shortcut_messages[0].clone().unwrap_or_default().into());
            self.window.set_clipboard_shortcut_message(host.shortcut_messages[1].clone().unwrap_or_default().into());
        }
    }

    fn refresh(&self) {
        let monitors = placement::monitors();
        let mut labels: Vec<SharedString> = vec!["Primary display".into()];
        labels.extend(monitors.iter().enumerate().map(|(i, m)| m.label(i).into()));
        sync_string_model(self.window.get_monitors(), labels, |m| self.window.set_monitors(m));

        let s = self.settings.borrow();
        self.window.set_data(to_data(&s, &monitors, startup::is_enabled()));

        let excluded: Vec<SharedString> = s.clipboard.excluded_apps.iter().map(|a| a.as_str().into()).collect();
        sync_string_model(self.window.get_clipboard_excluded(), excluded, |m| self.window.set_clipboard_excluded(m));

        let custom_apps: Vec<SharedString> =
            s.launcher.custom_apps.iter().map(|a| format!("{} ({})", a.name, a.path).into()).collect();
        sync_string_model(self.window.get_launcher_custom_apps(), custom_apps, |m| {
            self.window.set_launcher_custom_apps(m)
        });
        drop(s);

        self.apply_window_appearance();
        self.apply_host_state();
    }

    fn owner_hwnd(&self) -> Option<HWND> {
        window::find(self.window.window()).and_then(|native| native.hwnd())
    }

    fn set_sys_key_capture(&self, capture: bool) {
        if let Some(native) = window::find(self.window.window()) {
            native.set_consume_sys_keys(capture);
        }
    }

    fn stop_shortcut_recording(&self) {
        let was_recording = self.window.get_recording_shortcut();
        self.set_sys_key_capture(false);
        self.window.set_recording_shortcut(false);
        if was_recording {
            send_to_main(&ToMain::RegisterShortcuts);
        }
    }

    fn record_shortcut_key(app: &Rc<Self>, text: &str, ctrl: bool, alt: bool, shift: bool, win: bool) {
        use slint::platform::Key;
        let is = |key: Key| SharedString::from(key).as_str() == text;
        if [Key::Control, Key::Alt, Key::Shift, Key::Meta, Key::ControlR, Key::AltGr, Key::ShiftR, Key::MetaR]
            .into_iter()
            .any(is)
        {
            return;
        }
        let target = app.window.get_recording_target();
        let mut local_note: Option<String> = None;
        if is(Key::Escape) {
            local_note = Some(String::new());
        } else if let Some(shortcut) = hotkey::from_key_event(text, ctrl, alt, shift, win) {
            let other = if target == 1 {
                app.settings.borrow().shortcuts.toggle.clone()
            } else {
                app.settings.borrow().clipboard.shortcut.clone()
            };
            let formatted = shortcut.to_string();
            if other.as_deref() == Some(formatted.as_str()) {
                let conflict_msg = if target == 1 {
                    format!("{shortcut} already expands the island.")
                } else {
                    format!("{shortcut} already opens the clipboard shelf.")
                };
                local_note = Some(conflict_msg);
            } else {
                {
                    let mut s = app.settings.borrow_mut();
                    if target == 1 {
                        s.clipboard.shortcut = Some(formatted);
                    } else {
                        s.shortcuts.toggle = Some(formatted);
                    }
                }
                if let Some(apps) = shortcut.known_conflict() {
                    local_note =
                        Some(format!("{shortcut} is set. Note: {apps}; they no longer receive it while Lilt runs."));
                }
            }
        } else {
            local_note = Some(
                "Use Ctrl, Alt or Win together with a letter, a number, Space or F1 to F24. Win+V stays with Windows."
                    .into(),
            );
        }

        app.set_sys_key_capture(false);
        app.window.set_recording_shortcut(false);
        Self::apply_and_sync(app, true, false);
        send_to_main(&ToMain::RegisterShortcuts);
        app.refresh();
        if let Some(msg) = local_note {
            if target == 1 {
                app.window.set_clipboard_shortcut_message(msg.into());
            } else {
                app.window.set_shortcut_message(msg.into());
            }
        }
    }

    fn search_weather(app: &Rc<Self>, query: &str) {
        let query = query.trim().to_owned();
        let request_id = app.window.get_weather_search_id().wrapping_add(1);
        app.window.set_weather_search_id(request_id);
        app.window.set_weather_results(ModelRc::default());
        if query.chars().count() < 2 || query.chars().count() > 100 || query.chars().any(char::is_control) {
            app.window.set_weather_message("Enter a city or place name between 2 and 100 characters.".into());
            app.window.set_weather_searching(false);
            return;
        }
        app.window.set_weather_searching(true);
        app.window.set_weather_message("".into());
        let weak_window = app.window.as_weak();
        let result = std::thread::Builder::new().name("lilt-place-search".into()).spawn(move || {
            let places = weather::search_places(&query);
            let _ = weak_window.upgrade_in_event_loop(move |window| {
                if window.get_weather_search_id() != request_id {
                    return;
                }
                window.set_weather_searching(false);
                match places {
                    Some(places) => {
                        window.set_weather_message(
                            if places.is_empty() {
                                "No places found. Try a nearby city or add the country."
                            } else {
                                "Choose a place below."
                            }
                            .into(),
                        );
                        let rows: Vec<_> = places
                            .into_iter()
                            .map(|place| WeatherPlace {
                                name: place.name.into(),
                                latitude: place.location.latitude as f32,
                                longitude: place.location.longitude as f32,
                            })
                            .collect();
                        window.set_weather_results(ModelRc::new(VecModel::from(rows)));
                    }
                    None => window.set_weather_message(
                        "Place search is unavailable. Check your connection and try again.".into(),
                    ),
                }
            });
        });
        if let Err(error) = result {
            tracing::warn!(%error, "Could not start place search");
            app.window.set_weather_searching(false);
            app.window.set_weather_message("Place search could not start. Try again.".into());
        }
    }

    fn select_weather(app: &Rc<Self>, index: i32) {
        let row = usize::try_from(index).ok().and_then(|idx| app.window.get_weather_results().row_data(idx));
        let Some(row) = row else { return };
        let Some(location) = settings::WeatherLocation::new(row.latitude as f64, row.longitude as f64) else {
            return;
        };
        {
            let mut s = app.settings.borrow_mut();
            s.weather_location = Some(location);
            s.weather_location_name = row.name.to_string();
        }
        Self::apply_and_sync(app, true, false);
        app.refresh();
        app.window.set_weather_results(ModelRc::default());
        app.window.set_weather_message("Location saved.".into());
    }

    fn connect(app: &Rc<Self>) {
        let weak = Rc::downgrade(app);
        let w = &app.window;

        if let Some(native) = window::find(w.window()) {
            let weak_notice = weak.clone();
            native.set_notice_handler(move |notice| {
                if matches!(notice, Notice::Activated(false))
                    && let Some(app) = weak_notice.upgrade()
                {
                    app.stop_shortcut_recording();
                }
            });
        }

        let with = |f: fn(&Rc<Self>)| {
            let weak = weak.clone();
            move || {
                if let Some(app) = weak.upgrade() {
                    f(&app);
                }
            }
        };

        w.on_edited(with(|app| {
            let data = app.window.get_data();
            let monitors = placement::monitors();
            let previous = app.settings.borrow().clone();
            let updated = from_data(&data, &monitors, &previous);
            let reset_place = updated.position != previous.position
                || updated.appearance.compact_width != previous.appearance.compact_width
                || updated.appearance.expanded_width != previous.appearance.expanded_width;
            if data.launch_at_startup != startup::is_enabled()
                && let Err(err) = startup::set_enabled(data.launch_at_startup)
            {
                tracing::warn!(%err, "could not change the startup setting");
            }
            app.settings.replace(updated);
            Self::apply_and_sync(app, false, reset_place);
        }));

        w.on_reset(with(|app| {
            app.settings.replace(Settings::default());
            Self::apply_and_sync(app, true, true);
            app.refresh();
        }));

        w.on_reset_appearance(with(|app| {
            {
                let mut s = app.settings.borrow_mut();
                s.appearance = Default::default();
                s.position = Default::default();
            }
            Self::apply_and_sync(app, true, true);
            app.refresh();
        }));

        w.on_reset_position(with(|app| {
            app.settings.borrow_mut().position.offset_x = 0;
            Self::apply_and_sync(app, true, true);
            app.refresh();
        }));

        let wk = weak.clone();
        w.on_search_weather(move |query| {
            if let Some(app) = wk.upgrade() {
                Self::search_weather(&app, query.as_str());
            }
        });
        let wk = weak.clone();
        w.on_select_weather(move |index| {
            if let Some(app) = wk.upgrade() {
                Self::select_weather(&app, index);
            }
        });
        w.on_clear_weather(with(|app| {
            {
                let mut s = app.settings.borrow_mut();
                s.weather_location = None;
                s.weather_location_name.clear();
            }
            Self::apply_and_sync(app, true, false);
            app.refresh();
            app.window.set_weather_message("".into());
            app.window.set_weather_results(ModelRc::default());
            app.window.set_weather_search_id(app.window.get_weather_search_id().wrapping_add(1));
            app.window.set_weather_searching(false);
        }));

        w.on_choose_calendar(with(|app| {
            let weak = Rc::downgrade(app);
            slint::Timer::single_shot(Duration::ZERO, move || {
                let Some(app) = weak.upgrade() else { return };
                if let Some(path) = dialogs::pick_calendar_file(app.owner_hwnd()) {
                    app.settings.borrow_mut().calendar.ics_path = Some(path);
                    Self::apply_and_sync(&app, true, false);
                    app.refresh();
                }
            });
        }));
        w.on_clear_calendar(with(|app| {
            app.settings.borrow_mut().calendar.ics_path = None;
            Self::apply_and_sync(app, true, false);
            app.refresh();
        }));

        let wk = weak.clone();
        w.on_record_shortcut(move |target| {
            let Some(app) = wk.upgrade() else { return };
            if target < 0 {
                app.stop_shortcut_recording();
                return;
            }
            send_to_main(&ToMain::PauseHotkey(target));
            app.set_sys_key_capture(true);
            app.window.set_recording_target(target);
            app.window.set_recording_shortcut(true);
            app.window.set_shortcut_message("".into());
            app.window.set_clipboard_shortcut_message("".into());
        });
        let wk = weak.clone();
        w.on_shortcut_key(move |text, ctrl, alt, shift, win| {
            if let Some(app) = wk.upgrade() {
                Self::record_shortcut_key(&app, &text, ctrl, alt, shift, win);
            }
        });
        let wk = weak.clone();
        w.on_clear_shortcut(move |target| {
            let Some(app) = wk.upgrade() else { return };
            app.set_sys_key_capture(false);
            app.window.set_recording_shortcut(false);
            {
                let mut s = app.settings.borrow_mut();
                if target == 1 {
                    s.clipboard.shortcut = None;
                } else {
                    s.shortcuts.toggle = None;
                }
            }
            Self::apply_and_sync(&app, true, false);
            send_to_main(&ToMain::RegisterShortcuts);
            app.refresh();
        });

        let wk = weak.clone();
        w.on_add_excluded_app(move |name| {
            let Some(app) = wk.upgrade() else { return };
            let name = name.trim().trim_matches('"').to_owned();
            if name.is_empty() {
                return;
            }
            let sanitized = {
                let mut s = app.settings.borrow().clone();
                s.clipboard.excluded_apps.push(name);
                s.sanitize()
            };
            app.settings.replace(sanitized);
            Self::apply_and_sync(&app, false, false);
            app.refresh();
        });
        let wk = weak.clone();
        w.on_remove_excluded_app(move |index| {
            let Some(app) = wk.upgrade() else { return };
            {
                let mut s = app.settings.borrow_mut();
                let apps = &mut s.clipboard.excluded_apps;
                if let Some(i) = usize::try_from(index).ok().filter(|&i| i < apps.len()) {
                    apps.remove(i);
                }
            }
            Self::apply_and_sync(&app, false, false);
            app.refresh();
        });

        let wk = weak.clone();
        w.on_add_custom_app(move |path| {
            let Some(app) = wk.upgrade() else { return };
            if app.settings.borrow().launcher.custom_apps.len() >= 7 {
                return;
            }
            let path = path.trim().trim_matches('"').to_owned();
            if path.is_empty() {
                return;
            }
            let name = app_meta::resolve_app_name(&path);
            {
                let mut s = app.settings.borrow_mut();
                s.launcher.initialized = true;
                s.launcher.custom_apps.push(settings::CustomApp { name, path });
            }
            Self::apply_and_sync(&app, false, false);
            app.refresh();
        });
        w.on_browse_custom_app(with(|app| {
            let weak = Rc::downgrade(app);
            slint::Timer::single_shot(Duration::ZERO, move || {
                let Some(app) = weak.upgrade() else { return };
                if app.settings.borrow().launcher.custom_apps.len() >= 7 {
                    return;
                }
                if let Some(path_buf) = dialogs::pick_app_file(app.owner_hwnd()) {
                    let path = path_buf.to_string_lossy().into_owned();
                    let name = app_meta::resolve_app_name(&path);
                    {
                        let mut s = app.settings.borrow_mut();
                        s.launcher.initialized = true;
                        s.launcher.custom_apps.push(settings::CustomApp { name, path });
                    }
                    Self::apply_and_sync(&app, true, false);
                    app.refresh();
                }
            });
        }));
        let wk = weak.clone();
        w.on_remove_custom_app(move |index| {
            let Some(app) = wk.upgrade() else { return };
            {
                let mut s = app.settings.borrow_mut();
                s.launcher.initialized = true;
                let apps = &mut s.launcher.custom_apps;
                if let Some(i) = usize::try_from(index).ok().filter(|&i| i < apps.len()) {
                    apps.remove(i);
                }
            }
            Self::apply_and_sync(&app, false, false);
            app.refresh();
        });
        let wk = weak.clone();
        w.on_move_custom_app(move |from, to| {
            let Some(app) = wk.upgrade() else { return };
            {
                let mut s = app.settings.borrow_mut();
                s.launcher.initialized = true;
                let apps = &mut s.launcher.custom_apps;
                if let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to))
                    && from < apps.len()
                    && to < apps.len()
                    && from != to
                {
                    let item = apps.remove(from);
                    apps.insert(to, item);
                }
            }
            Self::apply_and_sync(&app, false, false);
            app.refresh();
        });
        w.on_clear_custom_apps(with(|app| {
            {
                let mut s = app.settings.borrow_mut();
                s.launcher.initialized = true;
                s.launcher.custom_apps.clear();
            }
            Self::apply_and_sync(app, false, false);
            app.refresh();
        }));
        w.on_reset_custom_apps(with(|app| {
            let defaults = app_meta::scan_default_apps();
            {
                let mut s = app.settings.borrow_mut();
                s.launcher.initialized = true;
                s.launcher.custom_apps = defaults;
            }
            Self::apply_and_sync(app, false, false);
            app.refresh();
        }));

        w.on_clear_clipboard(|everything| {
            send_to_main(&ToMain::ClearClipboard(everything));
        });
        w.on_open_data_folder(|| {
            let folder = HSTRING::from(paths::roaming_data_dir().as_os_str());
            let _ = std::fs::create_dir_all(paths::roaming_data_dir());
            unsafe {
                ShellExecuteW(None, w!("open"), &folder, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
            }
        });
        w.on_check_for_updates(|| send_to_main(&ToMain::CheckUpdates));
        w.on_install_update(|| send_to_main(&ToMain::InstallUpdate));
        w.on_restart_to_update(|| send_to_main(&ToMain::RestartToUpdate));
        w.on_open_update(|| send_to_main(&ToMain::OpenUpdate));

        w.window().on_close_requested(move || {
            if let Some(app) = weak.upgrade() {
                if app.pending_save.get() {
                    app.save_now();
                }
                send_to_main(&ToMain::SettingsClosed);
            }
            let _ = slint::quit_event_loop();
            slint::CloseRequestResponse::HideWindow
        });

        window::set_system_handler(move |msg, _wparam, lparam| {
            if msg == WM_CLOSE {
                let _ = slint::quit_event_loop();
                return Some(LRESULT(0));
            }
            if msg == WM_SETTINGCHANGE {
                CURRENT.with(|c| {
                    if let Some(app) = c.borrow().upgrade() {
                        app.apply_window_appearance();
                    }
                });
                return None;
            }
            if msg == WM_COPYDATA
                && let Some(command) = settings_ipc::decode::<ToSettings>(msg, lparam)
            {
                CURRENT.with(|c| {
                    if let Some(app) = c.borrow().upgrade() {
                        match command {
                            ToSettings::HostState(host) => {
                                let settings_changed = host.settings.as_ref().is_some_and(|incoming| {
                                    *incoming != *app.settings.borrow() && !app.save_timer.running()
                                });
                                if let Some(incoming) = host.settings.as_ref()
                                    && settings_changed
                                {
                                    app.settings.replace(incoming.clone());
                                }
                                app.host_state.replace(*host);
                                if settings_changed {
                                    app.refresh();
                                } else {
                                    app.apply_window_appearance();
                                    app.apply_host_state();
                                }
                            }
                            ToSettings::FocusSection(section) => {
                                if section >= 0 {
                                    app.window.set_section(section);
                                }
                                let _ = app.window.show();
                                if let Some(native) = window::find(app.window.window()) {
                                    native.activate();
                                }
                            }
                        }
                    }
                });
                return Some(LRESULT(1));
            }
            None
        });
    }
}

fn main() -> ExitCode {
    logging::init(&paths::local_data_dir().join("logs"));
    let initial_section = parse_section_arg();

    let Some(_instance) = instance::acquire_settings() else {
        let hwnd = window::settings_control_window();
        if !hwnd.is_invalid() {
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            settings_ipc::send(hwnd, &ToSettings::FocusSection(initial_section.unwrap_or(-1)));
        }
        return ExitCode::SUCCESS;
    };

    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if let Err(err) = window::install_settings() {
        tracing::error!(%err, "failed to install settings platform");
        return ExitCode::FAILURE;
    }

    window::create_next_as(WindowKind::Standard);
    let win = match SettingsWindow::new() {
        Ok(win) => win,
        Err(err) => {
            tracing::error!(%err, "failed to create settings window");
            return ExitCode::FAILURE;
        }
    };
    win.set_version(env!("CARGO_PKG_VERSION").into());
    win.set_data_folder(paths::roaming_data_dir().display().to_string().into());
    win.set_app_icon(load_app_icon());
    if let Some(section) = initial_section.filter(|&s| s >= 0) {
        win.set_section(section);
    }

    let (settings, status) = settings::load_from(&settings::settings_path());
    match status {
        LoadStatus::Loaded | LoadStatus::Missing => {}
        LoadStatus::Invalid => tracing::warn!("settings file was invalid; defaults are used and it was backed up"),
        LoadStatus::Newer(version) => {
            tracing::warn!(version, "settings file is from a newer version; it was backed up")
        }
    }

    let app = Rc::new(SettingsApp {
        window: win,
        settings: RefCell::new(settings),
        host_state: RefCell::new(HostState::default()),
        save_timer: slint::Timer::default(),
        pending_save: Cell::new(false),
    });
    CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&app));

    SettingsApp::connect(&app);
    app.refresh();
    let _ = app.window.show();
    if let Some(native) = window::find(app.window.window()) {
        native.activate();
    }
    send_to_main(&ToMain::RequestHostState);

    if let Err(err) = slint::run_event_loop() {
        tracing::error!(%err, "settings event loop failed");
        return ExitCode::FAILURE;
    }
    if app.pending_save.get() {
        app.save_now();
    }
    ExitCode::SUCCESS
}
