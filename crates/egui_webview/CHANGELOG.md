# Changelog

## 0.3.0 - 2026-12-15

Full diff at https://github.com/rerun-io/egui_crates/compare/egui_webview-v0.2.0..egui_webview-v0.3.0

* Add a Windows backend [#201](https://github.com/rerun-io/egui_crates/pull/201) by [@lucasmerlin](https://github.com/lucasmerlin)
* Let apps download CEF without ring [#258](https://github.com/rerun-io/egui_crates/pull/258) by [@lucasmerlin](https://github.com/lucasmerlin)
* Let apps ask which backend new pages use [#262](https://github.com/rerun-io/egui_crates/pull/262) by [@emilk](https://github.com/emilk)
* Remove `#[non_exhaustive]` from enums [#263](https://github.com/rerun-io/egui_crates/pull/263) by [@emilk](https://github.com/emilk)
* Remove "Try again" from CEF install errors [#265](https://github.com/rerun-io/egui_crates/pull/265) by [@emilk](https://github.com/emilk)

## 0.2.0 - 2026-12-09

Full diff at https://github.com/rerun-io/egui_crates/compare/egui_webview-v0.1.0..egui_webview-v0.2.0

* Add a macOS backend [#200](https://github.com/rerun-io/egui_crates/pull/200) by [@lucasmerlin](https://github.com/lucasmerlin)
* Strong error types: `PageLoadError`, `PageCrashError`, and `WebError` [#252](https://github.com/rerun-io/egui_crates/pull/252) by [@emilk](https://github.com/emilk)
* Report errors to the app instead of logging them [#251](https://github.com/rerun-io/egui_crates/pull/251) by [@emilk](https://github.com/emilk)
* Use the `JavaScript` and `Css` newtypes instead of strings [#255](https://github.com/rerun-io/egui_crates/pull/255) by [@emilk](https://github.com/emilk)
* Download CEF at run time, through our `re_cef` fork of `cef` [#240](https://github.com/rerun-io/egui_crates/pull/240) by [@lucasmerlin](https://github.com/lucasmerlin)
* One Tab moves the focus into an HTML page on the web [#253](https://github.com/rerun-io/egui_crates/pull/253) by [@emilk](https://github.com/emilk)
* Delete temporary CEF caches that earlier runs left behind [#259](https://github.com/rerun-io/egui_crates/pull/259) by [@lucasmerlin](https://github.com/lucasmerlin)

## 0.1.0 - 2026-12-02
* First release. Shows web pages as egui widgets, with an `<iframe>` backend on the web [#190](https://github.com/rerun-io/egui_crates/pull/190) by [@lucasmerlin](https://github.com/lucasmerlin) and a CEF (Chromium) backend on native [#198](https://github.com/rerun-io/egui_crates/pull/198) by [@lucasmerlin](https://github.com/lucasmerlin)
