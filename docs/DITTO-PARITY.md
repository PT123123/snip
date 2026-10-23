# Ditto 功能对照（snip 0.1.2）

Ditto 设置页里的功能，能落到 snip 这种「单窗口 + 托盘」形态的都搬过来了。这一轮把 `Settings` 扩到 48 项、
分在 7 个标签页里，其中 42 项是新加的。新加的这些默认全是关——两个例外是数值型的
`clip_lines`（1 行）和 `paste_delay_ms`（60 毫秒），它们等于升级前写死的行为，不算开了功能。
另有一道总闸，不勾的话 snip 的运行行为和加这批功能之前完全一致。

> 之后的 CopyQ 那一轮又加了 8 项、第 8 个「标签与命令」标签页，`Settings` 现在共 56 项。CopyQ 功能的对照见 [COPYQ-PARITY.md](docs/COPYQ-PARITY.md)。

不搬的那些写在下面「明确没做的」一节，含理由。

## 总闸怎么生效

配置形状是 `Config { enabled, conf }`，运行期所有代码只从 [`Config::active()`](src/config.rs#L423)
拿生效值。`enabled == false` 时它强制返回一份 `Settings::default()`，只有 4 项 0.1.x 就有的老偏好会透传：
`max_entries` / `launch_at_startup` / `toggle_hotkey` / `store_images`。

这样写的目的是：任何一处调用忘了判断总闸，也不会把新功能打开。有一条单测钉住这个性质
（`master_switch_off_disables_every_new_feature`）。

## 对照矩阵

「标签页」指设置窗口的 Tab；「默认」除 `max_entries`/`always_on_top`/`hide_on_blur` 这几项 0.1.x 老行为外，全是关。

### 捕获（对应 Ditto 的 Options → General / History）

| Ditto 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 记录图片剪贴板 + 缩略图 | `store_images` | 捕获 | [src/main.rs:2229](src/main.rs#L2229) `grab_image` |
| 记录复制的文件（CF_HDROP） | `store_files` | 捕获 | [src/store.rs:319](src/store.rs#L319) `add_files` |
| Ignore Duplicates（重复项上移而非新增） | `keep_duplicates` | 捕获 | `src/store.rs` `add()` 的去重分支，受 `Policy::keep_duplicates` 控制 |
| Ignore Consecutive Duplicates | `keep_back_to_back_duplicates` | 捕获 | 同上，`Policy::keep_back_to_back` |
| Max Clip Size（单条体积上限 KB） | `max_clip_kb` | 捕获 | [src/config.rs:538](src/config.rs#L538) `within_size_cap` |
| Expire clips after n days | `expire_days` | 捕获 | [src/store.rs:240](src/store.rs#L240) `prune_expired` |
| 忽略这些程序 / 只记录这些程序 | `exclude_apps` / `include_apps` | 捕获 | [src/config.rs:501](src/config.rs#L501) `app_allowed`，按进程名或窗口标题关键词 |
| 内容命中就不记录（正则） | `ignore_patterns` | 捕获 | [src/config.rs:521](src/config.rs#L521) `content_ignored`；非法正则退化成子串，不会整条链失效 |
| 忽略过快的一串变化 | `debounce_ms` | 捕获 | [src/main.rs:2922](src/main.rs#L2922) 捕获线程里的 `debounced` |
| Pause Copying（托盘一键停记录） | `capture_paused` | 托盘 | [src/main.rs:1948](src/main.rs#L1948) `set_capture_paused`，托盘菜单项在 `run_ctl` 附近切换 |
| 每条目显示来源程序 | `source` 字段 + `show_meta` | 显示与搜索 | 实测抓到 `source: "chatgpt"` |
| ChaiScript 脚本引擎 | `on_copy_command`（命令行，`{}` 换成临时文件路径） | 捕获 | [src/main.rs:1523](src/main.rs#L1523) `run_on_copy` |

### 显示与搜索（对应 Ditto 的主窗口）

| Ditto 功能 | snip 开关 | 标签页 | 备注 |
|---|---|---|---|
| Case sensitive / Regex search | `search_regex` / `search_prefix` | 显示与搜索 | [src/main.rs:1222](src/main.rs#L1222) `Matcher::build`，[src/main.rs:1306](src/main.rs#L1306) `render` 过滤列表 |
| 粘贴后保留搜索词（连着贴） | `keep_search_after_paste` | 显示与搜索 | [src/main.rs:1477](src/main.rs#L1477) |
| 底部预览窗格 | `preview_pane` | 显示与搜索 | 走只读 `TextEdit`，自带换行与滚动 |
| 按列宽显示几行内容 | `clip_lines`（1..8） | 显示与搜索 | |
| 显示来源/时间/粘贴次数 | `show_meta` / `show_paste_mark` | 显示与搜索 | |
| Format Filter（文本/图片/文件筛选） | `type_filter` | 显示与搜索 | 主界面 chips |
| Special Paste 变换菜单 | `special_paste` | 显示与搜索 | [src/transform.rs:31](src/transform.rs#L31) 的 15 项，进右键菜单 |

### 粘贴（对应 Ditto 的 Options → Paste）

| Ditto 功能 | snip 开关 | 标签页 | 备注 |
|---|---|---|---|
| Load Clipboard Only（不模拟 Ctrl+V） | `copy_only` | 粘贴 | |
| SendKeys 逐字符打字出去 | `type_paste` | 粘贴 | 绕过禁用粘贴的窗口 |
| 粘贴后补发回车 | `send_enter` | 粘贴 | Ditto 的 Quick Paste 送 Enter |
| Save / Restore Clipboard（贴完还原原内容） | `restore_clipboard` | 粘贴 | [src/main.rs:1444](src/main.rs#L1444) |
| Multi Paste（多条按顺序贴完） | `paste_sequence` + `sequence_separator` | 粘贴 | Ctrl+单击加入，Enter 一次贴完 |
| Send keys delay | `paste_delay_ms`（默认 60ms） | 粘贴 | |
| Move To Top On Paste | `move_to_top_on_paste` | 粘贴 | |
| Quick Paste 1..0（直贴第 N 条） | `slot_hotkeys` = Ctrl+Alt+1..9 | 快捷键 | [src/config.rs:323](src/config.rs#L323) `SLOT_HOTKEYS` |
| Copy Selection 快捷键（主动抓选区） | `capture_selection_hotkey` | 快捷键 | 按下先向前台窗口补发 Ctrl+C，再记录 |

### 条目组织（对应 Ditto 的右键菜单）

| Ditto 功能 | snip 开关 | 标签页 |
|---|---|---|
| Sticky / Never Auto Delete | 置顶（右键「置顶」） | 无独立开关 |
| Edit Clip 内容 | `edit_clips`（另有 F2） | 条目 |
| 分类 / Quick Access Groups | `tags_enabled`（右键设置标签） | 条目 |
| New Clip（手写一条片段） | `new_clip`（另有 Ctrl+N、托盘项） | 条目 |
| 删除确认 | `confirm_delete`（按两次 Delete） | 条目 |
| Save clip to file | `save_clip_file` | 条目 |
| 浏览器搜索选中内容 | `web_search` | 条目 |
| 托盘列出最近 N 条 | `tray_clip_count`（0..15） | 条目 |
| Paste Count 统计 | `paste_count` 字段 + `show_paste_mark` | 显示与搜索 |

### 主窗口位置与数据

| Ditto 功能 | snip 项 | 标签页 |
|---|---|---|
| Position at cursor / 固定位置 | `show_at_cursor` | 常规 |
| 面板尺寸可配 | `panel_width` / `panel_height`（0 = 默认 480×360） | 常规 |
| Always On Top、失焦收起 | `always_on_top` / `hide_on_blur` | 常规 |
| Select Database（多套历史） | `profile`（`default` 沿用老路径） | 数据 |
| Portable / Ditto.ini 同级目录 | `portable`（数据进 exe 旁 `snip-data/`） | 数据 |
| Backup / Restore | `backup-now`（轮转 10 份）、`export-history`、读数据目录里的 `import.json` | 数据 |

## 明确没做的

- **跨机网络同步 + 传输加密**：Ditto 的招牌之一，但那是常驻服务 + 局域网监听端口的活，
  和 snip「一个 exe、不开监听」的定位冲突。要做就是另一个项目。
- **条目拖出 / 拖入列表**：Slint 1.18 没有对外的拖放投递 API（`Drag&Drop` 只在内部控件间可用），
  自己接 OLE 是另一个数量级的工作。粘贴走 Ctrl+V 已经覆盖同一个用法。
- **SQLite 存储**：换成 `history.json` + 10 份轮转备份。条目上万后没有 Ditto 那种索引查询，
  代价换来的是零依赖和一个能直接看的文件。
- **ChaiScript 脚本引擎**：不内嵌解释器。留了一条 `on_copy_command`：把内容写成临时文件、
  按命令行模板拉起外部程序，等于把「后处理」交给你自己的脚本。
- **独立的几份 copy buffer**：Ditto 有几条与历史分开的暂存槽。snip 不做，
  Ctrl+Alt+1..9 直接取历史前 9 条，同一个用法少一套独立存储。
- **RTF / HTML 富格式保留**：只存纯文本、图片、文件列表三种通道。从 Word 复制带格式的东贴出去会掉格式。
- **皮肤、字体、列宽、透明度自定义**：界面钉死 `fluent-dark`。
- **静态加密**：Ditto 的历史是明文 SQLite（见其 issue #657），本身不落密文。snip 在 Ditto 轮也是明文 `history.json`；
  之后的 CopyQ 轮补了一道可选的 `encrypt_history`（DPAPI，当前用户范围，`SNIPENC1` 魔数头），默认关，
  开了才把历史文件写成密文。没开时两边行为一致，别把「默认」当成优势。细节见 [COPYQ-PARITY.md](docs/COPYQ-PARITY.md)。

## 实测记录（Ditto 轮，2026-10-23）

> 下面是 Ditto 那一轮交付时的快照；CopyQ 轮之后 `cargo test` 现在是 **63 passed / 0 failed**（见 [COPYQ-PARITY.md](docs/COPYQ-PARITY.md) 的实测门）。

- `cargo test`：**48 passed / 0 failed**（`config` / `store` / `paste` / `transform` / `win32` / 主模块）。
- `cargo check --all-targets`：零 warning、零 error，之前两条 dead-code 已靠删掉未用 API 解决。
- 静态审计（脚本枚举，不是人眼看）：`Settings` 的 48 个字段全部在 `config.rs` 之外被消费，
  没有「只在设置页里躺着」的死开关；`SettingsWindow` 的 52 个属性都有 UI 绑定，
  除 `tab-index` / `hotkey-options` / `data-dir-text` / `stats-text` 外都有 Rust 读写对。
- 真跑（`APPDATA` 指到 `%TEMP%\snip-live`，没碰 `%APPDATA%\snip` 的真历史，改前改后字节数一致）：
  - 总闸**开** + `store_files`：`Set-Clipboard -Path` 两个真实文件 → 新条目 `is_file: true`，
    text 是两条绝对路径换行拼接。
  - 总闸**关**（同一份 conf，只把 `enabled` 置 false）：同样的文件复制**没有**产生新条目
    （`is_file: true` 计数不动），而外部程序的文本复制照常记录 —— 老行为没被误伤。
  - 进程 4s 后存活，工作集约 37MB（debug 版，release 不在本轮），WER 无 snip 崩溃事件。

## 待本机人工确认

界面效果机器验不了（不用脚本点桌面 UI）：7 个标签页的实际排版与滚动、右键菜单里 15 项特殊粘贴、
Ctrl+单击多选序列贴出来对不对、F2 编辑、托盘列出 N 条。这些需要你打开看一眼。

## 版本

仍是 **0.1.2**：没 bump 版本号，没装机、没发版。要上线时说一声，整条链一次跑完。
