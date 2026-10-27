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
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP};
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

/// 把一张 RGBA 图发上剪贴板：CF_DIB + CF_DIBV5 + "PNG" 三种说法一起写。
///
/// 为什么三种都要：本机跨进程实测（`tools/clip_image_probe.ps1`）——
///  - 只写 CF_DIBV5 时剪贴板上没有 "PNG"，浏览器/聊天软件这类先要 PNG 的程序
///    拿不到无损那份，透明像素会被 GDI 转换里的黑底吃掉；
///  - `arboard::set_image` 会写 PNG + DIBV5，但位图那份是它自己拼的，
///    出错时我们连返回值都读不到。
/// DIB/DIBV5 供 GDI 和老程序，PNG 供现代应用；CF_BITMAP 不用写，
/// 系统会按 DIB 自动转换出来（实测枚举里确实有 Bitmap）。
///
/// 返回「DIB 和 DIBV5 都写上了」；PNG 编不出来或注册不上只少一种说法，不算失败。
pub fn set_clipboard_image(width: usize, height: usize, rgba: &[u8]) -> bool {
    let (Some(dib), Some(dibv5)) = (
        build_dib_bitfields(width, height, rgba),
        build_dibv5(width, height, rgba),
    ) else {
        return false;
    };
    let mut items: Vec<(u32, Vec<u8>)> = vec![(CF_DIB.0 as u32, dib), (CF_DIBV5.0 as u32, dibv5)];
    if let Some(png) = png_bytes(width, height, rgba) {
        if let Some(fmt) = png_format_id() {
            items.push((fmt, png));
        }
    }
    publish_formats(&items)
}

/// 「PNG」这个自定义格式的编号（第一次用时注册，注册不到就没人写 PNG）。
fn png_format_id() -> Option<u32> {
    let id = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    (id != 0).then_some(id as u32)
}

/// RGBA → BGRA（位图那两份说法用的字节序）。
fn bgra_rows(rgba: &[u8]) -> Option<Vec<u8>> {
    if rgba.len() % 4 != 0 {
        return None;
    }
    Some(
        rgba.chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
    )
}

/// 校验尺寸，返回像素字节数。宽或高为 0、RGBA 长度对不上都算这张图不存在。
fn pixel_len(width: usize, height: usize, rgba: &[u8]) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let bytes = width.checked_mul(height)?.checked_mul(4)?;
    (rgba.len() == bytes).then_some(bytes)
}

/// CF_DIB：BITMAPINFOHEADER(40) + BI_BITFIELDS 的三段掩码(12) + BGRA 像素。
/// 高度取负 = 顶向下，行序和存储里的 RGBA 缓冲一致，不用翻转。
pub fn build_dib_bitfields(width: usize, height: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    let bytes = pixel_len(width, height, rgba)?;
    let w = i32::try_from(width).ok()?;
    let h = i32::try_from(height).ok()?;
    let pixels = bgra_rows(rgba)?;
    const HEADER: usize = 40 + 12;
    let mut out = vec![0u8; HEADER + bytes];
    put_u32_at(&mut out, 0, 40);
    put_u32_at(&mut out, 4, w as u32);
    put_u32_at(&mut out, 8, (-h) as u32);
    put_u16_at(&mut out, 12, 1);
    put_u16_at(&mut out, 14, 32);
    put_u32_at(&mut out, 16, 3); // BI_BITFIELDS
    put_u32_at(&mut out, 20, bytes as u32);
    put_u32_at(&mut out, 40, 0x00ff_0000);
    put_u32_at(&mut out, 44, 0x0000_ff00);
    put_u32_at(&mut out, 48, 0x0000_00ff);
    out[HEADER..].copy_from_slice(&pixels);
    Some(out)
}

/// CF_DIBV5：BITMAPV5HEADER(124) + BGRA 像素。多出来的 alpha/colorspace 字段
/// 让 GDI+ 与新版应用知道这是带 alpha 的 sRGB 图。
pub fn build_dibv5(width: usize, height: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    let bytes = pixel_len(width, height, rgba)?;
    let w = i32::try_from(width).ok()?;
    let h = i32::try_from(height).ok()?;
    let pixels = bgra_rows(rgba)?;
    const HEADER: usize = 124;
    let mut out = vec![0u8; HEADER + bytes];
    put_u32_at(&mut out, 0, HEADER as u32);
    put_u32_at(&mut out, 4, w as u32);
    put_u32_at(&mut out, 8, (-h) as u32);
    put_u16_at(&mut out, 12, 1);
    put_u16_at(&mut out, 14, 32);
    put_u32_at(&mut out, 16, 3); // BI_BITFIELDS
    put_u32_at(&mut out, 20, bytes as u32);
    put_u32_at(&mut out, 40, 0x00ff_0000); // red
    put_u32_at(&mut out, 44, 0x0000_ff00); // green
    put_u32_at(&mut out, 48, 0x0000_00ff); // blue
    put_u32_at(&mut out, 52, 0xff00_0000); // alpha
    put_u32_at(&mut out, 56, 0x7352_4742); // LCS_sRGB
    out[HEADER..].copy_from_slice(&pixels);
    Some(out)
}

fn put_u32_at(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u16_at(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

/// RGBA → PNG（走已经在依赖里的 image 编码器）。
fn png_bytes(width: usize, height: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    pixel_len(width, height, rgba)?;
    let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba.to_vec())?;
    let mut cursor = std::io::Cursor::new(Vec::new());
    img.write_to(&mut cursor, image::ImageFormat::Png)
        .ok()
        .map(|_| cursor.into_inner())
}

/// 一次开/关剪贴板，把这批格式逐个写完。
///
/// `SetClipboardData` 成功即把那块全局内存的所有权交给系统，失败才由我们释放。
/// 打开剪贴板会被别的进程短暂占着（浏览器、输入法都干过），占着就重试几次，
/// 别把「用户点了粘贴但什么都没发生」当成正常结果。
fn publish_formats(items: &[(u32, Vec<u8>)]) -> bool {
    let mut opened = false;
    for attempt in 0..5 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
    }
    if !opened {
        return false;
    }
    let wrote = unsafe {
        let mut ok = true;
        // 只在清空成功时才逐个写：清空失败说明这块剪贴板不归我们，
        // 再往上贴只会贴坏别人的内容。
        if EmptyClipboard().is_err() {
            ok = false;
        } else {
            for (fmt, bytes) in items {
                let mem = match GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
                    Ok(m) if !m.is_invalid() => m,
                    _ => {
                        ok = false;
                        continue;
                    }
                };
                let base = GlobalLock(mem) as *mut u8;
                if base.is_null() {
                    let _ = GlobalFree(Some(mem));
                    ok = false;
                    continue;
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), base, bytes.len());
                let _ = GlobalUnlock(mem);
                if SetClipboardData(*fmt, Some(HANDLE(mem.0))).is_err() {
                    let _ = GlobalFree(Some(mem));
                    ok = false;
                }
            }
        }
        let _ = CloseClipboard();
        ok
    };
    wrote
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

    /// 取证探针的图样：红随列递增、绿随行递减、蓝当臂的身份标记，alpha 恒 255。
    /// 一次外部读回同时量三件事 —— 蓝认臂（谁写的）、绿认上下（翻没翻）、红认左右。
    fn probe_pattern(w: usize, h: usize, blue: u8) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                v.extend_from_slice(&[
                    10 + (x as u32 * 30) as u8,
                    200 - (y as u32 * 40) as u8,
                    blue,
                    255,
                ]);
            }
        }
        v
    }

    /// CF_DIB 的头部字段必须按 BITMAPINFOHEADER + BI_BITFIELDS 摆：
    /// 这一段错了，GDI 侧解出来的就是「有格式但没图」。
    #[test]
    fn dib_has_bitfields_header_and_bgra_rows() {
        let rgba = probe_pattern(3, 2, 128);
        let dib = build_dib_bitfields(3, 2, &rgba).expect("3x2 应当建得出 DIB");
        assert_eq!(dib.len(), 40 + 12 + 3 * 2 * 4);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 3);
        // 负高度 = 顶向下：行序跟存储里的 RGBA 缓冲一致，读回侧不用翻。
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), -2);
        assert_eq!(u16::from_le_bytes(dib[12..14].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(dib[16..20].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(dib[20..24].try_into().unwrap()), 24);
        assert_eq!(u32::from_le_bytes(dib[40..44].try_into().unwrap()), 0x00ff_0000);
        assert_eq!(u32::from_le_bytes(dib[44..48].try_into().unwrap()), 0x0000_ff00);
        assert_eq!(u32::from_le_bytes(dib[48..52].try_into().unwrap()), 0x0000_00ff);
        // 第一个像素 RGBA(10,200,128,255) → BGRA(128,200,10,255)
        assert_eq!(&dib[52..56], &[128, 200, 10, 255]);
        // 第二行第一列：绿 200-40=160，证明没翻。
        assert_eq!(&dib[52 + 12..52 + 16], &[128, 160, 10, 255]);
    }

    #[test]
    fn dibv5_carries_alpha_mask_and_srgb_space() {
        let rgba = probe_pattern(3, 2, 128);
        let v5 = build_dibv5(3, 2, &rgba).expect("3x2 应当建得出 DIBV5");
        assert_eq!(v5.len(), 124 + 3 * 2 * 4);
        assert_eq!(u32::from_le_bytes(v5[0..4].try_into().unwrap()), 124);
        assert_eq!(u32::from_le_bytes(v5[52..56].try_into().unwrap()), 0xff00_0000);
        assert_eq!(u32::from_le_bytes(v5[56..60].try_into().unwrap()), 0x7352_4742);
        assert_eq!(&v5[124..128], &[128, 200, 10, 255]);
    }

    /// 尺寸对不上的图（宽或高为 0、RGBA 长度不是 w*h*4）必须整个拒掉，
    /// 而不是发一块「头部说 0 像素」的剪贴板内容出去。
    #[test]
    fn image_publishers_reject_mismatched_buffers() {
        let rgba = probe_pattern(3, 2, 128);
        assert!(build_dib_bitfields(0, 2, &rgba).is_none());
        assert!(build_dibv5(3, 0, &rgba).is_none());
        assert!(build_dib_bitfields(3, 3, &rgba).is_none());
        assert!(build_dibv5(3, 2, &rgba[..20]).is_none());
    }

    /// 剪贴板上那份 PNG 必须能原样解回同一张图：浏览器/聊天软件取的就是这一份。
    #[test]
    fn png_on_the_clipboard_decodes_back_to_the_same_pixels() {
        let rgba = probe_pattern(3, 2, 128);
        let bytes = png_bytes(3, 2, &rgba).expect("3x2 应当编得出 PNG");
        let decoded = image::load_from_memory(&bytes).expect("PNG 应当能解回来");
        assert_eq!((decoded.width(), decoded.height()), (3, 2));
        assert_eq!(decoded.to_rgba8().as_raw(), &rgba[..]);
    }

    /// 真写系统剪贴板的取证探针（默认 `--ignored`，只有 `tools/clip_image_probe.ps1` 跑）。
    ///
    /// 这道门必须跨进程：同进程读回只能证明「我自己记得写过什么」，证明不了
    /// 别的程序打开剪贴板时看到哪些格式。所以这里只写、只打印图样，
    /// 读回交给 PowerShell（另一个进程、真正的消费方）。
    ///
    /// 反方向（snip 读不读得回别人的复制）那枚探针在 `main.rs` 的
    /// `tests::probe_read_image_from_clipboard` —— 它走的是生产里捕获线程用的
    /// 同一句 `cb.get_image()`。
    #[test]
    #[ignore = "会覆写本机系统剪贴板，只在 tools/clip_image_probe.ps1 里按需跑"]
    fn probe_write_image_to_clipboard() {
        let arm = std::env::var("SNIP_PROBE_ARM").unwrap_or_else(|_| "snip".into());
        let (w, h) = (6usize, 4usize);
        let blue = if arm == "arboard" { 64 } else { 128 };
        let rgba = probe_pattern(w, h, blue);
        let wrote = if arm == "arboard" {
            arboard::Clipboard::new()
                .and_then(|mut cb| {
                    cb.set_image(arboard::ImageData {
                        width: w,
                        height: h,
                        bytes: std::borrow::Cow::Borrowed(&rgba),
                    })
                })
                .is_ok()
        } else {
            set_clipboard_image(w, h, &rgba)
        };
        assert!(wrote, "探针没能写入剪贴板（arm={arm}）");
        println!(
            "PROBE arm={arm} size={w}x{h} blue={blue} top_left={:?} bottom_left={:?}",
            &rgba[0..4],
            &rgba[((h - 1) * w) * 4..(h * w) * 4]
        );
    }

    /// 只给 "PNG" 一种格式的复制（浏览器/截图工具那种）——专门喂给捕获方向的门。
    /// 这里故意不写位图：只有剪贴板上没 DIB 可读时，arboard 取 PNG 那条链才真的被走一遍。
    /// 字节走的是生产同一套 `png_bytes` + `publish_formats`，所以这份「只有 PNG」
    /// 和 snip 粘出去的那份 PNG 是同一形状，不用靠别的程序的序列化来当夹具。
    #[test]
    #[ignore = "会覆写本机系统剪贴板，只在 tools/clip_image_probe.ps1 里按需跑"]
    fn probe_write_png_only_to_clipboard() {
        let arm = std::env::var("SNIP_PROBE_ARM").unwrap_or_else(|_| "png-only".into());
        let (w, h) = (6usize, 4usize);
        let blue = 192;
        let rgba = probe_pattern(w, h, blue);
        let png = png_bytes(w, h, &rgba).expect("6x4 应当编得出 PNG");
        let fmt = png_format_id().expect("本机应能注册 PNG 格式");
        let wrote = publish_formats(&[(fmt, png.clone())]);
        assert!(wrote, "探针没能把 PNG 写上剪贴板（arm={arm}）");
        println!(
            "PROBE arm={arm} size={w}x{h} blue={blue} png_bytes={} png_head={:?}",
            png.len(),
            &png[..8]
        );
    }

    /// 占位用的子进程探针：开住剪贴板、抱 `SNIP_HOLD_MS` 毫秒、再关掉。
    ///
    /// 只由 `probe_write_image_under_contention` 当子进程拉起来。占位必须换**进程**：
    /// 实测同一进程里另开一线程 OpenClipboard 抱着不放，主线程照样能开（blocked=false），
    /// 线程之间不互斥，拿它当夹具等于没夹具。
    #[test]
    #[ignore = "会占住本机系统剪贴板，只在取证门里当占位进程跑"]
    fn probe_hold_clipboard() {
        let hold = std::env::var("SNIP_HOLD_MS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(150);
        let sem = std::env::var("SNIP_HOLD_SEM").unwrap_or_default();
        // 两个标记：acq=我开住了（写方该撞进来），rel=我松手了（写方撞晚了）。
        // 只有这两个都读得到，「blocked=false」才说明是系统允许两家同时开，
        // 而不是占位进程压根没跑起来。
        let rel = format!("{sem}.rel");
        // 占用方必须**带窗口句柄**开剪贴板，这才像真的第三方程序（.NET/Chromium 都传自己的隐藏窗口）。
        // 上一版占位进程用 NULL 开，写方也用 NULL 开，两边各自都开成功了（blocked=false、
        // released=false、acq_ms=30 三条一起读出来才看见）：NULL 开的时候系统没有句柄可记，
        // 第二个 NULL 开法照样放行。拿 NULL 当占用夹具，门只会红在夹具自己上。
        use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
        let owner = unsafe { GetDesktopWindow() };
        for _ in 0..40 {
            if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
                if !sem.is_empty() {
                    let _ = std::fs::write(&sem, "held");
                }
                std::thread::sleep(std::time::Duration::from_millis(hold));
                unsafe {
                    let _ = CloseClipboard();
                }
                if !sem.is_empty() {
                    let _ = std::fs::write(&rel, "released");
                }
                println!("HELD ms={hold}");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("占位进程拿不到剪贴板（本机有别的东西长期霸占？）");
    }

    /// 剪贴板被**另一个带窗口的进程**占住 150ms 时，两种写法的下场（同一张 6x4，蓝当身份）。
    ///
    /// 这条是「点了复制但什么都没发生」的现场：Windows 的剪贴板同一时刻只让一个窗口开着，
    /// 输入法、浏览器、常驻的 snip 捕获线程都可能正好占着它。占住的时候：
    /// - arboard 只重试 5 次 × 5ms（约 25ms）就放弃 → 写不进去，用户什么也没得到；
    /// - snip 自己的 `publish_formats` 退避到 300ms（20+40+60+80+100）→ 占用一松手就写上。
    ///
    /// `busy-arboard` 是颗 control：它**必须**写不上，才证明这 150ms 真把剪贴板锁住了、
    /// `busy-native` 的绿不是夹具自己放水。`blocked=` / `released=` / `acq_ms=` 三条一起读才算自证：
    /// 只有「占用方已开住、还没松手、而写方开不动」同时成立，占用才是真的。
    /// `err=` 用来分清「压根没打开」（ClipboardOccupied，旧内容还在）
    /// 和「打开了但写失败」（剪贴板会被清空）。
    #[test]
    #[ignore = "会覆写本机系统剪贴板，只在 tools/clip_image_probe.ps1 里按需跑"]
    fn probe_write_image_under_contention() {
        let arm = std::env::var("SNIP_PROBE_ARM").unwrap_or_else(|_| "busy-native".into());
        let (w, h) = (6usize, 4usize);
        let blue = if arm == "busy-arboard" { 32 } else { 96 };
        let rgba = probe_pattern(w, h, blue);
        let hold_ms = 150u64;
        let sem = std::env::temp_dir().join(format!("snip-hold-sem-{}.flag", std::process::id()));
        let rel = format!("{}.rel", sem.display());
        let log = format!("{}.log", sem.display());
        let _ = std::fs::remove_file(&sem);
        let _ = std::fs::remove_file(&rel);
        let mut holder = std::process::Command::new(std::env::current_exe().expect("应有自身路径"))
            .arg("win32::tests::probe_hold_clipboard")
            .arg("--exact")
            .arg("--ignored")
            .env("SNIP_HOLD_MS", hold_ms.to_string())
            .env("SNIP_HOLD_SEM", &sem)
            .stdout(
                std::process::Stdio::from(std::fs::File::create(&log).expect("占位进程日志该建得出来")),
            )
            .spawn()
            .expect("占位进程应能拉起来");
        // 等占位进程报「我开住了」：它的语义文件一出现就试开，撞进这 150ms 里。
        let t0 = std::time::Instant::now();
        while !sem.exists() && t0.elapsed() < std::time::Duration::from_millis(2000) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let held = sem.exists();
        let acq_ms = t0.elapsed().as_millis();
        assert!(held, "占位进程 2s 内没开住剪贴板，这道门测不出占用（它的输出在 {log}）");
        // 夹具自证：写方现在试着开一次，开不动才算真被占住（开动了立刻关掉）。
        // `released=` 是占位进程那边的松手标记——撞进来时它还没松手，才叫占用真的成立；
        // 上一版只看 blocked，结果两只进程报告「都开成功了」，分不清谁在说谎，所以两份都要读。
        let try_open = unsafe { OpenClipboard(None) };
        let open_err = try_open.as_ref().err().map(|e| e.code().0).unwrap_or(0);
        let released_before = std::path::Path::new(&rel).exists();
        if try_open.is_ok() {
            unsafe {
                let _ = CloseClipboard();
            }
        }
        let blocked = try_open.is_err();
        let outcome = if arm == "busy-arboard" {
            arboard::Clipboard::new()
                .and_then(|mut cb| {
                    cb.set_image(arboard::ImageData {
                        width: w,
                        height: h,
                        bytes: std::borrow::Cow::Borrowed(&rgba),
                    })
                })
                .map(|_| true)
                .map_err(|e| format!("{e:?}"))
        } else {
            Ok(set_clipboard_image(w, h, &rgba))
        };
        let detail = outcome
            .as_ref()
            .err()
            .cloned()
            .unwrap_or_else(|| "none".to_string());
        let wrote = outcome.unwrap_or(false);
        let _ = holder.wait();
        println!(
            "PROBE arm={arm} size={w}x{h} blue={blue} blocked={blocked} open_err={open_err} acq_ms={acq_ms} released={released_before} held_ms={hold_ms} wrote={wrote} err={detail}"
        );
        assert!(
            blocked && !released_before,
            "夹具不成立：别的进程抱着剪贴板（acq_ms={acq_ms} released={released_before}），本进程照样开得动（open_err={open_err}）"
        );
        if arm == "busy-arboard" {
            assert!(
                !wrote,
                "control 失效：占用 {hold_ms}ms 期间 arboard 居然写上了，这道门证明不了占用是真的"
            );
        } else {
            assert!(wrote, "{arm} 在占用松开后仍没能写入剪贴板（err={detail}）");
        }
    }

    /// 把源码按函数头切片：函数名 → 从它的 `fn` 行到下一个 `fn` 行之前的正文。
    /// 不追大括号（够用就行）：「开」和「关」只要写在同一个函数里，必定落在同一段。
    /// 注释行先丢掉——文档注释里提一句 API 名字是很正常的事，
    /// 但门要数的是**调用**，本轮就是被自己写在注释里的那串字面量骗过一次。
    fn fn_bodies(src: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut name = String::new();
        let mut body = String::new();
        for line in src.lines() {
            let t = line.trim_start();
            let is_head = ["fn ", "pub fn ", "unsafe fn ", "pub unsafe fn "]
                .iter()
                .any(|p| t.starts_with(p));
            if is_head {
                if !name.is_empty() {
                    out.push((name.clone(), std::mem::take(&mut body)));
                }
                let sig = t
                    .trim_start_matches("pub ")
                    .trim_start_matches("unsafe ")
                    .trim_start_matches("fn ")
                    .to_string();
                name = sig.split('(').next().unwrap_or("").trim().to_string();
                body = String::new();
            }
            if !name.is_empty() && !t.starts_with("//") {
                body.push_str(line);
                body.push('\n');
            }
        }
        if !name.is_empty() {
            out.push((name, body));
        }
        out
    }

    /// 静态门：哪个函数开了剪贴板，就必须自己关掉，一次都不能漏。
    ///
    /// 漏一次 `CloseClipboard` 的代价不是「这一次没关上」，而是**整台机器的剪贴板从此锁死**：
    /// 打开状态按线程记，别的进程再 `OpenClipboard` 一律 ACCESS_DENIED(5)，而
    /// `GetOpenClipboardWindow` / `GetClipboardOwner` 都回 0（对方是用 NULL 开的，系统不记名字），
    /// 用户32 API 问不出是谁抱着。本机 2026-10-27 就撞上这个现场，取证门只能出
    /// `GATE=BLOCKED`——把常驻 snip、遗留的自动化 Edge、卡死的系统设置、不回应的
    /// MCHOSE Watcher 四个进程都杀了也不松。这种账不能靠人眼 review，所以要会 FAIL。
    /// 数量那一条是棘轮：真加/删一处开剪贴板的地方，要回这里把期望值连同文档一起改。
    #[test]
    fn clipboard_opens_are_always_closed() {
        // 标记串要拼出来，不能直接写字面量：这个函数自己的正文里只要出现
        // 「OpenClipboard(」这串字符（包括它自己那句 contains 判断），就会被扫成一处调用——
        // 本轮第一版就这么数出 6 处，多出来的那一处是门自己在数自己。
        let open = ["OpenClipboard", "("].concat();
        let close = ["CloseClipboard", "("].concat();
        let mut opened = 0usize;
        for (name, body) in fn_bodies(include_str!("../src/win32.rs")) {
            if body.contains(open.as_str()) {
                opened += 1;
                assert!(
                    body.contains(close.as_str()),
                    "{name} 开了剪贴板却没关：会把整机剪贴板锁死"
                );
            }
        }
        assert_eq!(opened, 5, "扫到的「开剪贴板」函数数量变了（现在 {opened} 处），这道门得重看");
    }
}
