# egui_webview

Web pages as [egui](https://www.egui.rs/) widgets.

This crate is a work in progress.

The app creates a `WebViewInstance` once, keeps it, and calls `WebViewInstance::ui` in every pass in which the page should be shown.
After the pass, it places the page from eframe's output hook:

```rust,ignore
impl eframe::App for MyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.webview.ui(ui, ui.available_size());
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        self.webview.place(ctx, &output.platform_output.embedded_views);
    }
}
```

Tab and Shift-Tab move the keyboard focus between egui widgets and the page's elements.
`examples/minimal_instance.rs` is a complete app of this shape.


https://github.com/user-attachments/assets/bf9e9307-91f8-43db-b15c-b9085bbc52e9


## Initialization

Create an `egui_webview::Runtime` at the start of `main`, right after initializing logging, and keep it until `eframe::run_native` has returned:

```rust,ignore
fn main() -> eframe::Result {
    env_logger::init();
    let _runtime = egui_webview::Runtime::new();
    eframe::run_native(/* … */)
}
```

Natively, creating a webview without a running `Runtime` fails with `Error::NoRuntime`, which `WebView` shows in the page's rect. On the web, `Runtime` does nothing. Natively, only one `Runtime` may be alive at a time, and creating a second one panics. Live webviews keep CEF running. After the `Runtime` and the last webview are dropped, CEF shuts down once all browsers have closed and deletes its temporary files.

## Showing a page without keeping it

A `WebViewInstance` isn't `Send`, so not every piece of code can keep one.
`WebView` shows a page with one call and keeps nothing:

```rust,ignore
let url = egui_webview::Url::parse("https://docs.rs/egui")?;
let response = egui_webview::WebView::new(egui::Id::unique("docs"))
    .url(&url)
    .show(ui);
```

The pages then live in a `WebViews` that the app owns and updates from eframe's output hook:

```rust,ignore
impl eframe::App for MyApp {
    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        self.webviews.update(ctx, output);
    }
}
```

`examples/minimal.rs` is a complete app of this shape.

* The id is global. The same id shows the same page from anywhere in the app.
* A page lives only while it is shown. Call `WebView::keep_alive` in every frame to keep a hidden page.
* `WebView::reload`, `WebView::load` and the other commands take the id, so they work from anywhere too.

## Running the examples

Natively:

```sh
cargo run -p egui_webview --example minimal
cargo run -p egui_webview --example minimal_instance
```

The examples run on the web with [Trunk](https://github.com/trunk-rs/trunk):

```sh
cd crates/egui_webview
trunk serve --example minimal
trunk serve --example minimal_instance
```

`crates/egui_webview_demo` is a bigger demo, with a browser bar, pages in egui windows and a log of the pages' events.

## Backends

* Web: an `<iframe>` below egui's canvas.
    * egui clears its rect to transparent so the page shows through.
    * egui windows and popups above a page paint over it and receive the pointer input there.
* Any native platform, with the `cef` feature: Chromium, through [CEF](https://github.com/chromiumembedded/cef), renders the page off screen into an egui texture, so it works with every egui renderer.
  `WebViewInstance::new` and `WebViewInstance::new_cef` use it on every native platform.
  `WebViewInstance::new_cef_with_options` also takes `CefOptions`: the page's frame rate, and the background color of pages that set none, which is white by default.


When a page asks for a new window (`window.open`, or a link with `target="_blank"`), the CEF backend opens nothing and sends `WebViewEvent::NewWindowRequested` instead. The app decides what to do with the URL, for example load it with `load_url` or open it in the system browser. On the web, the browser handles new windows itself.

Every backend gives the page egui's theme as its `prefers-color-scheme`, and updates it when the theme changes.
So pages that follow the OS theme, such as ones built with Pico CSS or Tailwind's `dark:`, follow the app's theme instead.

## Trust on the web

On the web, a page is an `<iframe>` in the app's own document, so the browser has to keep it apart from the app.
`PageTrust` says how much the app trusts a page, whether it comes from a URL or from HTML:

* `PageTrust::Isolated` (the default): a sandbox with an origin of its own. The page has no cookies and no storage, so a user can't sign in to it. Use it for a page from anywhere, such as a URL a user typed.
* `PageTrust::OwnOrigin`: the same sandbox, but the page keeps the origin of its URL, with its cookies and storage. A page with the app's origin, which includes HTML, can remove the sandbox.
* `PageTrust::Full`: no sandbox. Only use it for a page that the app chose itself.

```rust,ignore
let response = egui_webview::WebView::new(egui::Id::unique("dashboard"))
    .url(&url)
    .trust(egui_webview::PageTrust::OwnOrigin)
    .show(ui);
```

A page in the sandbox can't navigate the app's window, show dialogs such as `alert`, or download files, and it can only be loaded from an `http` or `https` URL.
The native backends ignore the trust: there the engine keeps every page apart from the app.

## CEF

The [`cef`](https://crates.io/crates/cef) crate downloads CEF (about 1 GB) the first time it is built, on Windows and macOS. On Linux, the build needs nothing from CEF, so it downloads nothing. The app finds CEF at run time, or downloads it with `cef_install`.
On Windows and macOS it also builds a small C++ wrapper library, which requires CMake and Ninja. On Linux it needs neither.
Without them, the build of `cef-dll-sys` fails with a CMake error that doesn't name the missing tool. Install them with `brew install cmake ninja` on macOS. On Windows, use `winget install Kitware.CMake` and `winget install Ninja-build.Ninja`.
Set `CEF_PATH` to share one download between projects.

CEF launches its helper processes (renderer, GPU, …) from the app's own executable, so `main` also runs in each of them. That is why `egui_webview::Runtime::new` must run at the start of `main`, before anything but logging: in a helper process, it hands the process over to CEF and exits when the helper is done. In the app's own process, it returns the `Runtime`.

Creating the `Runtime` is cheap. It starts no engine, process, or thread. CEF itself starts when the first CEF webview is created, so there is no reason to create the `Runtime` later than at the start of `main`.

`egui_webview::Runtime::with_cef_options` takes `CefInitOptions`, which apply to the whole process. By default, nothing persists: the browser profile (cookies, `localStorage`, the HTTP cache) lives in memory. Set `CefInitOptions::cache_dir` to keep the profile in a directory across restarts. Only one running process can use a directory at a time.

`egui_webview::run_cef_subprocess` does the same as `Runtime::with_cef_options` without exiting. It returns `CefProcess::Helper` with the helper's exit code, or `CefProcess::App` with the `Runtime`.

### Shipping an app without CEF

CEF is over 1 GB unpacked, so you may not want it in your installer.
The app starts without CEF's files, and CEF is loaded when the first webview needs it.

* `CefInitOptions::cef_dir` is the folder for CEF. By default it is `egui_webview/cef` in the platform's cache folder. CEF for this build goes in `<cef_dir>/<CEF version>/cef_<os>_<arch>`. CEF is also found next to the executable. During development, it is found where the `cef` crate put it at build time, too.
* `egui_webview::cef_status` says whether CEF is there.
* With the `cef-download` feature, `egui_webview::cef_install` downloads the CEF build that the crate was built with into `cef_dir`, on its own thread. It is a few hundred MB. Nothing is downloaded unless you call it, so ask the user first. It needs `cef_dir`. With `None`, the install fails, and the webview offers no download. The download comes from CEF's build server. Set `CefInitOptions::download_url` to serve the same archive, and its `.sha1` file, from a server of your own.
* `egui_webview::uses_cef` says whether `WebView` and `WebViewInstance::new` use CEF at all. On a platform with a system webview they don't, and `cef_status` alone would report a missing CEF that nothing needs.
* A `WebView` whose page can't be created because CEF is missing says so in the page's place, offers the download, shows its progress, and shows the page once CEF is there. To show your own UI in its place, turn that off with `WebView::cef_install_ui(false)` and look at `WebViewResponse::error`.
* `WebViewInstance::new` returns `Error::CefNotInstalled`. Show `egui_webview::cef_install_ui`, which is the UI that `WebView` shows, and create the page once `cef_status().is_installed()`. The `cef_install` example does this.

The helper processes look for CEF in the same places, so pass the same `cef_dir` in every run of `main`.

An app update that comes with a newer CEF installs it next to the old one, and the old one stays. Another version of your app, or another app that shares the default folder, may still need it. Each version takes up to 1.5 GB, so remove the folders of versions that you no longer need.

On macOS, an app with the hardened runtime, which notarization requires, only loads libraries that Apple or your own team signed. The downloaded CEF is signed by neither. Give the app the `com.apple.security.cs.disable-library-validation` entitlement, or it fails to load the CEF that it downloaded.

#### Where to put CEF

By default, CEF goes in `egui_webview/cef` in the platform's cache folder. That is `$XDG_CACHE_HOME` or `~/.cache` on Linux, `~/Library/Caches` on macOS, and `%LOCALAPPDATA%` on Windows. CEF can be downloaded again, so it belongs in the cache folder. Every app that keeps the default shares the folder, so CEF is only downloaded once for all of them.

To keep CEF to your app, so that it is clear who owns the files and what to delete on uninstall, use a folder of your own:

```rust
let cef_dir = dirs::cache_dir().map(|dir| dir.join("my_app").join("cef"));
let _runtime = egui_webview::Runtime::with_cef_options(egui_webview::CefInitOptions {
    cef_dir,
    ..Default::default()
});
```

#### `cef_dir` and `CEF_PATH`

They are two different things:

* `CefInitOptions::cef_dir` is your app's folder, set in code, or the default one. It is searched first, and it is the only place `cef_install` writes to.
* `CEF_PATH` is an environment variable of the `cef` crate. At build time it says where the build keeps its CEF, instead of in `target`. At run time it is searched last, as a help for development. Without it, the last place searched is the build's own copy in `target`. That copy only counts while the executable is in the same `target` folder, so an app on a user's machine never looks there. Neither does an app that `cargo install` put in `~/.cargo/bin`. It needs the download, or `CEF_PATH`. If you set Cargo's `build.build-dir`, the executable isn't in the folder of the build's copy either, so set `CEF_PATH` for development.

When `CEF_PATH` is set, the build's copy in `target` isn't searched. That is how `CEF_PATH=/nonexistent` hides it below.

Both use the same layout. CEF is in `<folder>/<CEF version>/cef_<os>_<arch>`, or directly in the folder. So an app finds the CEF of a build if its `cef_dir` is the build's `CEF_PATH`.

Don't let `cef_install` write into the build's `CEF_PATH`, though. It only unpacks the files that CEF needs at run time. A later build that finds that folder takes it for a complete CEF, and fails because the headers are missing.

On Windows and macOS, a build on your machine finds CEF by itself, and nothing is downloaded during normal development. On Linux, the build has no CEF. Download it once with `cef_install`, which the examples offer, or point `CEF_PATH` at a CEF when you build and run. If you built with `CEF_PATH`, set it when you run, too. An app on a user's machine has neither, and finds CEF in `cef_dir` or next to the executable.

#### Trying the download

To see what a user without CEF sees, hide the build's copy. From the workspace root:

```sh
cargo build -p egui_webview --features cef-download --example minimal
CEF_PATH=/nonexistent target/debug/examples/minimal
```

In PowerShell on Windows, set the variable for the session, and remove it when you are done:

```powershell
$env:CEF_PATH = "C:\nonexistent"; target\debug\examples\minimal.exe
Remove-Item Env:CEF_PATH
```

Run the binary itself. With `cargo run`, the `CEF_PATH` would also reach the build of the `cef` crate, which would then try to download CEF to `/nonexistent`.

* Click "Download Chromium".
* The files land in the default folder, such as `~/.cache/egui_webview/cef/158.0.6/cef_linux_x86_64` on Linux, or `%LOCALAPPDATA%\egui_webview\cef\158.0.6\cef_windows_x86_64` on Windows. Delete that version's folder to try again.
* On Linux, `XDG_CACHE_HOME=/tmp/some_folder` moves the cache folder for one run. It moves every cache of the process, so fonts and shaders are cached there again, and the first run starts a bit slower.

### Sandbox

By default, CEF's helper processes run without Chromium's sandbox. A page that exploits a bug in Chromium's renderer then runs with the rights of the app's user, so only show pages you trust, or turn the sandbox on: enable the `cef-sandbox` feature and set `CefInitOptions::sandbox` to `true`. The feature alone changes nothing. Where the sandbox can't work, CEF fails to start:

* Linux: needs unprivileged user namespaces, or CEF's SUID `chrome-sandbox` helper.
* macOS: needs an app bundle with CEF's helper apps.
* Windows: not supported.

### Known limitations

* Pages are rendered on the CPU and uploaded as textures.
* JavaScript dialogs, file pickers and drag and drop aren't supported yet.
* On Linux and Windows, CEF runs its message loop on a thread of its own. On macOS it runs in egui's passes, so egui repaints at least every 100 ms there while a CEF webview exists.
* Keep eframe's `clipboard` feature on. It is a default feature, so this only matters if you turn the defaults off. Without it, egui sends no paste events, and pasting into a page does nothing.
