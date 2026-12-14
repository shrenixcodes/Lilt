//! Idle clock/date carousel and weather for a manually selected place.
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use slint::ComponentHandle;

use super::{App, post};
use crate::settings::WeatherLocation;
use crate::ui::{AppState, Theme};
use crate::weather;

/// Previous weather readings stay visible across transient refresh failures for up to 2 hours.
const WEATHER_STALE_AFTER: Duration = Duration::from_secs(2 * 60 * 60);

#[derive(Clone, Copy, Debug)]
struct CachedWeather {
    location: WeatherLocation,
    reading: weather::Reading,
    fetched_at: SystemTime,
}

#[derive(Default)]
struct WeatherState {
    location: Option<WeatherLocation>,
    fahrenheit: bool,
    cached: Option<CachedWeather>,
    request_id: u64,
}

impl WeatherState {
    fn sync_settings(&mut self, location: Option<WeatherLocation>, fahrenheit: bool) -> (bool, Option<String>) {
        let mut text_update = None;
        let mut should_fetch = false;

        if self.location != location {
            self.location = location;
            self.cached = None;
            self.request_id = self.request_id.wrapping_add(1);
            text_update = Some(String::new());
            should_fetch = location.is_some();
        }

        if self.fahrenheit != fahrenheit {
            self.fahrenheit = fahrenheit;
            if let Some(cached) = self.cached {
                text_update = Some(weather::format_reading(cached.reading, fahrenheit));
            }
        }

        (should_fetch, text_update)
    }

    fn begin_refresh(&mut self) -> Option<(u64, WeatherLocation)> {
        let location = self.location?;
        self.request_id = self.request_id.wrapping_add(1);
        Some((self.request_id, location))
    }

    fn finish_refresh(
        &mut self,
        request_id: u64,
        location: WeatherLocation,
        result: Option<weather::Reading>,
        now: SystemTime,
    ) -> Option<String> {
        if self.request_id != request_id || self.location != Some(location) {
            return None;
        }
        match result {
            Some(reading) => {
                self.cached = Some(CachedWeather { location, reading, fetched_at: now });
                Some(weather::format_reading(reading, self.fahrenheit))
            }
            None => match self.cached {
                Some(cached) if cached.location == location && !is_stale(cached.fetched_at, now) => None,
                _ => {
                    self.cached = None;
                    Some(String::new())
                }
            },
        }
    }
}

fn is_stale(fetched_at: SystemTime, now: SystemTime) -> bool {
    now.duration_since(fetched_at).map_or(true, |age| age >= WEATHER_STALE_AFTER)
}

thread_local! {
    static WEATHER_STATE: RefCell<WeatherState> = RefCell::new(WeatherState::default());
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
        Self::update_weather(app);
        let weak = Rc::downgrade(app);
        app.weather_timer.start(slint::TimerMode::Repeated, Duration::from_secs(20 * 60), move || {
            if weak.upgrade().is_some() {
                Self::refresh_weather();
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

    fn apply_weather_text(app: &Rc<Self>, text: String) {
        let state = app.island.global::<AppState>();
        let cleared = text.is_empty();
        state.set_weather(text.into());
        if cleared && state.get_idle_index() == 2 {
            Self::restart_idle_cycle(app);
        }
    }

    pub(super) fn update_weather(app: &Rc<Self>) {
        let (location, fahrenheit) = {
            let s = app.settings.borrow();
            (s.weather_location, s.clock.weather_fahrenheit)
        };
        let (should_fetch, text_update) = WEATHER_STATE.with(|w| w.borrow_mut().sync_settings(location, fahrenheit));
        if let Some(text) = text_update {
            Self::apply_weather_text(app, text);
        }
        if should_fetch {
            Self::refresh_weather();
        }
    }

    fn refresh_weather() {
        let Some((request_id, location)) = WEATHER_STATE.with(|w| w.borrow_mut().begin_refresh()) else {
            return;
        };
        if let Err(error) = std::thread::Builder::new().name("lilt-weather".into()).spawn(move || {
            let reading = weather::fetch_weather(location);
            if reading.is_none() {
                tracing::warn!("Weather unavailable; keeping any recent reading until stale");
            }
            post(move |app| {
                let update = WEATHER_STATE
                    .with(|w| w.borrow_mut().finish_refresh(request_id, location, reading, SystemTime::now()));
                if let Some(text) = update {
                    Self::apply_weather_text(app, text);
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

    #[test]
    fn weather_cache_keeps_fresh_reading_on_failed_refresh_and_clears_when_stale() {
        let kolkata = WeatherLocation::new(22.57, 88.36).unwrap();
        let tokyo = WeatherLocation::new(35.68, 139.69).unwrap();
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let reading = weather::Reading { celsius: 25.0, description: "Clear" };

        let mut ws = WeatherState::default();
        assert_eq!(ws.sync_settings(Some(kolkata), false), (true, Some(String::new())));

        // First fetch succeeds.
        let (req1, loc1) = ws.begin_refresh().unwrap();
        assert_eq!(ws.finish_refresh(req1, loc1, Some(reading), t0), Some("25\u{00b0}C \u{00b7} Clear".into()));

        // Transient failure 20 minutes later keeps the existing reading (no blanking).
        let (req2, loc2) = ws.begin_refresh().unwrap();
        assert_eq!(ws.finish_refresh(req2, loc2, None, t0 + Duration::from_secs(20 * 60)), None);

        // Switching to Fahrenheit reformats the cached reading without fetching.
        assert_eq!(ws.sync_settings(Some(kolkata), true), (false, Some("77\u{00b0}F \u{00b7} Clear".into())));

        // Failure beyond the staleness threshold clears the outdated reading.
        let (req3, loc3) = ws.begin_refresh().unwrap();
        assert_eq!(ws.finish_refresh(req3, loc3, None, t0 + WEATHER_STALE_AFTER), Some(String::new()));

        // Changing location clears the old city immediately and ignores stale in-flight replies.
        let (req4, loc4) = ws.begin_refresh().unwrap();
        assert_eq!(ws.sync_settings(Some(tokyo), true), (true, Some(String::new())));
        assert_eq!(ws.finish_refresh(req4, loc4, Some(reading), t0 + Duration::from_secs(5)), None);
    }
}
