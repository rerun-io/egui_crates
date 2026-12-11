//! Defines the cfg aliases that say which backends this build has.

fn main() {
    cfg_aliases::cfg_aliases! {
        // The platforms that have a backend built on wry.
        wry_backend: { all(feature = "system-webview", any(target_os = "macos", target_os = "windows")) },

        // CEF renders the page off screen, on the desktop platforms that CEF supports.
        cef_backend: { all(feature = "cef", any(target_os = "linux", target_os = "macos", target_os = "windows")) },

        // The app can download CEF at run time. Each `cef-download` feature turns this on.
        cef_download: { all(cef_backend, feature = "_cef-download") },

        // The download's rustls has no `CryptoProvider` of its own, so the app must install one.
        tls_needs_provider: { all(cef_download, feature = "cef-download-rustls-no-provider", not(feature = "cef-download")) },

        // The page is an embedded view of the platform: an `<iframe>` or a system webview.
        platform_backend: { any(target_arch = "wasm32", wry_backend) },
    }

    println!("cargo::rerun-if-changed=build.rs");
}
