# Local changes

This is the upstream `windows-webview` 0.101.0 crate, with its original MIT
and Apache-2.0 licenses. Local additions expose WebView2 back/forward state,
history and source notifications, and the actual resource request plus response
status. `WebResourceRequest::try_headers` preserves native enumeration errors.
The COM interface IDs and vtable signatures come from `WebView2.h` in
Microsoft.Web.WebView2 SDK 1.0.2849.39.
