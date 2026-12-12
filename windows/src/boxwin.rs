//! 红蜘蛛窗口盒：把「霸屏」程序的全屏窗口 SetParent 进一个普通窗口，让它霸不了屏。
//!
//! 思路：不去跟它较劲尺寸，而是把它的全屏窗口变成我们窗口的子窗口：
//!  1. 每 120ms 扫一遍目标进程（默认 REDAgent.exe 等，也可按安装目录认）；
//!  2. 认出「顶层 + 可见 + 无边框（WS_POPUP / 无 WS_CAPTION）+ 覆盖整块显示器 ≥85%」的窗口；
//!  3. 去掉 POPUP/CAPTION/THICKFRAME/TOPMOST，加 WS_CHILD，SetParent 到本模块创建的普通窗口；
//!  4. 子窗口在物理上不可能越出宿主客户区，所以它再怎么「全屏」也只能待在框里；
//!  5. 每轮重新校验：被重建、样式被改回、父窗口被摘掉、位置被摆回全屏，都会重新套上。
//!
//! 注意：不能强行加 WS_VISIBLE——红蜘蛛停播时常常只是把窗口隐藏，强行加会被它弹回来。
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use crate::engine::{Shared, SharedRef};
use crate::ffi::*;
use crate::model::*;
use crate::win;

#[derive(Clone)]
struct Wrapped {
    hwnd: i64,
    style: isize,
    ex: isize,
    rect: [i32; 4],
    owner: HWND,
    title: String,
    process: String,
    class: String,
    /// 不 SetParent，改成加可缩放边框的顶层窗口（红蜘蛛接收窗口）
    framed: bool,
    /// 上一次对齐时盒子客户区的屏幕矩形；盒子一动就重新贴回去
    frame_box: [i32; 4],
}

struct BoxCtx {
    hwnd: HWND,
    label: HWND,
    items: Vec<Wrapped>,
    paused: bool,
    base: PathBuf,
    title: String,
    shared: SharedRef,
}

static BOX_PTR: AtomicIsize = AtomicIsize::new(0);
/// 用户点了窗口的关闭按钮：本轮暂停（放行），托盘再点一次恢复
static PAUSE_REQ: AtomicBool = AtomicBool::new(false);
/// 菜单是否正开着（低层钩子会一直送右键进来，别叠菜单）
static MENU_OPEN: AtomicBool = AtomicBool::new(false);

fn has_ctx() -> bool { BOX_PTR.load(Ordering::Relaxed) != 0 }
fn ctx() -> &'static mut BoxCtx { unsafe { &mut *(BOX_PTR.load(Ordering::Relaxed) as *mut BoxCtx) } }

fn log(c: &BoxCtx, msg: &str) { log_line(&c.base, &format!("[box] {}", msg)); }

// ---------------- 窗口创建 ----------------

fn client_size(h: HWND) -> (i32, i32) {
    let mut rc: RECT = Default::default();
    unsafe { GetClientRect(h, &mut rc) };
    ((rc.right - rc.left).max(10), (rc.bottom - rc.top).max(10))
}

fn default_bounds() -> [i32; 4] {
    let wa = win::primary_work_area();
    let mut w = (wa.w as f64 * 0.62) as i32;
    let mut h = w * 9 / 16;
    if h as f64 > wa.h as f64 * 0.86 {
        h = (wa.h as f64 * 0.86) as i32;
        w = h * 16 / 9;
    }
    [wa.x + wa.w - w - 24, wa.y + (wa.h - h) / 2, w, h]
}

/// 把用户存下来的盒子位置夹回当前工作区，避免换分辨率后整块跑到屏幕外
fn clamp_bounds(b: [i32; 4]) -> [i32; 4] {
    let wa = win::primary_work_area();
    let w = b[2].clamp(480, (wa.w - 40).max(480));
    let h = b[3].clamp(320, (wa.h - 40).max(320));
    let x = b[0].clamp(wa.x, (wa.x + wa.w - w).max(wa.x));
    let y = b[1].clamp(wa.y, (wa.y + wa.h - h).max(wa.y));
    [x, y, w, h]
}

/// 右键菜单：置顶开关 / 最大化 / 本轮放行（窗口任意位置右键都能唤出）
fn box_menu(c: &mut BoxCtx) {
    if MENU_OPEN.swap(true, Ordering::SeqCst) { return; }
    unsafe {
        let menu = CreatePopupMenu();
        let topmost = c.shared.lock().unwrap().store.settings.box_topmost;
        let zoomed = IsZoomed(c.hwnd) != 0;
        let item = wide("窗口置顶");
        let maxi = wide(if zoomed { "还原大小" } else { "最大化" });
        let release = wide("放行（本轮隐藏窗口盒）");
        let flags = MF_STRING | if topmost { MF_CHECKED } else { MF_UNCHECKED };
        AppendMenuW(menu, flags, ID_BOX_TOPMOST as usize, item.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_BOX_MAX as usize, maxi.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_BOX_RELEASE as usize, release.as_ptr());
        let mut pt: POINT = Default::default();
        GetCursorPos(&mut pt);
        SetForegroundWindow(c.hwnd);
        // 不用 TPM_RETURNCMD：选中项由系统发 WM_COMMAND 回来，和普通菜单一致
        TrackPopupMenuEx(menu, TPM_RIGHTBUTTON, pt.x, pt.y, c.hwnd, std::ptr::null_mut());
        PostMessageW(c.hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
    MENU_OPEN.store(false, Ordering::SeqCst);
}

/// 盒窗口菜单命令（WM_COMMAND 的 low word 就是菜单 id）
fn box_command(id: u32) {
    if !has_ctx() { return; }
    match id {
        ID_BOX_TOPMOST => { let c = ctx(); flip_topmost(&c.shared); }
        ID_BOX_MAX => {
            let c = ctx();
            let (cmd, what) = if unsafe { IsZoomed(c.hwnd) } != 0 { (SW_RESTORE, "还原大小") } else { (SW_SHOWMAXIMIZED, "最大化") };
            unsafe { ShowWindow(c.hwnd, cmd); }
            log(c, what);
        }
        ID_BOX_RELEASE => {
            PAUSE_REQ.store(true, Ordering::SeqCst);
            unsafe { ShowWindow(ctx().hwnd, SW_HIDE); }
        }
        _ => {}
    }
}

/// 低层鼠标钩子用：这个屏幕坐标是否落在「该弹菜单」的盒窗口上
pub fn hit_menu(pt: POINT) -> bool {
    if !has_ctx() { return false; }
    unsafe {
        let c = ctx();
        if c.paused || IsWindowVisible(c.hwnd) == 0 { return false; }
        let mut rc: RECT = Default::default();
        if GetWindowRect(c.hwnd, &mut rc) == 0 { return false; }
        if !(pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom) { return false; }
        // 别把「盖在盒子上面的别的窗口」上的右键也吞了：光标下必须真的是盒子（或它的子窗口）
        GetAncestor(WindowFromPoint(pt), GA_ROOT) == c.hwnd
    }
}

/// 低层鼠标钩子用：让盒窗口在它自己的线程上弹菜单
pub fn request_menu() {
    if !has_ctx() { return; }
    unsafe { PostMessageW(ctx().hwnd, WM_BOX_MENU, 0, 0); }
}

/// 切换盒窗口置顶（右键菜单 / 托盘共用）；返回切换后的值
pub fn flip_topmost(shared: &SharedRef) -> bool {
    let v = {
        let mut s = shared.lock().unwrap();
        let v = !s.store.settings.box_topmost;
        s.store.settings.box_topmost = v;
        s.persist();
        v
    };
    if has_ctx() {
        let c = ctx();
        unsafe {
            let after = if v { HWND_TOPMOST } else { HWND_NOTOPMOST };
            SetWindowPos(c.hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        log(c, if v { "置顶" } else { "取消置顶（会被其它窗口盖住）" });
    }
    v
}

unsafe extern "system" fn box_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            if has_ctx() {
                let c = ctx();
                let (w, h) = (low_word(lp) as i32, hi_word(lp) as i32);
                if c.label != 0 { MoveWindow(c.label, 0, 0, w, h, 1); }
                for it in &c.items {
                    // 加框窗口是顶层窗口，跟着盒子重排交给下一轮 apply_frame
                    if !it.framed { MoveWindow(it.hwnd as HWND, 0, 0, w, h, 1); }
                }
            }
            0
        }
        WM_CLOSE => {
            // 关闭 = 本轮暂停：先隐藏，交由 tick 放行所有已捕获窗口
            PAUSE_REQ.store(true, Ordering::SeqCst);
            unsafe { ShowWindow(hwnd, SW_HIDE); }
            0
        }
        // 低层鼠标钩子拦到盒窗口上的右键
        WM_BOX_MENU => {
            if has_ctx() { box_menu(ctx()); }
            0
        }
        // 标题栏右键：拦下系统菜单，改弹自己的
        WM_NCRBUTTONUP => {
            if has_ctx() && wp as i32 == HTCAPTION {
                box_menu(ctx());
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        // 客户区（空白时是提示文字那块）右键
        WM_CONTEXTMENU | WM_RBUTTONUP => {
            if has_ctx() { box_menu(ctx()); }
            0
        }
        // 菜单选中项：系统按菜单 id 发 WM_COMMAND 过来
        WM_COMMAND => {
            box_command((wp & 0xFFFF) as u32);
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 创建盒窗口（只创建一次）。返回是否可用。
fn ensure(shared: &SharedRef, topmost: bool, bounds: [i32; 4]) -> bool {
    if has_ctx() {
        let c = ctx();
        if unsafe { IsWindow(c.hwnd) } != 0 { return true; }
        BOX_PTR.store(0, Ordering::SeqCst);
    }
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let cls = wide(BOX_CLASS);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: box_wndproc,
            cbClsExtra: 0, cbWndExtra: 0,
            hInstance: inst, hIcon: 0, hCursor: 0,
            hbrBackground: (COLOR_WINDOW + 1) as isize,
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);

        let b = clamp_bounds(if bounds[2] > 200 && bounds[3] > 150 { bounds } else { default_bounds() });
        let title = wide("红蜘蛛窗口盒");
        let style = (WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN) as u32;
        let hwnd = CreateWindowExW(if topmost { 0x0000_0008 } else { 0 }, cls.as_ptr(), title.as_ptr(),
            style, b[0], b[1], b[2], b[3], 0, 0, inst, 0);
        if hwnd == 0 {
            shared.lock().unwrap().log("窗口盒创建失败");
            return false;
        }

        let hint = wide("等待红蜘蛛全屏窗口…\r\n它一出现就会被塞进这个框里，拖到角落即可。");
        let st = (WS_CHILD | WS_VISIBLE | SS_CENTER as isize) as u32;
        let label = CreateWindowExW(0, wide("STATIC").as_ptr(), hint.as_ptr(), st,
            0, 0, b[2], b[3], hwnd, 0, inst, 0);

        let base = shared.lock().unwrap().base.clone();
        let boxed = Box::new(BoxCtx {
            hwnd, label, items: Vec::new(), paused: false, base, title: String::new(),
            shared: shared.clone(),
        });
        BOX_PTR.store(Box::into_raw(boxed) as isize, Ordering::SeqCst);
    }
    shared.lock().unwrap().log("窗口盒已创建");
    true
}

fn save_bounds(shared: &SharedRef) {
    if !has_ctx() { return; }
    let h = ctx().hwnd;
    unsafe {
        if IsWindow(h) == 0 { return; }
        if IsZoomed(h) != 0 { return; } // 最大化时不保存，否则下次开盒就是整屏
        let mut rc: RECT = Default::default();
        GetWindowRect(h, &mut rc);
        if rc.right - rc.left < 200 || rc.bottom - rc.top < 150 { return; }
        let b = [rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top];
        let mut s = shared.lock().unwrap();
        if s.store.settings.box_bounds != b {
            s.store.settings.box_bounds = b;
            s.persist();
        }
    }
}

fn show(c: &BoxCtx, topmost: bool) {
    unsafe {
        if IsWindow(c.hwnd) == 0 { return; }
        // 只有「加框窗口」时盒子本身不显示：加框窗口就是盒子
        let need_host = c.items.is_empty() || c.items.iter().any(|w| !w.framed);
        if !need_host {
            if IsWindowVisible(c.hwnd) != 0 { ShowWindow(c.hwnd, SW_HIDE); }
            return;
        }
        // 只有真的隐藏时才 ShowWindow：SW_SHOWNOACTIVATE 会把最大化的窗口还原成普通大小，
        // 每 120ms 调一次就成了「点了放大闪一下又缩回去」
        if IsWindowVisible(c.hwnd) == 0 {
            let cmd = if IsZoomed(c.hwnd) != 0 { SW_SHOWMAXIMIZED } else { SW_SHOWNOACTIVATE };
            ShowWindow(c.hwnd, cmd);
        }
        let after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        SetWindowPos(c.hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn hide(shared: &SharedRef, c: &BoxCtx) {
    save_bounds(shared);
    unsafe { if IsWindow(c.hwnd) != 0 { ShowWindow(c.hwnd, SW_HIDE); } }
}

// ---------------- 目标识别 ----------------

struct ScanCtx {
    names: Vec<String>,
    dir: String,
    hits: Vec<Hit>,
}

struct Hit {
    hwnd: i64,
    title: String,
    class: String,
    process: String,
}

pub(crate) fn norm_name(s: &str) -> String {
    let t = s.trim().to_ascii_lowercase();
    let stripped = t.strip_suffix(".exe").unwrap_or(&t).to_string();
    stripped.trim().to_string()
}

fn matches(c: &ScanCtx, process: &str, exe: &str) -> bool {
    let p = norm_name(process);
    for n in &c.names {
        let n = norm_name(n);
        if !n.is_empty() && p == n { return true; }
    }
    if !c.dir.is_empty() && !exe.is_empty() {
        let d = c.dir.trim_end_matches('\\').to_ascii_lowercase();
        if exe.to_ascii_lowercase().starts_with(&d) { return true; }
    }
    false
}

/// 该窗口是否正被「加框窗口化」接管（此时最大化应铺盒子，不是显示器）
pub fn is_framed(hwnd: i64) -> bool {
    if !has_ctx() { return false; }
    ctx().items.iter().any(|w| w.framed && w.hwnd == hwnd)
}

/// 由应用自己按源分辨率绘制的窗口：不能 SetParent 塞盒子，改成加边框的顶层窗口
pub(crate) fn needs_frame(cls: &str) -> bool {
    cls.eq_ignore_ascii_case("RedEagle.Monitor")
}

unsafe extern "system" fn scan_cb(h: HWND, lp: LPARAM) -> i32 {
    let c = &mut *(lp as *mut ScanCtx);
    if IsWindowVisible(h) == 0 || IsIconic(h) != 0 { return 1; }
    if GetAncestor(h, GA_ROOT) != h { return 1; }

    let mut cls_buf = [0u16; 256];
    GetClassNameW(h, cls_buf.as_mut_ptr(), 256);
    let cls = from_wide(&cls_buf);
    let frame_target = needs_frame(&cls);

    let mut pid: u32 = 0;
    GetWindowThreadProcessId(h, &mut pid);
    if pid == 0 || pid == GetCurrentProcessId() { return 1; }

    let (process, exe) = win::process_path(pid);
    if process.is_empty() || !matches(c, &process, &exe) { return 1; }

    // 无边框：有 CAPTION 且不是 POPUP 的当作普通窗口，不抢。
    // 红蜘蛛接收窗口例外：它被加框后本来就有 CAPTION，仍要认出它。
    let style = GetWindowLongPtrW(h, GWL_STYLE);
    if !frame_target && (style & WS_CAPTION) != 0 && (style & WS_POPUP) == 0 { return 1; }

    let mut rc: RECT = Default::default();
    if GetWindowRect(h, &mut rc) == 0 { return 1; }
    let (w, ht) = (rc.right - rc.left, rc.bottom - rc.top);
    if !frame_target && (w < 320 || ht < 240) { return 1; }

    let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = Default::default();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 { return 1; }
    let (mw, mh) = (mi.rcMonitor.right - mi.rcMonitor.left, mi.rcMonitor.bottom - mi.rcMonitor.top);
    if !frame_target && ((w as f64) < mw as f64 * 0.85 || (ht as f64) < mh as f64 * 0.85) { return 1; }

    let n = GetWindowTextLengthW(h);
    let mut tb = vec![0u16; (n + 2) as usize];
    GetWindowTextW(h, tb.as_mut_ptr(), (n + 2) as i32);

    c.hits.push(Hit { hwnd: h as i64, title: from_wide(&tb), class: cls, process });
    1
}

fn scan(names: &str, dir: &str) -> Vec<Hit> {
    let mut c = ScanCtx {
        names: names.split(|ch| ch == ',' || ch == ';' || ch == '|').map(|s| s.to_string()).collect(),
        dir: dir.trim().to_string(),
        hits: Vec::new(),
    };
    unsafe { EnumWindows(scan_cb, &mut c as *mut _ as LPARAM); }
    c.hits
}

// ---------------- 套/还原 ----------------

fn apply(c: &BoxCtx, it: &Wrapped, topmost: bool) -> Option<[i32; 4]> {
    if it.framed { return apply_frame(c, it, topmost); }
    unsafe {
        let hw = it.hwnd as HWND;
        if IsWindow(hw) == 0 { return None; }
        let style = GetWindowLongPtrW(hw, GWL_STYLE);
        let ex = GetWindowLongPtrW(hw, GWL_EXSTYLE);
        // 不强行加 WS_VISIBLE：目标自己隐藏时要保持隐藏
        let want_style = (style | WS_CHILD | WS_CLIPSIBLINGS)
            & !(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU
                | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_DISABLED);
        let want_ex = ex & !(WS_EX_TOPMOST | WS_EX_APPWINDOW | WS_EX_WINDOWEDGE
            | WS_EX_DLGMODALFRAME | WS_EX_MDICHILD);
        if want_style != style { SetWindowLongPtrW(hw, GWL_STYLE, want_style); }
        if want_ex != ex { SetWindowLongPtrW(hw, GWL_EXSTYLE, want_ex); }
        if GetParent(hw) != c.hwnd { SetParent(hw, c.hwnd); }

        let (w, ht) = client_size(c.hwnd);
        let mut pt = POINT { x: 0, y: 0 };
        ClientToScreen(c.hwnd, &mut pt);
        let mut rc: RECT = Default::default();
        GetWindowRect(hw, &mut rc);
        let same = (rc.left - pt.x).abs() <= 2 && (rc.top - pt.y).abs() <= 2
            && (rc.right - rc.left - w).abs() <= 2 && (rc.bottom - rc.top - ht).abs() <= 2;
        if !same {
            MoveWindow(hw, 0, 0, w, ht, 1);
            SetWindowPos(hw, HWND_TOP, 0, 0, w, ht, SWP_NOACTIVATE | SWP_FRAMECHANGED);
            RedrawWindow(hw, std::ptr::null(), 0, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN);
        }
        // 全屏窗口常顺手锁鼠标，这里解掉
        ClipCursor(std::ptr::null());
    }
    None
}

/// 加框窗口化：不 SetParent，给窗口补标准边框，再摆进盒子客户区。
/// 用户拖动/缩放/最大化后不强行拉回；只在首次捕获、盒子移动、边框被应用改掉时归位。
fn apply_frame(c: &BoxCtx, it: &Wrapped, topmost: bool) -> Option<[i32; 4]> {
    unsafe {
        let hw = it.hwnd as HWND;
        if IsWindow(hw) == 0 { return None; }

        let style = GetWindowLongPtrW(hw, GWL_STYLE);
        let had_frame = (style & WS_OVERLAPPEDWINDOW) == WS_OVERLAPPEDWINDOW
            && (style & WS_POPUP) == 0;
        if !had_frame {
            let want = (style & !WS_POPUP) | WS_OVERLAPPEDWINDOW;
            SetWindowLongPtrW(hw, GWL_STYLE, want);
        }
        // WindowHalf 的做法：顺手去掉目标自己的置顶，避免它盖住其它窗口
        let ex = GetWindowLongPtrW(hw, GWL_EXSTYLE);
        if (ex & WS_EX_TOPMOST) != 0 {
            SetWindowLongPtrW(hw, GWL_EXSTYLE, ex & !WS_EX_TOPMOST);
            // 只改 ex 样式不够，还要真的从 topmost 的 Z 序里退出来
            SetWindowPos(hw, HWND_NOTOPMOST, 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }

        let mut br: RECT = Default::default();
        if GetWindowRect(c.hwnd, &mut br) == 0 { return None; }
        let box_rect = [br.left, br.top, br.right - br.left, br.bottom - br.top];
        let box_moved = it.frame_box != box_rect;
        let zoomed = IsZoomed(hw) != 0;

        // 红蜘蛛自己的 WM_GETMINMAXINFO 会把「最大化」限制在 1067×600 左右，
        // 点了最大化只会在左上角缩成一小块。这里在保持最大化状态的前提下，
        // 把它补满当前显示器的工作区（任务栏之外），而不是拉回窗口盒。
        if zoomed {
            let mut mi = MONITORINFO::default();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let mon = MonitorFromWindow(hw, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                let ww = mi.rcWork.right - mi.rcWork.left;
                let wh = mi.rcWork.bottom - mi.rcWork.top;
                let mut rc: RECT = Default::default();
                GetWindowRect(hw, &mut rc);
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                if (w as f64) < ww as f64 * 0.9 || (h as f64) < wh as f64 * 0.9 {
                    let after = if topmost { HWND_TOPMOST } else { HWND_TOP };
                    SetWindowPos(hw, after, mi.rcWork.left, mi.rcWork.top, ww, wh,
                        SWP_NOACTIVATE | SWP_FRAMECHANGED);
                    RedrawWindow(hw, std::ptr::null(), 0, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN);
                }
            }
        }

        // 用户点最大化 / 全屏 / 最小化就让他用：不在这里 SW_RESTORE，也不按屏幕尺寸拉回。
        // 只有边框被目标程序改掉，或盒子本身移动了，才重新套框归位。
        if !zoomed && (!had_frame || box_moved) {
            let after = if topmost { HWND_TOPMOST } else { HWND_TOP };
            SetWindowPos(hw, after, box_rect[0], box_rect[1], box_rect[2], box_rect[3],
                SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
            RedrawWindow(hw, std::ptr::null(), 0, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN);
        }
        ClipCursor(std::ptr::null());
        Some(box_rect)
    }
}

fn detach(c: &mut BoxCtx, it: &Wrapped) {
    unsafe {
        let hw = it.hwnd as HWND;
        if IsWindow(hw) == 0 { return; }
        if it.framed {
            SetWindowLongPtrW(hw, GWL_STYLE, it.style);
            SetWindowLongPtrW(hw, GWL_EXSTYLE, it.ex);
            let z = if (it.ex & WS_EX_TOPMOST) != 0 { HWND_TOPMOST } else { HWND_NOTOPMOST };
            SetWindowPos(hw, z, it.rect[0], it.rect[1], it.rect[2], it.rect[3],
                SWP_NOACTIVATE | SWP_FRAMECHANGED);
            log(c, &format!("放行加框窗口 hwnd={} {}", it.hwnd, it.title.chars().take(24).collect::<String>()));
            return;
        }
        SetParent(hw, it.owner);
        SetWindowLongPtrW(hw, GWL_STYLE, it.style);
        SetWindowLongPtrW(hw, GWL_EXSTYLE, it.ex);
        let z = if (it.ex & WS_EX_TOPMOST) != 0 { HWND_TOPMOST } else { HWND_NOTOPMOST };
        SetWindowPos(hw, z, it.rect[0], it.rect[1], it.rect[2], it.rect[3],
            SWP_NOACTIVATE | SWP_FRAMECHANGED);
        log(c, &format!("还原 hwnd={} {}", it.hwnd, it.title.chars().take(24).collect::<String>()));
    }
}

fn detach_all(shared: &SharedRef, c: &mut BoxCtx) {
    let items = std::mem::take(&mut c.items);
    for it in &items { detach(c, it); }
    if !items.is_empty() { publish(shared, c); }
}

fn update_title(c: &mut BoxCtx) {
    let live = c.items.iter().filter(|w| unsafe { IsWindowVisible(w.hwnd as HWND) } != 0).count();
    let text = if c.paused {
        "红蜘蛛窗口盒 · 已暂停".to_string()
    } else if c.items.is_empty() {
        "红蜘蛛窗口盒 · 待命".to_string()
    } else if live == 0 {
        format!("红蜘蛛窗口盒 · 已捕获 {} 个（画面已隐藏）", c.items.len())
    } else {
        format!("红蜘蛛窗口盒 · 已包住 {} 个窗口", c.items.len())
    };
    if text == c.title { return; }
    c.title = text.clone();
    unsafe {
        let t = wide(&text);
        SetWindowTextW(c.hwnd, t.as_ptr());
        if c.items.is_empty() { ShowWindow(c.label, SW_SHOW); } else { ShowWindow(c.label, SW_HIDE); }
    }
}

/// 把状态写回 Shared（Tauri 线程只读这里，不直接碰 BoxCtx）
fn publish(shared: &SharedRef, c: &mut BoxCtx) {
    let items: Vec<BoxItemDto> = c.items.iter().map(|w| BoxItemDto {
        hwnd: w.hwnd,
        title: w.title.clone(),
        process: w.process.clone(),
        class: w.class.clone(),
        visible: unsafe { IsWindowVisible(w.hwnd as HWND) } != 0,
    }).collect();
    {
        let mut s = shared.lock().unwrap();
        if s.box_items != items || s.box_paused != c.paused {
            s.box_items = items;
            s.box_paused = c.paused;
        }
    }
    update_title(&mut *c);
}

// ---------------- 对外 ----------------

/// 每 120ms 一轮：扫描 -> 套住 -> 重新校验。
pub fn tick(shared: &SharedRef) {
    let (enabled, names, dir, topmost, bounds) = {
        let s = shared.lock().unwrap();
        let st = &s.store.settings;
        (st.box_enabled, st.box_targets.clone(), st.box_dir.clone(), st.box_topmost, st.box_bounds)
    };

    if !enabled {
        if has_ctx() {
            let c = ctx();
            detach_all(shared, c);
            hide(shared, c);
        }
        return;
    }
    if !ensure(shared, topmost, bounds) { return; }

    let c = ctx();
    if PAUSE_REQ.swap(false, Ordering::SeqCst) {
        c.paused = true;
        log(c, "用户关闭窗口盒：本轮放行");
    }
    if c.paused {
        detach_all(shared, c);
        hide(shared, c);
        publish(shared, c);
        return;
    }

    // 目标窗口自己关了，从名单里剔除
    let before = c.items.len();
    c.items.retain(|w| unsafe { IsWindow(w.hwnd as HWND) } != 0);
    if c.items.len() != before { publish(shared, c); }

    for hit in scan(&names, &dir) {
        if c.items.iter().any(|w| w.hwnd == hit.hwnd) { continue; }
        let hw = hit.hwnd as HWND;
        let mut rc: RECT = Default::default();
        unsafe { GetWindowRect(hw, &mut rc) };
        let mut it = Wrapped {
            hwnd: hit.hwnd,
            style: unsafe { GetWindowLongPtrW(hw, GWL_STYLE) },
            ex: unsafe { GetWindowLongPtrW(hw, GWL_EXSTYLE) },
            rect: [rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top],
            owner: unsafe { GetParent(hw) },
            title: hit.title.clone(),
            process: hit.process.clone(),
            class: hit.class.clone(),
            framed: needs_frame(&hit.class),
            frame_box: [0, 0, 0, 0],
        };
        log(c, &format!("捕获 hwnd={} class={} {}x{} {}", hit.hwnd, hit.class,
            rc.right - rc.left, rc.bottom - rc.top, hit.title.chars().take(24).collect::<String>()));
        if let Some(b) = apply(c, &it, topmost) { it.frame_box = b; }
        c.items.push(it);
        show(c, topmost);
        publish(shared, c);
    }

    if !c.items.is_empty() {
        let items = c.items.clone();
        for w in items {
            if let Some(b) = apply(c, &w, topmost) {
                if let Some(it) = c.items.iter_mut().find(|x| x.hwnd == w.hwnd) {
                    it.frame_box = b;
                }
            }
        }
        show(c, topmost);
    } else {
        hide(shared, c);
    }
    publish(shared, c);
}

/// 打开窗口盒（空盒子，用于预先摆位置）
pub fn open(shared: &SharedRef) {
    let (topmost, bounds) = {
        let s = shared.lock().unwrap();
        (s.store.settings.box_topmost, s.store.settings.box_bounds)
    };
    if !ensure(shared, topmost, bounds) { return; }
    let c = ctx();
    c.paused = false;
    PAUSE_REQ.store(false, Ordering::SeqCst);
    show(c, topmost);
    update_title(&mut *c);
}

/// 放行（本轮暂停）：还原所有已捕获的窗口并隐藏窗口盒，直到再次「恢复接管」
pub fn release_all(shared: &SharedRef) {
    if !has_ctx() { return; }
    let c = ctx();
    c.paused = true;
    PAUSE_REQ.store(false, Ordering::SeqCst);
    detach_all(shared, c);
    hide(shared, c);
    publish(shared, c);
}

/// 恢复接管（托盘 / 热键把窗口盒重新打开时调用）
pub fn resume() {
    PAUSE_REQ.store(false, Ordering::SeqCst);
    if has_ctx() { ctx().paused = false; }
}

pub fn info(s: &Shared) -> BoxInfoDto {
    let st = &s.store.settings;
    BoxInfoDto {
        enabled: st.box_enabled,
        paused: s.box_paused,
        topmost: st.box_topmost,
        targets: st.box_targets.clone(),
        dir: st.box_dir.clone(),
        items: s.box_items.clone(),
        input_guard: st.input_guard,
        input_kills: s.input_kills,
    }
}

/// 退出时还原所有窗口
pub fn shutdown(shared: &SharedRef) {
    if !has_ctx() { return; }
    let c = ctx();
    // 先挂起：防止退出过程中 120ms 的 tick 又把刚摘下来的窗口套回去
    c.paused = true;
    PAUSE_REQ.store(false, Ordering::SeqCst);
    detach_all(shared, c);
    save_bounds(shared);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redspider_monitor_is_framed() {
        assert!(needs_frame("RedEagle.Monitor"));
        assert!(needs_frame("redeagle.monitor"));
        assert!(!needs_frame("RedEagle.MonitorPaint"));
        assert!(!needs_frame("Chrome_WidgetWin_1"));
    }
}
