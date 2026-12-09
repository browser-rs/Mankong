//! Local macOS bundler for Phase 0.
//!
//! Usage:
//!   cargo run --bin mankong-bundle -- [app-name] [output-dir]
//!
//! It builds the main binary and helper, then produces a `.app` with
//! `Contents/Frameworks/Chromium Embedded Framework.framework` and the five
//! Chromium helper apps.

use std::path::PathBuf;

use cef::build_util::mac::{build_bundle, BundleInfo};
use semver::Version;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_else(|| "mankong-desktop".to_string());
    let output = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/bundle"));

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
    Ok(())
}
