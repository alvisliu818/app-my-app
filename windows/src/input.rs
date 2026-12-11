//! 键鼠守卫：红蜘蛛「锁定键鼠」时，把它的全局键鼠钩子拆掉。
//!
//! 原理（本机实测）：红蜘蛛的 `redhooks.dll` 用 `SetWindowsHookExW` 装全局低级键鼠钩子，
//! 钩子函数跑在它 `CreateThread` 出来的**专用线程**上；该线程的起始地址落在 `redhooks.dll`
//! 模块范围内。把这个线程结束掉：
//!   * 系统随之销毁该线程安装的所有钩子 —— 键盘/鼠标立刻恢复（实测恢复时间 < 一个轮询周期）；
//!   * 广播画面、网络收发都在别的线程上，照常刷新；
//!   * 线程不存在时（没锁）什么都不做，平时零打扰。
//!
//! 判据因此很干净：目标进程里出现「起始地址 ∈ redhooks.dll」的线程 = 正在锁键鼠。

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::engine::SharedRef;
use crate::ffi::*;

/// 两次拆钩子的最小间隔：红蜘蛛可能马上重装，太频繁会互相抢
const COOLDOWN_MS: u64 = 800;

static LAST_KILL: AtomicU64 = AtomicU64::new(0);

/// 系统线程每 300ms 调一次
pub fn tick(shared: &SharedRef) {
    let (on, names, dir) = {
        let s = shared.lock().unwrap();
        (s.store.settings.input_guard, s.store.settings.box_targets.clone(), s.store.settings.box_dir.clone())
    };
    if !on { return; }
    let now = unsafe { GetTickCount64() };
    if now.saturating_sub(LAST_KILL.load(Ordering::Relaxed)) < COOLDOWN_MS { return; }

    for (pid, exe) in processes(&names, &dir) {
        let Some((base, size)) = hook_module(pid) else { continue };
        for tid in threads(pid) {
            let Some(sa) = start_address(tid) else { continue };
            if sa < base || sa >= base.saturating_add(size) { continue; }
            if !kill_thread(tid) { continue; }
            LAST_KILL.store(now, Ordering::Relaxed);
            let mut s = shared.lock().unwrap();
            s.input_kills += 1;
            let n = s.input_kills;
            if n == 1 || n % 20 == 0 {
                s.log(&format!("键鼠守卫：拆掉 {} 的键鼠钩子（线程 {}，累计 {} 次）", exe, tid, n));
            }
            drop(s);
            // 钩子常顺手锁鼠标，解掉
            unsafe { ClipCursor(std::ptr::null()); }
            return; // 一轮只处理一个，下一轮再看有没有重装
        }
    }
}

/// 目标进程（按进程名 / 安装目录匹配，和窗口盒同一套名单）
fn processes(names: &str, dir: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == -1 { return out; }
        let mut pe: PROCESSENTRY32W = Default::default();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let exe = from_wide(&pe.szExeFile);
                let pid = pe.th32ProcessID;
                if pid != 0 && pid != GetCurrentProcessId() && name_hit(names, dir, &exe, pid) {
                    out.push((pid, exe));
                }
                if Process32NextW(snap, &mut pe) == 0 { break; }
            }
        }
        CloseHandle(snap);
    }
    out
}

fn name_hit(names: &str, dir: &str, exe: &str, pid: u32) -> bool {
    let want: Vec<&str> = names.split(|c| c == ',' || c == ';' || c == '|').collect();
    let e = crate::boxwin::norm_name(exe);
    for n in want {
        let n = crate::boxwin::norm_name(n);
        if !n.is_empty() && e == n { return true; }
    }
    if !dir.is_empty() {
        let (_, full) = crate::win::process_path(pid);
        let d = dir.trim().trim_matches('"').trim_end_matches('\\').to_ascii_lowercase();
        if !d.is_empty() && !full.is_empty() && full.to_ascii_lowercase().starts_with(&d) { return true; }
    }
    false
}

/// 进程里 redhooks.dll 的 [起始, 结束) 地址范围
fn hook_module(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap == -1 { return None; }
        let mut me: MODULEENTRY32W = Default::default();
        me.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut found = None;
        if Module32FirstW(snap, &mut me) != 0 {
            loop {
                let name = from_wide(&me.szModule).to_ascii_lowercase();
                if name == "redhooks.dll" {
                    found = Some((me.modBaseAddr as u64, me.modBaseSize as u64));
                    break;
                }
                if Module32NextW(snap, &mut me) == 0 { break; }
            }
        }
        CloseHandle(snap);
        found
    }
}

fn threads(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == -1 { return out; }
        let mut te: THREADENTRY32 = Default::default();
        te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        if Thread32First(snap, &mut te) != 0 {
            loop {
                if te.th32OwnerProcessID == pid { out.push(te.th32ThreadID); }
                if Thread32Next(snap, &mut te) == 0 { break; }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// 线程起始地址（32 位目标返回 32 位地址；拿不到返回 None）
fn start_address(tid: u32) -> Option<u64> {
    unsafe {
        let h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION | THREAD_QUERY_INFORMATION, 0, tid);
        if h == 0 { return None; }
        let mut addr: u64 = 0;
        let st = NtQueryInformationThread(h, THREAD_QUERY_WIN32_START_ADDRESS,
            &mut addr as *mut u64 as *mut c_void, 8, std::ptr::null_mut());
        CloseHandle(h);
        if st != 0 { None } else { Some(addr) }
    }
}

fn kill_thread(tid: u32) -> bool {
    unsafe {
        let h = OpenThread(THREAD_TERMINATE, 0, tid);
        if h == 0 { return false; }
        let ok = TerminateThread(h, 0) != 0;
        CloseHandle(h);
        ok
    }
}
