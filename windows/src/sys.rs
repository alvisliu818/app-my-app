//! 系统线程：托盘、全局热键（可自定义/可留空/可总关）、低级鼠标钩子（贴边）、守护定时器。
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering};

use tauri::{AppHandle, Emitter, Manager};

use crate::engine::{self, SharedRef};
use crate::ffi::*;
use crate::hotkeys;
use crate::model::*;
use crate::win;

struct SysCtx {
    shared: SharedRef,
    app: AppHandle,
    hwnd: HWND,
    hook: HHOOK,
    registered: Vec<i32>,
    drag: Option<(i64, [i32; 4], POINT)>,
    drag_moved: bool,
    box_timer: bool,
    /// Tauri 主窗口句柄（最小化时收进托盘要用）
    main: HWND,
    /// 自绘的托盘图标（退出时销毁）
    h_icon: HICON,
}

static SYS_PTR: AtomicIsize = AtomicIsize::new(0);
fn ctx() -> &'static mut SysCtx {
    unsafe { &mut *(SYS_PTR.load(Ordering::Relaxed) as *mut SysCtx) }
}
fn has_ctx() -> bool { SYS_PTR.load(Ordering::Relaxed) != 0 }

pub fn start(shared: SharedRef, app: AppHandle) {
    std::thread::spawn(move || run(shared, app));
}

fn run(shared: SharedRef, app: AppHandle) {
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let cls = wide("WinLayoutSys");
        let title = wide("WinLayoutSys");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: sys_wndproc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: 0,
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_POPUP as u32,
            0, 0, 0, 0, 0, 0, inst, 0);
        if hwnd == 0 {
            log_line(&shared.lock().unwrap().base, "系统窗口创建失败：托盘/热键不可用");
            return;
        }
        let boxed = Box::new(SysCtx {
            shared: shared.clone(), app: app.clone(), hwnd, hook: 0,
            registered: Vec::new(), drag: None, drag_moved: false, box_timer: false, main: 0,
            h_icon: 0,
        });
        SYS_PTR.store(Box::into_raw(boxed) as isize, Ordering::SeqCst);
        {
            let mut s = shared.lock().unwrap();
            s.sys_hwnd = hwnd as i64;
            s.log("系统线程已启动（托盘 / 热键 / 贴边 / 守护）");
        }
        refresh();      // 同时完成热键注册、钩子安装、定时器设置
        add_tray(hwnd);
        ctx().main = find_main_window();

        let mut msg: MSG = Default::default();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        cleanup();
    }
}

fn unregister_all(c: &mut SysCtx) {
    for id in c.registered.drain(..) {
        unsafe { UnregisterHotKey(c.hwnd, id); }
    }
}

/// 按当前设置重新注册全部热键：总开关、留空、自定义组合都在这里生效。
fn register_from_settings(c: &mut SysCtx) {
    unregister_all(c);
    let (base, settings) = {
        let s = c.shared.lock().unwrap();
        (s.base.clone(), s.store.settings.clone())
    };
    if !settings.hotkeys_enabled {
        c.shared.lock().unwrap().hotkey_effective.clear();
        log_line(&base, "快捷键总开关已关闭：未注册任何热键");
        return;
    }
    let mut effective: HashMap<String, String> = HashMap::new();
    let (mut ok, mut fail, mut skipped) = (0, 0, 0);
    for (i, a) in hotkeys::ACTIONS.iter().enumerate() {
        let key = hotkeys::effective_key(&settings, a.id);
        if key.is_empty() { skipped += 1; continue; }
        let (mods, vk) = match hotkeys::parse(&key) {
            Ok(v) => v,
            Err(e) => {
                fail += 1;
                log_line(&base, &format!("热键 {} 配置无效「{}」：{}", a.id, key, e));
                continue;
            }
        };
        let id = HOTKEY_ID_BASE + i as i32;
        // 一律按设定值注册，不做任何自动回退；失败就如实记为被占用，由用户改键或留空
        let mut good = unsafe { RegisterHotKey(c.hwnd, id, mods | MOD_NOREPEAT, vk) } != 0;
        if !good { good = unsafe { RegisterHotKey(c.hwnd, id, mods, vk) } != 0; }
        if good {
            c.registered.push(id);
            ok += 1;
            effective.insert(a.id.to_string(), key.clone());
        } else {
            fail += 1;
            log_line(&base, &format!("热键注册失败 {} = {}（不自动回退；点「检测占用」查是谁占的，或改键/留空）", a.id, key));
        }
    }
    c.shared.lock().unwrap().hotkey_effective = effective;
    log_line(&base, &format!("注册热键 成功={} 失败={} 留空={}（不自动回退）", ok, fail, skipped));
}

fn refresh() {
    let c = ctx();
    let st = c.shared.lock().unwrap().store.settings.clone();
    unsafe {
        if (st.snap_enabled || st.box_enabled) && c.hook == 0 {
            c.hook = SetWindowsHookExW(WH_MOUSE_LL, mouse_hook, 0, 0);
            if c.hook == 0 { log_line(&c.shared.lock().unwrap().base, "鼠标钩子安装失败"); }
        } else if !st.snap_enabled && !st.box_enabled && c.hook != 0 {
            UnhookWindowsHookEx(c.hook);
            c.hook = 0;
        }
        KillTimer(c.hwnd, TIMER_GUARD);
        SetTimer(c.hwnd, TIMER_GUARD, st.guard_ms.max(100), 0);
        // 窗口盒：120ms 一轮（比守护快，全屏一出现就套住）
        KillTimer(c.hwnd, TIMER_BOX);
        if st.box_enabled { SetTimer(c.hwnd, TIMER_BOX, 120, 0); }
        // 关着 -> 打开的瞬间解除「本轮放行」，否则重新打开也不会再套
        if st.box_enabled && !c.box_timer { crate::boxwin::resume(); }
        c.box_timer = st.box_enabled;
        // 键鼠守卫：300ms 一轮，发现 redhooks 钩子线程就拆掉
        KillTimer(c.hwnd, TIMER_INPUT);
        if st.input_guard { SetTimer(c.hwnd, TIMER_INPUT, 300, 0); }
    }
    register_from_settings(&mut *c);
}

/// 检测占用：先注销自己的热键（否则会「被自己占用」），探测后恢复注册。
fn run_detection(seq: u64) {
    let c = ctx();
    unregister_all(&mut *c);
    let settings = c.shared.lock().unwrap().store.settings.clone();
    let mut report = hotkeys::detect(&settings, seq);
    {
        let mut s = c.shared.lock().unwrap();
        if let Some(prev) = s.last_detect.clone() {
            hotkeys::infer_owners(&prev, &mut report);
        }
        s.last_detect = Some(report.clone());
        s.detect_result = Some((seq, report.clone()));
        s.log(&format!("快捷键检测完成：可用 {} / 被占用 {} / 留空 {}",
            report.ok_count, report.occupied_count, report.empty_count));
    }
    register_from_settings(&mut *c);
}

fn add_tray(hwnd: HWND) {
    unsafe {
        // 自绘图标（圆角蓝底 + 三块分区窗口）；画不出来就退回系统默认图标
        let icon = crate::trayicon::create();
        let drawn = icon != 0;
        let icon = if drawn { icon } else { LoadIconW(0, IDI_APPLICATION) };
        ctx().h_icon = icon;
        let mut nid: NOTIFYICONDATAW = Default::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = TRAY_MSG;
        nid.hIcon = icon;
        let tip = wide("WinLayout · 窗口布局管家");
        let n = tip.len().min(128);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        let ok = Shell_NotifyIconW(NIM_ADD, &mut nid);
        let size = GetSystemMetrics(49);
        ctx().shared.lock().unwrap().log(&format!(
            "托盘图标：{} {}×{}，Shell_NotifyIcon={}",
            if drawn { "自绘" } else { "系统默认（自绘失败）" }, size, size, ok
        ));
    }
}

fn cleanup() {
    let c = ctx();
    unsafe {
        if c.hook != 0 { UnhookWindowsHookEx(c.hook); c.hook = 0; }
        KillTimer(c.hwnd, TIMER_GUARD);
        KillTimer(c.hwnd, TIMER_BOX);
        KillTimer(c.hwnd, TIMER_INPUT);
        crate::boxwin::shutdown(&c.shared);
        unregister_all(&mut *c);
        let mut nid: NOTIFYICONDATAW = Default::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = c.hwnd;
        nid.uID = 1;
        Shell_NotifyIconW(NIM_DELETE, &mut nid);
        if c.h_icon != 0 { DestroyIcon(c.h_icon); c.h_icon = 0; }
    }
}

unsafe extern "system" fn sys_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if !has_ctx() { return DefWindowProcW(hwnd, msg, wp, lp); }
    match msg {
        WM_HOTKEY => handle_hotkey(wp as i32),
        TRAY_MSG => {
            let mouse = low_word(lp) as u32;
            if mouse == WM_RBUTTONUP || mouse == WM_LBUTTONDBLCLK { handle_tray(mouse); }
        }
        WM_TIMER => {
            if wp == TIMER_BOX { crate::boxwin::tick(&ctx().shared); }
            else if wp == TIMER_INPUT { crate::input::tick(&ctx().shared); }
            else { crate::win::fill_monitor_if_maximized(); engine::guard_tick(&ctx().shared); minimize_to_tray(); }
        }
        WM_BOX_OPEN => crate::boxwin::open(&ctx().shared),
        WM_BOX_RELEASE => crate::boxwin::release_all(&ctx().shared),
        WM_REFRESH => refresh(),
        WM_DETECT => run_detection(wp as u64),
        WM_DESTROY => PostQuitMessage(0),
        // 注销/关机时进程会被结束：先把被套住的窗口摘出来，别让系统连带销毁
        WM_QUERYENDSESSION => {
            crate::boxwin::shutdown(&ctx().shared);
            return 1;
        }
        WM_ENDSESSION => {
            if wp != 0 { crate::boxwin::shutdown(&ctx().shared); }
            return 0;
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

fn show_main(app: &AppHandle) {
    // 从托盘叫回来：先把「最小化」状态还原，否则 show() 出来还是缩在任务栏
    let c = ctx();
    if c.main != 0 && unsafe { IsWindow(c.main) } != 0 {
        // 不管是不是最小化都还原一次：被我们 SW_HIDE 的窗口从托盘叫回来时要能正常显示
        unsafe { ShowWindow(c.main, SW_RESTORE); }
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// 最小化 = 收进托盘：主窗口被最小化就把它藏起来（任务栏也不留），托盘双击/菜单再叫回来
fn minimize_to_tray() {
    let c = ctx();
    if c.main == 0 || unsafe { IsWindow(c.main) } == 0 { c.main = find_main_window(); }
    if c.main != 0 && unsafe { IsIconic(c.main) } != 0 {
        unsafe { ShowWindow(c.main, SW_HIDE); }
    }
}

/// 找 Tauri 主窗口：本进程里标题带 WinLayout 的那个顶层窗口
fn find_main_window() -> HWND {
    static FOUND: AtomicIsize = AtomicIsize::new(0);
    FOUND.store(0, Ordering::SeqCst);
    unsafe extern "system" fn cb(h: HWND, _l: LPARAM) -> i32 {
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        if pid != unsafe { GetCurrentProcessId() } { return 1; }
        unsafe {
            if IsWindowVisible(h) == 0 { return 1; }
            let mut cls = [0u16; 128];
            GetClassNameW(h, cls.as_mut_ptr(), 128);
            let cls = from_wide(&cls);
            if cls == "WinLayoutSys" || cls == BOX_CLASS { return 1; }
            let n = GetWindowTextLengthW(h);
            if n <= 0 { return 1; }
            let mut tb = vec![0u16; (n + 2) as usize];
            GetWindowTextW(h, tb.as_mut_ptr(), (n + 2) as i32);
            let t = from_wide(&tb);
            if t.contains("WinLayout") { FOUND.store(h as isize, Ordering::SeqCst); }
        }
        1
    }
    unsafe { EnumWindows(cb, 0); }
    FOUND.load(Ordering::SeqCst) as HWND
}

/// 窗口盒总开关（托盘 / 热键 / 命令共用）
fn toggle_box(shared: &SharedRef) {
    let mut s = shared.lock().unwrap();
    s.store.settings.box_enabled = !s.store.settings.box_enabled;
    let v = s.store.settings.box_enabled;
    s.persist();
    s.notify_sys();
    s.log(if v { "窗口盒：开（红蜘蛛一全屏就套住）" } else { "窗口盒：关（放行全屏）" });
    // 由 refresh() 在「关 -> 开」时解除暂停（box_timer 边沿检测）
}

/// 键鼠守卫总开关（托盘 / 热键 / 命令共用）
fn toggle_input_guard(shared: &SharedRef) {
    let mut s = shared.lock().unwrap();
    s.store.settings.input_guard = !s.store.settings.input_guard;
    let v = s.store.settings.input_guard;
    s.persist();
    s.notify_sys();
    s.log(if v { "键鼠守卫：开（红蜘蛛锁键鼠就拆它的钩子）" } else { "键鼠守卫：关（不再管锁键鼠）" });
}

fn quick_capture(shared: &SharedRef) {
    let name = format!("布局 {}", chrono::Local::now().format("%Y-%m-%d %H:%M"));
    match engine::capture_current(shared, &name, &[], true) {
        Ok(_) => { shared.lock().unwrap().log(&format!("托盘：已保存当前布局「{}」", name)); }
        Err(e) => { shared.lock().unwrap().log(&format!("托盘保存失败: {}", e)); }
    }
}

fn handle_hotkey(id: i32) {
    let idx = id - HOTKEY_ID_BASE;
    if idx < 0 || idx as usize >= hotkeys::ACTIONS.len() { return; }
    let action = hotkeys::ACTIONS[idx as usize].id;
    let shared = ctx().shared.clone();
    let mut note: Option<String> = None;
    if let Some(n) = action.strip_prefix("layout_").and_then(|s| s.parse::<usize>().ok()) {
        let name = shared.lock().unwrap().store.layouts.get(n.saturating_sub(1)).map(|l| l.name.clone());
        if let Some(nm) = name {
            match engine::apply_layout(&shared, &nm) {
                Ok(r) => note = Some(format!("已应用布局「{}」· {}", nm, r.lines().next().unwrap_or(""))),
                Err(e) => note = Some(format!("应用布局失败: {}", e)),
            }
        } else {
            note = Some(format!("没有第 {} 个布局", n));
        }
    } else {
        let side = match action {
            "arrange_left" | "legacy_left" => Some("left"),
            "arrange_right" | "legacy_right" => Some("right"),
            "arrange_full" | "legacy_full" => Some("full"),
            _ => None,
        };
        if let Some(s) = side {
            if let Ok(r) = engine::arrange(&shared, s, None) { note = Some(r); }
        } else {
            match action {
                "arrange_restore" | "legacy_restore" | "restore_original" => {
                    let _ = engine::restore_original(&shared, None);
                    note = Some("已还原原状".into());
                }
                "lock_foreground" => note = Some(engine::lock_foreground(&shared)),
                "toggle_guard" => {
                    let mut s = shared.lock().unwrap();
                    s.guard_on = !s.guard_on;
                    note = Some(if s.guard_on { "保持状态：开" } else { "保持状态：关" }.into());
                }
                "window_info" => note = Some(engine::window_info(None, &shared)),
                "save_current" => { quick_capture(&shared); note = Some("已保存当前布局".into()); }
                "toggle_box" => { toggle_box(&shared); note = Some("红蜘蛛窗口盒：已切换".into()); }
                "toggle_input_guard" => { toggle_input_guard(&shared); note = Some("键鼠守卫：已切换".into()); }
                _ => {}
            }
        }
    }
    if let Some(n) = note {
        let s = shared.lock().unwrap();
        s.log(&format!("[热键 {}] {}", action, n.replace('\n', " | ")));
    }
}

fn handle_tray(mouse: u32) {
    let c = ctx();
    if mouse == WM_LBUTTONDBLCLK { show_main(&c.app); return; }
    let (layouts, autostart, guard, box_on, box_top, input_guard, silent, base) = {
        let s = c.shared.lock().unwrap();
        (s.store.layouts.clone(), autostart_get(), s.guard_on,
         s.store.settings.box_enabled, s.store.settings.box_topmost,
         s.store.settings.input_guard, s.store.settings.silent_start, s.base.clone())
    };
    unsafe {
        let menu = CreatePopupMenu();
        let mut texts: Vec<Vec<u16>> = Vec::new();
        let mut add = |text: String, id: u32, checked: bool| {
            let t = wide(&text);
            texts.push(t);
            let p = texts.last().unwrap().as_ptr();
            let flags = MF_STRING | (if checked { MF_CHECKED } else { MF_UNCHECKED });
            AppendMenuW(menu, flags, id as usize, p);
        };
        add("显示主窗口".into(), ID_SHOW, false);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        for (i, l) in layouts.iter().take(9).enumerate() {
            add(format!("应用布局：{}", l.name), ID_LAYOUT_BASE + i as u32, false);
        }
        add("★ 保存当前布局".into(), ID_CAPTURE, false);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        add("左半屏".into(), ID_ARR_LEFT, false);
        add("右半屏".into(), ID_ARR_RIGHT, false);
        add("铺满工作区".into(), ID_ARR_FULL, false);
        add("还原原状".into(), ID_RESTORE, false);
        add("窗口信息".into(), ID_INFO, false);
        add("快捷键设置 / 检测占用…".into(), ID_HOTKEYS, false);
        add("保持状态".into(), ID_GUARD, guard);
        add("红蜘蛛窗口盒".into(), ID_BOX, box_on);
        add("窗口盒置顶".into(), ID_BOX_TOPMOST, box_top);
        add("键鼠守卫（拆红蜘蛛的键鼠钩子）".into(), ID_INPUT_GUARD, input_guard);
        add("开机自启".into(), ID_AUTOSTART, autostart);
        add("静默启动（只在托盘）".into(), ID_SILENT_START, silent);
        add("打开日志".into(), ID_LOG, false);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        add("退出".into(), ID_QUIT, false);

        let mut pt: POINT = Default::default();
        GetCursorPos(&mut pt);
        SetForegroundWindow(c.hwnd);
        let cmd = TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, c.hwnd, std::ptr::null_mut());
        PostMessageW(c.hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);

        let shared = c.shared.clone();
        match cmd as u32 {
            ID_SHOW => show_main(&c.app),
            ID_HOTKEYS => {
                show_main(&c.app);
                let _ = c.app.emit("open-hotkeys", "tray");
            }
            ID_CAPTURE => quick_capture(&c.shared),
            ID_ARR_LEFT => { let _ = engine::arrange(&shared, "left", None); }
            ID_ARR_RIGHT => { let _ = engine::arrange(&shared, "right", None); }
            ID_ARR_FULL => { let _ = engine::arrange(&shared, "full", None); }
            ID_RESTORE => { let _ = engine::restore_original(&shared, None); }
            ID_INFO => { let t = engine::window_info(None, &shared); shared.lock().unwrap().log(&t.replace('\n', " | ")); }
            ID_GUARD => { let mut s = shared.lock().unwrap(); s.guard_on = !s.guard_on; }
            ID_BOX => toggle_box(&shared),
            ID_BOX_TOPMOST => { crate::boxwin::flip_topmost(&shared); }
            ID_INPUT_GUARD => toggle_input_guard(&shared),
            ID_AUTOSTART => {
                let v = !autostart_get();
                let mut s = shared.lock().unwrap();
                s.store.settings.auto_start = v;
                let silent = s.store.settings.silent_start;
                autostart_set(v, silent);
                s.persist();
            }
            ID_SILENT_START => {
                let mut s = shared.lock().unwrap();
                let v = !s.store.settings.silent_start;
                s.store.settings.silent_start = v;
                let auto = s.store.settings.auto_start;
                s.persist();
                if auto { autostart_set(true, v); }
                s.log(if v { "静默启动：开（下次启动只在托盘）" } else { "静默启动：关" });
            }
            ID_LOG => {
                let op = wide("open");
                let p = wide(&log_path(&base).to_string_lossy());
                ShellExecuteW(0, op.as_ptr(), p.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
            }
            ID_QUIT => {
                // 退出前必须先还原并摘下被套住的红蜘蛛窗口，否则宿主销毁会把它一起关掉
                crate::boxwin::shutdown(&c.shared);
                std::process::exit(0)
            }
            id if id >= ID_LAYOUT_BASE && id < ID_LAYOUT_BASE + layouts.len() as u32 => {
                let l = &layouts[(id - ID_LAYOUT_BASE) as usize];
                let _ = engine::apply_layout(&shared, &l.name);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION && has_ctx() {
        let c = ctx();
        let ms = &*(lp as *const MSLLHOOKSTRUCT);
        if wp == WM_RBUTTONDOWN as usize || wp == WM_RBUTTONUP as usize {
            // 窗口盒上的右键：吞掉（连里面的红蜘蛛也别想弹自己的菜单），改弹我们的
            if crate::boxwin::hit_menu(ms.pt) {
                if wp == WM_RBUTTONDOWN as usize { crate::boxwin::request_menu(); }
                return 1;
            }
        } else if wp == WM_LBUTTONDOWN as usize {
            let h = GetAncestor(WindowFromPoint(ms.pt), GA_ROOT) as i64;
            if h != 0 && IsWindow(h as HWND) != 0 {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(h as HWND, &mut pid);
                if pid != GetCurrentProcessId() && IsWindowVisible(h as HWND) != 0
                    && crate::win::snappable(h) {
                    let mut rc: RECT = Default::default();
                    GetWindowRect(h as HWND, &mut rc);
                    c.drag = Some((h, [rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top], ms.pt));
                    c.drag_moved = false;
                }
            }
        } else if wp == WM_MOUSEMOVE as usize {
            if let Some((_, _, start)) = c.drag {
                if (ms.pt.x - start.x).abs() + (ms.pt.y - start.y).abs() > 20 { c.drag_moved = true; }
            }
        } else if wp == WM_LBUTTONUP as usize {
            if let Some((h, r0, _)) = c.drag.take() {
                let moved = c.drag_moved;
                c.drag_moved = false;
                if moved && IsWindow(h as HWND) != 0 {
                    // 只有「窗口本身被拖动了」才算拖窗口。在窗口里划选文字 / 拖滑块 / 拖内容时，
                    // 窗口没动，但最大化窗口的四条边都贴着工作区边，以前会被当成贴边、缩成左上角那格。
                    let mut rc: RECT = Default::default();
                    GetWindowRect(h as HWND, &mut rc);
                    let win_moved = (rc.left - r0[0]).abs() > 1 || (rc.top - r0[1]).abs() > 1
                        || ((rc.right - rc.left) - r0[2]).abs() > 1
                        || ((rc.bottom - rc.top) - r0[3]).abs() > 1;
                    if win_moved {
                        // 用可视边界（DWM）判断贴边：窗口外矩形含隐形边框，直接用会误判贴边
                        let cur = win::visible_rect(h);
                        let ctrl = (GetAsyncKeyState(VK_CONTROL) as u16 & 0x8000) != 0;
                        engine::snap_from_drag(&c.shared, h, cur, ctrl);
                    }
                }
            }
        }
        let hhk = c.hook;
        return CallNextHookEx(hhk, code, wp, lp);
    }
    unsafe { CallNextHookEx(0, code, wp, lp) }
}
