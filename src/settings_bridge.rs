//! Converts between persisted `Settings` and `SettingsWindow`'s `SettingsData` model.

use slint::{ModelRc, SharedString, VecModel};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::BOOL;

use crate::settings::{self, AppearanceMode, ClipboardRetention, MotionPreference, Settings};
use crate::settings_ui::{Appearance, SettingsData};
use crate::window::placement;

pub fn ui_appearance(mode: AppearanceMode) -> Appearance {
    match mode {
        AppearanceMode::Midnight => Appearance::Midnight,
        AppearanceMode::SmokedGlass => Appearance::SmokedGlass,
        AppearanceMode::LiquidGlass => Appearance::LiquidGlass,
    }
}

/// The appearance's card in the settings window, in the order shown.
pub fn appearance_index(mode: AppearanceMode) -> i32 {
    match mode {
        AppearanceMode::Midnight => 0,
        AppearanceMode::SmokedGlass => 1,
        AppearanceMode::LiquidGlass => 2,
    }
}

pub fn motion_index(preference: MotionPreference) -> i32 {
    match preference {
        MotionPreference::System => 0,
        MotionPreference::Reduced => 1,
        MotionPreference::Full => 2,
    }
}

pub fn sync_string_model(
    current: ModelRc<SharedString>,
    next: Vec<SharedString>,
    apply: impl FnOnce(ModelRc<SharedString>),
) {
    use slint::Model;
    if current.row_count() == next.len()
        && next.iter().enumerate().all(|(i, item)| current.row_data(i).as_ref() == Some(item))
    {
        return;
    }
    if let Some(model) = current.as_any().downcast_ref::<VecModel<SharedString>>() {
        model.set_vec(next);
    } else {
        apply(ModelRc::new(VecModel::from(next)));
    }
}

/// Whether animations should be reduced, honouring "Animation effects" in Windows.
pub fn reduced_motion(preference: MotionPreference) -> bool {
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

pub fn to_data(s: &Settings, monitors: &[placement::Monitor], launch_at_startup: bool) -> SettingsData {
    let monitor = s
        .position
        .monitor
        .as_ref()
        .and_then(|device| monitors.iter().position(|m| &m.device == device))
        .map_or(0, |i| i as i32 + 1);
    SettingsData {
        appearance: appearance_index(s.appearance.theme),
        time_format: s.clock.time_format as i32,
        date_format: s.clock.date_format as i32,
        idle_cycle: s.clock.cycle_enabled,
        clock_seconds: s.clock.clock_seconds as i32,
        item_seconds: s.clock.item_seconds as i32,
        weather_fahrenheit: s.clock.weather_fahrenheit,
        weather_location_name: s.weather_location_name.as_str().into(),
        weather_selected: s.weather_location.is_some(),
        weather_latitude: s.weather_location.map_or(0.0, |p| p.latitude as f32),
        weather_longitude: s.weather_location.map_or(0.0, |p| p.longitude as f32),
        reduce_transparency: s.appearance.reduce_transparency,
        glass_transparency: s.appearance.glass_transparency as i32,
        ui_hue_gradient: s.appearance.ui_hue_gradient as i32,
        auto_collapse: s.general.auto_collapse,
        auto_collapse_seconds: s.general.auto_collapse_seconds as i32,
        collapse_on_outside_click: s.general.collapse_on_outside_click,
        activity_banners: s.general.activity_banners,
        auto_hide: s.general.auto_hide,
        compact_width: s.appearance.compact_width as i32,
        expanded_width: s.appearance.expanded_width as i32,
        motion: motion_index(s.appearance.motion),
        monitor,
        top_margin: s.position.top_margin as i32,
        offset_x: s.position.offset_x,
        allow_drag: s.position.allow_drag,
        show_media: s.widgets.media,
        show_calendar: s.widgets.calendar,
        show_system: s.widgets.system,
        show_actions: s.widgets.quick_actions,
        show_tasks: s.widgets.tasks,
        tasks_below: s.tasks.layout == settings::TaskLayout::Below,
        show_artwork: s.music.show_artwork,
        show_progress: s.music.show_progress,
        hover_controls: s.music.hover_controls,
        ambient_enabled: s.ambient.enabled,
        ambient_intensity: s.ambient.intensity as i32,
        low_power: s.performance.low_power,
        hide_in_fullscreen: s.performance.hide_in_fullscreen,
        launch_at_startup,
        shortcut: s.shortcuts.toggle.clone().unwrap_or_default().into(),
        calendar_path: s.calendar.ics_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default().into(),
        show_clipboard: s.clipboard.show,
        launcher_enabled: s.launcher.enabled,
        clipboard_capture: s.clipboard.capture,
        clipboard_skip_secrets: s.clipboard.skip_secrets,
        clipboard_skip_unknown: s.clipboard.skip_unknown_sources,
        clipboard_retention: ClipboardRetention::ALL.iter().position(|r| *r == s.clipboard.retention).unwrap_or(2)
            as i32,
        clipboard_max_items: s.clipboard.max_items as i32,
        clipboard_shortcut: s.clipboard.shortcut.clone().unwrap_or_default().into(),
    }
}

/// Settings edited in the window. Shortcut and calendar file changes are carried over from `previous`.
pub fn from_data(d: &SettingsData, monitors: &[placement::Monitor], previous: &Settings) -> Settings {
    let mut s = previous.clone();
    s.clock.time_format = d.time_format.clamp(0, 2) as u8;
    s.clock.date_format = d.date_format.clamp(0, 2) as u8;
    s.clock.cycle_enabled = d.idle_cycle;
    s.clock.clock_seconds = d.clock_seconds.clamp(3, 60) as u32;
    s.clock.item_seconds = d.item_seconds.clamp(3, 60) as u32;
    s.clock.weather_fahrenheit = d.weather_fahrenheit;
    s.appearance.theme = match d.appearance {
        1 => AppearanceMode::SmokedGlass,
        2 => AppearanceMode::LiquidGlass,
        _ => AppearanceMode::Midnight,
    };
    s.appearance.reduce_transparency = d.reduce_transparency;
    s.appearance.glass_transparency = d.glass_transparency.clamp(0, 100) as u32;
    s.appearance.ui_hue_gradient = d.ui_hue_gradient.clamp(0, 100) as u32;
    s.general.auto_collapse = d.auto_collapse;
    s.general.auto_collapse_seconds = d.auto_collapse_seconds.max(0) as u32;
    s.general.collapse_on_outside_click = d.collapse_on_outside_click;
    s.general.activity_banners = d.activity_banners;
    s.general.auto_hide = d.auto_hide;
    s.appearance.compact_width = d.compact_width.max(0) as u32;
    s.appearance.expanded_width = d.expanded_width.max(0) as u32;
    s.appearance.motion = match d.motion {
        1 => MotionPreference::Reduced,
        2 => MotionPreference::Full,
        _ => MotionPreference::System,
    };
    s.position.monitor = usize::try_from(d.monitor - 1).ok().and_then(|i| monitors.get(i)).map(|m| m.device.clone());
    s.position.top_margin = d.top_margin.max(0) as u32;
    s.position.allow_drag = d.allow_drag;
    s.widgets.media = d.show_media;
    s.widgets.calendar = d.show_calendar;
    s.widgets.system = d.show_system;
    s.widgets.quick_actions = d.show_actions;
    s.widgets.tasks = d.show_tasks;
    s.tasks.layout = if d.tasks_below { settings::TaskLayout::Below } else { settings::TaskLayout::Beside };
    s.music.show_artwork = d.show_artwork;
    s.music.show_progress = d.show_progress;
    s.music.hover_controls = d.hover_controls;
    s.ambient.enabled = d.ambient_enabled;
    s.ambient.intensity = d.ambient_intensity.max(0) as u32;
    s.performance.low_power = d.low_power;
    s.performance.hide_in_fullscreen = d.hide_in_fullscreen;
    s.launcher.enabled = d.launcher_enabled;
    s.clipboard.show = d.show_clipboard;
    if d.clipboard_capture != s.clipboard.capture {
        s.clipboard.capture = d.clipboard_capture;
        // Turning capture on or off here answers the shelf's first-use question.
        s.clipboard.introduced = true;
    }
    s.clipboard.skip_secrets = d.clipboard_skip_secrets;
    s.clipboard.skip_unknown_sources = d.clipboard_skip_unknown;
    s.clipboard.retention = usize::try_from(d.clipboard_retention)
        .ok()
        .and_then(|i| ClipboardRetention::ALL.get(i))
        .copied()
        .unwrap_or_default();
    // In steps of 50, as the slider moves.
    s.clipboard.max_items = ((d.clipboard_max_items.max(0) as u32 + 25) / 50) * 50;
    s.sanitize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_through_the_window_model() {
        let monitors = vec![placement::Monitor {
            device: r"\\.\DISPLAY2".into(),
            bounds: Default::default(),
            work: Default::default(),
            scale: 1.0,
            primary: false,
        }];
        let mut s = Settings::default();
        s.position.monitor = Some(r"\\.\DISPLAY2".into());
        s.clock.weather_fahrenheit = true;
        s.general.auto_hide = true;
        s.ambient.intensity = 35;
        s.appearance.motion = MotionPreference::Reduced;
        s.appearance.theme = AppearanceMode::LiquidGlass;
        s.appearance.reduce_transparency = true;
        s.appearance.glass_transparency = 80;
        s.appearance.ui_hue_gradient = 25;
        s.widgets.system = false;
        s.shortcuts.toggle = Some("Ctrl+Alt+K".into());
        let data = to_data(&s, &monitors, false);
        assert_eq!(data.monitor, 1);
        assert_eq!(from_data(&data, &monitors, &s), s);
    }

    #[test]
    fn appearance_choice_maps_to_the_settings() {
        let mut data = to_data(&Settings::default(), &[], false);
        assert_eq!(data.appearance, 0);
        data.appearance = 1;
        assert_eq!(from_data(&data, &[], &Settings::default()).appearance.theme, AppearanceMode::SmokedGlass);
        data.appearance = 2;
        assert_eq!(from_data(&data, &[], &Settings::default()).appearance.theme, AppearanceMode::LiquidGlass);
        for mode in [AppearanceMode::Midnight, AppearanceMode::SmokedGlass, AppearanceMode::LiquidGlass] {
            let mut s = Settings::default();
            s.appearance.theme = mode;
            assert_eq!(from_data(&to_data(&s, &[], false), &[], &s).appearance.theme, mode);
        }
        // An index this version does not know is treated as Midnight.
        data.appearance = 7;
        assert_eq!(from_data(&data, &[], &Settings::default()).appearance.theme, AppearanceMode::Midnight);
    }

    #[test]
    fn missing_monitor_falls_back_to_primary() {
        let mut s = Settings::default();
        s.position.monitor = Some(r"\\.\DISPLAY9".into());
        assert_eq!(to_data(&s, &[], false).monitor, 0);
    }

    #[test]
    fn window_values_are_clamped() {
        let mut data = to_data(&Settings::default(), &[], false);
        data.expanded_width = 10_000;
        data.ambient_intensity = -5;
        let s = from_data(&data, &[], &Settings::default());
        assert_eq!(s.appearance.expanded_width, settings::limits::EXPANDED_WIDTH.1);
        assert_eq!(s.ambient.intensity, 0);
    }
}
