//! 单实例 + 升级交接：新实例启动时把还活着的旧实例「等退」，自己接班。
//!
//! 协议全是 Win32 命名内核对象，`Local\` 前缀 = 每个登录会话独立一份（多用户
//! 各跑各的，互不干扰）：
//!
//!  - `snip.resident.lock`  互斥体：常驻实例创建即占有（bInitialOwner=TRUE），
//!    进程死时由内核释放。它是「有没有常驻」的唯一判据——命名对象的存活期
//!    就是最后一个句柄的存活期，不像文件标记那样会留下残迹。
//!  - `snip.resident.exit`  自动复位事件：新实例 SetEvent 一下，常驻实例的
//!    守护线程等到它就存盘退场。自动复位保证一次信号只被一个等待者消费。
//!  - `snip.resident.info`  64 字节文件映射：常驻把自己的版本号写进去，新实例
//!    读出来比较——只允许新版本（含同版本重启）接管；自己更旧就弹窗退出，
//!    避免误点旧 exe 把常驻悄悄降级。
//!
//! 接管方等旧实例退场用的就是 mutex 本身：旧进程结束 → 句柄全关 → 等待以
//! WAIT_ABANDONED（旧实例没来得及 Release）或 WAIT_OBJECT_0 返回，两者都
//! 等于「位子空出来了」。等到的实例从此持有 mutex 永不释放，成为新常驻。
//!
//! 注意：0.1.3 及更早没有这套协议（既不创建 lock 也听不见 exit 事件）。它们
//! 还在跑时新实例感知不到、会并行出第二个实例——从那批版本往上升级的第一次
//! 需要手动退一次旧版，之后的升级全走本协议。

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, INVALID_HANDLE_VALUE, WAIT_ABANDONED,
    WAIT_OBJECT_0,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    FILE_MAP_WRITE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, ResetEvent, SetEvent, WaitForSingleObject, INFINITE,
};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

/// 内核对象名（`Local\` = 本登录会话）。
const LOCK: PCWSTR = w!("Local\\snip.resident.lock");
const EXIT: PCWSTR = w!("Local\\snip.resident.exit");
const INFO: PCWSTR = w!("Local\\snip.resident.info");

/// info 映射的大小（字节）：一段 UTF-16 版本串，够放 31 个字符。
const INFO_BYTES: u32 = 64;
/// 等旧实例退场的耐心：存盘是毫秒级，10 秒已经非常宽裕。
const HANDOVER_TIMEOUT_MS: u32 = 10_000;

/// 新实例启动的结果。
pub enum Outcome {
    /// 没有旧实例，或者旧实例已被等退——自己成为常驻实例。
    Primary,
    /// 已有更新版本在运行，本次启动被拒。
    Superseded(String),
    /// 有旧实例但 10 秒内没退场（多半是没带交接协议的更旧版本）。
    HandoverTimeout,
}

/// 新实例的入场仪式：创建/检测 lock，必要时通知旧实例退场并等它退出。
/// 必须在碰任何数据文件之前调用——旧实例还活着时绝不能跟它抢 history.json。
pub fn acquire() -> Outcome {
    let own = env!("CARGO_PKG_VERSION");
    unsafe {
        // bInitialOwner=TRUE：全新创建时立即占有；对象已存在时该参数被忽略、
        // 不占有——占有权留给下面的等待去「接」，接住后同样永不释放。
        let mutex = CreateMutexW(None, true, LOCK).expect("CreateMutexW(snip.resident.lock)");
        let resident_exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if !resident_exists {
            // 顺手把 exit 事件也建出来：让「通知退场」从这一刻起就有人听，
            // 不必等守护线程起来，堵住启动期几毫秒的信号空窗。
            let _ = CreateEventW(None, false, false, EXIT);
            publish(own);
            return Outcome::Primary;
        }

        // 有常驻：读它的版本，决定是「接班」还是「让位」。
        let running = read_running_version();
        if semver(own) < semver(running.as_deref().unwrap_or("0")) {
            return Outcome::Superseded(running.unwrap_or_else(|| "?.?.?".into()));
        }

        // 自己更新或相同（同版本 = 手动重启）：叫旧实例退场，等位子空出来。
        // 事件打开失败（旧实例没带协议）也照等——反正 mutex 超时兜底。
        if let Ok(ev) = CreateEventW(None, false, false, EXIT) {
            let _ = SetEvent(ev);
            let _ = CloseHandle(ev);
        }
        match WaitForSingleObject(mutex, HANDOVER_TIMEOUT_MS) {
            WAIT_OBJECT_0 | WAIT_ABANDONED => {
                // 位子到手。先清掉可能滞留的旧信号：旧实例退场途中，后来的
                // 实例（读到的还是旧版本）可能又 SetEvent 过一次而没人消费；
                // 不清的话我们自己的守护线程一启动就被这个陈年信号带走。
                if let Ok(ev) = CreateEventW(None, false, false, EXIT) {
                    let _ = ResetEvent(ev);
                    let _ = CloseHandle(ev);
                }
                publish(own);
                Outcome::Primary
            }
            _ => Outcome::HandoverTimeout,
        }
    }
}

/// 常驻侧的接收端：等 EXIT 事件，收到就执行 `shutdown`（存盘 + 退事件循环，
/// 与托盘「退出 snip」同一条优雅退场路径）。
pub fn spawn_exit_watcher(shutdown: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let Ok(ev) = CreateEventW(None, false, false, EXIT) else {
            return;
        };
        if WaitForSingleObject(ev, INFINITE) == WAIT_OBJECT_0 {
            shutdown();
        }
    });
}

/// 把自己的版本号写进 info 映射（create-or-open），让下一个实例有得读。
/// 映射与句柄都故意不关：它们要活到进程结束，晚来的实例才读得到。
unsafe fn publish(version: &str) {
    let Ok(map) = CreateFileMappingW(
        INVALID_HANDLE_VALUE,
        None,
        PAGE_READWRITE,
        0,
        INFO_BYTES,
        INFO,
    ) else {
        return;
    };
    let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, 0);
    if view.Value.is_null() {
        return; // 写不进去只丢了「防降级」这一层，不值得为它崩掉常驻
    }
    let mut buf = [0u16; (INFO_BYTES / 2) as usize];
    for (i, unit) in version.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = unit;
    }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), view.Value as *mut u16, buf.len());
}

/// 读常驻写下的版本号。映射不存在（常驻是没带协议的旧版本）→ None。
unsafe fn read_running_version() -> Option<String> {
    let map = OpenFileMappingW(FILE_MAP_READ.0, false, INFO).ok()?;
    let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
    if view.Value.is_null() {
        let _ = CloseHandle(map);
        return None;
    }
    let words = std::slice::from_raw_parts(view.Value as *const u16, (INFO_BYTES / 2) as usize);
    let end = words.iter().position(|&x| x == 0).unwrap_or(words.len());
    let text = String::from_utf16_lossy(&words[..end]).trim().to_string();
    let _ = UnmapViewOfFile(view);
    let _ = CloseHandle(map);
    (!text.is_empty()).then_some(text)
}

/// "0.1.4" → (0, 1, 4)。只认数字段，够比主/次/补丁。
fn semver(s: &str) -> (u64, u64, u64) {
    let mut it = s.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

/// GUI 子系统下没有控制台，异常路径只能弹窗说话。
pub fn say(text: &str) {
    let text = HSTRING::from(text);
    let caption = HSTRING::from("snip");
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR::from_raw(text.as_ptr()),
            PCWSTR::from_raw(caption.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
