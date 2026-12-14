use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use super::App;
use crate::ui::{AppActions, AppState};
use crate::updates;

#[derive(Clone)]
struct StagedUpdate {
    version: String,
    path: PathBuf,
    sha256: String,
}

thread_local! {
    /// The latest release we found, kept so the "Download update" action can fetch it.
    static LATEST: RefCell<Option<updates::Release>> = const { RefCell::new(None) };
    /// A downloaded, SHA-256-verified installer waiting for the user to restart.
    static STAGED: RefCell<Option<StagedUpdate>> = const { RefCell::new(None) };
}

impl App {
    pub(super) fn connect_updates(app: &Rc<Self>) {
        let weak = Rc::downgrade(app);
        app.island.global::<AppActions>().on_check_for_updates(move || {
            if let Some(app) = weak.upgrade() {
                App::check_updates(&app, false);
            }
        });
        let weak = Rc::downgrade(app);
        app.island.global::<AppActions>().on_open_update(move || {
            if let Some(app) = weak.upgrade() {
                App::open_update(&app);
            }
        });

        let weak = Rc::downgrade(app);
        app.island.global::<AppActions>().on_install_update(move || {
            if let Some(app) = weak.upgrade() {
                App::install_update(&app);
            }
        });

        let weak = Rc::downgrade(app);
        app.island.global::<AppActions>().on_restart_to_update(move || {
            if let Some(app) = weak.upgrade() {
                App::restart_to_update(&app);
            }
        });

        let weak = Rc::downgrade(app);
        app.island.global::<AppActions>().on_dismiss_update_banner(move || {
            if let Some(app) = weak.upgrade() {
                app.island.global::<AppState>().set_update_banner_dismissed(true);
            }
        });

        let weak = Rc::downgrade(app);
        app.update_timer.start(slint::TimerMode::Repeated, Duration::from_secs(30 * 60), move || {
            if let Some(app) = weak.upgrade() {
                App::check_updates(&app, false);
            }
        });
        App::check_updates(app, !cfg!(feature = "dev-build"));
    }

    pub(super) fn open_update(app: &Rc<Self>) {
        App::set_expanded(app, false);
        let url = HSTRING::from(updates::RELEASES_URL);
        let result = unsafe { ShellExecuteW(None, w!("open"), &url, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        if result.0 as isize <= 32 {
            tracing::warn!(code = result.0 as isize, "could not open GitHub updates");
        }
    }

    fn refresh_settings_updates(&self) {
        self.refresh_settings_window();
    }

    pub(super) fn check_updates(app: &Rc<Self>, download_on_found: bool) {
        if app.update_checking.get() || app.update_downloading.get() {
            return;
        }
        let state = app.island.global::<AppState>();
        app.update_checking.set(true);
        state.set_update_checking(true);
        state.set_update_message("Checking GitHub…".into());
        app.refresh_settings_updates();
        std::thread::spawn(move || {
            let result = updates::latest_release();
            super::post(move |app| {
                app.update_checking.set(false);
                let state = app.island.global::<AppState>();
                state.set_update_checking(false);
                match result {
                    Ok(release) => {
                        let available = updates::newer_version(updates::LOCAL_VERSION, &release.version);
                        let already_staged = STAGED.with(|slot| {
                            slot.borrow().as_ref().is_some_and(|s| s.version == release.version && s.path.is_file())
                        });
                        if available && already_staged {
                            state.set_update_available(true);
                            state.set_update_ready(true);
                            state.set_update_progress(100);
                            state.set_update_version(release.version.as_str().into());
                            state.set_update_message(
                                format!("Update {} ready — restart to install", release.version).into(),
                            );
                            LATEST.with(|slot| slot.replace(Some(release)));
                            app.refresh_settings_updates();
                            return;
                        }
                        STAGED.with(|slot| slot.replace(None));
                        state.set_update_ready(false);
                        state.set_update_progress(-1);
                        state.set_update_banner_dismissed(false);
                        state.set_update_available(available);
                        state.set_update_version(if available { release.version.as_str().into() } else { "".into() });
                        state.set_update_message(
                            if available {
                                format!("Update to {} available", release.version)
                            } else {
                                "Up to date".to_string()
                            }
                            .into(),
                        );
                        LATEST.with(|slot| slot.replace(Some(release)));
                        if available && download_on_found {
                            App::install_update(app);
                            return;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "GitHub update check failed");
                        let staged = STAGED.with(|slot| slot.borrow().clone());
                        if let Some(staged) = staged.filter(|s| s.path.is_file()) {
                            state.set_update_available(true);
                            state.set_update_ready(true);
                            state.set_update_progress(100);
                            state.set_update_version(staged.version.as_str().into());
                            state.set_update_message(
                                format!("Update {} ready — restart to install", staged.version).into(),
                            );
                        } else {
                            STAGED.with(|slot| slot.replace(None));
                            state.set_update_available(false);
                            state.set_update_ready(false);
                            state.set_update_progress(-1);
                            state.set_update_message("Could not check for updates".into());
                        }
                    }
                }
                app.refresh_settings_updates();
            });
        });
    }

    pub(super) fn install_update(app: &Rc<Self>) {
        if app.update_downloading.get() {
            return;
        }
        let release = LATEST.with(|slot| slot.borrow().clone());
        let Some(release) = release else {
            app.island.global::<AppState>().set_update_message("Nothing downloaded yet".into());
            app.refresh_settings_updates();
            return;
        };
        let already_staged = STAGED
            .with(|slot| slot.borrow().as_ref().is_some_and(|s| s.version == release.version && s.path.is_file()));
        if already_staged {
            let state = app.island.global::<AppState>();
            state.set_update_ready(true);
            state.set_update_progress(100);
            state.set_update_banner_dismissed(false);
            state.set_update_version(release.version.as_str().into());
            state.set_update_message(format!("Update {} ready — restart to install", release.version).into());
            app.refresh_settings_updates();
            return;
        }
        let Some(url) = release.installer_url.clone() else {
            app.island
                .global::<AppState>()
                .set_update_message("This release has no Windows installer; open GitHub to download it.".into());
            app.refresh_settings_updates();
            return;
        };
        let sha_url = release.sha256_url.clone();
        let asset_sha256 = release.installer_sha256.clone();
        let expected_size = release.installer_size;
        let version = release.version.clone();
        let target = updates::installer_target(&version);
        let initial_progress = if expected_size > 0 { 0 } else { -1 };

        app.update_downloading.set(true);
        let state = app.island.global::<AppState>();
        state.set_update_downloading(true);
        state.set_update_ready(false);
        state.set_update_progress(initial_progress);
        state.set_update_version(version.as_str().into());
        state.set_update_message(
            if initial_progress == 0 {
                format!("Downloading {version}… 0%")
            } else {
                format!("Downloading {version}…")
            }
            .into(),
        );
        app.refresh_settings_updates();

        std::thread::spawn(move || {
            let outcome = download_and_verify(
                &version,
                &url,
                sha_url.as_deref(),
                asset_sha256.as_deref(),
                expected_size,
                &target,
            );
            super::post(move |app| {
                let state = app.island.global::<AppState>();
                app.update_downloading.set(false);
                state.set_update_downloading(false);
                match outcome {
                    Ok(sha256) => {
                        STAGED.with(|slot| {
                            slot.replace(Some(StagedUpdate { version: version.clone(), path: target, sha256 }))
                        });
                        state.set_update_progress(100);
                        state.set_update_ready(true);
                        state.set_update_banner_dismissed(false);
                        state.set_update_version(version.as_str().into());
                        state.set_update_message(format!("Update {version} ready — restart to install").into());
                    }
                    Err(error) => {
                        tracing::warn!(%error, "update download failed");
                        STAGED.with(|slot| slot.replace(None));
                        state.set_update_progress(-1);
                        state.set_update_ready(false);
                        state.set_update_message(format!("Update failed: {error}").into());
                    }
                }
                app.refresh_settings_updates();
            });
        });
    }

    pub(super) fn restart_to_update(app: &Rc<Self>) {
        if app.update_downloading.get() {
            return;
        }
        let staged = STAGED.with(|slot| slot.borrow().clone());
        let Some(staged) = staged else {
            app.island.global::<AppState>().set_update_message("No downloaded update ready yet.".into());
            app.refresh_settings_updates();
            return;
        };
        let verified = staged.path.is_file()
            && updates::sha256_of(&staged.path).is_ok_and(|actual| actual.eq_ignore_ascii_case(&staged.sha256));
        if !verified {
            STAGED.with(|slot| slot.replace(None));
            let state = app.island.global::<AppState>();
            state.set_update_ready(false);
            state.set_update_progress(-1);
            state.set_update_message("Downloaded installer is missing; click Download update to try again.".into());
            app.refresh_settings_updates();
            return;
        }
        let state = app.island.global::<AppState>();
        state.set_update_message("Installing… Lilt will restart.".into());
        app.refresh_settings_updates();
        // Give the UI one frame to render the message before we hand off.
        let path = staged.path;
        let weak = Rc::downgrade(app);
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            if let Err(err) = updates::run_installer(&path) {
                tracing::warn!(%err, "running the installer failed");
                if let Some(app) = weak.upgrade() {
                    app.island
                        .global::<AppState>()
                        .set_update_message(format!("Could not start installer: {err}").into());
                    app.refresh_settings_updates();
                }
            } else {
                let _ = slint::quit_event_loop();
            }
        });
    }
}

fn download_and_verify(
    version: &str,
    url: &str,
    sha_url: Option<&str>,
    asset_sha256: Option<&str>,
    expected_size: u64,
    target: &std::path::Path,
) -> Result<String, String> {
    if sha_url.is_none() && asset_sha256.is_none() {
        return Err("This release has no SHA-256 checksum; install cancelled.".into());
    }
    let mut last_percent: Option<u32> = None;
    let mut last_tick = Instant::now();
    updates::download_with_progress(url, target, expected_size, |downloaded, total| {
        let pct = updates::progress_percent(downloaded, total);
        let should_report = match pct {
            Some(p) => last_percent != Some(p),
            None => last_tick.elapsed() >= Duration::from_millis(250),
        };
        if should_report {
            last_percent = pct;
            last_tick = Instant::now();
            let ver = version.to_owned();
            super::post(move |app| {
                if !app.update_downloading.get() {
                    return;
                }
                let state = app.island.global::<AppState>();
                state.set_update_progress(pct.map_or(-1, |p| p as i32));
                state.set_update_message(
                    match pct {
                        Some(p) => format!("Downloading {ver}… {p}%"),
                        None => format!("Downloading {ver}…"),
                    }
                    .into(),
                );
                app.refresh_settings_updates();
            });
        }
    })?;

    let ver = version.to_owned();
    super::post(move |app| {
        if !app.update_downloading.get() {
            return;
        }
        let state = app.island.global::<AppState>();
        state.set_update_progress(100);
        state.set_update_message(format!("Verifying {ver}…").into());
        app.refresh_settings_updates();
    });

    let cleanup = |err: String| -> Result<String, String> {
        let _ = std::fs::remove_file(target);
        Err(err)
    };
    let actual = match updates::sha256_of(target) {
        Ok(hash) => hash,
        Err(err) => return cleanup(err),
    };
    if let Some(sha_url) = sha_url {
        let sha_target = target.with_extension("exe.sha256");
        if let Err(err) = updates::download(sha_url, &sha_target) {
            return cleanup(format!("Could not verify checksum: {err}"));
        }
        let text = match std::fs::read_to_string(&sha_target) {
            Ok(text) => text,
            Err(err) => {
                let _ = std::fs::remove_file(&sha_target);
                return cleanup(format!("Could not read checksum: {err}"));
            }
        };
        let _ = std::fs::remove_file(&sha_target);
        let Some(expected) = updates::sha256_from_text(&text) else {
            return cleanup("Invalid checksum file — install cancelled.".into());
        };
        if !actual.eq_ignore_ascii_case(&expected) {
            return cleanup("checksum mismatch — install cancelled.".into());
        }
    }
    if let Some(expected) = asset_sha256
        && !actual.eq_ignore_ascii_case(expected)
    {
        return cleanup("checksum mismatch - install cancelled.".into());
    }
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_rejects_missing_or_unreachable_checksum() {
        let dir = std::env::temp_dir().join(format!("lilt-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("setup.exe");

        // Missing checksum metadata is rejected before downloading anything.
        let err = download_and_verify("0.6.4", "http://127.0.0.1:9/setup.exe", None, None, 0, &target).unwrap_err();
        assert!(err.contains("no SHA-256 checksum"));
        assert!(!target.exists());

        // Local missing source URL: installer download itself fails cleanly.
        let err = download_and_verify(
            "0.6.4",
            "http://127.0.0.1:9/setup.exe",
            Some("http://127.0.0.1:9/sha"),
            None,
            0,
            &target,
        )
        .unwrap_err();
        assert!(!err.is_empty());
        assert!(!target.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
