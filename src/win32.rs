//! Win32 侧的三件事：认前台程序、认光标所在显示器、读写剪贴板的非文本格式。
//!
//! 这些能力都是为 Ditto 的功能项服务的（按应用忽略名单、面板跟随光标、
//! 记录复制的文件列表、打字式粘贴）。每个函数都必须「拿不到就当没这条」，
//! 不能因为一次 API 失败让捕获线程或粘贴链路整条断掉。

use std::cell::RefCell;

use windows::core::{w, BOOL, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GlobalFree, HLOCAL, HANDLE, HMODULE, HWND, LPARAM, LocalFree, POINT, RECT,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, SetActiveWindow, SetFocus, INPUT, INPUT_0,
    INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_RETURN, MAPVK_VK_TO_VSC,
};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, FindWindowW, GetCursorPos, GetForegroundWindow, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, SetForegroundWindow,
};

/// 注入事件用的标记，便于在 Event Tracing 里和真实键盘输入区分开。
const TAG: usize = 0x_534E_4950; // "SNIP"

/// 前台窗口的「进程可执行文件名 + 窗口标题」，全部小写，供忽略名单比对。
pub struct Foreground {
    pub process: String,
    pub title: String,
}

pub fn foreground_info() -> Foreground {
    let mut f = Foreground {
        process: String::new(),
        title: String::new(),
    };
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return f;
    }
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != 0 {
        if let Some(name) = process_name(pid) {
            f.process = name.to_lowercase();
        }
    }
    if let Some(title) = window_title(hwnd) {
        f.title = title.to_lowercase();
    }
    f
}

/// 进程文件名（不含路径）。
///
/// 拿不到很常见（目标进程权限更高、已退出），此时返回空串，让「按应用忽略」
/// 退化成只按窗口标题判断，而不是把这条复制整条丢掉。
fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let name = query_image_name(handle);
        let _ = CloseHandle(handle);
        name
    }
}

fn query_image_name(handle: HANDLE) -> Option<String> {
    // 路径上限用 1024 个 UTF-16 单元：UNC + 深目录也够，且栈上分配无所谓。
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    let res = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0), // PROCESS_NAME_WIN32
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    };
    match res {
        Ok(()) => {
            let full = String::from_utf16_lossy(&buf[..size as usize]);
            Some(
                full.rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(full.as_str())
                    .to_string(),
            )
        }
        Err(_) => None,
    }
}

fn window_title(hwnd: HWND) -> Option<String> {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let written = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if written <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..written as usize]))
}

/// Ctrl 当前是否按下。
///
/// Slint 1.18 的 `TouchArea` 不暴露修饰键，所以「Ctrl+单击加入粘贴序列」
/// 只能在回调里现问系统键盘状态。读的是全局状态，不需要窗口焦点。
pub fn ctrl_down() -> bool {
    // GetAsyncKeyState 的高位表示「此刻按下」；低级钩子可能把它置为 0x0001，
    // 所以只看 0x8000。
    unsafe { (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16) & 0x8000 != 0 }
}

/// 把标题为 `title` 的本进程顶层窗口强行带到前台并拿走键盘焦点。
///
/// 为什么必须主动抢：winit 的 `set_visible` 只调 `ShowWindow(SW_SHOW)`，而
/// Windows 的前台锁会拒绝后台进程的激活请求——用户在别的程序里按热键呼出
/// 面板时，窗口出现了、焦点却还留在原程序。后果是双重的：搜索框打不了字，
/// 而且「先确认拿到过焦点、再监听失焦」的 watchdog 永远停在第一阶段，
/// 「失焦自动收起」整个失效（Ditto/CopyQ 都自己写这段，不是白加的）。
///
/// 抢法是三步经典组合：
///   1. `AttachThreadInput` 挂到当前前台线程的输入队列——同一队列才有
///      激活资格，这是裸 `SetForegroundWindow` 被前台锁拒绝时的主要解法；
///   2. `SetForegroundWindow` + `SetFocus` + `SetActiveWindow`；
///   3. 还不行就塞一对 Alt 按下/抬起再试（winit `focus_window()` 的同款
///      hack：让系统误以为刚发生过用户输入，从而放行激活）。
///
/// 必须在主窗口所在线程（Slint 事件循环线程）调用：`SetFocus` 只作用于
/// 调用线程自己的消息队列。返回是否最终成为前台；失败不致命，watchdog
/// 有超时兜底。已在前台时直接返回 true，调用方不用先判。
pub fn activate_own_window(title: &str) -> bool {
    let Some(hwnd) = own_top_window(title) else {
        return false;
    };
    unsafe {
        if GetForegroundWindow() == hwnd {
            return true;
        }
        let this_thread = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        let fg_thread = if fg.is_invalid() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let attached = fg_thread != 0
            && fg_thread != this_thread
            && AttachThreadInput(this_thread, fg_thread, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = SetActiveWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(this_thread, fg_thread, false);
        }
        if GetForegroundWindow() == hwnd {
            return true;
        }
        // Alt 键 hack 兜底。dwExtraInfo 带 TAG，事件追踪里能和真按键区分开。
        let alt_sc = MapVirtualKeyW(VK_MENU.0 as u32, MAPVK_VK_TO_VSC);
        let mk = |up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_MENU,
                    wScan: alt_sc as u16,
                    dwFlags: if up {
                        KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
                    } else {
                        KEYEVENTF_EXTENDEDKEY
                    },
                    time: 0,
                    dwExtraInfo: TAG,
                },
            },
        };
        let events = [mk(false), mk(true)];
        let _ = SendInput(&events, std::mem::size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(hwnd);
        GetForegroundWindow() == hwnd
    }
}

/// 按标题找本进程的顶层窗口句柄。
///
/// 标题是唯一锚点（AppWindow 的 `title` 固定为 "snip"，别改成动态文案）。
/// `FindWindowW` 只保证「Z 序最高的同名窗口」，撞了别的进程的同名窗口时
/// 校验 pid 会失败，退回枚举本线程的窗口逐个比对。
fn own_top_window(title: &str) -> Option<HWND> {
    let mut wide: Vec<u16> = title.encode_utf16().collect();
    wide.push(0);
    if let Ok(h) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())) } {
        if window_is_ours(h) {
            return Some(h);
        }
    }
    ENUM_CTX.with(|ctx| {
        let mut ctx = ctx.borrow_mut();
        ctx.0.clear();
        ctx.0.push_str(title);
        ctx.1 = None;
    });
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(enum_probe), LPARAM(0));
    }
    ENUM_CTX.with(|ctx| ctx.borrow().1)
}

thread_local! {
    /// `EnumThreadWindows` 的回调是裸函数指针，参数只塞得下 LPARAM，所以
    /// 查找目标（标题）和命中结果都经 thread_local 承接。回调是同步调用、
    /// 必在设置这些值的同一线程上跑，不存在竞争。
    static ENUM_CTX: RefCell<(String, Option<HWND>)> = const { RefCell::new((String::new(), None)) };
}

extern "system" fn enum_probe(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    ENUM_CTX.with(|ctx| {
        let mut ctx = ctx.borrow_mut();
        if ctx.1.is_some() {
            return BOOL(0); // 已命中，停止枚举
        }
        if window_is_ours(hwnd) && window_title(hwnd).is_some_and(|t| t == ctx.0) {
            ctx.1 = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    })
}

fn window_is_ours(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid == std::process::id()
}

/// 光标物理坐标。
pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT { x: 0, y: 0 };
    match unsafe { GetCursorPos(&mut pt) } {
        Ok(()) => Some((pt.x, pt.y)),
        Err(_) => None,
    }
}

/// 光标所在显示器的可用区（物理像素，(left, top, right, bottom)）。
pub fn cursor_monitor_work_area() -> Option<(i32, i32, i32, i32)> {
    let (x, y) = cursor_pos()?;
    let pt = POINT { x, y };
    let mon: HMONITOR = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetMonitorInfoW(mon, &mut info) };
    if !ok.as_bool() {
        return None;
    }
    let r: RECT = info.rcWork;
    Some((r.left, r.top, r.right, r.bottom))
}

/// 把面板左上角夹进显示器可用区。Ditto 的「Ensure entire window is visible」。
///
/// 纯函数（只算数，不碰 Win32），所以能单测。
pub fn clamp_into_area(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    area: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (left, top, right, bottom) = area;
    let aw = (right - left).max(0);
    let ah = (bottom - top).max(0);
    // 面板比屏幕还大时优先保证左上角可见，不要把它推出屏幕外。
    let nx = if w >= aw {
        left
    } else {
        x.min(right - w).max(left)
    };
    let ny = if h >= ah {
        top
    } else {
        y.min(bottom - h).max(top)
    };
    (nx, ny)
}

/// 剪贴板里的文件列表（CF_HDROP）—— 对应 Ditto 对「复制文件」的记录。
pub fn clipboard_files() -> Option<Vec<String>> {
    let fmt = CF_HDROP.0 as u32;
    unsafe {
        // 打开失败通常是我们自己正在写剪贴板，直接放弃这一轮。
        if OpenClipboard(None).is_err() {
            return None;
        }
        let out = if IsClipboardFormatAvailable(fmt).is_ok() {
            read_hdrop(fmt)
        } else {
            None
        };
        let _ = CloseClipboard();
        out
    }
}

/// 调用方必须已持有剪贴板打开状态。
unsafe fn read_hdrop(fmt: u32) -> Option<Vec<String>> {
    let handle = GetClipboardData(fmt).ok()?;
    let drop = HDROP(handle.0);
    let count = DragQueryFileW(drop, u32::MAX, None) as usize;
    if count == 0 {
        return None;
    }
    let mut files = Vec::with_capacity(count.min(64));
    for i in 0..count.min(64) {
        let mut buf = [0u16; 1024];
        let n = DragQueryFileW(drop, i as u32, Some(&mut buf)) as usize;
        if n > 0 {
            files.push(String::from_utf16_lossy(&buf[..n]));
        }
    }
    if files.is_empty() {
        None
    } else {
        Some(files)
    }
}

/// 把文件列表写回剪贴板（CF_HDROP）—— 让「复制过的文件」能像资源管理器里
/// Ctrl+C 那样直接粘进目标目录，而不是粘成一串路径文本。
///
/// 内存块必须用 GMEM_MOVEABLE 分配，且在 `SetClipboardData` 成功后**不能**
/// 再 GlobalFree：所有权归剪贴板管理器，由它在下次 EmptyClipboard 时释放。
/// 只有失败路径上（没交到 clipboard 手上）才由我们回收。
pub fn set_clipboard_files(paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }

    // DROPFILES 头 + 双 null 结尾的 UTF-16 路径串。
    let mut units: Vec<u16> = Vec::new();
    for p in paths {
        if p.encode_utf16().any(|u| u == 0) {
            return false; // 路径里不可能有 NUL，出现即说明上游数据坏了
        }
        units.extend(p.encode_utf16());
        units.push(0);
    }
    units.push(0);

    let header = std::mem::size_of::<DROPFILES>();
    let body = units.len() * std::mem::size_of::<u16>();
    let mem = match unsafe { GlobalAlloc(GMEM_MOVEABLE, header + body) } {
        Ok(m) => m,
        Err(_) => return false,
    };
    if mem.is_invalid() {
        return false;
    }

    let base = unsafe { GlobalLock(mem) } as *mut u8;
    if base.is_null() {
        unsafe {
            let _ = GlobalFree(Some(mem));
        }
        return false;
    }
    unsafe {
        let df = DROPFILES {
            pFiles: header as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        std::ptr::write_unaligned(base as *mut DROPFILES, df);
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, base.add(header), body);
        let _ = GlobalUnlock(mem);
    }

    let ok = unsafe {
        if OpenClipboard(None).is_err() {
            false
        } else {
            let wrote = EmptyClipboard().is_ok()
                && SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(mem.0))).is_ok();
            let _ = CloseClipboard();
            wrote
        }
    };
    if !ok {
        unsafe {
            let _ = GlobalFree(Some(mem));
        }
    }
    ok
}

/// 逐字打字式粘贴：把内容当 Unicode 按键注入，绕过「禁止粘贴」的窗口。
///
/// 每批 64 个事件（一个字符 = 按下 + 抬起），代理/沙箱类窗口对单次
/// SendInput 的事件数有限制，攒一大批会被整批丢掉。
pub fn send_text(text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    for chunk in units.chunks(32) {
        let mut events: Vec<INPUT> = Vec::with_capacity(chunk.len() * 2);
        for &u in chunk {
            let mk = |up: bool| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: u,
                        dwFlags: if up {
                            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                        } else {
                            KEYEVENTF_UNICODE
                        },
                        time: 0,
                        dwExtraInfo: TAG,
                    },
                },
            };
            events.push(mk(false));
            events.push(mk(true));
        }
        unsafe {
            let _ = SendInput(&events, std::mem::size_of::<INPUT>() as i32);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// 粘贴后补一次回车（Ditto 的 send Enter，常见于命令行 / 搜索框）。
pub fn send_enter() {
    let mk = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_RETURN,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: TAG,
            },
        },
    };
    let events = [mk(false), mk(true)];
    unsafe {
        let _ = SendInput(&events, std::mem::size_of::<INPUT>() as i32);
    }
}

/// URL 里除 unreserved 字符外一律百分号编码。条目内容是不可信字符串，
/// 直接拼进 URL 会被 `&` `#` 改写成别的查询。
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{b:02X}"));
            }
        }
    }
    out
}

/// GUI 子系统程序被命令行调用时接上父控制台，让 `snip count` 这类只读命令的输出能看见。
///
/// release 编成 `windows_subsystem = "windows"`，进程启动时不带控制台句柄；不 attach 的话
/// stdout 是无效的，`writeln!` 只会静默失败。必须在第一次碰 stdout 之前调用。
/// 已经在控制台里（debug 构建）或没有父控制台时返回失败——忽略即可，不影响后续动作。
pub fn attach_parent_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// 剪贴板内容是否挂了「别让剪贴板管理器读我」的私有格式。
///
/// Chrome/Edge/1Password 这类程序复制口令时会注册一个叫
/// `Clipboard Viewer Ignore` 的格式（Ditto 和 CopyQ 都按这个约定跳过）。
/// 只问格式在不在，不碰剪贴板内容，所以不需要 OpenClipboard。
pub fn clipboard_marked_private() -> bool {
    let fmt = unsafe { RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")) };
    fmt != 0 && unsafe { IsClipboardFormatAvailable(fmt).is_ok() }
}

/// 原生弹出菜单（托盘右键那一份）的深浅。
///
/// 托盘菜单不是 Slint 画的：Slint 的 SystemTrayIcon 走 winit 后端交给 muda，
/// muda 直接调 `TrackPopupMenu`，所以它的底色只认**进程**在 uxtheme 里的深浅模式，
/// `apply_theme_all` 灌的那些颜色变量对它无效。`SetPreferredAppMode`（序数 135）
/// 和 `FlushMenuThemes`（136）都是未公开的，没有导出名，只能按序数取地址。
/// 取不到（系统太老或 uxtheme 改了）就当没这条，菜单保持系统默认外观。
/// 返回值只表示「这次真的改了」，供调用方在日志里交代。
pub fn set_native_menus_dark(dark: bool) -> bool {
    // 0=跟随系统 1=强制浅色 2=强制深色。这里永远显式钉死，不跟随系统：
    // 用户选的是 snip 里的主题，不是 Windows 的深浅开关。
    const FORCE_LIGHT: i32 = 1;
    const FORCE_DARK: i32 = 2;

    type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemes = unsafe extern "system" fn();

    let Ok(uxtheme) = (unsafe { LoadLibraryW(w!("uxtheme.dll")) }) else {
        return false;
    };
    let Some(set_app_mode) = (unsafe { ordinal::<SetPreferredAppMode>(uxtheme, 135) }) else {
        return false;
    };
    unsafe {
        // 这个未公开函数在 1809 上的返回值不可信（有观察报到的是垃圾），
        // 所以只当成「调到了」的信号，不因它决定要不要刷菜单。
        let _ = set_app_mode(if dark { FORCE_DARK } else { FORCE_LIGHT });
        // 已经建好的 HMENU 带着旧的绘制缓存，不刷这一次要等下次进程启动才变。
        if let Some(flush) = ordinal::<FlushMenuThemes>(uxtheme, 136) {
            flush();
        }
    }
    true
}

/// 按导出序号取函数指针（未公开 API 只有 `MAKEINTRESOURCE` 这一种取法）。
///
/// # Safety
/// `T` 必须是该序号真实的调用约定与签名。
unsafe fn ordinal<T: Copy>(module: HMODULE, number: usize) -> Option<T> {
    // 高位字为 0 的 LPCSTR 被系统当作序号而不是字符串指针。
    let address = unsafe { GetProcAddress(module, PCSTR(number as *const u8)) }
        .map(|f| f as usize)?;
    Some(unsafe { std::mem::transmute_copy(&address) })
}

/// DPAPI 静态加密（当前用户范围，零新依赖）。
///
/// 加一个魔数头，是为了让 `load()` 能一眼分辨「加密的历史」和「升级前留下的
/// 明文 history.json」——不能靠解析失败来猜。
const ENC_MAGIC: &[u8] = b"SNIPENC1";

/// 这份字节是不是 snip 写出的密文。
pub fn is_encrypted(data: &[u8]) -> bool {
    data.starts_with(ENC_MAGIC)
}

pub fn protect_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let blob = crypt_blob(data);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &blob,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok.is_err() {
        return None;
    }
    let mut v = ENC_MAGIC.to_vec();
    v.extend_from_slice(&take_blob(&out));
    Some(v)
}

pub fn unprotect_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let payload = data.strip_prefix(ENC_MAGIC)?;
    let blob = crypt_blob(payload);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok.is_err() {
        return None;
    }
    Some(take_blob(&out))
}

fn crypt_blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    // CryptProtectData 要求可读入参；这里不修改它，转 mut 只是为了填结构体。
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    }
}

/// 复制 DPAPI 的输出并立刻 `LocalFree`（它用 LocalAlloc 分配）。
/// 返回值拿走所有权，调用方不需要再操心释放。
fn take_blob(blob: &CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if blob.pbData.is_null() {
        return Vec::new();
    }
    let v = unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(blob.pbData as *mut core::ffi::c_void)));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_the_panel_fully_inside_the_monitor() {
        let area = (0, 0, 1920, 1080);
        assert_eq!(clamp_into_area(1900, 1060, 480, 360, area), (1440, 720));
        assert_eq!(clamp_into_area(-40, -30, 480, 360, area), (0, 0));
        // 正常位置不动
        assert_eq!(clamp_into_area(300, 200, 480, 360, area), (300, 200));
    }

    #[test]
    fn clamp_handles_negative_monitor_origin_and_oversized_panel() {
        // 副屏在主屏左侧：坐标是负的
        let area = (-1920, 0, -100, 1080);
        assert_eq!(clamp_into_area(-120, 50, 480, 360, area), (-580, 50));
        // 面板比可用区还大：钉在左上角，而不是推出边界
        assert_eq!(clamp_into_area(-1900, 900, 4000, 4000, area), (-1920, 0));
    }

    #[test]
    fn url_encoding_blocks_query_injection() {
        assert_eq!(url_encode("a b&c=1#d"), "a%20b%26c%3D1%23d");
        assert_eq!(url_encode("ok-1.0~_"), "ok-1.0~_");
        // 非 ASCII 走 UTF-8 百分号转义
        assert_eq!(url_encode("中"), "%E4%B8%AD");
    }

    #[test]
    fn foreground_probe_does_not_panic_without_a_desktop() {
        // 无头/服务会话里 GetForegroundWindow 可能是空句柄：只要求不 panic。
        let f = foreground_info();
        let _ = f.process.len() + f.title.len();
        assert!(cursor_pos().is_some() || cursor_pos().is_none());
    }

    #[test]
    fn file_clipboard_write_rejects_empty_list() {
        // 空列表必须在碰 GlobalAlloc 之前就返回，否则会把剪贴板清空。
        // （真写剪贴板要占用户的前台资源，不适合放进自动化测试。）
        assert!(!set_clipboard_files(&[]));
    }

    #[test]
    fn dpapi_roundtrip_preserves_bytes_and_flags_ciphertext() {
        let mut plain = "the quick brown fox — 中文".as_bytes().to_vec();
        plain.extend_from_slice(&[0x00, 0x01, 0xfe]);
        let enc = protect_bytes(&plain).expect("DPAPI 加密应成功");
        assert!(is_encrypted(&enc), "输出必须带魔数头");
        assert_ne!(&enc[ENC_MAGIC.len()..], &plain[..]);
        let back = unprotect_bytes(&enc).expect("DPAPI 解密应成功");
        assert_eq!(back, plain);
    }

    #[test]
    fn dpapi_rejects_plaintext_without_magic() {
        assert!(!is_encrypted(b"[{\"id\":1}]"));
        assert!(unprotect_bytes(b"[{\"id\":1}]").is_none(), "没魔数头不该当密文解");
        // 有魔数头但后面被截断：解密失败要返回 None，而不是 panic。
        assert!(unprotect_bytes(b"SNIPENC1").is_none());
    }

    #[test]
    fn uxtheme_menu_dark_ordinals_exist_on_this_machine() {
        // 托盘菜单的深浅全靠这两个未公开序数；没了它们这条功能就静默失效，
        // 所以在这里把「本机到底有没有」钉成一条会 FAIL 的断言，而不是靠肉眼看菜单。
        let h = unsafe { LoadLibraryW(w!("uxtheme.dll")) }.expect("uxtheme.dll 应能加载");
        type AppMode = unsafe extern "system" fn(i32) -> i32;
        type Flush = unsafe extern "system" fn();
        assert!(
            unsafe { ordinal::<AppMode>(h, 135) }.is_some(),
            "uxtheme 序数 135 (SetPreferredAppMode) 缺失"
        );
        assert!(
            unsafe { ordinal::<Flush>(h, 136) }.is_some(),
            "uxtheme 序数 136 (FlushMenuThemes) 缺失"
        );
        assert!(set_native_menus_dark(true), "强制深色应成功");
        assert!(set_native_menus_dark(false), "强制浅色应成功");
    }
}
