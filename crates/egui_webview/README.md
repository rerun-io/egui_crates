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

## Browser tests

The tests in `browser_tests/` check the web backend in a real browser. [Playwright](https://playwright.dev) builds `examples/browser_test.rs` once with Trunk, serves the build with Python 3, and drives it in Chromium with real keys and clicks.

```sh
cd crates/egui_webview/browser_tests
npm ci
npx playwright install chromium
npx playwright test
```

## Backends

* Web: an `<iframe>` below egui's canvas.
* macOS: a `WKWebView`, created through [wry](https://github.com/tauri-apps/wry), below egui's surface.
  It needs eframe's wgpu renderer, and the `system-webview` feature, which is on by default.
* Other native platforms, such as Linux and Windows, and macOS without `system-webview`: Chromium, through [CEF](https://github.com/chromiumembedded/cef), renders the page off screen into an egui texture, so it works with every egui renderer.
  It needs the `cef` feature.
  On macOS with `system-webview`, the `cef` feature builds it too, and `WebViewInstance::new` uses it when the `EGUI_WEBVIEW_BACKEND` environment variable is `cef`.
  For a CEF-only build on macOS, turn off the default features and enable `cef`.
  `WebViewInstance::new_cef` uses it on any platform, for example to render with Vulkan on Windows.
  `WebViewInstance::new_cef_with_options` also takes `CefOptions`: the page's frame rate, and the background color of pages that set none, which is white by default.

The embedded views (web, macOS) lie below egui's surface, and egui clears their rects to transparent so the pages show through.
egui windows and popups above a page paint over it and receive the pointer input there.

When a page asks for a new window (`window.open`, or a link with `target="_blank"`), the CEF and macOS backends open nothing and send `WebViewEvent::NewWindowRequested` instead. The app decides what to do with the URL, for example load it with `load_url` or open it in the system browser. On the web, the browser handles new windows itself.

Every backend gives the page egui's theme as its `prefers-color-scheme`, and updates it when the theme changes.
So pages that follow the OS theme, such as ones built with Pico CSS or Tailwind's `dark:`, follow the app's theme instead.

## Architecture

```mermaid
flowchart TB
    App["<b>your eframe::App</b><br/>ui() shows widgets · output_hook() places pages"]

    subgraph egui_webview
        WebView["<b>WebView</b><br/>widget; holds no page"]
        Mailbox["<b>Mailbox</b><br/>commands ↓ · events ↑"]
        WebViews["<b>WebViews</b><br/>registry; owns the pages"]
        Instance["<b>WebViewInstance</b><br/>one page"]
        PageWidget{{"<b>trait PageWidget</b><br/>runs in egui's pass"}}
        Backend{{"<b>trait Backend</b><br/>the page itself"}}
        EmbeddedWidget["<b>EmbeddedWidget</b><br/>widget of Wry + Iframe"]
        CefWidget["<b>chromium::Context</b><br/>widget of Cef; paints a texture"]
        Wry["<b>WryBackend</b> (macOS)<br/>WKWebView below egui"]
        Iframe["<b>IframeBackend</b> (web)<br/>&lt;iframe&gt; below the canvas"]
        Cef["<b>CefBackend</b> (feature cef)<br/>off-screen Chromium"]
    end

    subgraph egui
        EmbeddedView["<b>EmbeddedView</b><br/>clears its rect to transparent"]
        Output["<b>EmbeddedViewOutput</b><br/>rect · visible · z_index"]
    end

    App -- in the pass --> WebView
    App -- after the pass --> WebViews
    WebView <--> Mailbox <--> WebViews
    WebViews -- owns 0..n --> Instance
    WebView --> PageWidget
    Instance --> PageWidget
    Instance --> Backend
    PageWidget -. impl .-> EmbeddedWidget & CefWidget
    Backend -. impl .-> Wry & Iframe & Cef
    EmbeddedWidget == "ui.add()" ==> EmbeddedView
    EmbeddedView == end of pass ==> Output
    Output == "Backend::place()" ==> Wry & Iframe
```

In every pass, a `PageWidget` allocates the page's rect.
For the embedded backends (web, macOS) it is an `egui::EmbeddedView`, which egui clears to transparent and reports as an `EmbeddedViewOutput` after the pass.
`Backend::place` then moves the page there.
The CEF backend paints the page as a texture instead, and its `place` always gets `None`.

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

The [`cef`](https://crates.io/crates/cef) crate downloads CEF (about 1 GB) the first time it is built.
On Windows and macOS it also builds a small C++ wrapper library, which requires CMake and Ninja; on Linux it links `libcef.so` directly.
Set `CEF_PATH` to share one download between projects.

CEF launches its helper processes (renderer, GPU, …) from the app's own executable, so `main` also runs in each of them. That is why `egui_webview::Runtime::new` must run at the start of `main`, before anything but logging: in a helper process, it hands the process over to CEF and exits when the helper is done. In the app's own process, it returns the `Runtime`.

Creating the `Runtime` is cheap. It starts no engine, process, or thread. CEF itself starts when the first CEF webview is created, so there is no reason to create the `Runtime` later than at the start of `main`.

`egui_webview::Runtime::with_cef_options` takes `CefInitOptions`, which apply to the whole process. By default, nothing persists: the browser profile (cookies, `localStorage`, the HTTP cache) lives in memory. Set `CefInitOptions::cache_dir` to keep the profile in a directory across restarts. Only one running process can use a directory at a time.

`egui_webview::run_cef_subprocess` does the same as `Runtime::with_cef_options` without exiting. It returns `CefProcess::Helper` with the helper's exit code, or `CefProcess::App` with the `Runtime`.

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
