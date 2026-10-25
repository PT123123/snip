# CopyQ 功能对照（snip 0.1.2 起草，0.1.5 之后攒在工作树里，随 0.1.8 一起发版）

这一轮把 [CopyQ](https://github.com/hluk1/copyq) 的功能集也搬进 snip：`Settings` 新增 8 项，全部默认关闭，
和 Ditto 那一轮共用同一道总闸（`Config::active()`），关着的时候运行行为和 0.1.2 加 CopyQ 之前完全一致。
新加的开关集中在设置窗口新增的「标签与命令」标签页里。

搬过来的都做了能落到 snip「单窗口 + 托盘 + JSON 存储」形态上的等价实现；落不下的（脚本引擎、X11、皮肤等）
写在最后「明确没做的」一节，含理由。

## 总闸照样覆盖这批

Ditto 那轮的机器门 `master_switch_off_disables_every_new_feature` 已扩到把 CopyQ 这 8 项也一起钉住：
`enabled == false` 时即便把 `tabs_enabled` / `encrypt_history` / `cli_control` 等都写进配置，
[`Config::active()`](src/config.rs#L423) 仍然返回全默认的 `Settings`。

## 对照矩阵

「标签页」指设置窗口的 Tab；这 8 项除数值型外全是关。

### 多标签历史（CopyQ 的 Tabs / Move to tab）

| CopyQ 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 每个标签一份独立历史 | `tabs_enabled` + `tabs` | 标签与命令 | [src/config.rs:544](src/config.rs#L544) `tab_names`，[src/store.rs:87](src/store.rs#L87) `tab_file` |
| 运行期切标签（不重启） | — | 主界面标签条 | [src/store.rs:172](src/store.rs#L172) `use_tab`：先落盘当前、再读目标 |
| 记住上次停在哪个标签 | — | — | [src/main.rs:3300](src/main.rs#L3300) `read_active_tab`（`active-tab.txt`） |
| Ctrl+Tab 循环 / Ctrl+1..9 直达 | — | 主界面 | [src/main.rs:3281](src/main.rs#L3281) `switch_tab` |
| Move to tab（把一条挪进别的标签） | `tabs_enabled` | 右键 → 移入其他标签 | [src/store.rs:201](src/store.rs#L201) `move_to_tab`（换 id，避免跨标签撞号） |

标签存成 `tabs/<名>.json`（默认标签仍是 `history.json`），图片位图共用 `img/` 目录不按标签分。
关着多标签时 `tab_names()` 返回单个空串，面板就是一份历史，和升级前一样。

### 附注 / 标签筛选 / 视图隐藏（CopyQ 的 note、标签过滤、Hide items）

| CopyQ 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 给条目写一条附注 | `notes_enabled` | 标签与命令 + 右键「写附注」 | [src/store.rs:599](src/store.rs#L599) `set_note`；`Entry.note` 落进 JSON，导出/备份都带上 |
| 按标签筛选列表 | `tags_enabled`（Ditto 轮已有） | 主界面贴片 | [src/main.rs:3442](src/main.rs#L3442) `apply_tab_bar` 灌贴片行，[src/main.rs:2634](src/main.rs#L2634) `render` 按 `tag` 过滤 |
| Hide items（命中的这一屏不显示，但仍记录） | `hide_pattern` | 标签与命令 | [src/config.rs:562](src/config.rs#L562) `hides`；非法正则退化成子串 |

### 自动命令（CopyQ 的 Commands）

| CopyQ 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 内容命中正则就自动跑一条命令 | `commands` | 标签与命令（多行框） | [src/config.rs:178](src/config.rs#L178) `ClipCommand::parse_line`，[src/config.rs:578](src/config.rs#L578) `auto_commands` |
| 命令执行后不把这条存进历史（Remove） | `commands` 的 `remove` 旗标 | 标签与命令 | [src/main.rs:5464](src/main.rs#L5464) 捕获线程判 `remove` |

命令行格式 `名称|匹配正则|命令|旗标`（对应 CopyQ 的 command 文件），命令里的 `{}` 换成临时文件路径，
沿用了 Ditto 轮 `on_copy_command` 的同一套「不把复制内容拼进命令行」约定；每条命令写自己的 `cmd-<n>.txt`，
一条内容同时命中多条时不会互相覆盖。旗标：留空 = 自动执行，`manual` = 只手动跑，`remove` = 跑完不入库。
多行框 <-> `Vec<ClipCommand>` 走 [`parse_commands`](src/config.rs#L586) / `join_commands` 往返。

### 隐私与控制

| CopyQ 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 跳过被标记为私有的剪贴板 | `skip_excluded_formats` | 标签与命令 | [src/win32.rs:512](src/win32.rs#L512) `clipboard_marked_private`，[src/main.rs:5451](src/main.rs#L5451) 捕获线程整轮跳过 |
| 历史文件静态加密 | `encrypt_history` | 标签与命令 | [src/win32.rs:399](src/win32.rs#L399) `protect_bytes`（DPAPI，当前用户范围，零新依赖） |
| 命令行控制常驻实例 | `cli_control` | 标签与命令 | [src/cli.rs:20](src/cli.rs#L20) `run_cli`，[src/config.rs:359](src/config.rs#L359) `send_ctl` |

- **私有格式**：Chrome/Edge/1Password 复制口令时会挂一个叫 `Clipboard Viewer Ignore` 的剪贴板格式，
  Ditto 和 CopyQ 都按这个约定跳过。这里只问格式在不在，不 `OpenClipboard`，不碰内容。
- **加密**：给密文加 `SNIPENC1` 魔数头（[src/win32.rs:395](src/win32.rs#L395) `is_encrypted`），
  这样能一眼分辨「密文」和「升级前留下的明文 `history.json`」，不靠解析失败去猜。关掉加密再存一次会落回明文。
  解不开（换了 Windows 用户 / 换了机器 / 数据被改）时 `read_history` 返回空表**但不删文件**，用户可以关掉加密再读回来。
- **命令行控制**：`snip.exe <命令>` 是第二个进程，通过数据目录里的 `ctl.txt` 信箱（`<epoch>\n<命令>`，10 秒过期丢弃）
  把动作投递给常驻实例，走文件而不是命名管道——不引新依赖，也不用处理管道权限。
  `show`/`hide`/`toggle`/`add`/`monitor`/`tab` 经信箱执行；`count`/`list`/`read` 直接读磁盘当前标签，不叫醒常驻实例。

### 多选与合并（CopyQ 的 multi-select / Copy / Merge into one item）

| CopyQ 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 勾选多条一起动作（多选模式） | `multi_select` | 组织 | [src/main.rs:3671](src/main.rs#L3671) `toggle_multi`，搜索行的 ☑ [src/main.rs:3671](src/main.rs#L3671) |
| 单击/空格勾选，Ctrl+A 全选当前一屏 | `multi_select` | — | [src/main.rs:3672](src/main.rs#L3672) `toggle_mark`、[src/main.rs:3687](src/main.rs#L3687) `mark_all` |
| 复制选中（写剪贴板，不收起面板） | `multi_select` | — | [src/main.rs:3847](src/main.rs#L3847) `copy_marked` |
| Merge into one item（多条并成一条） | `multi_select` | — | [src/main.rs:3821](src/main.rs#L3821) `merge_marked`，拼接走 [src/main.rs:2763](src/main.rs#L2763) `join_texts` |
| 批量删除 | `multi_select`（+ `confirm_delete`） | — | [src/main.rs:3787](src/main.rs#L3787) `delete_ids` |
| 撤销这次删除/合并 | — | — | [src/main.rs:3752](src/main.rs#L3752) `undo_last` + [src/store.rs:463](src/store.rs#L463) `detach`/`restore` |

和 CopyQ 的差别说清楚：

- **勾选名单是「这一轮的」**。退出多选（Esc 或「退出多选」）就清空；切标签也清空——名单和撤销快照记的都是
  id，跨标签留着会把另一个标签里的同序号条目当成目标。
- **「全选」只勾当前看得见的那些行**（搜索/筛选后的结果），不是整份历史。看不见的条目被一起删掉是最难发现的事故。
- **合并的顺序 = 勾选的先后**，不是列表顺序；分隔符沿用「序列分隔符」那一个设置（[src/main.rs:2753](src/main.rs#L2753) `sep_of`），
  和粘贴序列粘出来的串完全一致——由 `join_texts_keeps_the_given_order_and_separator` 钉住。
- **合并只搬文本**。剪贴板一次装不下一批位图，勾多条时一律按各条 `text` 拼接（图片条目拼进去的是
  「图片 800x600」这行描述，和 Ctrl+单击序列那套取舍一样）。
- **删除/合并留一条退路，且只留最近一条**。浮条写在动作条下面（不进顶栏），文案就是这次动作的反面
  （「已删除 3 条」「已把 4 条合并成一条」），点「撤销」按删除前记下的原下标放回原位。
  位图文件在这条退路作废（点 ×、或被下一次删除/合并顶掉）之后才真删，
  所以撤销回来的图片条目不是空引用——`detach_restore_and_discard_files` 分别钉了这两半。
  放回顺序由 [src/store.rs:475](src/store.rs#L475) `restore` 按原下标**从小到大**插入；先插靠后的会把靠前的顶偏，
  测试直接比恢复后的 id 序列。
- 关掉 `multi_select` = 顶栏没有 ☑、单击行为回到「只选中不粘贴」，一个键都不多吃。

## 实测门（真跑，不是离线断言）

release 编成 GUI 子系统，命令行输出要能看见得先接上父控制台
（[src/win32.rs:372](src/win32.rs#L372) `attach_parent_console`，`AttachConsole(ATTACH_PARENT_PROCESS)`）。
这一条专门靠 release 包跑，debug 是 console 子系统测不到 attach 路径。

本机 `cargo build --release`（Finished 行 + `target/release/snip.exe` 时间戳为准，不信 exit 0）后从 Git Bash 起 release exe 实测：

- `snip.exe help` 有完整中文用法输出——证明 GUI 子系统里 `attach_parent_console` 接上了父控制台。
- `snip.exe count` → `7 条`，只打印一次（EOF 判定对）；`snip.exe list --limit 5` 列出 id + 摘要；`snip.exe read <id>` 打全文、读不存在的 id 给「当前标签里没有这条」的人话。
- 未开 `cli_control` 时 `snip.exe show` 明确报错，不会假装常驻实例收到了。
- 临时把 `enabled` + `cli_control` 打开后 `snip.exe show` 写出 `ctl.txt`，内容就是 `<epoch>\n<verb>`，与常驻实例消费格式一致（测完已把 `settings.json` 原样还原）。
- 信箱线格式抽成了单一入口 [`Config::parse_ctl`](src/config.rs#L383)，生产端（`send_ctl`）和消费端（`main.rs` 的 `take_ctl`）都走它，改一边就 FAIL；由 `ctl_wire_format_roundtrips_and_expires` 钉住新鲜取回 / 10 秒过期丢弃 / 非时间戳首行不认。
- 加密往返、多标签往返、附注落盘、`move_to_tab`、命令旗标往返、视图隐藏退化匹配：都在单测里钉住
  （`cargo test` 78 项，见 [src/store.rs](src/store.rs) 尾部与 [src/config.rs](src/config.rs) 尾部）。

## 明确没做的

| CopyQ 功能 | 为什么 snip 不做 |
|---|---|
| JavaScript 脚本引擎（`copyq` API、标签页脚本、命令 Import/Export 脚本） | snip 的定位是「比 Ditto 小一个量级」的常驻工具，不养一个内嵌 JS VM。自动化走 `commands` 的命令行（`{}` 换临时文件）已经覆盖「复制后触发外部程序」这条主用法 |
| X11 的 primary / clipboard 双选择集 | 只在 Linux 有意义；snip 是 Windows 专用 |
| Qt 样式表 / 主题皮肤、系统托盘通知 | snip 没有 Qt 那层皮肤：皮肤是 Slint 的 fluent style，深浅在运行期推给 `Palette.color-scheme`，另有 9 套自绘配色（深色 8 + 浅色 1，见 [APPEARANCE.md](APPEARANCE.md)）——能换色，但没有 CopyQ 那种吃任意 `.qss` 的扩展面。托盘通知不是这套「单窗口 + 托盘」形态的交互 |
| Session（保存/恢复一整套标签与内容快照） | 与 snip 的「JSON 历史 + 导出/导入 + 备份」重叠；导出/导入已经能搬运整份状态，不再单立一份 session 格式 |
| 目录同步 / 网络共享历史 | 涉及多机一致性与凭据，超出个人剪贴板管理器的边界；真要跨机同步，把数据目录设成便携模式放同一网盘即可（`portable` / `profile` 已支持换目录） |
| 全局「粘贴为纯文本 / 富文本」二次编码 | CopyQ 靠 Qt 的 MIME 树做富文本往返；snip 的存储是文本 + 图片位图 + 文件列表三通道，没有富文本 MIME 树可编码 |
