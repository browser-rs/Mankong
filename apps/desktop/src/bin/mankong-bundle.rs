//! Local bundler for Phase 0.
//!
//! Usage:
//!   cargo run --bin mankong-bundle -- [app-name] [output-dir]
//!
//! macOS: builds `.app` + helpers + CEF framework.
//! Windows/Linux: builds the binary and copies the CEF runtime next to it.

use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_else(|| "mankong-desktop".to_string());
    let output = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/bundle"));

    #[cfg(target_os = "macos")]
    {
        use cef::build_util::mac::{build_bundle, BundleInfo};
        use semver::Version;

        let info = BundleInfo::new(
            &name,
            "com.mankong.browser",
            "Mankong",
            "English",
            Version::parse("0.1.0")?,
        );
        let path = build_bundle(&output, &name, info)?;
        println!("bundle: {}", path.display());
        println!("run:    open {}", path.display());
    }

    #[cfg(target_os = "windows")]
    {
        let path = cef::build_util::win::build_bundle(&output, &name, false)?;
        println!("bundle: {}", path.display());
        println!("run:    {}", path.display());
    }

    #[cfg(target_os = "linux")]
    {
        let path = cef::build_util::linux::build_bundle(&output, &name, false)?;
        println!("bundle: {}", path.display());
        println!("run:    {}", path.display());
    }

    Ok(())
}
