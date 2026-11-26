use std::path::{Path, PathBuf};

fn main() {
    let revision = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|sha| sha.trim().to_owned())
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .unwrap_or_default();
    println!("cargo:rustc-env=LILT_BUILD_SHA={revision}");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/packed-refs");
    if let Some(branch) = std::process::Command::new("git")
        .args(["symbolic-ref", "-q", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
    {
        println!("cargo:rerun-if-changed=.git/{}", branch.trim());
    }
    // Tray and Settings icons are decoded once on demand in Rust, and SettingsWindow lives
    // in `settings_app.slint`, keeping the main UI slim while pre-rasterizing builtin widget SVGs.
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent-dark".into())
            .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer),
    )
    .expect("compile Slint UI");
    slint_build::compile_with_config(
        "ui/settings_app.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent-dark".into())
            .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer),
    )
    .expect("compile Settings Slint UI");
    embed_windows_resources();
}

/// Embeds the application icon, version information and the application manifest
/// (per-monitor DPI awareness, supported OS versions, `asInvoker`).
fn embed_windows_resources() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("set by Cargo"));
    let icon = root.join("assets/icons/lilt.ico");
    let manifest = root.join("assets/windows/lilt.manifest");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed={}", manifest.display());

    let version = std::env::var("CARGO_PKG_VERSION").expect("set by Cargo");
    let numbers: Vec<u16> = version.split(['.', '-', '+']).take(3).map(|part| part.parse().unwrap_or(0)).collect();
    let [major, minor, patch] = [numbers[0], numbers[1], numbers[2]];

    // Generated so the version strings come from Cargo.toml. Numeric constants are used
    // instead of <winver.h> so the file compiles with both rc.exe and windres.
    let script = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3F
FILEFLAGS 0x0
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Shreyan Bag"
            VALUE "FileDescription", "Lilt"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "lilt"
            VALUE "LegalCopyright", "Copyright (c) 2026 Shreyan Bag"
            VALUE "OriginalFilename", "lilt.exe"
            VALUE "ProductName", "Lilt"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#,
        icon = rc_path(&icon),
        manifest = rc_path(&manifest),
    );
    let rc = out.join("lilt.rc");
    std::fs::write(&rc, script).expect("write resource script");
    // GNU windres splits spaced `--include-dir` arguments when invoking `cc1`, so paths
    // like `D:\Lilt Dev` invoke `windres` directly without `--include-dir` using temp files.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") && out.to_string_lossy().contains(' ') {
        compile_gnu_resources(&out);
    } else {
        embed_resource::compile(&rc, embed_resource::NONE).manifest_required().expect("compile Windows resources");
    }
}

fn compile_gnu_resources(out: &Path) {
    let target = std::env::var("TARGET").expect("set by Cargo");
    let windres_target = if target.starts_with("x86_64") {
        "pe-x86-64"
    } else if target.starts_with("aarch64") {
        "pe-aarch64-little"
    } else {
        "pe-i386"
    };
    let out_file = out.join("liblilt.a");
    let status = std::process::Command::new("windres")
        .current_dir(out)
        .args([
            "--target",
            windres_target,
            "-c",
            "65001",
            "--use-temp-file",
            "--input",
            "lilt.rc",
            "--output",
            "liblilt.a",
            "--output-format=coff",
        ])
        .status()
        .expect("run windres");
    assert!(status.success(), "windres failed with {status}");
    println!("cargo:rustc-link-arg-bins={}", out_file.display());
}

fn rc_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}
