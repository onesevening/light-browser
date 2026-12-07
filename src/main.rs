#![windows_subsystem = "windows"]
mod logging;
mod layout;
mod chrome;
mod downloads;
mod proxy;
mod profile;

use std::{cell::RefCell, collections::VecDeque, ffi::c_void, path::{Path, PathBuf}, ptr::null_mut, rc::Rc, sync::Arc, time::{Duration, Instant}};
use chrome::{ChromeState, Command, downloads_json, parse, state_json};
use layout::{chrome_rect, webview_rect, BAR_HEIGHT};
use logging::Logger;
use light_browser::normalize_address;
use windows_core::init_sta;
use windows_webview::{DownloadOperation, DownloadStartingArgs, DownloadState, EnvironmentOptions, MemoryUsageTargetLevel, WebViewHost};
use windows_window::{Window, run};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE},
        Gdi::{CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    },
    System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD},
    UI::{
        Input::KeyboardAndMouse::{MOD_CONTROL, RegisterHotKey, ReleaseCapture, UnregisterHotKey, VK_TAB},
        WindowsAndMessaging::*,
    },
};

const HOME: &str = "https://www.bing.com/";
const BACK: u16 = 101;
const FORWARD: u16 = 102;
const RELOAD: u16 = 103;
const NEW: u16 = 105;
const CLOSE: u16 = 106;
const HOTKEY_NEW: i32 = 201;
const HOTKEY_CLOSE: i32 = 202;
const HOTKEY_NEXT: i32 = 203;
const HOTKEY_ADDRESS: i32 = 204;
const DOWNLOAD_TIMER: usize = 301;
const DOWNLOAD_PANEL_HEIGHT: i32 = 220;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn dark_theme() -> bool {
    let mut value = 1u32;
    let mut size = std::mem::size_of_val(&value) as u32;
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let name = wide("AppsUseLightTheme");
    // SAFETY: these buffers remain live for the synchronous registry read.
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD,
        null_mut(), (&mut value as *mut u32).cast(), &mut size) == 0 && value == 0 }
}

fn update_window_theme(hwnd: HWND) {
    let dark = i32::from(dark_theme());
    let corners = 2i32; // DWMWCP_ROUND (Windows 11; older Windows may ignore it).
    // SAFETY: hwnd is live; DWM copies these DWORD values during the calls.
    unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(), 4);
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corners as *const i32).cast(), 4);
    }
}

struct Tab {
    id: u64, url: String, title: String, host: Option<Rc<WebViewHost>>,
    navigation: Option<u64>,
}

struct App {
    hwnd: HWND, shell: Option<Rc<WebViewHost>>, shell_ready: bool, tabs: Vec<Tab>, active: usize,
    next_id: u64, minimized: bool, maximized: bool, closing: bool, profile: String,
    failure: Option<String>, log: Rc<Logger>,
    downloads_open: bool, downloads: Vec<DownloadItem>,
}

impl App {
    fn selected(&self) -> Option<&Rc<WebViewHost>> {
        self.tabs.get(self.active)?.host.as_ref()
    }
}

fn refresh(app: &Rc<RefCell<App>>) {
    let (shell, labels, active, url, maximized, webview, loading, downloads_open) = {
        let app = app.borrow();
        if !app.shell_ready { return; }
        let Some(shell) = app.shell.as_ref().cloned() else { return };
        let labels = app.tabs.iter().map(|tab| {
            let title = if tab.title.is_empty() { &tab.url } else { &tab.title };
            (tab.id, title.chars().take(100).collect::<String>())
        }).collect::<Vec<_>>();
        let tab = app.tabs.get(app.active);
        (shell, labels, tab.map_or(0, |tab| tab.id), tab.map_or_else(String::new, |tab| tab.url.clone()),
            app.maximized, app.selected().cloned(),
            tab.is_some_and(|tab| tab.navigation.is_some()), app.downloads_open)
    };
    let state = state_json(ChromeState { tabs: &labels, active, url: &url, maximized,
        can_back: webview.as_ref().is_some_and(|host| host.webview().can_go_back()),
        can_forward: webview.as_ref().is_some_and(|host| host.webview().can_go_forward()),
        loading, downloads_open });
    if let Err(error) = shell.webview().post_web_message_as_json(&state) {
        app.borrow().log.event(&format!("chrome-state error={error}"));
    }
}

fn bounds(app: &Rc<RefCell<App>>, width: i32, height: i32) {
    let (shell, host, downloads_open) = {
        let state = app.borrow();
        (state.shell.clone(), state.selected().cloned(), state.downloads_open)
    };
    let (left, top, right, base) = chrome_rect(width, height);
    let bottom = if downloads_open { (base + DOWNLOAD_PANEL_HEIGHT).min(height.saturating_sub(90).max(base)) } else { base };
    if let Some(shell) = shell {
        if right > left && bottom > top {
            if let Err(error) = shell.controller().set_bounds(left, top, right, bottom) {
                app.borrow().log.event(&format!("resize-chrome error={error}"));
            }
        }
    }
    if let Some(host) = host {
        let (left, top, right, bottom) = if downloads_open { (0, bottom, right, height) } else { webview_rect(width, height) };
        if right > left && bottom > top {
            if let Err(error) = host.controller().set_bounds(left, top, right, bottom) {
                app.borrow().log.event(&format!("resize-webview error={error}"));
            }
        }
    }
}

fn resize_current(app: &Rc<RefCell<App>>) {
    let hwnd = app.borrow().hwnd;
    let mut rect = RECT::default();
    // SAFETY: hwnd belongs to the browser's UI thread.
    if unsafe { GetClientRect(hwnd, &mut rect) } != 0 { bounds(app, rect.right, rect.bottom); }
}

fn update_tab(app: &Rc<RefCell<App>>, id: u64, change: impl FnOnce(&mut Tab)) {
    let active = {
        let mut state = app.borrow_mut();
        let Some(index) = state.tabs.iter().position(|tab| tab.id == id) else { return };
        change(&mut state.tabs[index]);
        state.active == index
    };
    if active { refresh(app); }
}

#[derive(Clone)]
enum DownloadSource { Aria(Arc<downloads::Transfer>), Native(DownloadOperation) }

#[derive(Clone)]
struct DownloadItem { name: String, source: DownloadSource }

impl DownloadItem {
    fn snapshot(&self) -> (String, String, bool) {
        let name = self.name.clone();
        match &self.source {
            DownloadSource::Aria(job) => match job.status() {
                downloads::Status::Preparing => (name, "Preparing · aria2".into(), true),
                downloads::Status::Downloading(None) => (name, "Downloading · aria2".into(), true),
                downloads::Status::Downloading(Some(n)) => (name, format!("Downloading · {n}%"), true),
                downloads::Status::Complete(name) => (name, "Complete".into(), false),
                downloads::Status::Failed(reason) => (name, format!("Failed · {reason}"), false),
            },
            DownloadSource::Native(operation) => match operation.state() {
                DownloadState::Completed => (downloads::safe_name(&operation.result_file_path()), "Complete · WebView2".into(), false),
                DownloadState::Interrupted => (name, format!("Interrupted · {:?}", operation.interrupt_reason()), false),
                _ => {
                    let total = operation.total_bytes_to_receive();
                    let status = if total > 0 {
                        let percent = (operation.bytes_received().max(0) as u128 * 100 / total as u128).min(99);
                        format!("Downloading · {percent}% · WebView2")
                    } else { "Downloading · WebView2".into() };
                    (name, status, true)
                }
            },
        }
    }
}

fn refresh_downloads(app: &Rc<RefCell<App>>) -> bool {
    let (shell, items) = {
        let state = app.borrow();
        let shell = if state.shell_ready && state.downloads_open { state.shell.clone() } else { None };
        (shell, state.downloads.clone())
    };
    let snapshots = items.iter().map(DownloadItem::snapshot).collect::<Vec<_>>();
    let pending = snapshots.iter().any(|(_, _, active)| *active);
    if let Some(shell) = shell {
        let labels = snapshots.into_iter().rev().map(|(name, status, _)| (name, status)).collect::<Vec<_>>();
        let _ = shell.webview().post_web_message_as_json(&downloads_json(&labels));
    }
    pending
}

fn hook_downloads(app: &Rc<RefCell<App>>, host: &WebViewHost) {
    let view = host.webview();
    if let Some(directory) = std::env::var_os("LIGHT_BROWSER_DOWNLOAD_DIR").map(PathBuf::from).filter(|p| p.is_absolute()) {
        if std::fs::create_dir_all(&directory).is_ok() {
            if let (Ok(profile), Some(path)) = (view.profile(), directory.to_str()) {
                let _ = profile.set_default_download_folder_path(path);
            }
        }
    }
    let directory = view.profile().ok().map(|p| PathBuf::from(p.default_download_folder_path())).filter(|p| p.is_absolute());
    // The download event itself does not describe the original HTTP verb or headers.
    // Only replay a recent, positively identified anonymous 200 GET; keep all other
    // transfers inside WebView2 without exporting browser credentials.
    let recent = Rc::new(RefCell::new(VecDeque::<(String, Instant, bool)>::new()));
    // Invalidate earlier observations even if the next request to this URL returns
    // no response event before DownloadStarting (e.g. from a different method).
    let requests = Rc::clone(&recent);
    let can_observe_requests = match view.on_web_resource_requested("http*", move |request| {
        let uri = request.uri();
        requests.borrow_mut().retain(|(url, _, _)| url != &uri);
        None
    }) {
        Ok(reg) => { host.retain(reg); true }
        Err(error) => { app.borrow().log.event(&format!("download-request-hook error={error}")); false }
    };
    let responses = Rc::clone(&recent);
    match view.on_web_resource_response_received(move |request, status| {
        if !can_observe_requests || !(200..300).contains(&status) { return; }
        let uri = request.uri();
        if uri.len() > 8192 || !uri.starts_with("http") { return; }
        let safe = status == 200 && request.try_headers().is_ok_and(|headers|
            downloads::replayable(&uri, &request.method(), &headers));
        let mut recent = responses.borrow_mut();
        if recent.len() >= 96 { recent.pop_front(); }
        recent.push_back((uri, Instant::now(), safe));
    }) {
        Ok(reg) => host.retain(reg),
        Err(error) => app.borrow().log.event(&format!("download-response-hook error={error}")),
    }
    let app_for_download = Rc::clone(app);
    match view.on_download_starting(move |args| {
        start_download(&app_for_download, args, directory.as_deref(), &recent);
    }) {
        Ok(reg) => host.retain(reg),
        Err(error) => app.borrow().log.event(&format!("download-start-hook error={error}")),
    }
}

fn start_download(app: &Rc<RefCell<App>>, args: DownloadStartingArgs, directory: Option<&Path>,
                  recent: &RefCell<VecDeque<(String, Instant, bool)>>) {
    if args.is_cancelled() || app.borrow().closing { return; }
    let Ok(operation) = args.download_operation() else { return };
    let path = args.result_file_path();
    let name = downloads::safe_name(&path);
    let uri = operation.uri();
    let safe = {
        let mut recent = recent.borrow_mut();
        recent.retain(|(_, time, _)| time.elapsed() < Duration::from_secs(5));
        // Ambiguous simultaneous requests for a URL must not be replayed.
        let mut matching = recent.iter().filter(|(url, _, _)| url == &uri);
        let safe = matching.next().is_some_and(|(_, _, safe)| *safe) && matching.next().is_none();
        recent.retain(|(url, _, _)| url != &uri);
        safe
    };
    let prior = app.borrow().downloads.clone();
    let capacity = prior.iter().filter(|item| matches!(item.source, DownloadSource::Aria(_)) && item.snapshot().2).count() < 4;
    let directory = directory.or_else(|| Path::new(&path).parent().filter(|p| p.is_absolute()));
    let source = if safe && capacity {
        downloads::engine_path().zip(directory).and_then(|(engine, directory)| {
            let job = downloads::start(engine, directory.to_owned(), uri, name.clone(), operation.total_bytes_to_receive()).ok()?;
            if args.set_cancel(true).is_err() { job.cancel(); return None; }
            Some(DownloadSource::Aria(job))
        })
    } else { None };
    let source = source.unwrap_or(DownloadSource::Native(operation));
    let _ = args.set_handled(true);
    let expired = (prior.len() >= 80).then(|| prior.iter().position(|item| !item.snapshot().2)).flatten();
    let hwnd = {
        let mut state = app.borrow_mut();
        if let Some(index) = expired { state.downloads.remove(index); }
        state.log.event(if matches!(&source, DownloadSource::Aria(_)) { "download-start aria2" } else { "download-start webview2" });
        state.downloads.push(DownloadItem { name, source });
        state.downloads_open = true;
        state.hwnd
    };
    // SAFETY: the timer and the controller bounds belong to the UI thread's window.
    unsafe { SetTimer(hwnd, DOWNLOAD_TIMER, 350, None); }
    resize_current(app);
    refresh(app);
    refresh_downloads(app);
}

fn memory_hint(host: &WebViewHost, level: MemoryUsageTargetLevel, log: &Logger) {
    if let Err(error) = host.webview().set_memory_usage_target_level(level) {
        log.event(&format!("memory-hint level={level:?} error={error}"));
    }
}

fn report_error(app: &Rc<RefCell<App>>, stage: &str, error: impl std::fmt::Display) {
    let message = format!("{stage}: {error}");
    let (hwnd, profile) = {
        let mut state = app.borrow_mut();
        state.log.event(&format!("error {message}"));
        state.failure = Some(message.clone());
        (state.hwnd, state.profile.clone())
    };
    // SAFETY: this is a synchronous dialog; both UTF-16 buffers remain valid.
    unsafe { MessageBoxW(hwnd, wide(&format!("{message}\n\nWebView2 profile: {profile}")).as_ptr(),
        wide("Light Browser").as_ptr(), MB_OK | MB_ICONERROR); }
}

fn show_tab(app: &Rc<RefCell<App>>, index: usize) {
    let (old, new, old_id, new_id, minimized, hwnd, log) = {
        let mut state = app.borrow_mut();
        if index >= state.tabs.len() || index == state.active { return; }
        let old = state.selected().cloned();
        let old_id = state.tabs[state.active].id;
        state.active = index;
        (old, state.selected().cloned(), old_id, state.tabs[index].id,
            state.minimized, state.hwnd, Rc::clone(&state.log))
    };
    if let Some(old) = old {
        if let Err(error) = old.controller().set_visible(false) { log.event(&format!("hide-tab error={error}")); }
        memory_hint(&old, MemoryUsageTargetLevel::Low, &log);
        log.event(&format!("tab-background id={old_id}"));
    }
    log.event(&format!("tab-select id={new_id}"));
    if let Some(new) = new {
        memory_hint(&new, MemoryUsageTargetLevel::Normal, &log);
        let _ = new.controller().set_visible(!minimized);
        let mut rect = RECT::default();
        // SAFETY: hwnd belongs to this UI thread and remains alive until on_close.
        unsafe { GetClientRect(hwnd, &mut rect); }
        bounds(app, rect.right, rect.bottom);
    }
    refresh(app);
}

fn new_tab(app: &Rc<RefCell<App>>, url: &str) {
    let (hwnd, id, profile, old, log) = {
        let mut state = app.borrow_mut();
        if state.closing { return; }
        let old = state.selected().cloned();
        let id = state.next_id;
        state.next_id += 1;
        state.tabs.push(Tab { id, url: url.into(), title: String::new(), host: None, navigation: None });
        state.log.event(&format!("tab-create id={id}"));
        state.active = state.tabs.len() - 1;
        (state.hwnd, id, state.profile.clone(), old, Rc::clone(&state.log))
    };
    if let Some(old) = old {
        let _ = old.controller().set_visible(false);
        memory_hint(&old, MemoryUsageTargetLevel::Low, &log);
    }
    refresh(app);
    let completed = Rc::clone(app);
    let options = EnvironmentOptions::new().user_data_folder(profile);
    if let Err(error) = WebViewHost::builder().environment_options(options).create_for_hwnd(hwnd, move |result| {
        let host = match result {
            Ok(host) => Rc::new(host),
            Err(error) => { report_error(&completed, "WebView2 initialization", error); return; }
        };
        let selected = {
            let mut state = completed.borrow_mut();
            if let Some(index) = state.tabs.iter().position(|tab| tab.id == id) {
                let visible = index == state.active && !state.minimized && !state.closing;
                let url = state.tabs[index].url.clone();
                state.tabs[index].host = Some(Rc::clone(&host));
                Some((url, visible))
            } else { None }
        };
        let Some((url, visible)) = selected else { let _ = host.close(); return };
        completed.borrow().log.event(&format!("webview-ready id={id} visible={visible}"));
        let _ = host.controller().set_visible(visible);
        if !visible { memory_hint(&host, MemoryUsageTargetLevel::Low, &completed.borrow().log); }
        let starting = Rc::clone(&completed);
        if let Ok(reg) = host.webview().on_navigation_starting(move |args| {
            update_tab(&starting, id, |tab| tab.navigation = Some(args.navigation_id()));
        }) { host.retain(reg); }
        let navigated = Rc::clone(&completed);
        let view = host.webview().clone();
        if let Ok(reg) = host.webview().on_navigation_completed(move |args| {
            navigated.borrow().log.event(&format!("navigation-completed id={id} navigation={} success={}", args.navigation_id(), args.is_success()));
            let source = view.source();
            update_tab(&navigated, id, |tab| {
                if tab.navigation == Some(args.navigation_id()) {
                    tab.navigation = None;
                    tab.url = source;
                }
            });
        }) { host.retain(reg); }
        let changed = Rc::clone(&completed);
        if let Ok(reg) = host.webview().on_history_changed(move || {
            if changed.borrow().tabs.get(changed.borrow().active).is_some_and(|tab| tab.id == id) {
                refresh(&changed);
            }
        }) { host.retain(reg); }
        let changed = Rc::clone(&completed);
        let view = host.webview().clone();
        if let Ok(reg) = host.webview().on_source_changed(move || {
            let source = view.source();
            update_tab(&changed, id, |tab| tab.url = source);
        }) { host.retain(reg); }
        hook_downloads(&completed, &host);
        let titled = Rc::clone(&completed);
        if let Ok(reg) = host.webview().on_document_title_changed(move |title| {
            {
                let mut app = titled.borrow_mut();
                if let Some(tab) = app.tabs.iter_mut().find(|tab| tab.id == id) { tab.title = title; }
            }
            refresh(&titled);
        }) { host.retain(reg); }
        let popup = Rc::clone(&completed);
        match host.webview().on_new_window_requested(move |args| {
            // A target=_blank link should stay in its originating tab, not create
            // an unmanaged WebView2 popup. Background tabs cannot redirect the active tab.
            if let Err(error) = args.set_handled(true) {
                popup.borrow().log.event(&format!("popup-block error={error}"));
                return;
            }
            if popup.borrow().tabs.get(popup.borrow().active).is_some_and(|tab| tab.id == id) {
                navigate_to(&popup, &args.uri());
            }
        }) {
            Ok(reg) => host.retain(reg),
            Err(error) => completed.borrow().log.event(&format!("popup-hook id={id} error={error}")),
        }
        let failed = Rc::clone(&completed);
        match host.webview().on_process_failed(move |args| {
            failed.borrow().log.event(&format!("webview-process-failed id={id} kind={:?}", args.kind()));
        }) {
            Ok(reg) => host.retain(reg),
            Err(error) => completed.borrow().log.event(&format!("process-failure-hook id={id} error={error}")),
        }
        if visible { resize_current(&completed); }
        if !completed.borrow().closing {
            if let Err(error) = host.webview().navigate(&url) {
                report_error(&completed, "Initial navigation", error);
            }
        } else { let _ = host.close(); }
    }) {
        report_error(app, "WebView2 startup", error);
    }
}

fn close_tab(app: &Rc<RefCell<App>>, id: u64) {
    let (removed, was_active) = {
        let mut state = app.borrow_mut();
        let Some(index) = state.tabs.iter().position(|tab| tab.id == id) else { return };
        let was_active = index == state.active;
        let tab = state.tabs.remove(index);
        if index < state.active { state.active -= 1; }
        else if was_active { state.active = index.min(state.tabs.len().saturating_sub(1)); }
        (tab, was_active)
    };
    app.borrow().log.event(&format!("tab-close id={}", removed.id));
    if let Some(host) = removed.host { let _ = host.close(); }
    if app.borrow().tabs.is_empty() { new_tab(app, HOME); return; }
    if was_active {
        let (host, minimized, hwnd, log) = {
            let state = app.borrow();
            (state.selected().cloned(), state.minimized, state.hwnd, Rc::clone(&state.log))
        };
        if let Some(host) = host {
            memory_hint(&host, MemoryUsageTargetLevel::Normal, &log);
            let _ = host.controller().set_visible(!minimized);
        }
        let mut rect = RECT::default();
        // SAFETY: hwnd remains live while processing a tab command.
        unsafe { GetClientRect(hwnd, &mut rect); }
        bounds(app, rect.right, rect.bottom);
    }
    refresh(app);
}

fn navigate_to(app: &Rc<RefCell<App>>, address: &str) {
    let Some(url) = normalize_address(address) else { return };
    let host = {
        let mut state = app.borrow_mut();
        let index = state.active;
        let Some(tab) = state.tabs.get_mut(index) else { return };
        tab.url.clone_from(&url);
        state.log.event(&format!("navigation-request id={}", state.tabs[index].id));
        state.selected().cloned()
    };
    refresh(app);
    if let Some(host) = host {
        if let Err(error) = host.webview().navigate(&url) { report_error(app, "Navigation request", error); }
    }
}

fn command(app: &Rc<RefCell<App>>, id: u16) {
    match id {
        NEW => new_tab(app, HOME),
        CLOSE => {
            let id = { let state = app.borrow(); state.tabs.get(state.active).map(|tab| tab.id) };
            if let Some(id) = id { close_tab(app, id); }
        }
        BACK | FORWARD | RELOAD => {
            let host = app.borrow().selected().cloned();
            if let Some(host) = host {
                let webview = host.webview();
                let result = match id {
                    BACK if webview.can_go_back() => webview.go_back(),
                    FORWARD if webview.can_go_forward() => webview.go_forward(),
                    RELOAD => webview.reload(),
                    _ => return,
                };
                if let Err(error) = result { app.borrow().log.event(&format!("browser-command id={id} error={error}")); }
            }
        }
        _ => {}
    }
}

fn chrome_command(app: &Rc<RefCell<App>>, action: Command) {
    match action {
        Command::Ready => {
            app.borrow_mut().shell_ready = true;
            app.borrow().log.event("chrome-ready");
            refresh(app);
            refresh_downloads(app);
        }
        Command::New => command(app, NEW),
        Command::Back => command(app, BACK),
        Command::Forward => command(app, FORWARD),
        Command::Reload => command(app, RELOAD),
        Command::Downloads => {
            { let mut state = app.borrow_mut(); state.downloads_open = !state.downloads_open; }
            resize_current(app);
            refresh(app);
            refresh_downloads(app);
        }
        Command::Go(address) => navigate_to(app, &address),
        Command::Select(id) => {
            let index = app.borrow().tabs.iter().position(|tab| tab.id == id);
            if let Some(index) = index { show_tab(app, index); }
        }
        Command::Close(id) => close_tab(app, id),
        Command::Minimize => { unsafe { ShowWindow(app.borrow().hwnd, SW_MINIMIZE); } }
        Command::Maximize => {
            let hwnd = app.borrow().hwnd;
            // SAFETY: hwnd belongs to the live browser window.
            unsafe { ShowWindow(hwnd, if IsZoomed(hwnd) != 0 { SW_RESTORE } else { SW_MAXIMIZE }); }
        }
        Command::Quit => {
            // SAFETY: queue the ordinary close path after the WebView2 callback returns.
            unsafe { PostMessageW(app.borrow().hwnd, WM_CLOSE, 0, 0); }
        }
        Command::Drag => {
            let hwnd = app.borrow().hwnd;
            // SAFETY: a pointer-down on the unused titlebar starts Windows' standard move loop.
            unsafe { ReleaseCapture(); SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0); }
        }
        Command::FocusAddress => {
            let shell = app.borrow().shell.clone();
            if let Some(shell) = shell {
                let _ = shell.webview().execute_script("const input=document.getElementById('address');input.focus();input.select();", |_| {});
            }
        }
    }
}

fn start_chrome(app: &Rc<RefCell<App>>) {
    let (hwnd, profile) = { let state = app.borrow(); (state.hwnd, state.profile.clone()) };
    let completed = Rc::clone(app);
    let options = EnvironmentOptions::new().user_data_folder(profile);
    if let Err(error) = WebViewHost::builder().environment_options(options).create_for_hwnd(hwnd, move |result| {
        let host = match result {
            Ok(host) => Rc::new(host),
            Err(error) => { report_error(&completed, "Browser chrome initialization", error); return; }
        };
        if completed.borrow().closing { let _ = host.close(); return; }
        completed.borrow_mut().shell = Some(Rc::clone(&host));
        completed.borrow().log.event("chrome-host-ready");
        if let Ok(settings) = host.webview().settings() {
            let _ = settings.set_default_context_menus_enabled(false);
            let _ = settings.set_dev_tools_enabled(false);
            let _ = settings.set_status_bar_enabled(false);
            let _ = settings.set_zoom_control_enabled(false);
        }
        // navigate_to_string navigates to a data: URL, but WebView2 reports its
        // document's message source as about:blank. Never allow another navigation
        // after installing our own document, so that origin cannot be replaced.
        let trusted_document = Rc::new(RefCell::new(None::<String>));
        let navigation_document = Rc::clone(&trusted_document);
        match host.webview().on_navigation_starting(move |args| {
            let uri = args.uri();
            let mut trusted = navigation_document.borrow_mut();
            if trusted.is_none() && uri.starts_with("data:text/html;charset=utf-8;base64,") {
                *trusted = Some(uri);
            } else if trusted.as_deref() != Some(uri.as_str()) {
                let _ = args.set_cancel(true);
            }
        }) {
            Ok(reg) => host.retain(reg),
            Err(error) => { report_error(&completed, "Browser chrome navigation", error); return; }
        }
        let received = Rc::clone(&completed);
        let message_document = Rc::clone(&trusted_document);
        match host.webview().on_web_message_received(move |args| {
            if message_document.borrow().is_none() || args.source() != "about:blank" { return; }
            if let Ok(message) = args.try_web_message_as_string() {
                if let Some(action) = parse(&message) { chrome_command(&received, action); }
            }
        }) {
            Ok(reg) => host.retain(reg),
            Err(error) => { report_error(&completed, "Browser chrome messages", error); return; }
        }
        let mut rect = RECT::default();
        // SAFETY: the parent window is live until its close callback.
        unsafe { GetClientRect(hwnd, &mut rect); }
        let (left, top, right, bottom) = chrome_rect(rect.right, rect.bottom);
        if let Err(error) = host.controller().set_bounds(left, top, right, bottom) {
            report_error(&completed, "Browser chrome layout", error); return;
        }
        if let Err(error) = host.webview().navigate_to_string(include_str!("chrome.html")) {
            report_error(&completed, "Browser chrome document", error);
        }
    }) {
        report_error(app, "Browser chrome startup", error);
    }
}

fn run_browser() -> Result<(), Box<dyn std::error::Error>> {
    let _apartment = init_sta()?;
    let data_dir = profile::data_directory()?;
    let data = data_dir.join("WebView2");
    let log = Rc::new(Logger::new(&data_dir));
    log.event("startup");
    let app = Rc::new(RefCell::new(App {
        hwnd: null_mut(), shell: None, shell_ready: false, tabs: Vec::new(), active: 0, next_id: 1,
        minimized: false, maximized: false, closing: false,
        profile: data.to_string_lossy().into_owned(), failure: None, log,
        downloads_open: false, downloads: Vec::new(),
    }));
    let messages = Rc::clone(&app);
    let resizing = Rc::clone(&app);
    let closing = Rc::clone(&app);
    let window = Window::new("Light Browser")
        .style((WS_OVERLAPPEDWINDOW & !WS_CAPTION) | WS_CLIPCHILDREN)
        .size(1100, 750)
        .visible(false)
        .on_message(move |hwnd, message, wparam, lparam| {
            match message {
                WM_TIMER if wparam == DOWNLOAD_TIMER => {
                    if !refresh_downloads(&messages) {
                        // SAFETY: the timer belongs to this window.
                        unsafe { KillTimer(hwnd, DOWNLOAD_TIMER); }
                    }
                    Some(0)
                }
                WM_NCCALCSIZE if wparam != 0 => Some(0),
                WM_GETMINMAXINFO if lparam != 0 => {
                    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                    let mut monitor_info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        rcMonitor: RECT::default(), rcWork: RECT::default(), dwFlags: 0 };
                    // SAFETY: Win32 supplies MINMAXINFO and the monitor handle belongs to this window.
                    if unsafe { GetMonitorInfoW(monitor, &mut monitor_info) } != 0 {
                        let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                        info.ptMaxPosition.x = monitor_info.rcWork.left - monitor_info.rcMonitor.left;
                        info.ptMaxPosition.y = monitor_info.rcWork.top - monitor_info.rcMonitor.top;
                        info.ptMaxSize.x = monitor_info.rcWork.right - monitor_info.rcWork.left;
                        info.ptMaxSize.y = monitor_info.rcWork.bottom - monitor_info.rcWork.top;
                        Some(0)
                    } else { None }
                }
                WM_NCHITTEST if unsafe { IsZoomed(hwnd) } == 0 => {
                    let mut rect = RECT::default();
                    // SAFETY: hwnd is live and the hit-test coordinates are supplied by Win32.
                    unsafe { GetWindowRect(hwnd, &mut rect); }
                    let x = (lparam as u16 as i16) as i32;
                    let y = ((lparam >> 16) as u16 as i16) as i32;
                    let left = x < rect.left + 7;
                    let right = x >= rect.right - 7;
                    let top = y < rect.top + 7;
                    let bottom = y >= rect.bottom - 7;
                    let edge = match (left, right, top, bottom) {
                        (true, _, true, _) => HTTOPLEFT,
                        (_, true, true, _) => HTTOPRIGHT,
                        (true, _, _, true) => HTBOTTOMLEFT,
                        (_, true, _, true) => HTBOTTOMRIGHT,
                        (true, _, _, _) => HTLEFT,
                        (_, true, _, _) => HTRIGHT,
                        (_, _, true, _) => HTTOP,
                        (_, _, _, true) => HTBOTTOM,
                        _ => return None,
                    };
                    Some(edge as isize)
                }
                WM_ERASEBKGND => {
                    let mut area = RECT::default();
                    // SAFETY: WS_CLIPCHILDREN clips WebView surfaces out of the paint region.
                    unsafe {
                        GetClientRect(hwnd, &mut area);
                        let dark = dark_theme();
                        let surface = CreateSolidBrush(if dark { 0x002F_2620 } else { 0x00FF_FFFF });
                        let frame = CreateSolidBrush(if dark { 0x0034_2A22 } else { 0x00F3_ED_E8 });
                        if !surface.is_null() { FillRect(wparam as *mut c_void, &area, surface); DeleteObject(surface); }
                        if !frame.is_null() {
                            area.bottom = area.bottom.min(BAR_HEIGHT);
                            FillRect(wparam as *mut c_void, &area, frame);
                            DeleteObject(frame);
                        }
                    }
                    Some(1)
                }
                WM_SETTINGCHANGE => {
                    update_window_theme(hwnd);
                    // SAFETY: repaint the newly exposed background after the theme changes.
                    unsafe { InvalidateRect(hwnd, null_mut(), 0); }
                    None
                }
                WM_HOTKEY => {
                    match wparam as i32 {
                        HOTKEY_NEW => command(&messages, NEW),
                        HOTKEY_CLOSE => command(&messages, CLOSE),
                        HOTKEY_NEXT => {
                            let next = {
                                let state = messages.borrow();
                                if state.tabs.is_empty() { None } else { Some((state.active + 1) % state.tabs.len()) }
                            };
                            if let Some(next) = next { show_tab(&messages, next); }
                        }
                        HOTKEY_ADDRESS => chrome_command(&messages, Command::FocusAddress),
                        _ => {}
                    }
                    Some(0)
                }
                WM_SIZE => {
                    let minimized = wparam == SIZE_MINIMIZED as usize;
                    let maximized = wparam == SIZE_MAXIMIZED as usize;
                    let (host, log, visibility_changed, maximize_changed) = {
                        let mut state = messages.borrow_mut();
                        let visibility_changed = minimized != state.minimized;
                        let maximize_changed = maximized != state.maximized;
                        state.minimized = minimized;
                        state.maximized = maximized;
                        (state.selected().cloned(), Rc::clone(&state.log), visibility_changed, maximize_changed)
                    };
                    if visibility_changed {
                        log.event(if minimized { "window-minimized" } else { "window-restored" });
                        if let Some(host) = host {
                            let _ = host.controller().set_visible(!minimized);
                            memory_hint(&host, if minimized { MemoryUsageTargetLevel::Low }
                                else { MemoryUsageTargetLevel::Normal }, &log);
                        }
                    }
                    if maximize_changed { refresh(&messages); }
                    None
                }
                _ => None,
            }
        })
        .on_resize(move |width, height| {
            if !resizing.borrow().minimized { bounds(&resizing, width, height); }
        })
        .on_move({ let app = Rc::clone(&app); move || {
            let (shell, host) = {
                let state = app.borrow();
                (state.shell.clone(), state.selected().cloned())
            };
            for host in [shell, host].into_iter().flatten() {
                let _ = host.controller().notify_parent_window_position_changed();
            }
        }})
        .on_close(move || {
            let (tabs, shell, hwnd, log) = {
                let mut state = closing.borrow_mut();
                state.closing = true;
                for item in &state.downloads {
                    if let DownloadSource::Aria(job) = &item.source { job.cancel(); }
                }
                state.log.event("window-close");
                (std::mem::take(&mut state.tabs), state.shell.take(), state.hwnd, Rc::clone(&state.log))
            };
            // SAFETY: hotkeys are scoped to this live window.
            unsafe {
                KillTimer(hwnd, DOWNLOAD_TIMER);
                for id in [HOTKEY_NEW, HOTKEY_CLOSE, HOTKEY_NEXT, HOTKEY_ADDRESS] {
                    UnregisterHotKey(hwnd, id);
                }
            }
            if let Some(shell) = shell { let _ = shell.close(); }
            for tab in tabs {
                if let Some(host) = tab.host {
                    if let Err(error) = host.close() { log.event(&format!("tab-close-failed id={} error={error}", tab.id)); }
                }
            }
        })
        .create()?;
    // WebView2 setup may synchronously dispatch window messages: do not hold App borrows.
    app.borrow_mut().hwnd = window.hwnd();
    update_window_theme(window.hwnd());
    // The library installs the window callback only after CreateWindowExW, so the
    // first non-client calculation used the native titlebar. Recalculate before
    // showing the window; otherwise it only becomes borderless after maximizing.
    // SAFETY: the window exists and SetWindowPos only refreshes its frame.
    unsafe {
        SetWindowPos(window.hwnd(), null_mut(), 0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        ShowWindow(window.hwnd(), SW_SHOWNORMAL);
    }
    start_chrome(&app);
    // SAFETY: hotkeys are registered for this window and unregistered during close.
    unsafe {
        RegisterHotKey(window.hwnd(), HOTKEY_NEW, MOD_CONTROL, b'T' as u32);
        RegisterHotKey(window.hwnd(), HOTKEY_CLOSE, MOD_CONTROL, b'W' as u32);
        RegisterHotKey(window.hwnd(), HOTKEY_NEXT, MOD_CONTROL, VK_TAB as u32);
        RegisterHotKey(window.hwnd(), HOTKEY_ADDRESS, MOD_CONTROL, b'L' as u32);
    }
    new_tab(&app, HOME);
    run();
    // Give terminated aria2 workers a short opportunity to remove staging files.
    // A stalled Windows proxy lookup must not keep the browser alive.
    let jobs = app.borrow().downloads.iter().filter_map(|item| match &item.source {
        DownloadSource::Aria(job) => Some(Arc::clone(job)), _ => None,
    }).collect::<Vec<_>>();
    let deadline = Instant::now() + Duration::from_millis(500);
    for job in &jobs { job.cancel(); }
    while Instant::now() < deadline && jobs.iter().any(|job|
        matches!(job.status(), downloads::Status::Preparing | downloads::Status::Downloading(_))) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let failure = app.borrow_mut().failure.take();
    app.borrow().log.event("shutdown");
    drop(window);
    if let Some(error) = failure { return Err(error.into()); }
    Ok(())
}

fn main() {
    if let Err(error) = run_browser() {
        // SAFETY: the dialog is synchronous and the UTF-16 buffers live through the call.
        unsafe { MessageBoxW(null_mut(), wide(&error.to_string()).as_ptr(),
            wide("Light Browser startup error").as_ptr(), MB_OK | MB_ICONERROR); }
    }
}
