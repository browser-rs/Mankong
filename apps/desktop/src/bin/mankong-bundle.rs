//! Local bundler for Phase 0.
//!
//! Usage:
//!   cargo run --bin mankong-bundle -- [--release] [app-name] [output-dir]
//!
//! macOS: builds `.app` + helpers + CEF framework (minimum macOS 26).
//! Windows/Linux: builds the binary and copies the CEF runtime next to it.

use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut release = false;
    let mut positional = Vec::new();
    for arg in std::env::args().skip(1) {
        if arg == "--release" {
            release = true;
        } else {
            positional.push(arg);
        }
    }

    let name = positional
        .first()
        .cloned()
        .unwrap_or_else(|| "mankong-desktop".to_string());
    let output = positional
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/bundle"));

    #[cfg(target_os = "macos")]
    {
        let path = build_macos(&name, &output, release)?;
        println!("bundle: {}", path.display());
        println!("run:    open {}", path.display());
    }

    #[cfg(target_os = "windows")]
    {
        let path = cef::build_util::win::build_bundle(&output, &name, release)?;
        println!("bundle: {}", path.display());
        println!("run:    {}", path.display());
    }

    #[cfg(target_os = "linux")]
    {
        let path = cef::build_util::linux::build_bundle(&output, &name, release)?;
        println!("bundle: {}", path.display());
        println!("run:    {}", path.display());
    }

    Ok(())
}

#[cfg(target_os = "macos")]
fn build_macos(name: &str, output: &std::path::Path, release: bool) -> anyhow::Result<PathBuf> {
    use cef::build_util::mac::{build_bundle, bundle, BundleInfo};
    use semver::Version;
    use std::process::Command;

    const HELPER: &str = "mankong-helper";

    let info = BundleInfo::new(
        name,
        "com.mankong.browser",
        "Mankong",
        "English",
        Version::parse(env!("CARGO_PKG_VERSION"))?,
    );

    let path = if release {
        let status = Command::new("cargo")
            .args(["build", "--release", "--bin", name, "--bin", HELPER])
            .status()?;
        anyhow::ensure!(status.success(), "cargo release build failed");

        let target_dir = std::env::var("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("target"))
            .join("release");

        bundle(output, &target_dir, name, HELPER, None, info)?
    } else {
        build_bundle(output, name, info)?
    };

    // cef-rs currently hardcodes LSMinimumSystemVersion=11.0; Mankong targets 26+.
    let plist = path.join("Contents/Info.plist");
    let status = Command::new("plutil")
        .args(["-replace", "LSMinimumSystemVersion", "-string", "26.0"])
        .arg(&plist)
        .status()?;
    anyhow::ensure!(status.success(), "failed to set LSMinimumSystemVersion");

    // Rebuilding the executable invalidates the linker signature as a bundle
    // signature. Re-sign ad-hoc so local runs survive Gatekeeper. Release
    // artifacts are still unsigned/notarized by Apple.
    let status = Command::new("codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(&path)
        .status()?;
    anyhow::ensure!(status.success(), "failed to ad-hoc sign the app bundle");

    Ok(path)
}
