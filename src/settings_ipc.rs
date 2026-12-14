//! Lightweight `WM_COPYDATA` IPC between the main Lilt process and `lilt-settings.exe`.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_COPYDATA};

use crate::settings::Settings;

/// Magic `dwData` tag identifying Lilt's `WM_COPYDATA` JSON frames.
const MAGIC: usize = 0x4C49_4C54;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToMain {
    ApplySettings { settings: Box<Settings>, save_now: bool, reset_place: bool },
    PauseHotkey(i32),
    RegisterShortcuts,
    ClearClipboard(bool),
    RefreshClipboardUsage,
    CheckUpdates,
    InstallUpdate,
    RestartToUpdate,
    OpenUpdate,
    RequestHostState,
    SettingsClosed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostState {
    pub clipboard_usage: String,
    pub update_checking: bool,
    pub update_available: bool,
    pub update_downloading: bool,
    pub update_progress: i32,
    pub update_ready: bool,
    pub update_version: String,
    pub update_message: String,
    pub shortcut_messages: [Option<String>; 2],
    pub appearance_note: String,
    pub window_blur: bool,
    pub smoked_alpha: f32,
    pub glass_alpha: f32,
    pub settings: Option<Settings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToSettings {
    HostState(Box<HostState>),
    FocusSection(i32),
}

pub fn send<T: Serialize>(target: HWND, payload: &T) -> bool {
    if target.is_invalid() {
        return false;
    }
    let Ok(bytes) = serde_json::to_vec(payload) else {
        return false;
    };
    let cds = COPYDATASTRUCT { dwData: MAGIC, cbData: bytes.len() as u32, lpData: bytes.as_ptr() as *mut _ };
    let mut result = 0usize;
    unsafe {
        SendMessageTimeoutW(
            target,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            1500,
            Some(&mut result),
        )
        .0 != 0
    }
}

pub fn decode<T: DeserializeOwned>(msg: u32, lparam: LPARAM) -> Option<T> {
    if msg != WM_COPYDATA || lparam.0 == 0 {
        return None;
    }
    // SAFETY: during `WM_COPYDATA` lParam points to a valid `COPYDATASTRUCT` owned by the sender.
    let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
    if cds.dwData != MAGIC || cds.lpData.is_null() || cds.cbData == 0 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
    serde_json::from_slice(bytes).ok()
}
