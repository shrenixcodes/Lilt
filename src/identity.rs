//! Names shared by the installed build's Windows and storage integrations.

use windows::core::{PCWSTR, w};

#[cfg(feature = "dev-build")]
pub const MAIN_EXE: &str = "lilt-dev.exe";
#[cfg(not(feature = "dev-build"))]
pub const MAIN_EXE: &str = "lilt.exe";

#[cfg(feature = "dev-build")]
pub const DATA_DIR: &str = "Lilt Dev";
#[cfg(not(feature = "dev-build"))]
pub const DATA_DIR: &str = "Lilt";

#[cfg(feature = "dev-build")]
pub const INSTANCE_MUTEX: PCWSTR = w!("Local\\Lilt.Dev.SingleInstance");
#[cfg(not(feature = "dev-build"))]
pub const INSTANCE_MUTEX: PCWSTR = w!("Local\\Lilt.SingleInstance");

#[cfg(feature = "dev-build")]
pub const SETTINGS_MUTEX: PCWSTR = w!("Local\\Lilt.Dev.Settings.SingleInstance");
#[cfg(not(feature = "dev-build"))]
pub const SETTINGS_MUTEX: PCWSTR = w!("Local\\Lilt.Settings.SingleInstance");

#[cfg(feature = "dev-build")]
pub const ISLAND_CLASS: PCWSTR = w!("Lilt.Dev.Island");
#[cfg(not(feature = "dev-build"))]
pub const ISLAND_CLASS: PCWSTR = w!("Lilt.Island");

#[cfg(feature = "dev-build")]
pub const WINDOW_CLASS: PCWSTR = w!("Lilt.Dev.Window");
#[cfg(not(feature = "dev-build"))]
pub const WINDOW_CLASS: PCWSTR = w!("Lilt.Window");

#[cfg(feature = "dev-build")]
pub const CONTROL_CLASS: PCWSTR = w!("Lilt.Dev.Control");
#[cfg(not(feature = "dev-build"))]
pub const CONTROL_CLASS: PCWSTR = w!("Lilt.Control");

#[cfg(feature = "dev-build")]
pub const SETTINGS_CONTROL_CLASS: PCWSTR = w!("Lilt.Dev.SettingsControl");
#[cfg(not(feature = "dev-build"))]
pub const SETTINGS_CONTROL_CLASS: PCWSTR = w!("Lilt.SettingsControl");

#[cfg(feature = "dev-build")]
pub const STARTUP_VALUE: PCWSTR = w!("Lilt Dev");
#[cfg(not(feature = "dev-build"))]
pub const STARTUP_VALUE: PCWSTR = w!("Lilt");
