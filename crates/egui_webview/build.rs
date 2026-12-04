//! Sets the cfg aliases, and tells the crate which CEF archive the build used.
//!
//! The crate downloads that archive again when the app installs CEF at run time.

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
    println!("cargo::rerun-if-env-changed=DOCS_RS");

    let has_cef = env::var_os("CARGO_FEATURE_CEF").is_some();
    let is_wasm = env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch == "wasm32");
    // docs.rs builds with `cef/dox`, which builds nothing.
    let is_docs_rs = env::var_os("DOCS_RS").is_some();
    if !has_cef || is_wasm {
        return;
    }
    if is_docs_rs {
        // There is no CEF, so no archive to tell the crate about.
        println!("cargo::rustc-env=EGUI_WEBVIEW_CEF_ARCHIVE=");
        println!("cargo::rustc-env=EGUI_WEBVIEW_CEF_SHA1=");
        return;
    }

    println!("cargo::rerun-if-env-changed=DEP_CEF_DLL_WRAPPER_CEF_DIR");
    // `cef-dll-sys` tells us where it put CEF at build time. Cargo only passes this to crates
    // that depend on `cef-dll-sys` directly, and runs its build script before this one.
    let Some(cef_dir) = env::var_os("DEP_CEF_DLL_WRAPPER_CEF_DIR") else {
        println!("cargo::error=`cef-dll-sys` didn't report where it put CEF");
        return;
    };
    export_archive(Path::new(&cef_dir));
}

/// Tells the crate which CEF archive `cef-dll-sys` downloaded, and its SHA-1. The app downloads
/// the same archive when it installs CEF at run time, so it gets the CEF that the bindings were
/// made for.
fn export_archive(cef_dir: &Path) {
    let path = cef_dir.join("archive.json");
    println!("cargo::rerun-if-changed={}", path.display());
    // Without the file, the crate still builds. It just can't install CEF at run time.
    let json = std::fs::read_to_string(&path).unwrap_or_default();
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
