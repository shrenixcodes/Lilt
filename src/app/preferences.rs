//! Settings: loading, applying, saving, launching the standalone Settings helper and
//! syncing live changes and global shortcuts.

use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SystemParametersInfoW,
};
use windows::core::BOOL;

use super::App;
use crate::appearance::{self, Fallback, Material};
use crate::hotkey::{self, Shortcut};
use crate::settings::{self, AppearanceMode, LoadStatus, MotionPreference, Settings};
use crate::settings_ipc::{self, HostState, ToMain, ToSettings};
use crate::ui::{AppActions, AppState, Appearance, Theme};
use crate::window;

/// The Clipboard page of the settings window.
pub(super) const CLIPBOARD_SECTION: i32 = 3;

/// Edits are written once they have stopped for this long.
const SAVE_DELAY: Duration = Duration::from_millis(600);

/// Lilt's two global shortcuts. The index matches `recording-target` in the settings
/// window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShortcutKind {
    Island = 0,
    Clipboard = 1,
}

impl ShortcutKind {
    pub(super) fn from_index(index: i32) -> Self {
        if index == 1 { Self::Clipboard } else { Self::Island }
    }

    pub(super) fn id(self) -> i32 {
        match self {
            Self::Island => hotkey::TOGGLE_ID,
            Self::Clipboard => hotkey::CLIPBOARD_ID,
        }
    }

    fn get(self, settings: &Settings) -> Option<String> {
        match self {
            Self::Island => settings.shortcuts.toggle.clone(),
            Self::Clipboard => settings.clipboard.shortcut.clone(),
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Island => Self::Clipboard,
            Self::Clipboard => Self::Island,
        }
    }
}

impl App {
    pub(super) fn load_settings() -> Settings {
        let (settings, status) = settings::load_from(&settings::settings_path());
        match status {
            LoadStatus::Loaded | LoadStatus::Missing => {}
            LoadStatus::Invalid => tracing::warn!("settings file was invalid; defaults are used and it was backed up"),
            LoadStatus::Newer(version) => {
                tracing::warn!(version, "settings file is from a newer version; it was backed up")
            }
        }
        settings
    }

    pub(super) fn connect_preferences(app: &Rc<Self>) {
        let weak = Rc::downgrade(app);
        app.tray.on_open_settings(super::with(&weak, App::open_settings));
        app.island.global::<AppActions>().on_open_settings(super::with(&weak, App::open_settings));
    }

    /// Applies every setting to the running application.
    pub(super) fn apply_settings(app: &Rc<Self>) {
        let settings = app.settings.borrow().clone();
        App::refresh_clock(app);
        App::restart_idle_cycle(app);
        App::update_weather(app);
        let state = app.island.global::<AppState>();
        state.set_compact_width(settings.appearance.compact_width as f32);
        state.set_expanded_width(settings.appearance.expanded_width as f32);
        state.set_allow_drag(settings.position.allow_drag);
        state.set_auto_hide(settings.general.auto_hide);
        state.set_show_media(settings.widgets.media);
        state.set_show_calendar(settings.widgets.calendar);
        state.set_show_system(settings.widgets.system);
        state.set_show_actions(settings.widgets.quick_actions);
        state.set_show_tasks(settings.widgets.tasks);
        app.tasks.set_order(super::tasks::sort_mode(settings.tasks.order));
        state.set_tasks_layout(match settings.tasks.layout {
            settings::TaskLayout::Beside => crate::ui::TasksLayout::Beside,
            settings::TaskLayout::Below => crate::ui::TasksLayout::Below,
        });
        state.set_show_artwork(settings.music.show_artwork);
        state.set_show_progress(settings.music.show_progress);
        state.set_hover_controls(settings.music.hover_controls);
        state.set_launcher_enabled(settings.launcher.enabled);
        if !settings.launcher.enabled {
            app.launcher.reset(&app.island);
        }

        let theme = app.island.global::<Theme>();
        let ambient = settings.ambient.enabled && !settings.performance.low_power;
        theme.set_ambient(if ambient { settings.ambient.intensity as f32 / 100.0 } else { 0.0 });
        theme.set_motion(if reduced_motion(settings.appearance.motion) { 0.0 } else { 1.0 });
        App::update_progress_timer(app);
        App::apply_appearance(app);

        let path = settings.calendar.ics_path.clone();
        let current = app.calendar.borrow().as_ref().map(|c| c.path().to_path_buf());
        match path {
            Some(path) if current.as_ref() != Some(&path) => App::open_calendar(app, &path),
            None if current.is_some() => {
                app.calendar.replace(None);
                app.refresh_agenda();
            }
            _ => {}
        }

        App::apply_clipboard(app);
        app.register_shortcuts();
        app.refresh_fullscreen_state();
        App::update_visibility(app);
        App::update_sampling(app);
    }

    /// Applies the appearance and chooses its material: solid, frosted or the live blur.
    /// Called when settings change and when Windows' transparency or power state does.
    pub(super) fn apply_appearance(app: &Rc<Self>) {
        let settings = app.settings.borrow().clone();
        let env = appearance::Environment::current();
        let (material, mut fallback) = appearance::material(&settings, &env);
        let wanted = material == Material::LiveBlur;
        let live = window::find(app.island.window()).is_some_and(|native| native.set_glass(wanted));
        if wanted && !live {
            fallback = Some(Fallback::Failed);
        }
        let theme = app.island.global::<Theme>();
        theme.set_appearance(ui_appearance(settings.appearance.theme));
        theme.set_live_blur(live);
        theme.set_glass_transparency(settings.appearance.glass_transparency as f32 / 100.0);
        theme.set_hue_gradient(settings.appearance.ui_hue_gradient as f32 / 100.0);
        app.glass_fallback.set(fallback);
        app.window_blur.set(live && appearance::window_backdrop_supported(&env));
        if material != Material::Solid {
            tracing::debug!(?material, live, ?fallback, "appearance applied");
        }
        app.apply_window_appearance();
        app.apply_glass_tint();
        App::update_glass_sampling(app);
    }

    pub(super) fn apply_window_appearance(&self) {
        self.refresh_settings_window();
    }

    /// Registers both shortcuts and remembers why one could not be.
    pub(super) fn register_shortcuts(&self) {
        for kind in [ShortcutKind::Island, ShortcutKind::Clipboard] {
            let problem = self.register_shortcut(kind);
            self.shortcut_problem.borrow_mut()[kind as usize] = problem;
        }
    }

    /// Registers one configured shortcut. Returns an explanation if it could not be.
    fn register_shortcut(&self, kind: ShortcutKind) -> Option<String> {
        let control = window::control_window();
        hotkey::unregister(control, kind.id());
        // The shelf's shortcut is only needed while the shelf is on.
        if kind == ShortcutKind::Clipboard && !self.settings.borrow().clipboard.show {
            return None;
        }
        let text = kind.get(&self.settings.borrow())?;
        let Some(shortcut) = Shortcut::parse(&text) else {
            return Some(format!("{text} is not a supported shortcut."));
        };
        if kind == ShortcutKind::Clipboard
            && kind.other().get(&self.settings.borrow()).as_deref() == Some(text.as_str())
        {
            return Some(format!("{shortcut} already expands the island."));
        }
        match shortcut.register(control, kind.id()) {
            Ok(()) => None,
            Err(err) => {
                tracing::warn!(%err, shortcut = %shortcut, "shortcut unavailable");
                Some(format!("{shortcut} is already used by another app."))
            }
        }
    }

    /// Persists the settings shortly after the last change.
    pub(super) fn schedule_save(app: &Rc<Self>) {
        let weak = Rc::downgrade(app);
        app.save_timer.start(slint::TimerMode::SingleShot, SAVE_DELAY, move || {
            if let Some(app) = weak.upgrade() {
                app.save_now();
            }
        });
    }

    pub(super) fn save_now(&self) {
        self.save_timer.stop();
        if let Err(err) = settings::save_to(&settings::settings_path(), &self.settings.borrow()) {
            tracing::warn!(%err, "settings could not be saved");
        }
    }

    /// Opens the settings helper process on a specific section.
    pub(super) fn open_settings_at(app: &Rc<Self>, section: i32) {
        App::set_expanded(app, false);
        let hwnd = window::settings_control_window();
        if !hwnd.is_invalid() {
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            settings_ipc::send(hwnd, &ToSettings::FocusSection(section));
            app.refresh_settings_window();
            if app.settings.borrow().clipboard.show {
                App::refresh_clipboard_usage(app);
            }
            return;
        }
        if app.save_timer.running() {
            app.save_now();
        }
        let Some(exe) = std::env::current_exe().ok().map(|p| p.with_file_name("lilt-settings.exe")) else {
            tracing::warn!("could not resolve lilt-settings.exe path");
            return;
        };
        let mut cmd = std::process::Command::new(&exe);
        if section >= 0 {
            cmd.arg("--section").arg(section.to_string());
        }
        if let Err(err) = cmd.spawn() {
            tracing::warn!(%err, path = %exe.display(), "could not launch settings helper");
        }
        if app.settings.borrow().clipboard.show {
            App::refresh_clipboard_usage(app);
        }
    }

    pub(super) fn open_settings(app: &Rc<Self>) {
        Self::open_settings_at(app, -1);
    }

    /// Pushes current runtime state to the Settings helper if it is open.
    pub(super) fn refresh_settings_window(&self) {
        let hwnd = window::settings_control_window();
        if hwnd.is_invalid() {
            return;
        }
        let state = self.island.global::<AppState>();
        let theme = self.island.global::<Theme>();
        let note = match self.glass_fallback.get() {
            Some(Fallback::UserReduced) | None => String::new(),
            Some(reason) => reason.explanation().to_owned(),
        };
        let host = HostState {
            clipboard_usage: self.clipboard_usage.borrow().clone(),
            update_checking: state.get_update_checking(),
            update_available: state.get_update_available(),
            update_downloading: state.get_update_downloading(),
            update_progress: state.get_update_progress(),
            update_ready: state.get_update_ready(),
            update_version: state.get_update_version().to_string(),
            update_message: state.get_update_message().to_string(),
            shortcut_messages: self.shortcut_problem.borrow().clone(),
            appearance_note: note,
            window_blur: self.window_blur.get(),
            smoked_alpha: theme.get_smoked_alpha(),
            glass_alpha: theme.get_glass_alpha(),
            settings: Some(self.settings.borrow().clone()),
        };
        settings_ipc::send(hwnd, &ToSettings::HostState(Box::new(host)));
    }

    pub(super) fn handle_settings_ipc(app: &Rc<Self>, command: ToMain) {
        match command {
            ToMain::ApplySettings { settings, save_now, reset_place } => {
                let custom_apps_changed = app.settings.borrow().launcher.custom_apps != settings.launcher.custom_apps;
                app.settings.replace(*settings);
                if custom_apps_changed {
                    app.launcher.detect_apps(&app.settings.borrow());
                    app.launcher.publish(&app.island);
                }
                App::apply_settings(app);
                if reset_place {
                    app.place();
                }
                if save_now {
                    app.save_now();
                } else {
                    App::schedule_save(app);
                }
                app.refresh_settings_window();
            }
            ToMain::PauseHotkey(target) => {
                app.register_shortcuts();
                hotkey::unregister(window::control_window(), ShortcutKind::from_index(target).id());
            }
            ToMain::RegisterShortcuts => {
                app.register_shortcuts();
                app.refresh_settings_window();
            }
            ToMain::ClearClipboard(everything) => {
                App::clear_clipboard(app, everything);
            }
            ToMain::RefreshClipboardUsage => {
                if app.settings.borrow().clipboard.show {
                    App::refresh_clipboard_usage(app);
                }
            }
            ToMain::CheckUpdates => {
                App::check_updates(app, false);
            }
            ToMain::InstallUpdate => {
                App::install_update(app);
            }
            ToMain::RestartToUpdate => {
                App::restart_to_update(app);
            }
            ToMain::OpenUpdate => {
                App::open_update(app);
            }
            ToMain::RequestHostState => {
                app.refresh_settings_window();
                if app.settings.borrow().clipboard.show {
                    App::refresh_clipboard_usage(app);
                }
            }
            ToMain::SettingsClosed => {
                app.register_shortcuts();
                app.schedule_trim_working_set(Duration::from_millis(300));
            }
        }
    }
}

/// Whether animations should be reduced, honouring "Animation effects" in Windows.
pub(super) fn reduced_motion(preference: MotionPreference) -> bool {
    match preference {
        MotionPreference::Reduced => true,
        MotionPreference::Full => false,
        MotionPreference::System => {
            let mut enabled = BOOL(1);
            let ok = unsafe {
                SystemParametersInfoW(
                    SPI_GETCLIENTAREAANIMATION,
                    0,
                    Some(&mut enabled as *mut BOOL as *mut _),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
            };
            ok.is_ok() && !enabled.as_bool()
        }
    }
}

fn ui_appearance(mode: AppearanceMode) -> Appearance {
    match mode {
        AppearanceMode::Midnight => Appearance::Midnight,
        AppearanceMode::SmokedGlass => Appearance::SmokedGlass,
        AppearanceMode::LiquidGlass => Appearance::LiquidGlass,
    }
}
