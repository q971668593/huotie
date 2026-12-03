// 活贴 huotie —— 桌面便签任务贴 · Rust 后端
// 职责:任务存储(JSON 持久化 + 撤销缓存)、贴纸窗口贴边/展开收起、
//       全局快捷键呼出快捷输入窗、系统托盘。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Emitter, Manager, PhysicalPosition, State,
};

// 贴纸恒 40px 宽永不 resize;面板独立窗口 340x480
const PANEL_W: u32 = 340;
const PANEL_H: u32 = 480;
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
    /// 面板是否展开(后端权威状态,供边缘悬停轮询线程判断)
    panel_expanded: AtomicBool,
    /// 贴纸是否正在被拖动(置顶看门狗此时不抢位置,免得跟拖动线程打架)
    dragging: AtomicBool,
}

/// 用户设置:快捷键(加速器字符串) + 开机自启
#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    hotkey: String,
    autostart: bool,
    /// 贴纸纵向位置:窗口所在屏高度百分比(0-100),None = 垂直居中
    #[serde(default)]
    strip_y_percent: Option<f64>,
    /// 小条所在显示器原点(记得上次在哪块屏,重启/换屏后回去)
    #[serde(default)]
    strip_monitor: Option<(i32, i32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey: "ctrl+b".into(),
            autostart: true,
            strip_y_percent: None,
            strip_monitor: None,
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

/// 设置小条上下位置(百分比 0-100,0=最上,100=最下):设置页滑杆用,即时生效+持久化,面板跟随
#[tauri::command]
fn set_strip_y_percent(
    app: tauri::AppHandle,
    state: State<AppState>,
    percent: f64,
) -> Settings {
    let pct = percent.clamp(0.0, 100.0);
    let mut settings = load_settings(&app);
    settings.strip_y_percent = Some(pct);
    if let Some(win) = app.get_webview_window("sticker") {
        if let Ok(Some(mon)) = win.current_monitor() {
            settings.strip_monitor = Some((mon.position().x, mon.position().y));
        }
    }
    save_settings(&app, &settings);
    // 立即按新百分比摆过去(之前只存不用,滑了没反应就是这个坑),面板跟随
    move_sticker_to_pct(&app, pct);
    let expanded = state.panel_expanded.load(Ordering::Relaxed);
    if expanded {
        if let Some(panel) = app.get_webview_window("panel") {
            position_panel(&app, &panel);
        }
    }
    let _ = app.emit("settings-changed", settings.clone());
    settings
}

/// 按百分比摆小条(设置滑杆用):X 按全宽钉右缘,Y 按百分比算;面板调用方另行跟随
fn move_sticker_to_pct(app: &tauri::AppHandle, pct: f64) {
    let Some(win) = app.get_webview_window("sticker") else {
        return;
    };
    let Some((mx, my, mw, mh)) = sticker_anchor_rect(app) else {
        return;
    };
    let scale = win.scale_factor().unwrap_or(1.0);
    let w = (STICKER_W_LOGICAL * scale).round() as i32;
    let h = (STICKER_H_LOGICAL * scale).round() as i32;
    let travel = (mh as i32 - h).max(0);
    let y = my + ((travel as f64 * pct.clamp(0.0, 100.0) / 100.0).round() as i32).clamp(0, travel);
    let x = mx + mw as i32 - w;
    #[cfg(target_os = "windows")]
    win_place_sticker(&win, x, y);
    #[cfg(not(target_os = "windows"))]
    {
        let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize {
            width: STICKER_W_LOGICAL,
            height: STICKER_H_LOGICAL,
        }));
        let _ = win.set_position(PhysicalPosition::new(x, y));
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
fn set_expanded(app: tauri::AppHandle, state: State<AppState>, expanded: bool) {
    state.panel_expanded.store(expanded, Ordering::Relaxed);
    if let Some(panel) = app.get_webview_window("panel") {
        if expanded {
            // 展开:小条先完整露出来,再把面板移回正确位置并显示
            place_sticker_full(&app);
            position_panel(&app, &panel);
            let _ = panel.show();
            // 双双抢回置顶最前:别的置顶软件后来居上也压不住我们
            let _ = panel.set_always_on_top(true);
            if let Some(strip) = app.get_webview_window("sticker") {
                let _ = strip.set_always_on_top(true);
            }
            // 聚焦到面板,避免多屏下焦点还停留在别的屏导致位置错乱观感
            let _ = panel.set_focus();
        } else {
            let _ = panel.hide();
            // 隐藏时把窗口扔到屏幕外:物理上不存在挡点击的可能
            // (set_ignore_cursor_events 在 WebView2 上不可靠,子进程窗口照样吃输入)
            let _ = panel.set_position(tauri::Position::Physical(tauri::PhysicalPosition {
                x: -20000,
                y: -20000,
            }));
            // 收起后小条完整显示(40px),碰到小条才展开
            place_sticker_sliver(&app);
        }
    }
}

/// 找到贴纸当前所在的显示器矩形(物理像素 x,y,w,h)。
/// 关键修复:面板定位必须以贴纸所在屏为准,不能用面板自己的 current_monitor
/// (面板隐藏时被扔到 -20000,它的 current_monitor 会错到主屏/左屏)。
fn sticker_anchor_rect(app: &tauri::AppHandle) -> Option<(i32, i32, u32, u32)> {
    // 1) 优先用贴纸中心点落在哪个显示器
    if let Some(strip) = app.get_webview_window("sticker") {
        if let (Ok(pos), Ok(size)) = (strip.outer_position(), strip.outer_size()) {
            // 用窗口可见部分(左缘+8物理像素)判断,缩边模式下窗口中心会飞出屏幕外
            let cx = pos.x + 8;
            let cy = pos.y + size.height as i32 / 2;
            if let Ok(mons) = app.available_monitors() {
                for mon in mons {
                    let mp = *mon.position();
                    let ms = *mon.size();
                    if cx >= mp.x
                        && cx < mp.x + ms.width as i32
                        && cy >= mp.y
                        && cy < mp.y + ms.height as i32
                    {
                        return Some((mp.x, mp.y, ms.width, ms.height));
                    }
                }
            }
            // 2) 退化:贴纸自己的 current_monitor
            if let Ok(Some(m)) = strip.current_monitor() {
                let mp = *m.position();
                let ms = *m.size();
                return Some((mp.x, mp.y, ms.width, ms.height));
            }
        }
    }
    // 3) 实在找不到,返回第一个可用屏(避免 primary_monitor 额外权限)
    if let Ok(mons) = app.available_monitors() {
        if let Some(m) = mons.into_iter().next() {
            let mp = *m.position();
            let ms = *m.size();
            return Some((mp.x, mp.y, ms.width, ms.height));
        }
    }
    None
}

/// 面板吸附贴纸所在屏右缘,上边对齐贴纸并收进屏幕。
/// X 用面板真实物理宽度计算,解决高分屏 125%/150% 缩放错位。
fn position_panel(app: &tauri::AppHandle, win: &tauri::WebviewWindow) {
    let Some((mx, my, mw, mh)) = sticker_anchor_rect(app) else {
        return;
    };
    // 面板真实物理尺寸(窗口已创建,outer_size 可信);拿不到才用逻辑尺寸×缩放换算
    let (pw, ph) = match win.outer_size() {
        Ok(s) if s.width > 0 && s.height > 0 => (s.width as i32, s.height as i32),
        _ => {
            let scale = win.scale_factor().unwrap_or(1.0);
            (
                (PANEL_W as f64 * scale).round() as i32,
                (PANEL_H as f64 * scale).round() as i32,
            )
        }
    };
    let x = mx + mw as i32 - pw;
    // 默认垂直居中;若贴纸被拖到别处,面板上边对齐贴纸上边并收进屏幕
    let mut y = my + (mh as i32 - ph) / 2;
    if let Some(strip) = app.get_webview_window("sticker") {
        if let Ok(sp) = strip.outer_position() {
            y = sp.y;
            let min_y = my;
            let max_y = my + mh as i32 - ph;
            if max_y >= min_y {
                y = y.clamp(min_y, max_y);
            } else {
                y = min_y;
            }
        }
    }
    let _ = win.set_position(PhysicalPosition::new(x, y));
}

/// 把贴纸吸附到所在显示器的右边缘,垂直居中
#[allow(dead_code)]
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

// ---------------- 小条收起也完整显示(40px 全宽,看得全、好点) ----------------
// 原理:收起时小条完整显示 40px(看得全、好点、好拖),面板藏到屏幕外;
// 平时只占 40px 宽一条,鼠标碰到小条才展开,旁边空白区划过不误展开;
// 旁边空白区划过不会误展开,鼠标移过去也不会消失。

/// 小条标准尺寸(逻辑像素)
/// 注意:窗口初建时会被系统最小宽度夹到 136px,所以 Windows 下每次定位都用原生
/// SetWindowPos 把尺寸+位置一次性同步写死,不经过 tao 异步队列,立即生效。
const STICKER_W_LOGICAL: f64 = 40.0;
const STICKER_H_LOGICAL: f64 = 240.0;
/// 收起时显示宽度(逻辑像素 40 = 完整小条,收起也看得全)
const SLIVER_W_LOGICAL: f64 = 40.0;

/// 取小条顶层窗口句柄:win.hwnd() 拿到的可能是内层 WebView,
/// 直接 SetWindowPos 会只挪动网页而外框不动(小条看上去消失),
/// 所以一律上溯到 GA_ROOT 再操作。
#[cfg(target_os = "windows")]
fn sticker_root_hwnd(win: &tauri::WebviewWindow) -> Option<isize> {
    let hwnd = match win.hwnd() {
        Ok(h) => h.0 as isize,
        Err(_) => return None,
    };
    extern "system" {
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
    }
    const GA_ROOT: u32 = 2;
    unsafe {
        let root = GetAncestor(hwnd, GA_ROOT);
        Some(if root != 0 { root } else { hwnd })
    }
}

/// Windows 原生同步放置小条:尺寸+位置一次写死,立即生效
#[cfg(target_os = "windows")]
fn win_place_sticker(win: &tauri::WebviewWindow, x: i32, y: i32) {
    let hwnd = match win.hwnd() {
        Ok(h) => h.0 as isize,
        Err(_) => return,
    };
    let scale = win.scale_factor().unwrap_or(1.0);
    let w = (STICKER_W_LOGICAL * scale).round() as i32;
    let h = (STICKER_H_LOGICAL * scale).round() as i32;
    extern "system" {
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
    }
    const SWP_NOACTIVATE: u32 = 0x0010;
    const GA_ROOT: u32 = 2;
    const HWND_TOPMOST: isize = -1;
    unsafe {
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if root != 0 { root } else { hwnd };
        // 落位即抢回置顶最前:别的软件也是置顶时,谁最后抢谁在上
        SetWindowPos(target, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        // 兜底:若 hwnd 是内层网页且曾被挪出去过,把它钉回窗口左上填满
        if target != hwnd {
            SetWindowPos(hwnd, target, 0, 0, w, h, SWP_NOACTIVATE);
        }
    }
}


/// 边缘可见宽度(物理像素)
fn sliver_visible_phys(win: &tauri::WebviewWindow) -> i32 {
    let scale = win.scale_factor().unwrap_or(1.0);
    ((SLIVER_W_LOGICAL * scale).round() as i32).max(16)
}

/// 收起态:小条完整显示(40px 全宽),Y 保持不动并夹进屏幕
fn place_sticker_sliver(app: &tauri::AppHandle) {
    let Some(win) = app.get_webview_window("sticker") else {
        return;
    };
    let Some((mx, _, mw, _)) = sticker_anchor_rect(app) else {
        return;
    };
    #[cfg(target_os = "windows")]
    {
        let scale = win.scale_factor().unwrap_or(1.0);
        let h = (STICKER_H_LOGICAL * scale).round() as i32;
        let y_now = win.outer_position().map(|pos| pos.y).unwrap_or(0);
        let (_, my, _, mh) = sticker_anchor_rect(app).unwrap();
        let max_y = (my + mh as i32 - h).max(my);
        let y = y_now.clamp(my, max_y);
        let vis = sliver_visible_phys(&win);
        win_place_sticker(&win, mx + mw as i32 - vis, y);
        return;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize {
            width: STICKER_W_LOGICAL,
            height: STICKER_H_LOGICAL,
        }));
        let scale = win.scale_factor().unwrap_or(1.0);
        let h_phys = (STICKER_H_LOGICAL * scale).round() as i32;
        let pos = match win.outer_position() {
            Ok(pos) => pos,
            _ => return,
        };
        let vis = sliver_visible_phys(&win);
        let x = mx + mw as i32 - vis;
        if let Some((_, my, _, mh)) = sticker_anchor_rect(app) {
            let min_y = my;
            let max_y = (my + mh as i32 - h_phys).max(my);
            let y = pos.y.clamp(min_y, max_y);
            let _ = win.set_position(PhysicalPosition::new(x, y));
        } else {
            let _ = win.set_position(PhysicalPosition::new(x, pos.y));
        }
    }
}

/// 展开/拖动时:小条完整露出来(40px 全宽),Y 不动
fn place_sticker_full(app: &tauri::AppHandle) {
    let Some(win) = app.get_webview_window("sticker") else {
        return;
    };
    let Some((mx, my, mw, mh)) = sticker_anchor_rect(app) else {
        return;
    };
    #[cfg(target_os = "windows")]
    {
        let scale = win.scale_factor().unwrap_or(1.0);
        let w = (STICKER_W_LOGICAL * scale).round() as i32;
        let h = (STICKER_H_LOGICAL * scale).round() as i32;
        let y_now = win.outer_position().map(|pos| pos.y).unwrap_or(my);
        let max_y = (my + mh as i32 - h).max(my);
        let y = y_now.clamp(my, max_y);
        win_place_sticker(&win, mx + mw as i32 - w, y);
        return;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize {
            width: STICKER_W_LOGICAL,
            height: STICKER_H_LOGICAL,
        }));
        let scale = win.scale_factor().unwrap_or(1.0);
        let w_phys = (STICKER_W_LOGICAL * scale).round() as i32;
        let h_phys = (STICKER_H_LOGICAL * scale).round() as i32;
        let pos = match win.outer_position() {
            Ok(pos) => pos,
            _ => return,
        };
        let x = mx + mw as i32 - w_phys;
        let min_y = my;
        let max_y = (my + mh as i32 - h_phys).max(my);
        let y = pos.y.clamp(min_y, max_y);
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }
}

/// 启动时把小条放到记忆的显示器(没有记忆就放首块屏),只露边
#[cfg(target_os = "windows")]
fn place_sticker_initial(app: &tauri::AppHandle, pct: Option<f64>) {
    let Some(win) = app.get_webview_window("sticker") else {
        return;
    };
    let settings = load_settings(app);
    let mons = app.available_monitors().unwrap_or_default();
    if mons.is_empty() {
        return;
    }
    // 优先回记忆的屏,找不到就用首块屏
    let pick = settings
        .strip_monitor
        .and_then(|(sx, sy)| {
            mons.iter()
                .find(|m| m.position().x == sx && m.position().y == sy)
        })
        .or_else(|| mons.first());
    let Some(mon) = pick else {
        return;
    };
    let mp = *mon.position();
    let ms = *mon.size();
    let scale = win.scale_factor().unwrap_or(1.0);
    let h = (STICKER_H_LOGICAL * scale).round() as i32;
    let vis = sliver_visible_phys(&win);
    let travel = (ms.height as i32 - h).max(0);
    let y = mp.y + ((travel as f64 * pct.unwrap_or(50.0) / 100.0).round() as i32).clamp(0, travel);
    win_place_sticker(&win, mp.x + ms.width as i32 - vis, y);
}

/// 托盘“找回小条”:放到首块屏右缘中央并完整露出(小条找不到了点它)
#[tauri::command]
fn find_sticker(app: tauri::AppHandle) {
    let mons = app.available_monitors().unwrap_or_default();
    if mons.is_empty() {
        return;
    }
    let mon = &mons[0];
    let mp = *mon.position();
    let ms = *mon.size();
    if let Some(win) = app.get_webview_window("sticker") {
        #[cfg(target_os = "windows")]
        {
            let scale = win.scale_factor().unwrap_or(1.0);
            let w = (STICKER_W_LOGICAL * scale).round() as i32;
            let h = (STICKER_H_LOGICAL * scale).round() as i32;
            let x = mp.x + ms.width as i32 - w;
            let y = mp.y + (ms.height as i32 - h).max(0) / 2;
            win_place_sticker(&win, x, y);
        }
        #[cfg(not(target_os = "windows"))]
        {
            place_sticker_full(&app);
        }
        let _ = win.show();
        let _ = win.set_always_on_top(true);
        let _ = win.set_focus();
    }
}

/// 原生纵向拖动:后台线程按物理光标逐帧移动贴纸,X 始终钉在光标所在屏右缘。
/// 修复:原来用 GetSystemMetrics(0) 只拿主屏宽,副屏拖动会跳屏;现改用 MonitorFromPoint 逐帧取屏。
#[cfg(target_os = "windows")]
#[tauri::command]
fn strip_drag_start(app: tauri::AppHandle) {
    use std::sync::Arc;

    let win = match app.get_webview_window("sticker") {
        Some(w) => w,
        None => return,
    };
    let hwnd = match sticker_root_hwnd(&win) {
        Some(h) => h,
        None => return,
    };
    app.state::<AppState>().dragging.store(true, Ordering::Relaxed);
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct POINT {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct MONITORINFO {
        cb_size: u32,
        rc_monitor: RECT,
        rc_work: RECT,
        flags: u32,
    }
    extern "system" {
        fn GetCursorPos(p: *mut POINT) -> i32;
        fn GetWindowRect(hwnd: isize, r: *mut RECT) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetAsyncKeyState(vk: i32) -> i16;
        fn MonitorFromPoint(pt: POINT, flags: u32) -> isize;
        fn GetMonitorInfoW(hmon: isize, info: *mut MONITORINFO) -> i32;
    }
    const MONITOR_DEFAULTTONEAREST: u32 = 2;

    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // 拖动时小条完整露出,跟手不丢;宽高按标准 40x240(物理)算,
        // 不依赖 rc(窗口初建时会被系统最小宽度夹到 136)
        place_sticker_full(&app);
        GetCursorPos(&mut pt);
        GetWindowRect(hwnd, &mut rc);
        let start_cy = pt.y;
        let scale = win.scale_factor().unwrap_or(1.0);
        let win_w = (40.0 * scale).round() as i32;
        let win_h = (240.0 * scale).round() as i32;
        let start_wy = rc.top;
        let app2 = app.clone();
        let _ = Arc::new(());
        std::thread::spawn(move || {
            let mut last_y = start_wy;
            let mut last_x = rc.left;
            loop {
                // 左键松开 → 结束
                if GetAsyncKeyState(0x01) >= 0 {
                    break;
                }
                let mut p2 = POINT { x: 0, y: 0 };
                GetCursorPos(&mut p2);
                // 光标所在屏(多屏正确),X 钉该屏右缘
                let hmon = MonitorFromPoint(p2, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cb_size: std::mem::size_of::<MONITORINFO>() as u32,
                    rc_monitor: RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    rc_work: RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    flags: 0,
                };
                let (target_x, min_y, max_y) = if GetMonitorInfoW(hmon, &mut mi) != 0 {
                    let tx = mi.rc_monitor.right - win_w;
                    (tx, mi.rc_monitor.top, mi.rc_monitor.bottom - win_h)
                } else {
                    // 退化:保持起始 X,不跳屏
                    (rc.left, start_wy - 2000, start_wy + 2000)
                };
                let mut ny = start_wy + (p2.y - start_cy);
                if ny < min_y {
                    ny = min_y;
                }
                if ny > max_y {
                    ny = max_y;
                }
                if ny != last_y || target_x != last_x {
                    // SWP_NOSIZE|SWP_NOACTIVATE = 0x1|0x10 = 0x11,顺手抢回置顶最前
                    SetWindowPos(hwnd, -1, target_x, ny, 0, 0, 0x11);
                    last_y = ny;
                    last_x = target_x;
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            // 结束:吸附 + 持久化
            snap_strip(app2.clone());
            save_strip_position(app2.clone());
            // 拖完没展开就缩回只露边
            let expanded = app2
                .state::<AppState>()
                .panel_expanded
                .load(Ordering::Relaxed);
            if !expanded {
                // 小延迟:等前端收尾再缩边,避免刚松手就跳
                std::thread::sleep(std::time::Duration::from_millis(150));
                place_sticker_sliver(&app2);
            }
            app2.state::<AppState>().dragging.store(false, Ordering::Relaxed);
        });
    }
}

#[cfg(not(target_os = "windows"))]
#[tauri::command]
fn strip_drag_start(_app: tauri::AppHandle) {}

/// 松手吸附:把贴纸 X 钉回所在屏右缘,Y 保持不变并夹进屏幕
#[tauri::command]
fn snap_strip(app: tauri::AppHandle) {
    #[cfg(target_os = "windows")]
    {
        place_sticker_full(&app);
        return;
    }
    #[cfg(not(target_os = "windows"))]
    if let Some(win) = app.get_webview_window("sticker") {
        if let (Ok(pos), Ok(Some(monitor))) = (win.outer_position(), win.current_monitor()) {
            let scale = win.scale_factor().unwrap_or(1.0);
            let w_phys = (STICKER_W_LOGICAL * scale).round() as i32;
            let h_phys = (STICKER_H_LOGICAL * scale).round() as i32;
            let screen = monitor.size();
            let screen_pos = monitor.position();
            let x = screen_pos.x + screen.width as i32 - w_phys;
            let min_y = screen_pos.y;
            let max_y = screen_pos.y + screen.height as i32 - h_phys;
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
                settings.strip_monitor = Some((screen_pos.x, screen_pos.y));
                save_settings(&app, &settings);
            }
        }
    }
}

/// 窄条悬停 → 广播展开事件(面板窗口监听后滑入)
/// 顺手把最新任务列表也广播一次:小条/面板任一端如果之前没拿到(比如启动时序问题),
/// 每次悬停都会自动对齐,不可能再出现“面板有、小条没有”的情况。
#[tauri::command]
fn emit_expand(app: tauri::AppHandle, state: State<AppState>) {
    // 唯一的展开入口:前端真碰到可见小条才调这里,先把小条完整露出来再广播。
    place_sticker_full(&app);
    let _ = app.emit("panel-expand", ());
    let tasks = state.tasks.lock().unwrap().clone();
    emit_tasks(&app, &tasks);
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

/// 快捷输入窗拖动:按住标签条后,原生线程逐帧跟手,松开即停,多屏不断
#[cfg(target_os = "windows")]
#[tauri::command]
fn qi_drag_start(app: tauri::AppHandle) {
    let win = match app.get_webview_window("quickinput") {
        Some(w) => w,
        None => return,
    };
    let hwnd = match sticker_root_hwnd(&win) {
        Some(h) => h,
        None => return,
    };
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct POINT2 {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct RECT2 {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct MONITORINFO2 {
        cb_size: u32,
        rc_monitor: RECT2,
        rc_work: RECT2,
        flags: u32,
    }
    extern "system" {
        fn GetCursorPos(p: *mut POINT2) -> i32;
        fn GetWindowRect(hwnd: isize, r: *mut RECT2) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetAsyncKeyState(vk: i32) -> i16;
        fn MonitorFromPoint(pt: POINT2, flags: u32) -> isize;
        fn GetMonitorInfoW(hmon: isize, info: *mut MONITORINFO2) -> i32;
    }
    const VK_LBUTTON: i32 = 1;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    unsafe {
        let mut c0 = POINT2 { x: 0, y: 0 };
        if GetCursorPos(&mut c0) == 0 {
            return;
        }
        let mut rc = RECT2 { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut rc) == 0 {
            return;
        }
        let (w0, _h0) = (rc.right - rc.left, rc.bottom - rc.top);
        loop {
            // 左键松开即停
            if GetAsyncKeyState(VK_LBUTTON) >= 0 {
                break;
            }
            let mut p = POINT2 { x: 0, y: 0 };
            if GetCursorPos(&mut p) == 0 {
                break;
            }
            let mut nx = rc.left + (p.x - c0.x);
            let mut ny = rc.top + (p.y - c0.y);
            // 夹进光标所在屏,至少露 60px,丢不了
            let mut mi = MONITORINFO2 {
                cb_size: std::mem::size_of::<MONITORINFO2>() as u32,
                rc_monitor: RECT2 { left: 0, top: 0, right: 0, bottom: 0 },
                rc_work: RECT2 { left: 0, top: 0, right: 0, bottom: 0 },
                flags: 0,
            };
            if GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
                let (ml, mt, mr, mb) = (
                    mi.rc_monitor.left,
                    mi.rc_monitor.top,
                    mi.rc_monitor.right,
                    mi.rc_monitor.bottom,
                );
                nx = nx.clamp(ml - w0 + 60, (mr - 60).max(ml - w0 + 60));
                ny = ny.clamp(mt, (mb - 60).max(mt));
            }
            // NOSIZE|NOACTIVATE,顺手抢置顶
            SetWindowPos(hwnd, -1, nx, ny, 0, 0, 0x11);
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }
}

#[cfg(not(target_os = "windows"))]
#[tauri::command]
fn qi_drag_start(_app: tauri::AppHandle) {}

/// Windows 前台焦点锁定的标准解法:把调用线程附加到前台线程输入队列,/// Windows 前台焦点锁定的标准解法:把调用线程附加到前台线程输入队列,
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
                panel_expanded: AtomicBool::new(false),
            dragging: AtomicBool::new(false),
            });

            // 开机自启动按设置生效(默认开)
            use tauri_plugin_autostart::ManagerExt;
            if load_settings(app.handle()).autostart {
                let _ = app.autolaunch().enable();
            } else {
                let _ = app.autolaunch().disable();
            }

            // 贴纸窗口就位(Windows 原生同步放置,无异步等待):回到记忆的屏,只露边
            #[cfg(target_os = "windows")]
            {
                let pct = load_settings(app.handle()).strip_y_percent;
                place_sticker_initial(app.handle(), pct);
                if let Some(win) = app.get_webview_window("sticker") {
                    let _ = win.show();
                }
            }
            #[cfg(not(target_os = "windows"))]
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

            // 非 Windows 启动收起态:小条完整显示(40px 全宽)
            // (Windows 已在 place_sticker_initial 里一步到位)
            #[cfg(not(target_os = "windows"))]
            place_sticker_sliver(app.handle());
            // 置顶看门狗:别的置顶软件后来居上盖住我们时,5 秒内抢回来
            #[cfg(target_os = "windows")]
            {
                let ah = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    if ah
                        .state::<AppState>()
                        .dragging
                        .load(Ordering::Relaxed)
                    {
                        continue;
                    }
                    if let Some(w) = ah.get_webview_window("sticker") {
                        let _ = w.set_always_on_top(true);
                    }
                    if ah
                        .state::<AppState>()
                        .panel_expanded
                        .load(Ordering::Relaxed)
                    {
                        if let Some(p) = ah.get_webview_window("panel") {
                            let _ = p.set_always_on_top(true);
                        }
                    }
                    // 输入框是临时窗口:存在就扶一把,不存在跳过
                    if let Some(q) = ah.get_webview_window("quickinput") {
                        let _ = q.set_always_on_top(true);
                    }
                });
            }
            // Windows 开机自检:窗口刚创建时句柄可能还没就位,定位可能落空;
            // 头 3 秒内每 400ms 自检一次,对不准就补一次,碰到展开就停手
            #[cfg(target_os = "windows")]
            {
                let ah = app.handle().clone();
                std::thread::spawn(move || {
                    for _ in 0..8 {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        if ah
                            .state::<AppState>()
                            .panel_expanded
                            .load(Ordering::Relaxed)
                        {
                            break;
                        }
                        let ok = (|| {
                            let win = ah.get_webview_window("sticker")?;
                            let scale = win.scale_factor().unwrap_or(1.0);
                            let w = (STICKER_W_LOGICAL * scale).round() as i32;
                            let h = (STICKER_H_LOGICAL * scale).round() as i32;
                            let vis = sliver_visible_phys(&win);
                            let (mx, _, mw, _) = sticker_anchor_rect(&ah)?;
                            let want_x = mx + mw as i32 - vis;
                            let pos = win.outer_position().ok()?;
                            let size = win.outer_size().ok()?;
                            Some(
                                size.width as i32 == w
                                    && size.height as i32 == h
                                    && pos.x == want_x,
                            )
                        })()
                        .unwrap_or(false);
                        if ok {
                            break;
                        }
                        place_sticker_sliver(&ah);
                    }
                });
            }

            // 系统托盘
            let show_input = MenuItem::with_id(app, "quick", "快速记录", true, None::<&str>)?;
            let find = MenuItem::with_id(app, "find", "找回小条", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出活贴", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_input, &find, &quit])?;
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .tooltip("活贴")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "quick" => toggle_quick_input(app),
                    "find" => find_sticker(app.clone()),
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
            set_strip_y_percent,
            qi_drag_start,
            find_sticker,
            save_strip_position,
            snap_strip,
            strip_drag_start
        ])
        .run(tauri::generate_context!())
        .expect("error while running huotie");
}
