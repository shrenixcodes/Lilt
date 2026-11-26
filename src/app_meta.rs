//! Shared app discovery, naming, and executable resolution helpers for Launcher and Settings.

use std::path::{Path, PathBuf};

use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_DISPLAYNAME, SHGetFileInfoW};
use windows::core::PCWSTR;

use crate::settings::CustomApp;

pub const COMMON_APPS: &[(&str, &str, &str)] = &[
    ("VS Code", "Code.exe", "code"),
    ("Terminal", "wt.exe", "terminal"),
    ("Discord", "Discord.exe", "app"),
    ("Spotify", "spotify.exe", "app"),
    ("Steam", "steam.exe", "game"),
    ("Google Chrome", "chrome.exe", "browser"),
    ("Microsoft Edge", "msedge.exe", "browser"),
    ("File Explorer", "explorer.exe", "app"),
    ("Notepad", "notepad.exe", "app"),
    ("Calculator", "calc.exe", "app"),
];

const LAUNCH_EXTENSIONS: &[&str] = &[".exe", ".cmd", ".bat", ".lnk", ".url", ".com", ".msc"];

/// Categorizes an app icon into a visual icon family for display.
pub fn classify_icon(name: &str, path: &str) -> String {
    let lower = format!("{name} {path}").to_ascii_lowercase();
    if lower.contains("code") || lower.contains("studio") || lower.contains("rust") || lower.contains("py") {
        "code".into()
    } else if lower.contains("game")
        || lower.contains("steam")
        || lower.contains("epic")
        || lower.contains("play")
        || lower.contains("riot")
        || lower.contains("craft")
        || lower.contains("strike")
    {
        "game".into()
    } else if lower.contains("photo")
        || lower.contains("draw")
        || lower.contains("blender")
        || lower.contains("paint")
        || lower.contains("art")
        || lower.contains("figma")
    {
        "art".into()
    } else if lower.contains("term") || lower.contains("bash") || lower.contains("cmd") || lower.contains("powershell")
    {
        "terminal".into()
    } else if lower.contains("chrome")
        || lower.contains("edge")
        || lower.contains("brave")
        || lower.contains("firefox")
        || lower.contains("browser")
    {
        "browser".into()
    } else {
        "app".into()
    }
}

/// Splits a launch target into its unquoted executable/shortcut path and optional CLI arguments.
pub fn split_launch_target(target: &str) -> (&str, Option<&str>) {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return ("", None);
    }
    if let Some(after_quote) = trimmed.strip_prefix('"') {
        return match after_quote.find('"') {
            Some(end) => {
                let program = after_quote[..end].trim();
                let args = after_quote[end + 1..].trim();
                (program, (!args.is_empty()).then_some(args))
            }
            None => (after_quote.trim(), None),
        };
    }
    let Some(first_ws) = trimmed.find(char::is_whitespace) else {
        return (trimmed, None);
    };
    if Path::new(trimmed).exists() {
        return (trimmed, None);
    }

    let bytes = trimmed.as_bytes();
    for (idx, ch) in trimmed.char_indices() {
        if !ch.is_whitespace() || (idx > 0 && bytes[idx - 1].is_ascii_whitespace()) {
            continue;
        }
        let candidate = &trimmed[..idx];
        let lower = candidate.to_ascii_lowercase();
        if LAUNCH_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) || Path::new(candidate).is_file() {
            let args = trimmed[idx..].trim();
            return (candidate, (!args.is_empty()).then_some(args));
        }
    }

    let first = &trimmed[..first_ws];
    if !first.contains(['\\', '/', ':']) {
        let args = trimmed[first_ws..].trim();
        return (first, (!args.is_empty()).then_some(args));
    }
    (trimmed, None)
}

/// Resolves a friendly display name for an executable or shortcut target.
pub fn resolve_app_name(target: &str) -> String {
    let (clean_target, _) = split_launch_target(target);
    if clean_target.is_empty() {
        return String::new();
    }
    let path = Path::new(clean_target);

    let is_shortcut = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url"));
    if is_shortcut {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().trim();
        if !stem.is_empty() {
            return stem.to_owned();
        }
    }

    let filename = path.file_name().and_then(|f| f.to_str()).unwrap_or(clean_target);
    if filename.eq_ignore_ascii_case("code.cmd") || clean_target.eq_ignore_ascii_case("code.cmd") {
        return "VS Code".to_owned();
    }
    for &(name, binary, _) in COMMON_APPS {
        if filename.eq_ignore_ascii_case(binary) || clean_target.eq_ignore_ascii_case(binary) {
            return name.to_owned();
        }
    }

    if let Some(resolved) = resolve_executable_path(clean_target) {
        let wide: Vec<u16> = resolved.to_string_lossy().encode_utf16().chain(Some(0)).collect();
        let mut shinfo = SHFILEINFOW::default();
        let result = unsafe {
            SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                Some(&mut shinfo),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_DISPLAYNAME,
            )
        };
        if result != 0 {
            let len = shinfo.szDisplayName.iter().position(|&c| c == 0).unwrap_or(shinfo.szDisplayName.len());
            let name = String::from_utf16_lossy(&shinfo.szDisplayName[..len]).trim().to_string();
            if !name.is_empty() {
                let stripped = name
                    .strip_suffix(".exe")
                    .or_else(|| name.strip_suffix(".lnk"))
                    .or_else(|| name.strip_suffix(".url"))
                    .unwrap_or(&name);
                if !stripped.is_empty() {
                    return stripped.to_owned();
                }
            }
        }
    }

    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        let s = stem.trim();
        if !s.is_empty() {
            let mut chars = s.chars();
            if let Some(first) = chars.next() {
                return format!("{}{}", first.to_uppercase(), chars.as_str());
            }
        }
    }

    clean_target.to_owned()
}

fn scan_shortcuts(dir: &Path, depth: u32, detected: &mut Vec<CustomApp>) {
    if depth > 2 {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                scan_shortcuts(&path, depth + 1, detected);
            } else if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                let is_shortcut = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url"));
                if is_shortcut {
                    let lower = stem.to_ascii_lowercase();
                    if lower.contains("lilt")
                        || lower.contains("uninstall")
                        || lower.contains("readme")
                        || lower.contains("documentation")
                        || lower.contains("help")
                    {
                        continue;
                    }
                    let name = stem.to_owned();
                    let path_str = path.to_string_lossy().into_owned();
                    detected.push(CustomApp { name, path: path_str });
                }
            }
        }
    }
}

/// Scans desktop shortcuts and well-known applications to populate initial launcher entries.
pub fn scan_default_apps() -> Vec<CustomApp> {
    let mut detected = Vec::new();
    let search_dirs = [
        std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Desktop")),
        std::env::var_os("PUBLIC").map(|p| PathBuf::from(p).join("Desktop")),
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs")),
        std::env::var_os("PROGRAMDATA").map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs")),
    ];

    for dir in search_dirs.into_iter().flatten() {
        scan_shortcuts(&dir, 0, &mut detected);
    }

    for &(name, binary, _) in COMMON_APPS {
        if !detected.iter().any(|a| a.name.eq_ignore_ascii_case(name)) && is_available(binary) {
            detected.push(CustomApp { name: name.to_owned(), path: binary.to_owned() });
        }
    }

    if detected.is_empty() {
        detected.push(CustomApp { name: "File Explorer".into(), path: "explorer.exe".into() });
        detected.push(CustomApp { name: "Terminal".into(), path: "wt.exe".into() });
        detected.push(CustomApp { name: "Notepad".into(), path: "notepad.exe".into() });
    }

    let mut unique: Vec<CustomApp> = Vec::new();
    for item in detected {
        if !unique.iter().any(|u| u.name.eq_ignore_ascii_case(&item.name)) {
            unique.push(item);
        }
    }
    unique.truncate(7);
    unique
}

fn vscode_exe_from_cmd(cmd_path: &Path) -> Option<PathBuf> {
    let is_code_cmd = cmd_path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("code.cmd"));
    if !is_code_cmd {
        return None;
    }
    let parent = cmd_path.parent()?;
    [parent.parent().map(|root| root.join("Code.exe")), Some(parent.join("Code.exe"))]
        .into_iter()
        .flatten()
        .find(|candidate| candidate.is_file())
}

fn find_direct_executable(program: &str) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.exists() {
        return Some(p.to_path_buf());
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let full = dir.join(program);
            if full.exists() {
                return Some(full);
            }
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let programs = PathBuf::from(local).join("Programs");
        for candidate in [programs.join(program), programs.join("Microsoft VS Code").join(program)] {
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(env_key) {
            let candidate = PathBuf::from(base).join("Microsoft VS Code").join(program);
            if program.eq_ignore_ascii_case("Code.exe") && candidate.exists() {
                return Some(candidate);
            }
        }
    }
    if let Some(windir) = std::env::var_os("WINDIR") {
        let full = PathBuf::from(windir).join("System32").join(program);
        if full.exists() {
            return Some(full);
        }
    }
    None
}

/// Resolves an executable or shortcut target from PATH or known system directories.
pub fn resolve_executable_path(target: &str) -> Option<PathBuf> {
    let (program, _) = split_launch_target(target);
    if program.is_empty() {
        return None;
    }
    if let Some(found) = find_direct_executable(program) {
        return Some(vscode_exe_from_cmd(&found).unwrap_or(found));
    }
    if program.eq_ignore_ascii_case("Code.exe")
        && let Some(cmd) = find_direct_executable("code.cmd")
        && let Some(exe) = vscode_exe_from_cmd(&cmd)
    {
        return Some(exe);
    }
    None
}

/// Checks if an executable or command is accessible on this PC.
pub fn is_available(target: &str) -> bool {
    resolve_executable_path(target).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_icon_categories() {
        assert_eq!(classify_icon("VS Code", "code.exe"), "code");
        assert_eq!(classify_icon("Counter-Strike 2", "cs2.exe"), "game");
        assert_eq!(classify_icon("Adobe Photoshop", "photoshop.exe"), "art");
        assert_eq!(classify_icon("Windows Terminal", "wt.exe"), "terminal");
        assert_eq!(classify_icon("Google Chrome", "chrome.exe"), "browser");
        assert_eq!(classify_icon("Notepad", "notepad.exe"), "app");
    }

    #[test]
    fn test_resolve_app_name() {
        assert_eq!(resolve_app_name("wt.exe"), "Terminal");
        assert_eq!(resolve_app_name("Code.exe"), "VS Code");
        assert_eq!(resolve_app_name("code.cmd"), "VS Code");
        assert_eq!(resolve_app_name("\"C:\\Program Files\\Microsoft VS Code\\Code.exe\" --new-window"), "VS Code");
        assert_eq!(resolve_app_name("notepad.exe"), "Notepad");
        assert_eq!(resolve_app_name("C:\\Users\\test\\Desktop\\Discord.lnk"), "Discord");
    }

    #[test]
    fn test_split_launch_target_handles_quotes_spaces_and_args() {
        assert_eq!(split_launch_target(""), ("", None));
        assert_eq!(
            split_launch_target("  \"C:\\Program Files\\Microsoft VS Code\\Code.exe\" --new-window \"dir\"  "),
            ("C:\\Program Files\\Microsoft VS Code\\Code.exe", Some("--new-window \"dir\""))
        );
        assert_eq!(
            split_launch_target("\"C:\\Program Files\\App\\app.exe\""),
            ("C:\\Program Files\\App\\app.exe", None)
        );
        assert_eq!(
            split_launch_target("C:\\Program Files\\App\\app.exe --profile dev"),
            ("C:\\Program Files\\App\\app.exe", Some("--profile dev"))
        );
        assert_eq!(
            split_launch_target("C:\\Users\\test\\Desktop\\My App.lnk"),
            ("C:\\Users\\test\\Desktop\\My App.lnk", None)
        );
        assert_eq!(split_launch_target("code --reuse-window"), ("code", Some("--reuse-window")));
    }

    #[test]
    fn test_vscode_cmd_resolves_sibling_code_exe() {
        let root = std::env::temp_dir().join(format!("lilt-launcher-test-{}", std::process::id()));
        let bin = root.join("bin");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&bin).unwrap();
        let cmd = bin.join("code.cmd");
        let exe = root.join("Code.exe");
        std::fs::write(&cmd, "@echo off\n").unwrap();
        std::fs::write(&exe, b"MZ").unwrap();

        assert_eq!(resolve_executable_path(cmd.to_str().unwrap()), Some(exe));

        let _ = std::fs::remove_dir_all(&root);
    }
}
