// Keeps the console hidden in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gpu;

use std::{
    ffi::OsString,
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::os::windows::process::CommandExt;
use sysinfo::Networks;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, RunEvent, WebviewUrl, WindowEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    utils::{
        WindowEffect, WindowEffectState,
        config::WindowEffectsConfig,
    },
    webview::{PageLoadEvent, WebviewWindowBuilder},
};

const TICK: Duration = Duration::from_millis(1000);
const WIDTH: f64 = 336.0;
const HEIGHT: f64 = 514.0;

/// WebView2 normally finishes starting within a few seconds; leave a wide margin.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(40);
/// How many times the app relaunches itself when the web view never becomes ready.
const MAX_RELAUNCHES: u8 = 2;
/// Pause before a relaunched instance starts, so the previous one's browser processes exit first.
const RELAUNCH_PAUSE: Duration = Duration::from_millis(1500);
const ATTEMPTS_VAR: &str = "WIGIT_START_ATTEMPTS";
/// Current-user autostart lives here, so enabling it never prompts for elevation.
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Wigit";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static LAST_SAVE: AtomicU64 = AtomicU64::new(0);
static PAGE_READY: AtomicBool = AtomicBool::new(false);

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: *mut core::ffi::c_void,
        attribute: u32,
        value: *const core::ffi::c_void,
        size: u32,
    ) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(
        hwnd: *mut core::ffi::c_void,
        text: *const u16,
        caption: *const u16,
        kind: u32,
    ) -> i32;
}

#[derive(Clone, Copy)]
struct Prefs {
    pinned: bool,
    click_through: bool,
}

struct Ui {
    menu: Menu<tauri::Wry>,
    pin: CheckMenuItem<tauri::Wry>,
    through: CheckMenuItem<tauri::Wry>,
    autostart: CheckMenuItem<tauri::Wry>,
}

#[derive(Deserialize)]
struct SavedPosition {
    x: i32,
    y: i32,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    skin: String,
    text: String,
    bg: String,
    alpha: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            skin: "liquid".to_owned(),
            text: "#ffffff".to_owned(),
            bg: "#1a1c21".to_owned(),
            alpha: 0.58,
        }
    }
}

impl Settings {
    fn clean(mut self) -> Self {
        if !matches!(self.skin.as_str(), "liquid" | "frosted" | "clear" | "solid") {
            self.skin = Settings::default().skin;
        }
        self.text = hex_or(&self.text, &Settings::default().text);
        self.bg = hex_or(&self.bg, &Settings::default().bg);
        self.alpha = if self.alpha.is_finite() {
            self.alpha.clamp(0.15, 0.96)
        } else {
            Settings::default().alpha
        };
        self
    }
}

fn hex_or(value: &str, fallback: &str) -> String {
    let value = value.trim();
    let valid = value.len() == 7
        && value.starts_with('#')
        && value[1..].chars().all(|c| c.is_ascii_hexdigit());
    if valid {
        value.to_ascii_lowercase()
    } else {
        fallback.to_owned()
    }
}

fn main() {
    let attempts = start_attempts();
    if attempts > 0 {
        std::thread::sleep(RELAUNCH_PAUSE);
    }

    // The web view is created on the main thread, so a stalled startup can only be
    // recovered from the outside.
    std::thread::spawn(move || watchdog(attempts));

    let gpu_handle = gpu::Handle::default();
    let sampler_handle = gpu_handle.clone();

    let app = tauri::Builder::default()
        .manage(Mutex::new(Prefs {
            pinned: true,
            click_through: false,
        }))
        .setup(move |app| {
            let settings = load_settings(app.handle());
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Wigit")
                .inner_size(WIDTH, HEIGHT)
                .decorations(false)
                .transparent(true)
                .shadow(false)
                .always_on_top(true)
                .resizable(false)
                .maximizable(false)
                .skip_taskbar(true)
                .visible(false)
                .initialization_script(init_script(&settings));
            #[cfg(windows)]
            {
                builder = builder.drag_and_drop(false);
            }
            if let Some(config) = effects_for(&settings.skin) {
                builder = builder.effects(config);
            }
            let window = builder.build()?;

            build_tray(app.handle())?;
            round_corners(app.handle());
            restore_position(app.handle());
            let _ = window.show();

            spawn_sampler(app.handle().clone(), sampler_handle);
            Ok(())
        })
        .on_page_load(|_, payload| {
            if matches!(payload.event(), PageLoadEvent::Finished) {
                PAGE_READY.store(true, Ordering::Release);
            }
        })
        .on_window_event(|window, event| match event {
            WindowEvent::Moved(pos) => remember_position(window.app_handle(), pos.x, pos.y),
            // Alt+F4 收进托盘，而不是退出。
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![open_menu, get_settings, save_settings])
        .build(tauri::generate_context!())
        .expect("failed to build wigit");

    app.run(move |app, event| {
        if let RunEvent::Exit = event {
            gpu_handle.kill();
            if let Some(window) = app.get_webview_window("main") {
                if let Ok(pos) = window.outer_position() {
                    save_position(app, pos.x, pos.y);
                }
            }
        }
    });
}

fn start_attempts() -> u8 {
    std::env::var(ATTEMPTS_VAR)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// Relaunches the app when the web view never finishes loading, which the WebView2
/// runtime is known to do intermittently on Windows.
fn watchdog(attempts: u8) {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    while Instant::now() < deadline {
        if PAGE_READY.load(Ordering::Acquire) {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    if attempts < MAX_RELAUNCHES {
        let child = std::env::current_exe().ok().and_then(|exe| {
            Command::new(exe)
                .env(ATTEMPTS_VAR, (attempts + 1).to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        });
        if child.is_some() {
            std::process::exit(0);
        }
    }

    report_startup_failure();
    std::process::exit(1);
}

fn report_startup_failure() {
    const MB_ICONERROR: u32 = 0x10;
    const MB_SYSTEMMODAL: u32 = 0x1000;
    let text: Vec<u16> = "Wigit 未能完成界面初始化（已重试多次）。\n\n这通常是 WebView2 运行时启动时偶发卡住所致，请重新运行 Wigit。"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let caption: Vec<u16> = "Wigit".encode_utf16().chain(Some(0)).collect();
    // SAFETY: both strings are valid NUL-terminated UTF-16 buffers that outlive the call,
    // and a null owner window is allowed.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR | MB_SYSTEMMODAL,
        );
    }
}

fn effects_for(skin: &str) -> Option<WindowEffectsConfig> {
    let effect = match skin {
        // Liquid glass leans on the system blur, the CSS adds the highlights.
        "liquid" | "frosted" => WindowEffect::Acrylic,
        // Clear and solid skins paint their own backdrop, blur would fight them.
        _ => return None,
    };
    Some(WindowEffectsConfig {
        effects: vec![effect],
        state: Some(WindowEffectState::Active),
        ..Default::default()
    })
}

fn settings_path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|dir| dir.join("settings.json"))
}

fn load_settings(app: &AppHandle) -> Settings {
    settings_path(app)
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
        .map(Settings::clean)
        .unwrap_or_default()
}

fn store_settings(app: &AppHandle, settings: &Settings) {
    let Some(path) = settings_path(app) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(path, text);
    }
}

/// Runs before the page scripts so the saved look is in place for the first paint.
fn init_script(settings: &Settings) -> String {
    let json = serde_json::to_string(settings).unwrap_or_else(|_| "null".to_owned());
    format!("window.__WIGIT_SETTINGS__ = {json};")
}

/// Whether the current user's Run key already launches Wigit.
fn autostart_enabled() -> bool {
    Command::new("reg")
        .args(["query", RUN_KEY, "/v", RUN_VALUE])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Writes or removes the Run entry; returns false when the registry rejected the change.
fn set_autostart(enabled: bool) -> bool {
    let mut command = Command::new("reg");
    if enabled {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        command
            .arg("add")
            .arg(RUN_KEY)
            .arg("/v")
            .arg(RUN_VALUE)
            .arg("/t")
            .arg("REG_SZ")
            .arg("/d")
            .arg(format!("\"{}\"", exe.display()))
            .arg("/f");
    } else {
        command.args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]);
    }
    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, "toggle", "显示 / 隐藏窗口", true, None::<&str>)?;
    let pin = CheckMenuItem::with_id(app, "pin", "窗口置顶", true, true, None::<&str>)?;
    let through = CheckMenuItem::with_id(app, "through", "鼠标穿透", true, false, None::<&str>)?;
    // Rewriting the entry keeps a moved exe path working.
    let autostart = autostart_enabled() && set_autostart(true);
    let autostart = CheckMenuItem::with_id(app, "autostart", "开机启动", true, autostart, None::<&str>)?;
    let appearance = MenuItem::with_id(app, "appearance", "外观设置…", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 Wigit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&toggle, &pin, &through, &autostart, &appearance, &quit],
    )?;

    app.manage(Ui {
        menu: menu.clone(),
        pin: pin.clone(),
        through: through.clone(),
        autostart: autostart.clone(),
    });

    let icon = app
        .default_window_icon()
        .cloned()
        .expect("bundle icon is embedded");
    TrayIconBuilder::with_id("main")
        .icon(icon)
        .tooltip("Wigit")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu_event)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn toggle_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if window.is_visible().unwrap_or(false) {
        let _ = window.hide();
    } else {
        show_window(app);
    }
}

fn on_menu_event(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        "quit" => {
            app.exit(0);
            return;
        }
        "toggle" => {
            toggle_window(app);
            return;
        }
        "autostart" => {
            let enabled = !autostart_enabled();
            if set_autostart(enabled) {
                let ui = app.state::<Ui>();
                let _ = ui.autostart.set_checked(enabled);
            }
            return;
        }
        "appearance" => {
            // The panel needs the mouse, so a click-through widget has to step aside.
            set_click_through(app, false);
            show_window(app);
            let _ = app.emit_to("main", "open_settings", ());
            return;
        }
        "pin" => {
            let prefs = {
                let state = app.state::<Mutex<Prefs>>();
                let mut guard = state.lock().unwrap();
                guard.pinned = !guard.pinned;
                *guard
            };
            let ui = app.state::<Ui>();
            let _ = ui.pin.set_checked(prefs.pinned);
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_always_on_top(prefs.pinned);
            }
        }
        "through" => {
            let enabled = {
                let state = app.state::<Mutex<Prefs>>();
                let guard = state.lock().unwrap();
                !guard.click_through
            };
            set_click_through(app, enabled);
        }
        _ => {}
    }
}

fn set_click_through(app: &AppHandle, enabled: bool) {
    {
        let state = app.state::<Mutex<Prefs>>();
        let mut guard = state.lock().unwrap();
        guard.click_through = enabled;
    }
    let ui = app.state::<Ui>();
    let _ = ui.through.set_checked(enabled);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_ignore_cursor_events(enabled);
    }
}

#[tauri::command]
fn get_settings(app: AppHandle) -> Settings {
    load_settings(&app)
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: Settings) {
    let settings = settings.clean();
    store_settings(&app, &settings);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_effects(effects_for(&settings.skin));
    }
}

#[tauri::command]
fn open_menu(app: AppHandle) {
    let (Some(menu), Some(window)) = (
        app.try_state::<Ui>().map(|ui| ui.menu.clone()),
        app.get_webview_window("main"),
    ) else {
        return;
    };
    let _ = app.run_on_main_thread(move || {
        let _ = window.popup_menu(&menu);
    });
}

fn round_corners(app: &AppHandle) {
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;

    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let value = DWMWCP_ROUND;
    // SAFETY: `hwnd` is a live top-level window owned by this process and
    // `value` is a valid `u32` for the lifetime of the call.
    unsafe {
        DwmSetWindowAttribute(
            hwnd.0,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&value as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn restore_position(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };

    let saved = app
        .path()
        .app_config_dir()
        .ok()
        .and_then(|dir| fs::read_to_string(dir.join("window.json")).ok())
        .and_then(|text| serde_json::from_str::<SavedPosition>(&text).ok());

    let on_screen = |x: i32, y: i32| {
        window
            .available_monitors()
            .map(|monitors| {
                monitors.iter().any(|monitor| {
                    let origin = monitor.position();
                    let size = monitor.size();
                    let right = origin.x + size.width as i32;
                    let bottom = origin.y + size.height as i32;
                    x >= origin.x && y >= origin.y && x + 80 <= right && y + 40 <= bottom
                })
            })
            .unwrap_or(true)
    };

    if let Some(saved) = saved.filter(|saved| on_screen(saved.x, saved.y)) {
        let _ = window.set_position(PhysicalPosition::new(saved.x, saved.y));
        return;
    }

    if let Ok(Some(monitor)) = window.current_monitor() {
        let scale = monitor.scale_factor();
        let size = monitor.size();
        let margin = (24.0 * scale).round() as i32;
        let x = size.width as i32 - (WIDTH * scale).round() as i32 - margin;
        let _ = window.set_position(PhysicalPosition::new(x, margin));
    }
}

fn remember_position(app: &AppHandle, x: i32, y: i32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    if now.saturating_sub(LAST_SAVE.load(Ordering::Relaxed)) < 500 {
        return;
    }
    LAST_SAVE.store(now, Ordering::Relaxed);
    save_position(app, x, y);
}

fn save_position(app: &AppHandle, x: i32, y: i32) {
    let Ok(dir) = app.path().app_config_dir() else {
        return;
    };
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join("window.json"), format!("{{\"x\":{x},\"y\":{y}}}"));
}

fn spawn_sampler(app: AppHandle, gpu_handle: gpu::Handle) {
    std::thread::spawn(move || {
        let Ok(mut system) = sysinfo::System::new() else {
            return;
        };
        let mut networks = Networks::new_with_refreshed_list().ok();
        let mut probe = gpu::Probe::new(&gpu_handle);
        let mut cpu_name = String::new();
        let mut previous: Option<(OsString, u64, u64)> = None;
        let mut last = Instant::now();

        loop {
            std::thread::sleep(TICK);
            let seconds = last.elapsed().as_secs_f64().max(0.2);
            last = Instant::now();

            system.refresh_cpu_usage();
            system.refresh_memory();
            if let Some(networks) = networks.as_mut() {
                networks.refresh(false);
            }

            if cpu_name.is_empty() {
                if let Some(cpu) = system.cpus().first() {
                    cpu_name = pretty_name(cpu.brand());
                }
            }
            let cores: Vec<f32> = system.cpus().iter().map(|cpu| cpu.usage()).collect();
            let total = if cores.is_empty() {
                0.0
            } else {
                cores.iter().sum::<f32>() / cores.len() as f32
            };

            let mut net = json!({ "iface": "", "down": 0.0, "up": 0.0, "rx_total": 0, "tx_total": 0 });
            if let Some(networks) = networks.as_ref() {
                let busiest = networks
                    .iter()
                    .max_by_key(|(_, data)| data.total_received() + data.total_transmitted());
                if let Some((name, data)) = busiest {
                    let rate = |current: u64, pick: fn(&(OsString, u64, u64)) -> u64| {
                        previous
                            .as_ref()
                            .filter(|(prev, _, _)| prev == name)
                            .map(|entry| current.saturating_sub(pick(entry)))
                            .unwrap_or(0) as f64
                            / seconds
                    };
                    net = json!({
                        "iface": name.to_string_lossy(),
                        "down": rate(data.received(), |(_, rx, _)| *rx),
                        "up": rate(data.transmitted(), |(_, _, tx)| *tx),
                        "rx_total": data.total_received(),
                        "tx_total": data.total_transmitted(),
                    });
                    previous = Some((name.clone(), data.received(), data.transmitted()));
                }
            }

            let payload = json!({
                "cpu": { "total": total, "name": cpu_name, "cores": cores },
                "gpu": probe.read(),
                "mem": {
                    "used": system.used_memory(),
                    "total": system.total_memory(),
                    "available": system.available_memory(),
                    "swap_used": system.used_swap(),
                },
                "net": net,
            });
            let _ = app.emit("metrics", payload);
        }
    });
}

/// Shortens the CPU brand string, e.g. `12th Gen Intel(R) Core(TM) i7-12700` -> `i7-12700`.
fn pretty_name(brand: &str) -> String {
    let brand = brand.replace("(R)", "").replace("(TM)", "").trim().to_owned();
    let brand = brand
        .split_once("Ryzen ")
        .or_else(|| brand.split_once("Core "))
        .map(|(_, rest)| rest)
        .unwrap_or(&brand);
    let brand = brand.split(" with ").next().unwrap_or(brand);
    brand.trim().to_owned()
}
