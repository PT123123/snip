//! `snip.exe <命令>` 的命令行入口（对标 CopyQ 的 command line）。
//!
//! 常驻实例已经在跑，命令行这一层只是第二个进程，分两类命令：
//!  - **会动界面或历史的**（show / hide / toggle / add / monitor / tab）：把「命令 + 参数」
//!    原样写进 `ctl.txt` 信箱，由常驻实例在下一次轮询里消费。客户端绝不直接改历史文件，
//!    否则会和常驻实例的内存视图抢写、丢数据。
//!  - **只读历史的**（count / list / read）：直接读磁盘上的当前标签，不叫醒常驻实例。
//!    常驻实例每记一条就 `save()`，所以磁盘就是最新的。
//!
//! 所有命令都要求设置里开了「命令行控制」（`enabled && cli_control`）才生效：
//! 没开时控制命令会明确报错，只读命令读得到但也不会去动常驻实例。

use std::io::Write;

use crate::config::{data_dir, Config};
use crate::store::{Policy, Store};

/// argv 里带了子命令就处理掉并返回 true，main() 据此提前退出、不再起窗口。
/// 没带子命令（双击 / 开机自启）返回 false，走正常的常驻流程。
pub fn run_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(verb) = args.first().map(|s| s.as_str()) else {
        return false;
    };
    // release 是 GUI 子系统，输出要看得见得先接上父控制台——必须在第一次写 stdout 之前。
    crate::win32::attach_parent_console();
    match verb {
        "help" | "-h" | "--help" => {
            emit(usage());
            true
        }
        "show" | "hide" | "toggle" | "monitor" | "tab" => {
            send(args.join(" "));
            true
        }
        "add" => {
            let text = args[1..].join(" ");
            if text.trim().is_empty() {
                emit("用法：snip add <文本>");
            } else {
                send(format!("add {text}"));
            }
            true
        }
        "count" => {
            cmd_count(&args);
            true
        }
        "list" => {
            cmd_list(&args);
            true
        }
        "read" => {
            cmd_read(&args);
            true
        }
        other => {
            emit(&format!("未知命令：{other}\n用 `snip help` 看用法。"));
            true
        }
    }
}

fn send(line: String) {
    match Config::send_ctl(&line) {
        Ok(p) => emit(&format!("已发送「{line}」（信箱：{}）", p.display())),
        Err(e) => emit(&format!("{e}")),
    }
}

/// 只读命令用的 store。`max = usize::MAX`、`expire_days = 0`，保证内存视图不因默认
/// 上限而裁掉条目（读命令从不落盘，policy.encrypt 用不到——read_history 会自己认魔数头）。
fn open_store(args: &[String]) -> Store {
    let cfg = Config::load();
    let dir = data_dir(&cfg.active());
    let store = Store::new(
        dir,
        Policy {
            max: usize::MAX,
            ..Policy::default()
        },
    );
    if let Some(tab) = flag_value(args, "--tab") {
        store.use_tab(tab);
    }
    store
}

fn cmd_count(args: &[String]) {
    let store = open_store(args);
    emit(&format!("{} 条", store.entries().len()));
}

fn cmd_list(args: &[String]) {
    let store = open_store(args);
    let limit = flag_value(args, "--limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(20);
    for e in store.entries().into_iter().take(limit) {
        let one = e.text.replace(['\r', '\n'], " ");
        let head: String = one.chars().take(60).collect();
        let suffix = if one.chars().count() > 60 { "…" } else { "" };
        emit(&format!("{}\t{head}{suffix}", e.id));
    }
}

fn cmd_read(args: &[String]) {
    let store = open_store(args);
    let Some(want) = args.iter().skip(1).find(|a| !a.starts_with("--")) else {
        emit("用法：snip read <id> [--tab 名]");
        return;
    };
    let Ok(id) = want.parse::<u64>() else {
        emit("id 得是数字。");
        return;
    };
    match store.by_id(id) {
        Some(e) => emit(&e.text),
        None => emit(&format!("当前标签（{}）里没有 id {id} 这条。", store.tab())),
    }
}

/// 取 `--flag 值` 形式参数的值。
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let idx = args.iter().position(|a| a == flag)?;
    args.get(idx + 1).map(|s| s.as_str())
}

/// 写一行到 stdout。GUI 子系统即使 attach 失败也不能 panic，所以吞掉写错误。
fn emit(msg: &str) {
    let out = std::io::stdout();
    let mut h = out.lock();
    let _ = writeln!(h, "{msg}");
    let _ = h.flush();
}

fn usage() -> &'static str {
    "\
snip 命令行控制（对标 CopyQ 的 command line）
需要先在 设置 → 标签与命令 里勾上「允许 snip.exe 控制常驻实例」。

控制命令（写信箱，常驻实例下一轮消费）：
  snip show              显示面板
  snip hide              隐藏面板
  snip toggle            显示/隐藏切换
  snip add <文本>        把一段文本记进当前标签历史
  snip monitor on|off    恢复/暂停剪贴板抓取
  snip tab <名>          切到某个标签（需开「多标签历史」）

只读命令（直接读磁盘，不叫醒常驻实例）：
  snip count [--tab 名]              当前标签条数
  snip list [--tab 名] [--limit N]   列 id + 摘要（默认 20 条）
  snip read <id> [--tab 名]          打印某条全文
"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn flag_value_reads_a_pair_and_ignores_positionals() {
        let a = args(&["list", "--tab", "work", "--limit", "5"]);
        assert_eq!(flag_value(&a, "--tab"), Some("work"));
        assert_eq!(flag_value(&a, "--limit"), Some("5"));
        assert_eq!(flag_value(&a, "--nope"), None);
        // 旗标在末尾却没有值：不能越界。
        let b = args(&["count", "--tab"]);
        assert_eq!(flag_value(&b, "--tab"), None);
    }
}
