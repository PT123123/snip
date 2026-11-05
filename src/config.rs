use std::fs;
use std::path::PathBuf;

use global_hotkey::hotkey::HotKey;
use serde::{Deserialize, Serialize};

/// 全部 Ditto 风格的功能开关。
///
/// 约定（钉死，别破坏）：**除 0.1.x 已有行为外，每一项新功能默认关闭**。
/// `false`/空/0 一律等于「snip 升级前的行为」，这样老用户升级后不会突然被
/// 改变捕获、显示或粘贴方式。`always_on_top`/`hide_on_blur` 是已有的核心
/// 交互（不是新增功能），所以保持 true。
/// 例外是剪贴板管理器的基本动作：改某条内容（F2 / 右键「编辑内容」）常驻、
/// 不做开关；记录图片（`store_images`）默认开——不抓图时面板看起来就是坏的，
/// 用户不会想到去设置里找开关。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // --- 捕获 ---
    /// 记录复制的图片（Ditto 的 CF_DIB 支持）。默认开：剪贴板管理器不记图
    /// 看起来就像坏了；位图按原始 RGBA 落盘（`img/<id>.bin`），怕占空间可关。
    pub store_images: bool,
    /// 记录复制的文件列表（Ditto 的 CF_HDROP）。默认关。
    pub store_files: bool,
    /// 允许重复条目：内容相同也新建一条（Ditto「Allow duplicates」）。
    /// 关 = 现有行为：把旧的挪到最前。
    pub keep_duplicates: bool,
    /// 允许连续重复（Ditto「Allow back to back duplicates」）。
    pub keep_back_to_back_duplicates: bool,
    /// 单条最大 KB，超过则不记录（Ditto「Maximum clip size in bytes」）。0 = 不限。
    pub max_clip_kb: u32,
    /// 闲置多少天后自动清理（Ditto「Paste Entries Expire after N days」）。0 = 不过期。
    pub expire_days: u32,
    /// 不记录这些程序（进程名子串，不区分大小写；Ditto「Exclude Applications」）。
    pub exclude_apps: Vec<String>,
    /// 只记录这些程序（Ditto「Include Applications」）。非空时优先级高于 exclude。
    pub include_apps: Vec<String>,
    /// 内容命中这些模式就不记录（正则；非法正则按子串处理）。空 = 关。
    pub ignore_patterns: Vec<String>,
    /// 两次复制间隔小于该毫秒数时忽略后一次（Ditto「Ignore copies faster than」）。0 = 关。
    pub debounce_ms: u32,
    /// 暂停记录（Ditto 托盘的 Connect/Disconnect to Clipboard）。
    pub capture_paused: bool,
    /// 手动抓取当前选区的全局热键，如 "Ctrl+Shift+C"（Ditto「Save Current Clipboard」）。空 = 关。
    pub capture_selection_hotkey: String,
    /// 每次复制后执行的命令行，`{}` 会被替换成临时文件里的条目内容（Ditto 的 On Copy 脚本）。空 = 关。
    pub on_copy_command: String,

    // --- 显示与搜索 ---
    /// 搜索框按正则匹配（Ditto 的 REGEXP 搜索模式）。
    pub search_regex: bool,
    /// 搜索改成「前缀匹配」而非「包含」（Ditto「Toggle Search Method」的一种）。
    pub search_prefix: bool,
    /// 粘贴后保留搜索词，方便连续在同一批结果里挑（Ditto「Maintain search view」）。
    pub keep_search_after_paste: bool,
    /// 主窗口底部显示选中条目的完整内容（Ditto「View Full Description」）。
    pub preview_pane: bool,
    /// 列表每行显示几行内容（Ditto「Text lines per clip」）。1 = 现有单行。
    pub clip_lines: u32,
    /// 行尾那一列画不画「相对时间 · 字数」（Ditto 的行内描述信息，缩成一列后只看得到这两个数）。
    /// 来源程序不受这个开关管，它在预览条头部那一行。
    pub show_meta: bool,
    /// 给粘贴过的条目加标记（Ditto「Show indicator a clip has been pasted」）。
    pub show_paste_mark: bool,
    /// 显示 全部/文本/图片/文件 筛选 chips（Ditto 的 format filter）。
    pub type_filter: bool,
    /// 右键菜单加「特殊粘贴」子项：大小写、去空白、路径转换等（Ditto Special Paste）。
    pub special_paste: bool,

    // --- 粘贴 ---
    /// 只写剪贴板、不模拟 Ctrl+V（Ditto「load clipboard only」）。
    pub copy_only: bool,
    /// 粘贴后补一次回车（Ditto 的 send Enter，常用于命令行/搜索框）。
    pub send_enter: bool,
    /// 粘贴完成后把剪贴板恢复成唤出面板之前的内容（Ditto「Save/Restore Clipboard」）。
    pub restore_clipboard: bool,
    /// 把内容当按键逐字打出去而不是走剪贴板（Ditto 的 SendKeys 送文本，能绕过被禁用粘贴的窗口）。
    pub type_paste: bool,
    /// 允许 Ctrl+单击把多条加入序列，Enter 一次按顺序贴完（Ditto「Multi-paste」）。
    pub paste_sequence: bool,
    /// 序列拼接分隔符。默认换行。
    pub sequence_separator: String,
    /// 交还焦点后到发键之间的等待毫秒（Ditto「Send keys delay」）。
    pub paste_delay_ms: u32,
    /// 粘贴后把该条移到历史最前（Ditto「move clips to top on paste」）。
    pub move_to_top_on_paste: bool,

    // --- 快捷键 ---
    /// 注册 Ctrl+Alt+1..9 直接粘贴列表前 9 条（Ditto「Paste Position 1-10」）。
    pub slot_hotkeys: bool,

    // --- 条目组织 ---
    // 编辑条目内容（Ditto「Edit Clip」）不设开关：F2 和右键菜单常驻，
    // 图片条目没有可编辑的文本，菜单里那一行自己会藏起来。
    /// 右键菜单与列表支持标签（Ditto 的 Groups 在此落地为轻量标签）。
    pub tags_enabled: bool,
    /// 主窗口与托盘提供「新建文本片段」（Ditto「New Clip」）。
    pub new_clip: bool,
    /// 删除前要求再按一次确认（Ditto「Delete with prompt」）。
    pub confirm_delete: bool,
    /// 主界面上的多选模式：勾出若干条后一起复制/合并/删除（CopyQ 的多选 + Merge）。
    /// 关 = 顶栏不出现 ☑ 按钮，列表的单击行为完全不变。
    pub multi_select: bool,
    /// 右键菜单把条目另存到数据目录的 exports/ 下（Ditto「Export to file」）。
    pub save_clip_file: bool,
    /// 右键菜单用默认浏览器搜索选中内容（Ditto「Google/Web search」）。
    pub web_search: bool,
    /// 托盘菜单里列出的历史条数（Ditto「Tray menu of last N clips」）。0 = 关。
    pub tray_clip_count: u32,

    // --- 面板与数据位置 ---
    /// 面板出现在鼠标指针所在处（Ditto「Popup position: At Cursor」）。
    pub show_at_cursor: bool,
    /// 面板尺寸（像素）。0 = 用内置默认 480x360。
    pub panel_width: u32,
    pub panel_height: u32,
    /// 数据放到 exe 同级 `snip-data/`（Ditto 的 portable / Ditto.ini 模式）。改这项要重启 snip。
    pub portable: bool,
    /// 多套独立历史（Ditto「Select Database」的多个剪贴板）。"default" 沿用老路径。
    pub profile: String,
    /// 置顶显示（snip 原有核心行为，保留为可关项）。
    pub always_on_top: bool,
    /// 失焦自动收起面板（snip 原有核心行为，保留为可关项）。
    pub hide_on_blur: bool,
    /// 历史保留上限（条）。
    pub max_entries: usize,
    /// 开机自动启动。
    pub launch_at_startup: bool,
    /// 呼出/收起主面板的热键。
    pub toggle_hotkey: String,

    // --- CopyQ 功能集 ---
    /// 多标签历史（CopyQ 的 Tabs）：开 = `tabs` 里每个标签一份独立历史，
    /// 主窗口顶部点击或 Ctrl+Tab 运行时切换；关 = 只有一份历史（现有行为）。
    pub tabs_enabled: bool,
    /// 标签名列表，第一个是启动时用的那个。空 = 一个名为 default 的标签。
    pub tabs: Vec<String>,
    /// 条目附注（CopyQ 的 Notes）：右键给一条历史写备注，预览窗格显示出来。
    pub notes_enabled: bool,
    /// 列表里隐藏命中此正则的条目（CopyQ 的 Hide items）：只影响显示，数据照记。空 = 关。
    pub hide_pattern: String,
    /// 自动命令（CopyQ 的 Commands）：内容命中正则就执行外部命令，可顺带删除条目。空 = 关。
    pub commands: Vec<ClipCommand>,
    /// 跳过声明了「别让剪贴板管理器读」格式的复制（CopyQ 的 Ignore formats）：
    /// 密码管理器复制的口令不会入库。
    pub skip_excluded_formats: bool,
    /// 历史文件走 DPAPI 静态加密（绑当前 Windows 用户，跨机器/跨账户读不出来）。
    /// 对应 CopyQ 给标签页加密的意图，但用的是系统密钥而不是自设口令。
    pub encrypt_history: bool,
    /// 允许 `snip.exe show|hide|toggle|add|count|read|monitor|tab` 控制常驻实例
    /// （CopyQ 的 command line）。
    pub cli_control: bool,

    // --- 外观 ---
    /// 界面主题，取值见 [`THEME_NAMES`]。未知值/空串一律按 "dark" 处理——
    /// 老配置文件里没有这个字段（serde 补空串），不能因此丢掉面板。
    pub theme: String,
}

/// 主题名单，下标即 SettingsWindow 主题选择块（match-index）的下标，
/// 两边顺序必须一致（`theme_survives_master_switch_off` 等测试钉住行为）。
/// 前两个（dark/black）是 0.1.x 就有的深色，暖沙（唯一浅色）排在最后，
/// 中间是 0.1.7 补的深色套系——设置页色块就按「深色一片 + 浅色收尾」呈现。
/// 配置里存的是名字，所以调整顺序不会让老配置认错主题。
pub const THEME_NAMES: [&str; 9] = [
    "dark", "black", "navy", "teal", "moss", "plum", "espresso", "contrast", "warm",
];

/// 一条 CopyQ 风格的自动命令。
///
/// 设置页里就是一行文本：`名称|匹配正则|命令行|旗标`，旗标可写
/// `auto`（复制即执行）、`remove`（执行后删掉这条历史）、`manual`（只在右键里执行）。
/// 分隔符用 `|`：命令行里的空格不用转义，真要出现 `|` 就写成 `\|`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipCommand {
    pub name: String,
    pub pattern: String,
    pub cmd: String,
    /// 命中就自动执行；关 = 只能从右键菜单手动跑。
    pub auto: bool,
    /// 执行后把这条历史删掉（CopyQ 的「Remove item」，用来吞掉一次性口令）。
    pub remove: bool,
}

impl Default for ClipCommand {
    fn default() -> Self {
        ClipCommand {
            name: String::new(),
            pattern: String::new(),
            cmd: String::new(),
            auto: true,
            remove: false,
        }
    }
}

impl ClipCommand {
    /// 解析一行；名称或命令为空则不算一条（避免半填的行在捕获线程里空转）。
    pub fn parse_line(line: &str) -> Option<ClipCommand> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let mut parts = split_pipes(line);
        let un = |s: &str| s.replace("\\|", "|").trim().to_string();
        let name = un(parts.next()?.trim());
        let pattern = un(parts.next().unwrap_or_default());
        let cmd = un(parts.next().unwrap_or_default());
        let flags = parts.next().unwrap_or_default().to_lowercase();
        if name.is_empty() || cmd.is_empty() {
            return None;
        }
        Some(ClipCommand {
            // 没写旗标时按 CopyQ 的默认「自动」处理。
            auto: !flags.contains("manual"),
            remove: flags.contains("remove"),
            name,
            pattern,
            cmd,
        })
    }

    /// 内容是否命中这条命令。非法正则退化成子串匹配，理由同 `content_ignored`：
    /// 命令写错一个括号不该让它静默永不触发。
    pub fn matches(&self, text: &str) -> bool {
        if self.pattern.trim().is_empty() {
            return true;
        }
        match regex::RegexBuilder::new(&self.pattern)
            .case_insensitive(true)
            .build()
        {
            Ok(re) => re.is_match(text),
            Err(_) => text.to_lowercase().contains(&self.pattern.to_lowercase()),
        }
    }
}

/// 按未转义的 `|` 切字段，`\|` 还原成字面竖线。
fn split_pipes(line: &str) -> impl Iterator<Item = &str> {
    let mut escaped = false;
    line.split(move |c: char| {
        if c == '\\' {
            escaped = true;
            return false;
        }
        if c == '|' && !escaped {
            escaped = false;
            return true;
        }
        escaped = false;
        false
    })
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            store_images: true,
            store_files: false,
            keep_duplicates: false,
            keep_back_to_back_duplicates: false,
            max_clip_kb: 0,
            expire_days: 0,
            exclude_apps: Vec::new(),
            include_apps: Vec::new(),
            ignore_patterns: Vec::new(),
            debounce_ms: 0,
            capture_paused: false,
            capture_selection_hotkey: String::new(),
            on_copy_command: String::new(),

            search_regex: false,
            search_prefix: false,
            keep_search_after_paste: false,
            preview_pane: false,
            clip_lines: 1,
            show_meta: false,
            show_paste_mark: false,
            type_filter: false,
            special_paste: false,

            copy_only: false,
            send_enter: false,
            restore_clipboard: false,
            type_paste: false,
            paste_sequence: false,
            sequence_separator: "\n".to_string(),
            paste_delay_ms: 60,
            move_to_top_on_paste: false,

            slot_hotkeys: false,

            tags_enabled: false,
            new_clip: false,
            confirm_delete: false,
            multi_select: false,
            save_clip_file: false,
            web_search: false,
            tray_clip_count: 0,

            show_at_cursor: false,
            panel_width: 0,
            panel_height: 0,
            portable: false,
            profile: "default".to_string(),
            always_on_top: true,
            hide_on_blur: true,
            max_entries: default_max(),
            launch_at_startup: false,
            toggle_hotkey: default_hotkey(),

            tabs_enabled: false,
            tabs: Vec::new(),
            notes_enabled: false,
            hide_pattern: String::new(),
            commands: Vec::new(),
            skip_excluded_formats: false,
            encrypt_history: false,
            cli_control: false,

            theme: "dark".to_string(),
        }
    }
}

/// Preset toggle-hotkey choices shown in the settings combo box.
/// (Mirrors the "change show-window hotkey" control found in Ditto/CopyQ.)
/// Alt+V is the default — easy to reach and unlikely to clash with app menus.
pub const HOTKEY_PRESETS: &[&str] = &[
    "Alt+V",
    "Ctrl+`",
    "Ctrl+Shift+V",
    "Ctrl+Alt+V",
    "Ctrl+Shift+`",
    "Ctrl+Alt+`",
    "Alt+`",
    "Alt+X",
    "Ctrl+Alt+C",
    "Alt+F1",
    "Alt+F2",
];

/// 槽位热键（Ctrl+Alt+1..9）：Ditto 的 Paste Position 1-10。写死 9 个，
/// 避免和列表里 1..9 的下标换算再来一套可配置逻辑。
pub const SLOT_HOTKEYS: &[&str] = &[
    "Ctrl+Alt+1",
    "Ctrl+Alt+2",
    "Ctrl+Alt+3",
    "Ctrl+Alt+4",
    "Ctrl+Alt+5",
    "Ctrl+Alt+6",
    "Ctrl+Alt+7",
    "Ctrl+Alt+8",
    "Ctrl+Alt+9",
];

pub const TRAY_CLIP_MAX: u32 = 15;

fn default_max() -> usize {
    1000
}
fn default_hotkey() -> String {
    "Alt+V".to_string()
}

/// 配置文件：磁盘上「一个文件一份 Settings」，外加功能开关的总闸。
///
/// `Config::enabled` 为 false 时（用户没启用任何新功能），`conf` 是一个
/// 默认关闭的 Settings —— 运行期所有新分支都走不到，行为和老版本一致。
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Config {
    /// 设置页里的「启用 Ditto 功能集」总开关，默认关。
    pub enabled: bool,
    /// 总开关打开后的具体配置；关闭时保留上一次的值不丢。
    pub conf: Settings,
}

impl Config {
    /// `snip.exe <命令>` 客户端：把动作写进信箱。
    /// 没开「命令行控制」就明确报错，不要让调用方以为常驻实例收到了。
    pub fn send_ctl(line: &str) -> Result<PathBuf, String> {
        let cfg = Config::load();
        if !cfg.enabled || !cfg.conf.cli_control {
            return Err(
                "snip 的「命令行控制」没开（设置 → 标签与命令 → 允许 snip.exe 控制常驻实例）"
                    .to_string(),
            );
        }
        let dir = data_dir(&cfg.conf);
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("ctl.txt");
        // 第一行是写入时刻：常驻实例只执行 10 秒内的命令，避免上一次没被
        // 消费掉的命令在下次启动时突然跑起来。
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        fs::write(&p, format!("{now}\n{line}")).map_err(|e| format!("写入 {} 失败：{e}", p.display()))?;
        Ok(p)
    }

    /// 解析信箱内容：第一行是写入时刻、第二行是命令。生产端（上面）和消费端
    /// （main.rs 的 take_ctl）都走这里，格式只认一份，改一边就会 FAIL。
    /// 超过 10 秒的是上一次没人消费的旧命令，丢掉比执行安全。
    pub fn parse_ctl(raw: &str, now: u64) -> Option<String> {
        let mut lines = raw.lines();
        let stamp: u64 = lines.next()?.trim().parse().ok()?;
        let verb = lines.next()?.trim().to_string();
        if verb.is_empty() || now.saturating_sub(stamp) > 10 {
            return None;
        }
        Some(verb)
    }

    pub fn load() -> Self {
        let p = settings_path();
        if let Ok(s) = fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Config>(&s) {
                return v;
            }
            // 0.1.x 的 settings.json 是裸 Settings（没有 enabled/conf 包装）。
            // 读得动就当「总开关关闭」收下，用户原有偏好不丢。
            if let Ok(legacy) = serde_json::from_str::<Settings>(&s) {
                return Config {
                    enabled: false,
                    conf: legacy,
                };
            }
        }
        Config::default()
    }

    pub fn save(&self) {
        let p = settings_path();
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&p, s);
        }
    }

    /// 生效的 Settings：总开关关闭时强制返回「全默认」，
    /// 这样任何一处忘了判断 enabled 也不会漏开新功能。
    pub fn active(&self) -> Settings {
        if self.enabled {
            self.conf.clone()
        } else {
            let mut d = Settings::default();
            // 这四项不属于「Ditto 功能集」：前三项是 0.1.x 就有的既有偏好，
            // 主题是纯外观选择——关掉总开关也要照常生效。
            d.max_entries = self.conf.max_entries;
            d.launch_at_startup = self.conf.launch_at_startup;
            d.toggle_hotkey = self.conf.toggle_hotkey.clone();
            d.store_images = self.conf.store_images;
            d.theme = self.conf.theme.clone();
            d
        }
    }
}

fn settings_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("snip").join("settings.json")
}

/// 历史数据目录。
///
/// 便携模式与 profile 会换目录，所以路径在启动时算一次并注入 Store；
/// 中途改设置要重启 snip 才生效（UI 里写明了这点）。
pub fn data_dir(s: &Settings) -> PathBuf {
    let base = if s.portable {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("snip-data")))
            .unwrap_or_else(|| {
                let appdata = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
                PathBuf::from(appdata).join("snip")
            })
    } else {
        let appdata = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(appdata).join("snip")
    };
    if s.profile.trim().is_empty() || s.profile == "default" {
        base
    } else {
        base.join("profiles").join(sanitize_profile(&s.profile))
    }
}

fn sanitize_profile(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .chars()
        .take(40)
        .collect()
}

impl Settings {
    /// 主题下标（`THEME_NAMES` 的下标）。未知值/空串回退 0（深色），
    /// 老配置文件没有 theme 字段时 serde 给的是空串。
    pub fn theme_id(&self) -> usize {
        THEME_NAMES
            .iter()
            .position(|n| *n == self.theme)
            .unwrap_or(0)
    }

    /// 把多行文本框的内容按行拆成列表（忽略空行与首尾空白）。
    pub fn parse_lines(text: &str) -> Vec<String> {
        text.lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// 多行文本框回填用。
    pub fn join_lines(items: &[String]) -> String {
        items.join("\n")
    }

    /// 该前台程序是否被允许记录。对应 Ditto 的 Include/Exclude Applications。
    ///
    /// 传进来的可以是原始大小写的进程名/标题：这里自己转小写。捕获线程只在
    /// 剪贴板变化时调一次，多两次 alloc 换掉「调用方忘了 lower」这个坑值得。
    pub fn app_allowed(&self, proc_name: &str, title: &str) -> bool {
        if self.include_apps.is_empty() && self.exclude_apps.is_empty() {
            return true;
        }
        let proc = proc_name.to_lowercase();
        let title = title.to_lowercase();
        if !self.include_apps.is_empty() {
            return self
                .include_apps
                .iter()
                .any(|p| matches_ci(p, &proc, &title));
        }
        !self
            .exclude_apps
            .iter()
            .any(|p| matches_ci(p, &proc, &title))
    }

    /// 内容是否命中忽略模式。非法正则退化成子串匹配——设置页里写错一个括号
    /// 不该导致整条捕获链静默失效。
    pub fn content_ignored(&self, text: &str) -> bool {
        if self.ignore_patterns.is_empty() {
            return false;
        }
        let lower = text.to_lowercase();
        self.ignore_patterns.iter().any(|pat| {
            match regex::RegexBuilder::new(pat)
                .case_insensitive(true)
                .build()
            {
                Ok(re) => re.is_match(text),
                Err(_) => lower.contains(&pat.to_lowercase()),
            }
        })
    }

    /// 这条内容是否超过体积上限（按 UTF-8 字节，KB）。
    pub fn within_size_cap(&self, text: &str) -> bool {
        self.max_clip_kb == 0 || (text.len() as u32) <= self.max_clip_kb * 1024
    }

    /// 生效的标签名列表。关掉多标签 = 一个不存在的「default」，对应原来的
    /// `history.json`；开了但没填名字也一样，别让用户面对一个空面板。
    pub fn tab_names(&self) -> Vec<String> {
        if !self.tabs_enabled {
            return vec![String::new()];
        }
        let mut v: Vec<String> = self
            .tabs
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && t != "default")
            .collect();
        if v.is_empty() {
            v.push(String::new());
        }
        v
    }

    /// 列表里要不要藏掉这条（CopyQ 的 Hide items）。只影响显示，捕获与存储都不动。
    /// 空模式 = 不藏；非法正则按子串处理。
    pub fn hides(&self, text: &str) -> bool {
        let pat = self.hide_pattern.trim();
        if pat.is_empty() {
            return false;
        }
        match regex::RegexBuilder::new(pat)
            .case_insensitive(true)
            .build()
        {
            Ok(re) => re.is_match(text),
            Err(_) => text.to_lowercase().contains(&pat.to_lowercase()),
        }
    }

    /// 命中这条内容的自动命令（CopyQ 的 Commands）。命令之间互不排斥，
    /// 一条内容可以同时触发多条。
    pub fn auto_commands(&self, text: &str) -> Vec<&ClipCommand> {
        self.commands
            .iter()
            .filter(|c| c.auto && c.matches(text))
            .collect()
    }

    /// 设置页的多行命令框 <-> `Vec<ClipCommand>`（每行一条，`#` 开头是注释）。
    pub fn parse_commands(text: &str) -> Vec<ClipCommand> {
        text.lines().filter_map(ClipCommand::parse_line).collect()
    }

    pub fn join_commands(items: &[ClipCommand]) -> String {
        items
            .iter()
            .map(|c| {
                let flags = if c.remove { "remove" } else { "" };
                if c.auto {
                    format!("{}|{}|{}|{}", c.name, c.pattern, c.cmd, flags)
                } else {
                    format!("{}|{}|{}|manual{}", c.name, c.pattern, c.cmd, if c.remove { ",remove" } else { "" })
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 名单条目可以写进程名（chrome）也可以写窗口标题里的字（"Private Browsing"），
/// 所以一次比对两个字段。
fn matches_ci(pat: &str, proc_lower: &str, title_lower: &str) -> bool {
    let p = pat.to_lowercase();
    !p.is_empty() && (proc_lower.contains(&p) || title_lower.contains(&p))
}

/// 解析一个热键串（支持 A-Z、0-9、F1-F12、`、空格等）。
/// 需要至少一个修饰键——裸键会被全局占用，Ditto 也不会让你这么配。
pub fn build_hotkey(s: &str) -> Option<HotKey> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if !s.contains('+') {
        return None;
    }
    let hk = s.parse::<HotKey>().ok()?;
    // 裸键会被全局占用（Ditto 也不允许），必须有修饰键。
    if hk.mods.is_empty() {
        return None;
    }
    Some(hk)
}

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "snip";

fn quote_exe(p: &std::path::Path) -> String {
    format!("\"{}\"", p.to_string_lossy())
}

fn startup_command() -> Option<String> {
    std::env::current_exe().ok().map(|p| quote_exe(&p))
}

/// HKCU Run 里 snip 现在记的命令行（含引号）。没有或读不出来返回 None。
fn startup_entry() -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    unsafe {
        let subkey = HSTRING::from(RUN_SUBKEY);
        let value = HSTRING::from(RUN_VALUE);
        let mut bytes = 0u32;
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            &subkey,
            &value,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        );
        if rc != ERROR_SUCCESS || bytes < 2 {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize + 1) / 2];
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            &subkey,
            &value,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        );
        if rc != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

fn write_startup(command: Option<&str>) {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
    };
    unsafe {
        let subkey = HSTRING::from(RUN_SUBKEY);
        let value = HSTRING::from(RUN_VALUE);
        match command {
            Some(cmd) => {
                let data: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &subkey,
                    &value,
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    (data.len() * 2) as u32,
                );
            }
            None => {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &subkey, &value);
            }
        }
    }
}

/// 设置页点「应用」时写入或删除自启项。
pub fn set_startup(enabled: bool) {
    let cmd = if enabled { startup_command() } else { None };
    write_startup(cmd.as_deref());
}

/// 启动时把 HKCU Run 对齐到当前 exe：部署目录按版本换，Run 里记的却是
/// 上次点「应用」时的路径。返回是否真的改了注册表。
pub fn sync_startup(enabled: bool) -> bool {
    let want = if enabled {
        match startup_command() {
            Some(cmd) => Some(cmd),
            None => return false,
        }
    } else {
        None
    };
    if startup_entry() == want {
        return false;
    }
    write_startup(want.as_deref());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 信箱线格式：生产端 send_ctl 写 `{now}\n{verb}`，消费端 parse_ctl 认同一份格式。
    /// 两端分居 config.rs / main.rs，改一边这里就会 FAIL。
    #[test]
    fn ctl_wire_format_roundtrips_and_expires() {
        let now = 1_000_000;
        // 新鲜命令原样取回。
        assert_eq!(Config::parse_ctl(&format!("{now}\nshow"), now).as_deref(), Some("show"));
        assert_eq!(
            Config::parse_ctl(&format!("{now}\nadd hello world"), now + 5).as_deref(),
            Some("add hello world")
        );
        // 10 秒窗口内可以，超窗丢弃（上一次没人消费的旧命令）。
        assert!(Config::parse_ctl(&format!("{now}\ntab"), now + 10).is_some());
        assert_eq!(Config::parse_ctl(&format!("{now}\ntab"), now + 11), None);
        // 首行非时间戳 / 空动词 / 缺行 都不认。
        assert_eq!(Config::parse_ctl("abc\nshow", now), None);
        assert_eq!(Config::parse_ctl(&format!("{now}\n   "), now), None);
        assert_eq!(Config::parse_ctl("show", now), None);
    }

    /// Run 项存的是整条命令行，路径带空格时必须整体加引号，
    /// 否则登录时会被拆成 `C:\Program` + `Files\snip.exe` 两个参数。
    #[test]
    fn startup_command_quotes_exe_path() {
        assert_eq!(
            quote_exe(std::path::Path::new(r"C:\Program Files\snip.exe")),
            r#""C:\Program Files\snip.exe""#
        );
    }

    /// 总开关关掉时，除了 0.1.x 就存在的四项偏好，其余功能必须全默认。
    /// 这条是整个「默认关闭」约定的机器门。
    #[test]
    fn master_switch_off_disables_every_new_feature() {
        let mut conf = Settings::default();
        conf.store_files = true;
        conf.slot_hotkeys = true;
        conf.search_regex = true;
        conf.preview_pane = true;
        conf.type_paste = true;
        conf.tray_clip_count = 9;
        conf.ignore_patterns = vec!["secret".into()];
        // CopyQ 那一套也要一并被总闸挡在门外。
        conf.tabs_enabled = true;
        conf.tabs = vec!["work".into()];
        conf.notes_enabled = true;
        conf.hide_pattern = "^secret".into();
        conf.skip_excluded_formats = true;
        conf.encrypt_history = true;
        conf.cli_control = true;
        conf.commands = vec![ClipCommand {
            name: "x".into(),
            pattern: "".into(),
            cmd: "echo {}".into(),
            auto: true,
            remove: false,
        }];
        let c = Config {
            enabled: false,
            conf,
        };
        let a = c.active();
        assert_eq!(a, Settings::default(), "总开关关闭却有功能被带进运行期");
        // 老配置项必须照常生效
        assert_eq!(a.max_entries, 1000);
        assert_eq!(a.toggle_hotkey, "Alt+V");
    }

    /// 图片记录默认开：面板里一条图都没有时，用户会当成缺陷，不会去设置里找开关。
    /// 但 0.1.x 用户显式关掉过的要尊重，不能被默认值翻回来。
    #[test]
    fn images_are_recorded_by_default_even_with_master_switch_off() {
        assert!(Settings::default().store_images);
        let c = Config {
            enabled: false,
            conf: Settings::default(),
        };
        assert!(c.active().store_images);
        let mut conf = Settings::default();
        conf.store_images = false;
        let c = Config {
            enabled: false,
            conf,
        };
        assert!(!c.active().store_images);
    }

    /// 0.1.x 的裸 Settings JSON（没有 enabled/conf 外壳）要能读进来。
    #[test]
    fn legacy_settings_json_still_loads() {
        let legacy = r#"{"max_entries":500,"launch_at_startup":true,"store_images":true,"toggle_hotkey":"Ctrl+`"}"#;
        let v: Settings = serde_json::from_str(legacy).unwrap();
        assert_eq!(v.max_entries, 500);
        assert!(v.store_images);
        // 新功能一律落回默认（关）
        assert!(!v.store_files);
        assert!(!v.slot_hotkeys);
        assert_eq!(v.paste_delay_ms, 60);
    }

    #[test]
    fn hotkey_parsing_covers_ditto_style_bindings() {
        assert!(build_hotkey("Ctrl+Alt+7").is_some());
        assert!(build_hotkey("Ctrl+Shift+C").is_some());
        assert!(build_hotkey("Alt+F12").is_some());
        assert!(build_hotkey("Ctrl+`").is_some());
        // 裸键 / 无修饰键 / 空串都不算全局热键
        assert!(build_hotkey("V").is_none());
        assert!(build_hotkey("").is_none());
        assert!(build_hotkey("Ctrl+NotAKey").is_none());
        for preset in HOTKEY_PRESETS {
            assert!(build_hotkey(preset).is_some(), "{preset} 解析失败");
        }
        for slot in SLOT_HOTKEYS {
            assert!(build_hotkey(slot).is_some(), "{slot} 解析失败");
        }
    }

    #[test]
    fn slot_hotkeys_are_distinct() {
        let ids: Vec<u32> = SLOT_HOTKEYS
            .iter()
            .filter_map(|s| build_hotkey(s))
            .map(|h| h.id())
            .collect();
        assert_eq!(ids.len(), SLOT_HOTKEYS.len());
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "槽位热键之间撞车");
    }

    #[test]
    fn app_filter_matches_process_or_title() {
        let mut s = Settings::default();
        assert!(s.app_allowed("code.exe", "main.rs"));
        s.exclude_apps = vec!["code".into()];
        assert!(!s.app_allowed("code.exe", "main.rs"));
        assert!(s.app_allowed("firefox.exe", "Ditto - clipboard"));
        // 窗口标题也能命中（Ditto 的名单按程序名，这里额外允许标题关键词）
        assert!(!s.app_allowed("chrome.exe", "Azure Code portal"));
        s.include_apps = vec!["chrome".into()];
        assert!(s.app_allowed("chrome.exe", "anything"));
        assert!(!s.app_allowed("edge.exe", "anything"), "白名单非空时只放行白名单");
    }

    #[test]
    fn ignore_patterns_fall_back_to_substring_when_regex_invalid() {
        let mut s = Settings::default();
        s.ignore_patterns = vec!["tok(".into()];
        assert!(s.content_ignored("has tok( inside"));
        assert!(!s.content_ignored("clean"));
        s.ignore_patterns = vec!["^\\d{6}$".into()];
        assert!(s.content_ignored("123456"));
        assert!(!s.content_ignored("a123456"));
    }

    #[test]
    fn size_cap_is_per_entry_not_total() {
        let mut s = Settings::default();
        assert!(s.within_size_cap(&"x".repeat(10_000)));
        s.max_clip_kb = 1;
        assert!(s.within_size_cap(&"x".repeat(900)));
        assert!(!s.within_size_cap(&"x".repeat(2000)));
    }

    #[test]
    fn profile_and_portable_shape_the_data_dir() {
        let mut s = Settings::default();
        let base = data_dir(&s);
        assert_eq!(base.file_name().unwrap(), "snip");
        s.profile = "工作".into();
        let p = data_dir(&s);
        assert!(p.to_string_lossy().contains("profiles"));
        assert_ne!(p, base);
        s.portable = true;
        let d = data_dir(&s);
        assert!(d.to_string_lossy().contains("snip-data"));
    }

    #[test]
    fn lines_round_trip_through_the_multiline_boxes() {
        let lines = Settings::parse_lines(" a\n\n  b  \n");
        assert_eq!(lines, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(Settings::join_lines(&lines), "a\nb");
    }

    #[test]
    fn tab_names_collapses_to_single_default_when_off() {
        let mut s = Settings::default();
        assert_eq!(s.tab_names(), vec![String::new()], "关着多标签 = 一份默认历史");
        s.tabs_enabled = true;
        s.tabs = vec!["".into(), "default".into(), " work ".into(), "home".into()];
        assert_eq!(s.tab_names(), vec!["work".to_string(), "home".to_string()]);
        // 开了但没填有用名字，也要退回默认，别给用户一个空面板。
        s.tabs = vec!["default".into()];
        assert_eq!(s.tab_names(), vec![String::new()]);
    }

    #[test]
    fn hides_matches_regex_then_falls_back_to_substring() {
        let mut s = Settings::default();
        assert!(!s.hides("anything"), "空模式不藏");
        s.hide_pattern = "^secret".into();
        assert!(s.hides("Secret token"));
        assert!(!s.hides("public"));
        // 非法正则（半个括号）退化成子串匹配：命令写错不该让它永不生效。
        s.hide_pattern = "tok(".into();
        assert!(s.hides("my tok( value"));
        assert!(!s.hides("no match here"));
    }

    /// 总开关关掉时，主题这种纯外观偏好必须照常生效，其余新功能仍全默认。
    #[test]
    fn theme_survives_master_switch_off() {
        let mut conf = Settings::default();
        conf.theme = "warm".into();
        let a = Config {
            enabled: false,
            conf,
        }
        .active();
        assert_eq!(a.theme, "warm");
        // 下标从 THEME_NAMES 现推，别写死「第几个」——主题名单会加长、会调顺序。
        assert_eq!(
            a.theme_id(),
            THEME_NAMES.iter().position(|n| *n == "warm").unwrap()
        );
    }

    /// 未知/空主题名（老配置补出来的空串、手改 json 写错值）一律回退深色，
    /// 下标必须落在 THEME_NAMES 范围内，别让 UI 越界。
    #[test]
    fn unknown_theme_falls_back_to_dark() {
        let mut s = Settings::default();
        assert_eq!(s.theme_id(), 0);
        s.theme = String::new();
        assert_eq!(s.theme_id(), 0);
        s.theme = "solarized".into();
        assert_eq!(s.theme_id(), 0);
        for (i, name) in THEME_NAMES.iter().enumerate() {
            s.theme = (*name).into();
            assert_eq!(s.theme_id(), i);
        }
    }

    #[test]
    fn clip_command_flags_and_comments() {
        assert!(ClipCommand::parse_line("# 注释").is_none());
        assert!(ClipCommand::parse_line("").is_none());
        // 名称或命令为空都不算一条
        assert!(ClipCommand::parse_line("|pat|cmd|").is_none());
        assert!(ClipCommand::parse_line("name|pat||").is_none());
        // 不写旗标默认自动
        let c = ClipCommand::parse_line("fmt|json|beautify {}").unwrap();
        assert!(c.auto && !c.remove);
        assert_eq!(c.name, "fmt");
        assert_eq!(c.pattern, "json");
        // manual + remove 旗标
        let m = ClipCommand::parse_line("clean|.*|scrub {}|manual,remove").unwrap();
        assert!(!m.auto && m.remove);
        // `\|` 还原成字面竖线，不切断字段
        let esc = ClipCommand::parse_line("n|a\\|b|cmd|").unwrap();
        assert_eq!(esc.pattern, "a|b");
    }

    #[test]
    fn commands_survive_the_settings_text_box_roundtrip() {
        let parsed = Settings::parse_commands("a|pat1|run1|\nb|pat2|run2|manual,remove");
        assert_eq!(parsed.len(), 2);
        let text = Settings::join_commands(&parsed);
        let again = Settings::parse_commands(&text);
        assert_eq!(again.len(), 2);
        assert_eq!(again[0].name, "a");
        assert!(again[0].auto && !again[0].remove);
        assert_eq!(again[1].name, "b");
        assert!(!again[1].auto && again[1].remove, "manual/remove 必须能往返");
    }

    #[test]
    fn auto_commands_only_returns_flagged_and_matching() {
        let mut s = Settings::default();
        s.commands = Settings::parse_commands(
            "hit|num123|do {}|\nmiss|abc|do {}|\nmanual|num123|do {}|manual",
        );
        let hits = s.auto_commands("value num123 here");
        // 命中正则 + 勾了自动的才算；manual 的和没命中的都排除。
        assert_eq!(hits.len(), 1, "只有 hit 该被自动触发");
        assert_eq!(hits[0].name, "hit");
        // 空正则的命令视为匹配一切，但必须 auto。
        s.commands = Settings::parse_commands("all||run {}|");
        assert_eq!(s.auto_commands("whatever").len(), 1);
    }
}
