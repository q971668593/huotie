// 活贴 huotie —— 桌面便签任务贴 · Rust 后端
// 职责:任务存储(JSON 持久化 + 撤销缓存)、贴纸窗口贴边/展开收起、
//       全局快捷键呼出快捷输入窗、系统托盘。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Emitter, Manager, PhysicalPosition, PhysicalSize, State,
};

// 贴纸恒 40px 宽永不 resize;面板独立窗口 340x480
const PANEL_W: u32 = 340;
const PANEL_H: u32 = 480;
const STICKER_H: u32 = 480;
const UNDO_WINDOW_SECS: u64 = 8;

#[derive(Clone, Serialize, Deserialize)]
struct Task {
    id: u64,
    text: String,
    created_at: u64,
}

struct DeletedEntry {
    task: Task,
    index: usize,
    deleted_at: u64,
}

struct AppState {
    tasks: Mutex<Vec<Task>>,
    last_deleted: Mutex<Option<DeletedEntry>>,
}

/// 用户设置:快捷键(加速器字符串) + 开机自启
#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    hotkey: String,
    autostart: bool,
    /// 贴纸纵向位置:窗口所在屏高度百分比(0-100),None = 垂直居中
    #[serde(default)]
    strip_y_percent: Option<f64>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey: "ctrl+b".into(),
            autostart: true,
            strip_y_percent: None,
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn data_file(app: &tauri::AppHandle) -> std::path::PathBuf {
    let dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("tasks.json")
}

fn load_tasks(app: &tauri::AppHandle) -> Vec<Task> {
    let path = data_file(app);
    match std::fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn save_tasks(app: &tauri::AppHandle, tasks: &[Task]) {
    let path = data_file(app);
    if let Ok(s) = serde_json::to_string_pretty(tasks) {
        let _ = std::fs::write(path, s);
    }
}

fn emit_tasks(app: &tauri::AppHandle, tasks: &[Task]) {
    let _ = app.emit("tasks-changed", tasks);
}

fn settings_file(app: &tauri::AppHandle) -> std::path::PathBuf {
    let dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("settings.json")
}

fn load_settings(app: &tauri::AppHandle) -> Settings {
    match std::fs::read_to_string(settings_file(app)) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

fn save_settings(app: &tauri::AppHandle, settings: &Settings) {
    if let Ok(s) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(settings_file(app), s);
    }
}

/// 按字符串注册热键,返回错误或成功
fn register_hotkey_str(app: &tauri::AppHandle, hotkey: &str) -> Result<(), String> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};
    let shortcut: Shortcut = hotkey
        .parse()
        .map_err(|_| "无法识别的按键组合".to_string())?;
    let gs = app.global_shortcut();
    gs.register(shortcut)
        .map_err(|e| format!("按键注册失败:{}", e))
}

#[tauri::command]
fn get_settings(app: tauri::AppHandle) -> Settings {
    load_settings(&app)
}

/// 换快捷键:先注销全部,再注册新的;失败则回滚旧的并返回错误
#[tauri::command]
fn set_hotkey(app: tauri::AppHandle, hotkey: String) -> Result<Settings, String> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let mut settings = load_settings(&app);
    let old = settings.hotkey.clone();
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    match register_hotkey_str(&app, &hotkey) {
        Ok(_) => {
            settings.hotkey = hotkey;
            save_settings(&app, &settings);
            let _ = app.emit("settings-changed", settings.clone());
            Ok(settings)
        }
        Err(e) => {
            // 回滚旧热键,不让用户失去入口
            let _ = register_hotkey_str(&app, &old);
            Err(e)
        }
    }
}

/// 开机自启开关
#[tauri::command]
fn set_autostart(app: tauri::AppHandle, enabled: bool) -> Result<Settings, String> {
    use tauri_plugin_autostart::ManagerExt;
    let mut settings = load_settings(&app);
    let r = if enabled {
        app.autolaunch().enable()
    } else {
        app.autolaunch().disable()
    };
    r.map_err(|e| format!("设置失败:{}", e))?;
    settings.autostart = enabled;
    save_settings(&app, &settings);
    let _ = app.emit("settings-changed", settings.clone());
    Ok(settings)
}

#[tauri::command]
fn get_tasks(state: State<AppState>) -> Vec<Task> {
    state.tasks.lock().unwrap().clone()
}

#[tauri::command]
fn add_task(app: tauri::AppHandle, state: State<AppState>, text: String) -> Vec<Task> {
    let text = text.trim().to_string();
    let mut tasks = state.tasks.lock().unwrap();
    if !text.is_empty() {
        let id = tasks.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        tasks.push(Task {
            id,
            text,
            created_at: now_secs(),
        });
        save_tasks(&app, &tasks);
        emit_tasks(&app, &tasks);
    }
    tasks.clone()
}

#[tauri::command]
fn delete_task(app: tauri::AppHandle, state: State<AppState>, id: u64) -> Vec<Task> {
    let mut tasks = state.tasks.lock().unwrap();
    if let Some(pos) = tasks.iter().position(|t| t.id == id) {
        let task = tasks.remove(pos);
        *state.last_deleted.lock().unwrap() = Some(DeletedEntry {
            task,
            index: pos,
            deleted_at: now_secs(),
        });
        save_tasks(&app, &tasks);
        emit_tasks(&app, &tasks);
    }
    tasks.clone()
}

#[tauri::command]
fn undo_delete(app: tauri::AppHandle, state: State<AppState>) -> Vec<Task> {
    let entry = state.last_deleted.lock().unwrap().take();
    let mut tasks = state.tasks.lock().unwrap();
    if let Some(e) = entry {
        if now_secs().saturating_sub(e.deleted_at) <= UNDO_WINDOW_SECS {
            let pos = e.index.min(tasks.len());
            tasks.insert(pos, e.task);
            save_tasks(&app, &tasks);
            emit_tasks(&app, &tasks);
        }
    }
    tasks.clone()
}

/// 展开/收起:面板是独立窗口,显示/隐藏都由前端驱动。
/// 展开 = 面板就位并显示(前端 CSS 滑入动画同步进行);
/// 收起 = 前端滑出动画结束后调用,这里只负责隐藏。
/// 贴纸窗口自始至终 40px 不变,从原理上消灭 resize 闪烁。
#[tauri::command]
fn set_expanded(app: tauri::AppHandle, expanded: bool) {
    if let Some(panel) = app.get_webview_window("panel") {
        if expanded {
            // 展开:移回正确位置再显示
            position_panel(&app, &panel);
            let _ = panel.show();
        } else {
            let _ = panel.hide();
            // 隐藏时把窗口扔到屏幕外:物理上不存在挡点击的可能
            // (set_ignore_cursor_events 在 WebView2 上不可靠,子进程窗口照样吃输入)
            let _ = panel.set_position(tauri::Position::Physical(tauri::PhysicalPosition {
                x: -20000,
                y: -20000,
            }));
        }
    }
}

/// 面板吸附右缘、垂直居中,与贴纸同屏
fn position_panel(app: &tauri::AppHandle, win: &tauri::WebviewWindow) {
    if let Ok(Some(monitor)) = win.current_monitor() {
        let screen = monitor.size();
        let screen_pos = monitor.position();
        let x = screen_pos.x + screen.width as i32 - PANEL_W as i32;
        // 默认垂直居中;若贴纸被拖到别处,面板上边对齐贴纸上边并收进屏幕
        let mut y = screen_pos.y + (screen.height as i32 - PANEL_H as i32) / 2;
        if let Some(strip) = app.get_webview_window("sticker") {
            if let Ok(sp) = strip.outer_position() {
                y = sp.y;
                let min_y = screen_pos.y;
                let max_y = screen_pos.y + screen.height as i32 - PANEL_H as i32;
                y = y.clamp(min_y, max_y);
            }
        }
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }
}

/// 把贴纸吸附到所在显示器的右边缘,垂直居中
fn position_sticker(win: &tauri::WebviewWindow) {
    position_sticker_at(win, None);
}

/// 贴纸贴所在屏右缘;y_percent 给定时按屏幕高度百分比放置,否则垂直居中
fn position_sticker_at(win: &tauri::WebviewWindow, y_percent: Option<f64>) {
    if let Ok(Some(monitor)) = win.current_monitor() {
        let screen = monitor.size();
        let screen_pos = monitor.position();
        if let Ok(size) = win.outer_size() {
            let x = screen_pos.x + screen.width as i32 - size.width as i32;
            let y = match y_percent {
                Some(pct) => {
                    let travel = screen.height as i32 - size.height as i32;
                    screen_pos.y + (travel as f64 * pct / 100.0).round() as i32
                }
                None => screen_pos.y + (screen.height as i32 - size.height as i32) / 2,
            };
            let _ = win.set_position(PhysicalPosition::new(x, y));
        }
    }
}

/// 原生纵向拖动:后台线程按物理光标逐帧移动贴纸,X 始终钉在右缘。
/// 前端只负责按下时启动、松开时停止+持久化。
#[cfg(target_os = "windows")]
#[tauri::command]
fn strip_drag_start(app: tauri::AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let win = match app.get_webview_window("sticker") {
        Some(w) => w,
        None => return,
    };
    let hwnd = match win.hwnd() {
        Ok(h) => h.0 as isize,
        Err(_) => return,
    };
    // 拖动起始光标位置与窗口位置(物理像素)
    #[repr(C)]
    struct POINT { x: i32, y: i32 }
    extern "system" {
        fn GetCursorPos(p: *mut POINT) -> i32;
        fn GetWindowRect(hwnd: isize, r: *mut RECT) -> i32;
        fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn GetAsyncKeyState(vk: i32) -> i16;
        fn GetSystemMetrics(idx: i32) -> i32;
    }
    #[repr(C)]
    struct RECT { left: i32, top: i32, right: i32, bottom: i32 }

    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetCursorPos(&mut pt);
        GetWindowRect(hwnd, &mut rc);
        let start_cx = pt.x;
        let start_cy = pt.y;
        let win_w = rc.right - rc.left;
        let win_h = rc.bottom - rc.top;
        // X 目标:主屏右缘(物理像素)。多屏时以光标所在位置近似
        let screen_w = GetSystemMetrics(0);
        let target_x = screen_w - win_w;
        let start_wy = rc.top;

        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let app2 = app.clone();
        std::thread::spawn(move || {
            let mut last_y = start_wy;
            loop {
                // 左键松开 → 结束
                if GetAsyncKeyState(0x01) >= 0 || stop.load(Ordering::Relaxed) {
                    break;
                }
                let mut p2 = POINT { x: 0, y: 0 };
                GetCursorPos(&mut p2);
                let dy = p2.y - start_cy;
                let ny = start_wy + dy;
                if ny != last_y {
                    // SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE = 0x1|0x4|0x10 = 0x15
                    SetWindowPos(hwnd, 0, target_x, ny, 0, 0, 0x15);
                    last_y = ny;
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            // 结束:吸附 + 持久化(回主线程语义通过 tauri 命令自身即可)
            snap_strip(app2.clone());
            save_strip_position(app2);
        });
    }
}

#[cfg(not(target_os = "windows"))]
#[tauri::command]
fn strip_drag_start(_app: tauri::AppHandle) {}

/// 松手吸附:把贴纸 X 钉回所在屏右缘,Y 保持不变并夹进屏幕
#[tauri::command]
fn snap_strip(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("sticker") {
        if let (Ok(pos), Ok(size), Ok(Some(monitor))) =
            (win.outer_position(), win.outer_size(), win.current_monitor())
        {
            let screen = monitor.size();
            let screen_pos = monitor.position();
            let x = screen_pos.x + screen.width as i32 - size.width as i32;
            let min_y = screen_pos.y;
            let max_y = screen_pos.y + screen.height as i32 - size.height as i32;
            let y = pos.y.clamp(min_y, max_y);
            let _ = win.set_position(PhysicalPosition::new(x, y));
        }
    }
}

/// 保存贴纸当前纵向位置(百分比),供重启恢复
#[tauri::command]
fn save_strip_position(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("sticker") {
        if let (Ok(pos), Ok(size), Ok(Some(monitor))) =
            (win.outer_position(), win.outer_size(), win.current_monitor())
        {
            let screen = monitor.size();
            let screen_pos = monitor.position();
            let travel = screen.height as i32 - size.height as i32;
            if travel > 0 {
                let pct = (pos.y - screen_pos.y) as f64 / travel as f64 * 100.0;
                let mut settings = load_settings(&app);
                settings.strip_y_percent = Some(pct.clamp(0.0, 100.0));
                save_settings(&app, &settings);
            }
        }
    }
}


/// 窄条悬停 → 广播展开事件(面板窗口监听后滑入)
#[tauri::command]
fn emit_expand(app: tauri::AppHandle) {
    let _ = app.emit("panel-expand", ());
}

/// 窄条离开 → 广播收起请求(面板自行判断宽限与取消)
#[tauri::command]
fn emit_collapse_request(app: tauri::AppHandle) {
    let _ = app.emit("panel-collapse", ());
}

/// 呼出/关闭快捷输入窗:按需创建,用完销毁,不占常驻内存
fn toggle_quick_input(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("quickinput") {
        // 已存在 → 关闭(即销毁,内存释放)
        let _ = win.close();
        return;
    }
    use tauri::WebviewWindowBuilder;
    let win = WebviewWindowBuilder::new(
        app,
        "quickinput",
        tauri::WebviewUrl::App("index.html?window=quickinput".into()),
    )
    .title("活贴")
    .inner_size(520.0, 150.0)
    .transparent(true)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .center()
    .shadow(false)
    .focused(true)
    .build();
    match win {
        Ok(w) => {
            if let Ok(hwnd) = w.hwnd() {
                force_foreground(hwnd.0 as isize);
            }
            let _ = w.set_focus();
            let app2 = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let _ = app2.emit("quickinput-opened", ());
            });
        }
        Err(e) => eprintln!("[huotie] quickinput create failed: {}", e),
    }
}


/// Windows 前台焦点锁定的标准解法:把调用线程附加到前台线程输入队列,
/// 然后 SetForegroundWindow 才真正生效。
#[cfg(target_os = "windows")]
fn force_foreground(hwnd: isize) {
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetCurrentThreadId() -> u32;
        fn AttachThreadInput(attach: u32, attach_to: u32, attach_it: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }
    unsafe {
        let fg = GetForegroundWindow();
        let cur = GetCurrentThreadId();
        let fg_tid = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        const SW_SHOW: i32 = 5;
        ShowWindow(hwnd, SW_SHOW);
        if fg_tid != 0 && fg_tid != cur {
            AttachThreadInput(cur, fg_tid, 1);
            SetForegroundWindow(hwnd);
            AttachThreadInput(cur, fg_tid, 0);
        } else {
            SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn force_foreground(_hwnd: isize) {}

/// 关闭快捷输入窗(销毁释放内存)
#[tauri::command]
fn hide_quick_input(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("quickinput") {
        let _ = win.close();
    }
}

fn main() {
    // 压缩内存但保留合成器:disable-gpu-compositing 会让透明窗口整个不渲染,坚决不能加
    #[cfg(target_os = "windows")]
    if std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").is_err() {
        std::env::set_var(
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "--no-first-run --disable-background-networking --disable-sync --metrics-recording-only --disable-default-apps --disable-features=msHubApps,msEdgeToolsMenu",
        );
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        toggle_quick_input(app);
                    }
                })
                .build(),
        )
        .setup(|app| {
            // 启动时加载持久化任务
            let tasks = load_tasks(app.handle());
            app.manage(AppState {
                tasks: Mutex::new(tasks),
                last_deleted: Mutex::new(None),
            });

            // 开机自启动按设置生效(默认开)
            use tauri_plugin_autostart::ManagerExt;
            if load_settings(app.handle()).autostart {
                let _ = app.autolaunch().enable();
            } else {
                let _ = app.autolaunch().disable();
            }

            // 贴纸窗口就位(恢复上次拖动的纵向位置)
            if let Some(win) = app.get_webview_window("sticker") {
                let pct = load_settings(app.handle()).strip_y_percent;
                position_sticker_at(&win, pct);
                let _ = win.show();
            }

            // 面板初始扔出屏幕,防止隐藏状态挡住右缘点击
            if let Some(panel) = app.get_webview_window("panel") {
                let _ = panel.set_position(tauri::Position::Physical(tauri::PhysicalPosition {
                    x: -20000,
                    y: -20000,
                }));
            }

            // 系统托盘
            let show_input = MenuItem::with_id(app, "quick", "快速记录", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出活贴", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_input, &quit])?;
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .tooltip("活贴")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "quick" => toggle_quick_input(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            // 注册全局热键(读设置,默认 ctrl+b);失败后台每秒重试,最多 30 秒
            {
                let hk = load_settings(app.handle()).hotkey;
                if register_hotkey_str(app.handle(), &hk).is_err() {
                    let h = app.handle().clone();
                    std::thread::spawn(move || {
                        for _ in 0..30 {
                            std::thread::sleep(std::time::Duration::from_secs(1));
                            let hk = load_settings(&h).hotkey;
                            if register_hotkey_str(&h, &hk).is_ok() {
                                break;
                            }
                        }
                    });
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_tasks,
            add_task,
            delete_task,
            undo_delete,
            set_expanded,
            hide_quick_input,
            emit_expand,
            emit_collapse_request,
            get_settings,
            set_hotkey,
            set_autostart,
            save_strip_position,
            snap_strip,
            strip_drag_start
        ])
        .run(tauri::generate_context!())
        .expect("error while running huotie");
}
