//! Idle clock/date carousel and weather for a manually selected place.
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

use super::{App, post};
use crate::settings::WeatherLocation;
use crate::ui::{AppState, Theme};
use crate::weather;

thread_local! {
    static WEATHER_LOCATION: std::cell::Cell<Option<WeatherLocation>> = const { std::cell::Cell::new(None) };
}

impl App {
    pub(super) fn connect_idle(app: &Rc<Self>) {
        let weak = Rc::downgrade(app);
        app.island.global::<crate::ui::AppActions>().on_idle_changed(move |active| {
            if let Some(app) = weak.upgrade() {
                Self::idle_changed(&app, active);
            }
        });
        let state = app.island.global::<AppState>();
        let media = state.get_media();
        let media_mode = state.get_show_media()
            && (state.get_media_grace()
                || (media.availability == crate::ui::MediaAvailability::Active
                    && (media.playing || state.get_pointer_inside())));
        Self::idle_changed(app, state.get_on_screen() && !state.get_expanded() && !media_mode);
        Self::refresh_weather(app);
        let weak = Rc::downgrade(app);
        app.weather_timer.start(slint::TimerMode::Repeated, Duration::from_secs(20 * 60), move || {
            if let Some(app) = weak.upgrade() {
                Self::refresh_weather(&app);
            }
        });
    }

    fn idle_changed(app: &Rc<Self>, active: bool) {
        if app.idle_active.replace(active) != active {
            Self::restart_idle_cycle(app);
        }
    }

    pub(super) fn restart_idle_cycle(app: &Rc<Self>) {
        app.idle_timer.stop();
        app.idle_transition_timer.stop();
        let state = app.island.global::<AppState>();
        state.set_idle_index(0);
        state.set_idle_visible(true);
        Self::schedule_idle_item(app);
    }

    fn schedule_idle_item(app: &Rc<Self>) {
        let settings = app.settings.borrow().clock.clone();
        if !app.idle_active.get() || !settings.cycle_enabled {
            return;
        }
        let wait = idle_hold(&settings, app.island.global::<AppState>().get_idle_index());
        let weak = Rc::downgrade(app);
        app.idle_timer.start(slint::TimerMode::SingleShot, wait, move || {
            let Some(app) = weak.upgrade() else { return };
            if !app.idle_active.get() {
                return;
            }
            app.island.global::<AppState>().set_idle_visible(false);
            let weak = Rc::downgrade(&app);
            let delay = if app.island.global::<Theme>().get_motion() > 0.0 { 220 } else { 1 };
            app.idle_transition_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(delay), move || {
                let Some(app) = weak.upgrade() else { return };
                if !app.idle_active.get() {
                    return;
                }
                let state = app.island.global::<AppState>();
                let count = if state.get_weather().is_empty() { 2 } else { 3 };
                state.set_idle_index((state.get_idle_index() + 1) % count);
                state.set_idle_visible(true);
                Self::schedule_idle_item(&app);
            });
        });
    }

    pub(super) fn update_weather_location(app: &Rc<Self>) {
        let location = app.settings.borrow().weather_location;
        if WEATHER_LOCATION.with(|last| last.get() != location) {
            Self::refresh_weather(app);
        }
    }

    fn refresh_weather(app: &Rc<Self>) {
        let location = app.settings.borrow().weather_location;
        WEATHER_LOCATION.with(|last| last.set(location));
        let state = app.island.global::<AppState>();
        state.set_weather("".into());
        if state.get_idle_index() == 2 {
            Self::restart_idle_cycle(app);
        }
        let Some(location) = location else { return };
        if let Err(error) = std::thread::Builder::new().name("lilt-weather".into()).spawn(move || {
            let weather = weather::fetch_weather(location);
            if weather.is_none() {
                tracing::warn!("Weather unavailable; showing clock and date until the next refresh");
            }
            post(move |app| {
                if app.settings.borrow().weather_location == Some(location) {
                    app.island.global::<AppState>().set_weather(weather.unwrap_or_default().into());
                }
            });
        }) {
            tracing::warn!(%error, "Could not start weather refresh");
        }
    }
}

fn idle_hold(settings: &crate::settings::Clock, index: i32) -> Duration {
    Duration::from_secs(if index == 0 { settings.clock_seconds } else { settings.item_seconds }.clamp(3, 60) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_hold_starts_at_seven_seconds_and_item_timing_is_independent() {
        let mut settings = crate::settings::Clock::default();
        assert_eq!(idle_hold(&settings, 0), Duration::from_secs(7));
        assert_eq!(idle_hold(&settings, 1), Duration::from_secs(5));
        settings.clock_seconds = 12;
        settings.item_seconds = 4;
        assert_eq!(idle_hold(&settings, 0), Duration::from_secs(12));
        assert_eq!(idle_hold(&settings, 2), Duration::from_secs(4));
    }
}
