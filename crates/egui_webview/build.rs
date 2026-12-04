//! Sets the cfg aliases, and tells the crate which CEF archive the build used, if any.
//!
//! When the app installs CEF at run time, it downloads the same archive, and checks it against
//! the SHA-1 that the build knew.

use std::env;
use std::path::Path;

fn main() {
    cfg_aliases::cfg_aliases! {
        // CEF renders the page off screen, on the desktop platforms that CEF supports.
        cef_backend: { all(feature = "cef", any(target_os = "linux", target_os = "macos", target_os = "windows")) },

        // The page is an embedded view of the platform: an `<iframe>`.
        platform_backend: { target_arch = "wasm32" },
    }

    println!("cargo::rerun-if-changed=build.rs");

    let has_cef = env::var_os("CARGO_FEATURE_CEF").is_some();
    let is_wasm = env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch == "wasm32");
    if !has_cef || is_wasm {
        return;
    }

    println!("cargo::rerun-if-env-changed=DEP_CEF_DLL_WRAPPER_CEF_DIR");
    // `cef-dll-sys` tells us where it put CEF at build time. Cargo only passes this to crates
    // that depend on `cef-dll-sys` directly, and runs its build script before this one. A build
    // without CEF doesn't set it: on Linux with `runtime-linking`, and on docs.rs.
    let cef_dir = env::var_os("DEP_CEF_DLL_WRAPPER_CEF_DIR");
    export_archive(cef_dir.as_deref().map(Path::new));
}

/// Tells the crate which CEF archive `cef-dll-sys` downloaded, and its SHA-1. Both are empty if
/// the build had no CEF.
fn export_archive(cef_dir: Option<&Path>) {
    let json = cef_dir.map_or_else(String::new, |cef_dir| {
        let path = cef_dir.join("archive.json");
        println!("cargo::rerun-if-changed={}", path.display());
        std::fs::read_to_string(&path).unwrap_or_default()
    });
    let archive: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
    let string = |key| {
        archive
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
    };
    let (name, sha1) = (string("name"), string("sha1"));
    println!("cargo::rustc-env=EGUI_WEBVIEW_CEF_ARCHIVE={name}");
    println!("cargo::rustc-env=EGUI_WEBVIEW_CEF_SHA1={sha1}");
}
