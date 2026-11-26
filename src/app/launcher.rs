//! Collapsed island App Launcher: scroll or middle-click on the compact island
//! to browse and launch frequently used applications, games, and custom configured apps.

use std::cell::RefCell;
use std::path::Path;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, VecModel};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HGDIOBJ,
    SelectObject,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Shell::{
    ExtractIconExW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_NORMAL, DestroyIcon, DrawIconEx, HICON, PrivateExtractIconsW, SW_SHOWNORMAL,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::app_meta::{classify_icon, resolve_executable_path, split_launch_target};
use crate::settings::Settings;
use crate::ui::{AppLauncherItem, AppState, Island};

/// Delay after last interaction before the compact island returns to its default tool/clock/media view.
const REVERT_DELAY: Duration = Duration::from_millis(3800);
const ICON_SIZE: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct AppItem {
    pub name: String,
    pub path: String,
    pub icon_kind: String,
    pub icon: Option<slint::Image>,
}

pub struct LauncherController {
    pub apps: RefCell<Vec<AppItem>>,
    revert_timer: slint::Timer,
}

impl LauncherController {
    pub fn new() -> Self {
        Self { apps: RefCell::new(Vec::new()), revert_timer: slint::Timer::default() }
    }

    /// Loads user-configured custom apps or initial defaults from settings.
    pub fn detect_apps(&self, settings: &Settings) {
        let mut detected = Vec::new();

        for custom in &settings.launcher.custom_apps {
            if !custom.name.trim().is_empty() && !custom.path.trim().is_empty() {
                detected.push(AppItem {
                    name: custom.name.clone(),
                    path: custom.path.clone(),
                    icon_kind: classify_icon(&custom.name, &custom.path),
                    icon: None,
                });
            }
        }

        detected.truncate(7);

        // Fetch genuine application icons
        for item in &mut detected {
            item.icon = extract_file_icon(&item.path);
        }

        *self.apps.borrow_mut() = detected;
    }

    /// Scans desktop shortcuts and well-known applications to populate initial shortcuts.
    pub fn scan_default_apps() -> Vec<crate::settings::CustomApp> {
        crate::app_meta::scan_default_apps()
    }

    /// Publishes detected apps to Slint AppState.
    pub fn publish(&self, island: &Island) {
        let state = island.global::<AppState>();
        let apps: Vec<AppLauncherItem> = self
            .apps
            .borrow()
            .iter()
            .map(|a| AppLauncherItem {
                name: a.name.as_str().into(),
                path: a.path.as_str().into(),
                icon_kind: a.icon_kind.as_str().into(),
                has_icon: a.icon.is_some(),
                icon: a.icon.clone().unwrap_or_default(),
            })
            .collect();
        state.set_launcher_apps(ModelRc::new(VecModel::from(apps)));
    }

    /// Scrolls to next/previous app with directional animation and restarts the auto-revert timer.
    /// Includes the initial music/idle view as a step in the infinite scroll loop.
    pub fn scroll(&self, delta: i32, island: &Island) {
        let total = self.apps.borrow().len();
        if total == 0 {
            return;
        }
        let state = island.global::<AppState>();
        let is_active = state.get_launcher_active();

        if !is_active {
            let start_idx = if delta > 0 { 0 } else { total as i32 - 1 };
            state.set_launcher_direction(delta);
            state.set_launcher_anim_token(state.get_launcher_anim_token() + 1);
            state.set_launcher_index(start_idx);
            state.set_launcher_active(true);
            self.restart_revert_timer(island);
        } else {
            let current = state.get_launcher_index();
            if delta > 0 {
                if current + 1 < total as i32 {
                    state.set_launcher_direction(delta);
                    state.set_launcher_anim_token(state.get_launcher_anim_token() + 1);
                    state.set_launcher_index(current + 1);
                    self.restart_revert_timer(island);
                } else {
                    state.set_launcher_active(false);
                    self.revert_timer.stop();
                }
            } else if current > 0 {
                state.set_launcher_direction(delta);
                state.set_launcher_anim_token(state.get_launcher_anim_token() + 1);
                state.set_launcher_index(current - 1);
                self.restart_revert_timer(island);
            } else {
                state.set_launcher_active(false);
                self.revert_timer.stop();
            }
        }
    }

    /// Toggles the launcher on the compact island.
    pub fn toggle(&self, island: &Island) {
        let state = island.global::<AppState>();
        let active = !state.get_launcher_active();
        if active {
            state.set_launcher_direction(0);
            state.set_launcher_anim_token(state.get_launcher_anim_token() + 1);
            state.set_launcher_active(true);
            self.restart_revert_timer(island);
        } else {
            self.reset(island);
        }
    }

    /// Resets the compact launcher back to the default clock/media view.
    pub fn reset(&self, island: &Island) {
        let state = island.global::<AppState>();
        if state.get_launcher_active() {
            state.set_launcher_active(false);
        }
        self.revert_timer.stop();
    }

    /// Launches the selected app and closes the launcher view.
    pub fn launch(&self, index: i32, island: &Island) {
        let apps = self.apps.borrow();
        if let Some(app) = usize::try_from(index).ok().and_then(|i| apps.get(i)) {
            launch_process(&app.path);
        }
        self.reset(island);
    }

    /// Starts or restarts the auto-revert timer.
    pub fn restart_revert_timer(&self, island: &Island) {
        let island_weak = island.as_weak();
        self.revert_timer.start(slint::TimerMode::SingleShot, REVERT_DELAY, move || {
            if let Some(island) = island_weak.upgrade() {
                let state = island.global::<AppState>();
                state.set_launcher_active(false);
            }
        });
    }

    /// Invoked when pointer leaves the island; resets the launcher back to default tool view.
    pub fn on_pointer_left(&self, island: &Island) {
        self.reset(island);
    }
}

/// Draws an HICON onto a 32x32 32-bit RGBA bitmap buffer.
fn draw_hicon(icon: HICON) -> Option<Vec<u8>> {
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
    info.bmiHeader.biWidth = ICON_SIZE as i32;
    info.bmiHeader.biHeight = -(ICON_SIZE as i32);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB.0;
    let mut bits = std::ptr::null_mut();
    let bitmap = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.is_invalid() {
        let _ = unsafe { DeleteObject(HGDIOBJ(bitmap.0)) };
        return None;
    }
    let previous = unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) };
    let drawn = unsafe { DrawIconEx(dc, 0, 0, icon, ICON_SIZE as i32, ICON_SIZE as i32, 0, None, DI_NORMAL) }.is_ok();
    let pixels = if drawn && !bits.is_null() {
        let bgra = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), ICON_SIZE * ICON_SIZE * 4) };
        let mut rgba = Vec::with_capacity(bgra.len());
        for pixel in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
        Some(rgba)
    } else {
        None
    };
    unsafe {
        let _ = SelectObject(dc, previous);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    pixels
}

/// Extracts the true application icon from an executable or shortcut (.lnk/.url).
pub fn extract_file_icon(target: &str) -> Option<slint::Image> {
    let resolved = resolve_executable_path(target)?;
    let path_str = resolved.to_string_lossy();
    let wide: Vec<u16> = path_str.encode_utf16().chain(std::iter::once(0)).collect();

    // 1. Try SHGetFileInfoW
    let mut shinfo = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shinfo),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if result != 0 && !shinfo.hIcon.is_invalid() {
        if let Some(pixels) = draw_hicon(shinfo.hIcon) {
            let _ = unsafe { DestroyIcon(shinfo.hIcon) };
            if pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0) {
                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    &pixels,
                    ICON_SIZE as u32,
                    ICON_SIZE as u32,
                );
                return Some(slint::Image::from_rgba8(buf));
            }
        } else {
            let _ = unsafe { DestroyIcon(shinfo.hIcon) };
        }
    }

    // 2. Try PrivateExtractIconsW
    if wide.len() <= 260 {
        let mut filename = [0u16; 260];
        filename[..wide.len()].copy_from_slice(&wide);
        let mut icon = HICON::default();
        let _ = unsafe {
            PrivateExtractIconsW(
                &filename,
                0,
                ICON_SIZE as i32,
                ICON_SIZE as i32,
                Some(std::slice::from_mut(&mut icon)),
                None,
                0,
            )
        };
        if !icon.is_invalid() {
            if let Some(pixels) = draw_hicon(icon) {
                let _ = unsafe { DestroyIcon(icon) };
                if pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0) {
                    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                        &pixels,
                        ICON_SIZE as u32,
                        ICON_SIZE as u32,
                    );
                    return Some(slint::Image::from_rgba8(buf));
                }
            } else {
                let _ = unsafe { DestroyIcon(icon) };
            }
        }
    }

    // 3. Try ExtractIconExW
    let mut icon = HICON::default();
    let hpath = HSTRING::from(path_str.as_ref());
    if unsafe { ExtractIconExW(&hpath, 0, Some(&mut icon), None, 1) } > 0 && !icon.is_invalid() {
        if let Some(pixels) = draw_hicon(icon) {
            let _ = unsafe { DestroyIcon(icon) };
            if pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0) {
                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    &pixels,
                    ICON_SIZE as u32,
                    ICON_SIZE as u32,
                );
                return Some(slint::Image::from_rgba8(buf));
            }
        } else {
            let _ = unsafe { DestroyIcon(icon) };
        }
    }

    None
}

/// Executes an application, game, or shortcut via Windows ShellExecute.
fn launch_process(target: &str) {
    let (program, args) = split_launch_target(target);
    if program.is_empty() {
        return;
    }
    let is_vscode_target = program.eq_ignore_ascii_case("Code.exe")
        || Path::new(program).file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("code.cmd"));
    let resolved_vscode = if is_vscode_target { resolve_executable_path(program) } else { None };
    let file = resolved_vscode.as_deref().and_then(|p| p.to_str()).unwrap_or(program);
    let wide_file: Vec<u16> = file.encode_utf16().chain(Some(0)).collect();
    let wide_args: Option<Vec<u16>> = args.map(|a| a.encode_utf16().chain(Some(0)).collect());
    let params_ptr = wide_args.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let result = unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(wide_file.as_ptr()), params_ptr, PCWSTR::null(), SW_SHOWNORMAL)
    };
    if (result.0 as isize) <= 32 {
        tracing::warn!(target, file, code = result.0 as isize, "failed to launch application");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{CustomApp, Settings};

    #[test]
    fn test_launcher_limits_to_seven_shortcuts() {
        let mut settings = Settings::default();
        for i in 1..=12 {
            settings.launcher.custom_apps.push(CustomApp { name: format!("App {i}"), path: format!("C:\\app{i}.exe") });
        }

        let controller = LauncherController::new();
        controller.detect_apps(&settings);

        let apps = controller.apps.borrow();
        assert_eq!(apps.len(), 7);
    }
}
