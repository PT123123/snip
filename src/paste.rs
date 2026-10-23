//! Win32 侧的「粘贴投递」：把焦点还给用户原来所在的窗口，并按设置把内容送进去。
//!
//! 剪贴板管理器只写剪贴板是不够的——用户真正要的是**内容出现在光标处**。
//! 完整链路：记录唤出前的前台窗口 → 写剪贴板 → 隐藏自己 → 把前台窗口
//! 抢回来 → 按 `PasteMode` 投递。
//!
//! 用 SendInput 而不是 keybd_event：前者能过 UIPI 完整性级别校验（以自己的
//! 权限向别的进程注入按键），在管理员窗口为目标时也能工作。
//!
//! 注意「呼出时把焦点抢到自己窗口」不在这里做，归 `win32::activate_own_window`，
//! 由 `show()` 每次显式调用。它和「失焦自动隐藏」不再互斥：watchdog 是
//! 「先确认拿到过焦点、再监听失焦」的两段式，抢焦点恰好是让第一段能通过
//! 的前提（0.1.2 之前互斥是因为旧 watchdog 没有第一段）。
//!
//! 内容本身（写剪贴板、特殊粘贴变换、多选序列拼接）都由 main.rs 组好再交进来，
//! 这个模块只管「焦点归还 + 按键投递」，所以每个投递模式都能在单测里构造，
//! 不需要真窗口。

use std::sync::Mutex;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_C,
    VK_CONTROL, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsWindow, SetForegroundWindow,
};

use crate::win32;

/// 唤出主窗口**之前**的前台窗口句柄。
///
/// 存`isize` 而不是 `HWND`：后者是 `*mut c_void` 的 newtype，没实现 `Send`，
/// 放进 `static` 会因`Sync` 不满足而编译失败。句柄本来就是整数，转换是无损的。
static PREV_FG: Mutex<Option<isize>> = Mutex::new(None);

/// 投递方式，对应 Ditto 的三个开关组合：
/// `load clipboard only` / `SendKeys` / 普通 Ctrl+V。
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PasteMode {
    /// 只写剪贴板，不模拟任何按键（Ditto「load clipboard only」）。
    ClipboardOnly,
    /// 模拟 Ctrl+V。
    Keys,
    /// 把内容当 Unicode 按键逐字打出去（Ditto 的 SendKeys 送文本）：
    /// 用于粘贴被禁用、或只吃键盘输入的窗口（某些终端/远程桌面）。
    TypeText(String),
}

/// 一次投递的完整计划。`Default` 与 snip 0.1.x 的行为一致。
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PastePlan {
    pub mode: PasteMode,
    /// 交还焦点后到发键之间的等待：SetForegroundWindow 只是异步请求，
    /// 目标窗口真正拿到焦点要等它自己处理完 WM_ACTIVATE。太早发按键，
    /// Ctrl+V 会掉进我们自己的窗口里。
    pub delay_ms: u32,
    /// 粘贴后补一次回车（Ditto 的 send Enter）。
    pub enter_after: bool,
}

impl Default for PastePlan {
    fn default() -> Self {
        PastePlan {
            mode: PasteMode::Keys,
            delay_ms: 60,
            enter_after: false,
        }
    }
}

/// 记下当前前台窗口。每次显示主窗口前调用。
///
/// 必须在 `show()` **之前**调：一旦我们自己的窗口成为前台，
/// `GetForegroundWindow` 就只会返回我们自己，先show 就永远记错了。
pub fn remember_foreground() {
    let fg = unsafe { GetForegroundWindow() };
    if let Ok(mut slot) = PREV_FG.lock() {
        *slot = if fg.is_invalid() { None } else { Some(fg.0 as isize) };
    }
}

/// 「当前前台窗口是否属于本进程」—— 用来判断主窗口是否已失焦。
///
/// Slint 的 `Window` 没有暴露焦点变化信号（`active-changed` 不存在），
/// 所以改成在 Rust 侧轮询。比的是**进程归属**而不是具体句柄：右键菜单的
/// PopupWindow 也属于本进程，菜单弹出时主窗口失焦但这里仍为 true，
/// 于是 watchdog 不会把菜单误关掉。
pub fn foreground_is_ours() -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(fg, Some(&mut pid));
    }
    pid == std::process::id()
}

/// 「当前前台窗口是否就是 show() 之前那个窗口」。
///
/// watchdog 阶段一超时（焦点始终没抢进来，比如前台是提权窗口）才用它豁免：
/// 焦点还停在呼出前的原程序上说明用户还没点过任何地方，不能收；点去了
/// 别的程序才算失焦。拿到过焦点的正常路径绝不能用这个豁免——用户点回
/// 原程序也是失焦，必须收。
pub fn foreground_is_previous() -> bool {
    let raw = match PREV_FG.lock() {
        Ok(slot) => *slot,
        Err(_) => return false,
    };
    let Some(raw) = raw else { return false };
    let fg = unsafe { GetForegroundWindow() };
    !fg.is_invalid() && fg.0 as isize == raw
}

/// 按计划在用户原来的窗口里投递内容。应在 `hide()` 之后调用。
///
/// 没有有效历史窗口（首次运行、或原窗口已关闭）时直接返回：剪贴板里已经是
/// 选中的内容，用户自己 Ctrl+V 仍然有效。
pub fn deliver(plan: &PastePlan) {
    let raw = match PREV_FG.lock() {
        Ok(slot) => *slot,
        Err(_) => None,
    };
    let Some(raw) = raw else { return };

    let prev = HWND(raw as *mut std::ffi::c_void);
    if !unsafe { IsWindow(Some(prev)) }.as_bool() {
        return;
    }

    unsafe {
        let _ = SetForegroundWindow(prev);
    }

    // 只写剪贴板这条分支不需要发键，但焦点仍然归还，行为才对得上「回到原窗口」。
    if matches!(plan.mode, PasteMode::ClipboardOnly) {
        return;
    }

    std::thread::sleep(std::time::Duration::from_millis(plan.delay_ms.max(1) as u64));
    match &plan.mode {
        PasteMode::Keys => send_ctrl(VK_V),
        PasteMode::TypeText(text) => win32::send_text(text),
        PasteMode::ClipboardOnly => {}
    }
    if plan.enter_after {
        // 回车要在目标窗口把粘贴结果消化完之后，否则某些表单会把回车吞掉。
        std::thread::sleep(std::time::Duration::from_millis(20));
        win32::send_enter();
    }
}

/// 用 SendInput 发一次 Ctrl+<key>（按下 → 抬起）。
///
/// 事件一次性注入：分两次调用会让 Ctrl 和字母键之间出现可观察的间隙，
/// 某些应用（终端、远程桌面客户端）会因此丢键。
fn send_ctrl(key: VIRTUAL_KEY) {
    const TAG: usize = 0x_534E_4950; // "SNIP"

    let mk = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: TAG,
            },
        },
    };

    let events = [
        mk(VK_CONTROL, false),
        mk(key, false),
        mk(key, true),
        mk(VK_CONTROL, true),
    ];
    unsafe {
        let _ = SendInput(&events, std::mem::size_of::<INPUT>() as i32);
    }
}

/// 「抓取当前选区」（Ditto 的 Save Current Clipboard）：向用户原来的窗口
/// 补发一次 Ctrl+C，等剪贴板更新，再由调用方读回来入库。
///
/// 调用前必须已经 `remember_foreground()` 且自己窗口已隐藏。
pub fn capture_selection(delay_ms: u32) {
    let raw = PREV_FG.lock().ok().and_then(|s| *s);
    let Some(raw) = raw else { return };
    let prev = HWND(raw as *mut std::ffi::c_void);
    if !unsafe { IsWindow(Some(prev)) }.as_bool() {
        return;
    }
    unsafe {
        let _ = SetForegroundWindow(prev);
    }
    std::thread::sleep(std::time::Duration::from_millis(delay_ms.max(1) as u64));
    send_ctrl(VK_C);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认计划必须等于 0.1.x 的投递行为：Ctrl+V、60ms 等待、不补回车。
    /// 这条是整个「新功能默认关闭」在粘贴侧的锚。
    #[test]
    fn default_plan_matches_legacy_paste_behaviour() {
        let p = PastePlan::default();
        assert_eq!(p.mode, PasteMode::Keys);
        assert_eq!(p.delay_ms, 60);
        assert!(!p.enter_after);
    }

    #[test]
    fn plan_clone_keeps_the_payload() {
        let p = PastePlan {
            mode: PasteMode::TypeText("多行\n内容".into()),
            delay_ms: 120,
            enter_after: true,
        };
        let q = p.clone();
        assert_eq!(p, q);
        assert_eq!(q.mode, PasteMode::TypeText("多行\n内容".into()));
    }

    /// 没有前台窗口记录时（刚启动 / 原窗口已关），投递必须安静失败，
    /// 不能 panic 把常驻进程带走。
    #[test]
    fn deliver_without_history_is_a_noop() {
        *PREV_FG.lock().unwrap() = None;
        assert!(PREV_FG.lock().unwrap().is_none());
        deliver(&PastePlan::default());
        *PREV_FG.lock().unwrap() = Some(0usize as isize);
        // 句柄 0 不是有效窗口，同样应该直接返回
        deliver(&PastePlan::default());
        *PREV_FG.lock().unwrap() = None;
    }
}
