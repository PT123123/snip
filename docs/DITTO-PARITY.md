# Ditto 功能对照（snip 0.1.2）

Ditto 设置页里的功能，能落到 snip 这种「单窗口 + 托盘」形态的都搬过来了。这一轮把 `Settings` 扩到 48 项、
分在 7 个标签页里，其中 42 项是新加的。新加的这些默认全是关——两个例外是数值型的
`clip_lines`（1 行）和 `paste_delay_ms`（60 毫秒），它们等于升级前写死的行为，不算开了功能。
`store_images` 在 0.1.16 改成默认开：剪贴板面板里一条图都没有时，用户只会当成缺陷，
不会想到去设置里找开关（显式关掉的配置仍被尊重）。
另有一道总闸，不勾的话 snip 的运行行为和加这批功能之前完全一致。

> 之后的 CopyQ 那一轮又加了 8 项、第 8 个「标签与命令」标签页。0.1.7 把 `edit_clips` 撤了
> （编辑条目改成常驻），`Settings` 现在实测 56 项。CopyQ 功能的对照见 [COPYQ-PARITY.md](docs/COPYQ-PARITY.md)。

不搬的那些写在下面「明确没做的」一节，含理由。

## 总闸怎么生效

配置形状是 `Config { enabled, conf }`，运行期所有代码只从 [`Config::active()`](src/config.rs#L423)
拿生效值。`enabled == false` 时它强制返回一份 `Settings::default()`，只有 4 项 0.1.x 就有的老偏好会透传：
`max_entries` / `launch_at_startup` / `toggle_hotkey` / `store_images`。

这样写的目的是：任何一处调用忘了判断总闸，也不会把新功能打开。有一条单测钉住这个性质
（`master_switch_off_disables_every_new_feature`）。

## 自启项跟部署目录对齐

`launch_at_startup` 开时，自启项写在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\snip`。
设置页点「应用」会写一次；主实例每次启动还会读回这条值，跟当前 exe 路径比对，不一致就改正
（关掉开关则删掉旧项）。装机换到 `snip-<版本>` 新目录后，不需要再进设置页点应用。
读写都走注册表 API（`RegGetValueW` / `RegSetKeyValueW`），不拉外部 `reg.exe`。

## 对照矩阵

「标签页」指设置窗口的 Tab；「默认」除 `max_entries`/`always_on_top`/`hide_on_blur` 这几项 0.1.x 老行为
和 0.1.16 起默认开的 `store_images` 外，全是关。

### 捕获（对应 Ditto 的 Options → General / History）

| Ditto 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 记录图片剪贴板 + 缩略图 | `store_images` | 捕获 | [src/main.rs:4275](src/main.rs#L4275) `grab_image` |
| 记录复制的文件（CF_HDROP） | `store_files` | 捕获 | [src/store.rs:319](src/store.rs#L319) `add_files` |
| Ignore Duplicates（重复项上移而非新增） | `keep_duplicates` | 捕获 | `src/store.rs` `add()` 的去重分支，受 `Policy::keep_duplicates` 控制 |
| Ignore Consecutive Duplicates | `keep_back_to_back_duplicates` | 捕获 | 同上，`Policy::keep_back_to_back` |
| Max Clip Size（单条体积上限 KB） | `max_clip_kb` | 捕获 | [src/config.rs:538](src/config.rs#L538) `within_size_cap` |
| Expire clips after n days | `expire_days` | 捕获 | [src/store.rs:240](src/store.rs#L240) `prune_expired` |
| 忽略这些程序 / 只记录这些程序 | `exclude_apps` / `include_apps` | 捕获 | [src/config.rs:501](src/config.rs#L501) `app_allowed`，按进程名或窗口标题关键词 |
| 内容命中就不记录（正则） | `ignore_patterns` | 捕获 | [src/config.rs:521](src/config.rs#L521) `content_ignored`；非法正则退化成子串，不会整条链失效 |
| 忽略过快的一串变化 | `debounce_ms` | 捕获 | [src/main.rs:5462](src/main.rs#L5462) 捕获线程里的 `debounced` |
| Pause Copying（托盘一键停记录） | `capture_paused` | 托盘 | [src/main.rs:5396](src/main.rs#L5396) `tray.on_toggle_pause` 翻转 `cfg.conf.capture_paused`，托盘菜单项声明在 [src/main.rs:2181](src/main.rs#L2181) |
| 每条目显示来源程序 | `source` 字段 + 预览条头部 | 显示与搜索 | 实测抓到 `source: "chatgpt"`；行内不再显示，入口是底部预览窗格那一行 |
| ChaiScript 脚本引擎 | `on_copy_command`（命令行，`{}` 换成临时文件路径） | 捕获 | [src/main.rs:3249](src/main.rs#L3249) `run_on_copy` |

### 显示与搜索（对应 Ditto 的主窗口）

| Ditto 功能 | snip 开关 | 标签页 | 备注 |
|---|---|---|---|
| Case sensitive / Regex search | `search_regex` / `search_prefix` | 显示与搜索 | [src/main.rs:2300](src/main.rs#L2300) `Matcher::build`，[src/main.rs:2634](src/main.rs#L2634) `render` 过滤列表 |
| 粘贴后保留搜索词（连着贴） | `keep_search_after_paste` | 显示与搜索 | [src/main.rs:3193](src/main.rs#L3193) |
| 底部预览窗格 | `preview_pane` | 显示与搜索 | 走只读 `TextEdit`，自带换行与滚动；头部一行「来源 · 时间 · 字数」是来源唯一的界面入口 |
| 按列宽显示几行内容 | `clip_lines`（1..8） | 显示与搜索 | 行文案按「这一格放得下多少」填，见 [APPEARANCE.md](APPEARANCE.md) |
| 显示来源/时间/粘贴次数 | `show_meta` / `show_paste_mark` | 显示与搜索 | 本轮起 `show_meta` 只管**行尾那一列**（时间 · 字数）；来源不再挤进行内，改在预览条头部那一行 |
| Format Filter（文本/图片/文件筛选） | `type_filter` | 显示与搜索 | 主界面贴片 |
| Special Paste 变换菜单 | `special_paste` | 显示与搜索 | [src/transform.rs:31](src/transform.rs#L31) 的 15 项，进右键菜单 |

### 粘贴（对应 Ditto 的 Options → Paste）

| Ditto 功能 | snip 开关 | 标签页 | 备注 |
|---|---|---|---|
| Load Clipboard Only（不模拟 Ctrl+V） | `copy_only` | 粘贴 | |
| SendKeys 逐字符打字出去 | `type_paste` | 粘贴 | 绕过禁用粘贴的窗口 |
| 粘贴后补发回车 | `send_enter` | 粘贴 | Ditto 的 Quick Paste 送 Enter |
| Save / Restore Clipboard（贴完还原原内容） | `restore_clipboard` | 粘贴 | [src/main.rs:3159](src/main.rs#L3159) |
| Multi Paste（多条按顺序贴完） | `paste_sequence` + `sequence_separator` | 粘贴 | Ctrl+单击加入，Enter 一次贴完 |
| Send keys delay | `paste_delay_ms`（默认 60ms） | 粘贴 | |
| Move To Top On Paste | `move_to_top_on_paste` | 粘贴 | |
| Quick Paste 1..0（直贴第 N 条） | `slot_hotkeys` = Ctrl+Alt+1..9 | 快捷键 | [src/config.rs:323](src/config.rs#L323) `SLOT_HOTKEYS` |
| Copy Selection 快捷键（主动抓选区） | `capture_selection_hotkey` | 快捷键 | 按下先向前台窗口补发 Ctrl+C，再记录 |

### 条目组织（对应 Ditto 的右键菜单）

| Ditto 功能 | snip 开关 | 标签页 |
|---|---|---|
| Sticky / Never Auto Delete | 置顶（右键「置顶」）：豁免过期/上限，并在列表里排到最前 | 无独立开关 |
| Edit Clip 内容 | 无开关（0.1.7 撤了 `edit_clips`）：F2 + 右键「编辑内容」常驻，图片行自己不出现 | 条目 |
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

`panel_width` / `panel_height` 这一行 0.1.12 之前是**记了但没真生效**的：那两个数只喂给窗口外壳，
内容列照旧按界面里写死的 480×360 排版，所以把面板调窄只裁掉右边、底栏读数和版本号整条不见。
无头出图通道拍到（`target/snapshots/narrow.png`，316 宽那一档底栏 0 个簇）才知道。
现在尺寸只有一个写入点：[src/main.rs](../src/main.rs) 的 `apply_window_flags`，
界面上再写 `width: 480px` 那种字面量绑定会被 `panel_size_has_one_source` 判红。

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
  图片那一通道单独写了取证与结论，见 [CLIPBOARD-IMAGE.md](CLIPBOARD-IMAGE.md)。
- **皮肤、字体、列宽、透明度自定义**：界面钉死 `fluent-dark`。
- **静态加密**：Ditto 的历史是明文 SQLite（见其 issue #657），本身不落密文。snip 在 Ditto 轮也是明文 `history.json`；
  之后的 CopyQ 轮补了一道可选的 `encrypt_history`（DPAPI，当前用户范围，`SNIPENC1` 魔数头），默认关，
  开了才把历史文件写成密文。没开时两边行为一致，别把「默认」当成优势。细节见 [COPYQ-PARITY.md](docs/COPYQ-PARITY.md)。

## 实测记录（Ditto 轮，2026-10-23）

> 下面是 Ditto 那一轮交付时的快照；CopyQ 轮之后 `cargo test` 现在是 **63 passed / 0 failed**（见 [COPYQ-PARITY.md](COPYQ-PARITY.md) 的实测门）。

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

## 交互修补轮（2026-10-23）

不改功能，只修界面行为。四项都在这轮之后 `cargo test` = 63 passed / `cargo check --all-targets` 零 warning 的门里。

- **失焦收起**：`main.rs` 的 `spawn_focus_watchdog` 改成两段——
  先等自己真的拿到前台（40ms 一探），再开始盯失焦。之前是一上来就盯失焦，
  窗口刚 show、前台还没换手，第一拍就读成「别人是前台」，于是表现为「一启动就消失」。
  要的是「点别的窗口才收起」。
- **hover**：列表行、标签、筛选 chips、标签 chips、菜单行都有 `has-hover` 变色 + 指针光标；
  行底色还叠了当前选中色与序列色（`main.rs` 的列表行）。
  （外观收轻那一轮之后：贴片改成「文字变亮 + 2px 强调色横线」，不再变底色；
  列表行默认不铺色，只有光标/悬停/序列/待删四种状态落色。见 APPEARANCE.md。）
- **动效**：以上底色/边框统一 `animate` 90~120ms + `easing: ease-out`。
  Slint 的 `animate` 不写 easing 就是线性，线性在 120ms 这一档肉眼是「卡」而不是「慢」。
- **右键菜单**：
  - 菜单从鼠标位置弹出：`ClipList` 在 `pointer-event` 里用 `self.absolute-position + self.mouse-x/y`
    算出指针相对主窗体的坐标，随下标一起报给 `item-context-menu`；`ContextMenu` 的 `x`/`y` 是运行时求值的
    绑定（Slint 1.18 在 `show()` 里读它们），所以能跟着光标走，不再钉死在 `8px/40px`。
    之前注释写的「PopupWindow 的坐标只能是字面量」在这个版本已经不成立，改掉了。
    落点用 `Math.max/Math.min` 夹在主窗体内（右/下边缘不够时往回挪），二级菜单沿同一锚点往下偏移被点那行的 `y`。
  - 宽度不再写死 168px——`PopupWindow` 不设 width 会按内容首选尺寸收缩，几个字的菜单不再撑成空条
    （`ContextMenu` 组件）。二级菜单（特殊粘贴、移入其他标签）留固定 196px，因为它们的标签长短不齐，收缩会让每行右边参差。
  - `close-policy` 从 `no-auto-close` 换成 `close-on-click-outside`：这是「关不掉」的根因。
    旧的取值是为了「先执行再关」，但代价是点别处、甚至收起整个面板再打开，菜单还赖在屏幕上。
    菜单项本来就在自己的 `picked` 里显式 `close()`，执行顺序没变。
  - 面板收起时 `hide()` 先调 Slint 侧的
    `close-menus()` 再 hide——`backend-winit` 没实现 `create_child_window_adapter`（只在 i-slint-core 里有默认的
    `None`），菜单是画在主窗体里的子窗口；`close_all_popups()` 只在窗口销毁时调用，光靠热键收起面板会把开着的菜单
    留在 `active_popups` 里，下次打开面板它又冒出来。
    Esc 也改成逐层退出（移入其他标签 → 特殊粘贴 → 主菜单 → 才收窗口）。
  - 新增「复制」行：走 `copy-to-clipboard(int)` 回调，把那条内容直接占住剪贴板、不模拟 Ctrl+V
    （文本/图片/文件三种通道都按 `write_clipboard` 走）。
    等于 Ditto 的 Load Clipboard Only，但不用改全局设置。

一个坑记下来：`public function close-menus()` 在 Rust 侧生成的方法是 `invoke_close_menus()`，
不是 `close_menus()`——Slint 的 `public function` 只出 invoker（见 i-slint-compiler 的
`generator/accessor_names.rs`：Property→get/set，Callback→invoke/on，Function→invoke）。

### 真跑门（`tools/live_smoke.ps1`，2026-10-23）

临时 `APPDATA` 起一个新实例，走信箱 CLI 的 show/hide，逐步枚举该进程的顶层窗口可见性，
不点 UI、不看像素。一轮跑完 `GATE=PASS`：

```
idle        :: 面板 False
show+2s     :: 面板 True
show+4s/8s  :: 面板 True   ← 打开后不会自己消失（看门狗没误伤）
hide+3s     :: 面板 False  ← hide() 里新加的 invoke_close_menus 这条路跑通、进程还活着
reshow+2s   :: 面板 True
RESULT pid=68464 alive=True staysOpen=True closedByHide=True reopens=True history=True wer=0
```

这份证据的边界要说清楚：CLI 的 `show` 不会把面板抬到前台（`FG=pid57764` 一直是别人），
所以它证明的是「不会一打开就没」，**没证明**「点别的窗口会收起」——后者要真的前台交接，只能你手按热键验。
脚本里踩到的两个坑也钉在注释里了：`Diff` 是 PowerShell 内置 `Compare-Object` 的别名、别名优先于同名函数；
窗口枚举的回调必须写在 C# 侧，PowerShell 脚本块当委托跨 P/Invoke 拿回来的 title/class 全空。
另外这轮清掉了 4 个由中途报错泄漏的测试实例（`Stop-Process` 前脚本就抛了）——泄漏的实例会偷走信箱，
下一轮的门全变假红，所以脚本现在把回收放进 `finally`。

## 待本机人工确认

界面效果机器验不了（不用脚本点桌面 UI）：7 个标签页的实际排版与滚动、右键菜单里 15 项特殊粘贴、
Ctrl+单击多选序列贴出来对不对、F2 编辑、托盘列出 N 条。这些需要你打开看一眼。

本轮新增的、只能你眼睛验的三条：右键菜单宽度是否贴着最长标签、点菜单外面/收起面板再打开时菜单是否真的走了、
右键「复制」后去别处 Ctrl+V 贴出来的是不是那条内容。

2026-10-24 这一轮的三条，同样只能眼睛验：
- 右键菜单是否落在指针处（以前恒在面板左上角 8,40）；贴右/下边缘时是否往回挪而不是出面板。
- 特殊粘贴 / 移入其他标签两个二级菜单是否出现在被点那一行上，而不是又跳回左上角。
- 右键「置顶」后那条是否立刻升到列表第一行（`render` 的稳定排序，单测 `pinned_entries_sort_to_the_top` 钉住了顺序与 id 对应关系）。
- 新图标（2026-10-24 重画）在任务栏/托盘/Alt-Tab 里是否还认得出是剪贴板，暗色底上边缘是否看得清。

多选这一轮（要在设置「组织」里打开「主界面多选」才看得见），同样只能眼睛验：
- 顶栏 ☑ 点亮后面板有没有多出「动条」那一条（列表下面一排按钮），关掉设置后是否完全恢复原样。
- 单击一行是否变成打勾（行首方框 + 一圈强调色描边），双击不再粘贴；勾两条以上「合并成一条」才点得动。
- 「复制选中」去别处 Ctrl+V，贴出来的是按勾选顺序、用序列分隔符拼的那一串，而且面板没收起。
- 「删除选中」/「合并成一条」之后浮条是否出现，点「撤销」删掉的几条回到**原来的位置和顺序**（图片条目也要还在）。
- 多选模式里空格勾当前行、Ctrl+A 全选当前一屏、Enter 贴已选、Esc 先退多选再收面板——
  以及此时搜索框打不出空格（空格被模式吃了）。
- 底栏右侧的按键提示是否跟着模式换词。

## 图标：外廓就是剪贴板本身

> **这一节已经被 [APPEARANCE.md](APPEARANCE.md) 的「图标：蓝色剪刀」一节取代。**
> `7e30934` 把图标换成蓝色剪刀（形取自本机 CopyQ，配色与倾角自己定），下面量的是被换掉的那版暖橙剪贴板，
> 留在文档里是为了记下「外缘不能是深色」这条判据怎么量出来的，不代表现在的图标。

`tools/make_icon.py` 重画了一版：形状是主因，配色是被形状逼着改的。

- 旧版「橙色圆角底板 + 里面一个深棕圆角剪贴板」两层同形，等于白占一圈面积；现在**剪贴板主体撑满画布**，
  圆角直接抠成 alpha，外面不再填任何一层，橙色从「底板」交给「主体」自己承担。
- 主体因此不能再是深棕黑（58,42,38）——那正是旧版内层的颜色，它一旦变成外缘，在暗色任务栏上就跟背景糊在一起。
  现在主体是暖橙渐变（255,158,62 → 236,96,18），紧贴内缘再描一道浅琥珀高光（255,208,147），
  **深色只允许留在图形内部**（夹子描边、纸上墨线），不参与外轮廓。
- 纸页从圆角改成直角 + 右上折角，跟主体的圆角外廓拉开形状差，消掉「两层同形」；夹子从「探出主体上沿」
  改成「压在主体上沿内侧」（主体已经贴边，再探出去就被 alpha 裁掉了）。

外缘亮度是量出来的，不是看着说的：沿四条中轴线找第一个不透明像素——
- 直接渲染 `draw_icon(px)`：16px 上 (252,177,99) / 下 (212,104,40) / 左右 (255,127,33)·(255,128,33)；
  24px 上 (255,171,89) / 下 (214,87,19) / 左右 (255,154,72)；64px 与 256px 四边全在 (255,208,147) 以上。
  全场最暗的外缘像素是 **24px 下缘 (214,87,19)，亮度 109**——那是主体下沿那条暖深橙厚度带。
- 从落盘的 `assets/app.ico` 里逐帧读回（Pillow 重采样后）：16/32/64/256 四档边缘最低 (223,121,66)，亮度 139。

两个数都远高于暗色任务栏的 ≈32（3.4 倍 / 4.3 倍台阶），外缘没有任何一处是深色。
注意旧版的外缘本来也是橙色（那是底板的外沿），深棕在**里面一层**；这轮要防的是「把内层撑成外廓之后，
深棕变成了外缘」——所以主体直接换成亮橙，而不是给旧深棕描边。
`.ico` 四档帧与 git 里那份逐帧 md5 全不相同（16/32/64/256 均 changed=True），确认换的是文件不是缓存。

## 版本

### 0.1.17（2026-11-06 发版）：竖图把整个进程带走，缩略图采样除错了宽

0.1.16 装机后常驻进程活了 **33 秒**就没了：WER 留下的是一次 `BEX64`、异常码 `0xc0000409`
（`FAST_FAIL` 家族，参数 7 = `FAST_FAIL_FATAL_APP_EXIT`，正是 release 的 `panic=abort`）。
取证、栈、以及那张触发它的图的字节都在 [CLIPBOARD-IMAGE.md](CLIPBOARD-IMAGE.md)「0.1.16 竖图崩溃」，
这里只记结论：

- **触发器是用户复制的第一张竖图**。dump 里 panic 位置是 `src/store.rs:710:26`，
  现场图 `%APPDATA%\snip\img\247.bin` 是 **449×529 / 950 084 字节 RGBA**，
  panic 原文「the len is 950084 but the index is 950084」——正好差一行。
- **根因是一处除错了分母**：`make_thumbnail` 算纵向采样终点时除了宽 `tw`，
  竖图（`th > tw`）会把行号推到 `h` 之外，`src[o]` 越界。这行代码一直在，
  只是 `store_images` 之前默认关着；0.1.16 把图片捕获改成默认开，等于把这条潜伏路径接到了主流程上。
- **修法**：分母改成 `th`，一处字符；同时补 `portrait_thumbnail_stays_inside_the_source`，
  用 449×529（崩溃现场的真实尺寸）、100×101、400×1000 三档断言缩略图不越界、
  且最后一行确实采到源图底部（不是只断言「没 panic」）。
- **门的自证**：先跑一份逐字节相同的控制副本 → 全绿；再把分母改回 `tw` → 红在预期的那条测试名上，
  报的就是现场那句 `index out of bounds: the len is 950084 but the index is 950084`。
- 端到端：装机后真复制 449×529、50×2000、300×301 三张竖图，
  历史里读回 id 262/263/264，进程仍是同一个 PID 92304，WER 0 条。
- 顺带立了一条跑门规矩：`just clip-image` 要在**常驻停掉**之后跑。它的 250ms 捕获轮询会去开剪贴板，
  把 `busy-native` 那几臂的占用夹具搅成假红；停掉常驻后 11 臂一次全绿。

### 0.1.17 发版链（2026-11-06 01:12 起，每一环都从服务端/进程表读回）

- 版本号只改 `Cargo.toml` 一处：0.1.16 → 0.1.17。
- 门：`cargo test --release` **106 passed / 0 failed / 7 ignored**；
  `just shots` + `just pixels` **21 张图 / 196 组断言 GATE=PASS**；
  `just clip-image` **11 臂全 OK / GATE=PASS**（跑前按上面的规矩停了常驻）；
  `tools\live_smoke.ps1 -NoBlur` 打印 `RESULT pid=7460 ... wer=0`、`GATE=PASS`。
- 产物：`target\release\snip.exe` **10 166 272 字节**、sha256 `893a6c04…4aa3`；
  引擎拷成 `C:\workshop\snip-0.1.17\snip.exe` 后同尺寸同哈希，从产物回读 `FileVersion = 0.1.17.0`。
- 装机：PID **92304** 从 `C:\workshop\snip-0.1.17\snip.exe` 起，`HKCU\...\Run` 的 `snip` 值指向同一个路径；
  历史没丢（`snip count` 从盘上读回 **237 条**，最新三条正是本轮的三张竖图，id 262/263/264）。
- 提交与发布：提交 `00fca1d`；tag `v0.1.17` 是 annotated tag（对象 `f84bb1ca…`，指向 `00fca1d`），
  `git ls-remote --tags` 回读一致；release `https://github.com/PT123123/snip/releases/tag/v0.1.17`
  被标为 Latest，asset `snip-0.1.17.exe` id `RA_kwDOVUsCd84qkkx6`。
- 四份哈希一致才算「发出去的就是刚测过的那份」：服务端 digest（`gh release view`）
  = 重新 `gh release download` 下来的那份 = `target\release\snip.exe` = `C:\workshop\snip-0.1.17\snip.exe`
  = `893A6C047C9B0CD771ACC7E39373FB9EA30E0DF1E474132911AC7D7DA36B4AA3`。
  （第一次回读时 `Get-FileHash` 吃的是 `/tmp/...`，PowerShell 把它当 `C:\tmp\...`，那份哈希是空的；
  换到 `%LOCALAPPDATA%\Temp` 的 Windows 路径才读出数——空哈希不能算一致。）

### 0.1.15（2026-10-27 发版）：把「图片没正确进粘贴板」拆成两个方向量，删掉一跳我自己造出来的死代码

起因是同一句话反馈。这条链有「粘出去」和「记进来」两个方向，之前只盯着一半，
取证过程、十一臂读数、以及**夹具骗过自己五次**都单独写在 [CLIPBOARD-IMAGE.md](CLIPBOARD-IMAGE.md)，
这里只记落进产品的那几处：

- **粘出去一次发三种格式**：`set_clipboard_image` 不再只靠 arboard，走原生 Win32 发
  CF_DIB（BI_BITFIELDS 32bpp、负 `biHeight` 行序不翻）+ CF_DIBV5（alpha 掩码 `0xff000000` + `LCS_sRGB`）+
  注册格式 "PNG"（同一份 RGBA 编 PNG，**尽力而为**，编不出也不挡前两份）。
  上一版改法只写了 DIBV5，等于把 PNG 那份写没了、比原样更差——是「snip 臂三份必须齐全」那条门把它抓红的。
- **开剪贴板的退避**从 arboard 的 5 次 × 5ms（≈25ms）换成 5 次 20/40/60/80/100（最长 300ms）；
  `EmptyClipboard` 没成一个字节都不写；`SetClipboardData` 成功即交所有权、失败才 `GlobalFree`。
- **图片写失败不再静默**：`write_clipboard` 打印并回落到文本——用户那次 Ctrl+V 至少有个结果，而不是「按了没反应」。
- **删掉一整跳死代码**：`read_clipboard_image` / `clipboard_png_bytes` / `read_png_bytes`（连带 `HGLOBAL`/`GlobalSize` 引用）。
  它们是为「剪贴板上只有裸 PNG 时 snip 读不到」加的，而那条缺陷是我的 .NET 夹具造出来的假象：
  arboard 3.7 的 `Get::image` 本来就先读注册格式 "PNG"、读到位图才当兜底。整跳去掉后控制臂照样绿。
- **门**：`just clip-image` 十一臂全部跨进程读回（写侧看格式清单、读侧另起进程），本轮 `GATE=PASS`；
  新增静态门 `clipboard_opens_are_always_closed`（数到 5 处开剪贴板、每处都有关）；
  占用夹具 `probe_hold_clipboard` 改成**带窗口句柄**开——`OpenClipboard(NULL)` 的两个进程根本不互斥，
  这条红过一次才修对。查锁工具进仓库：`just clip-lock`（进程树内 + 经任务计划程序在同个交互会话但树外各试一次）。

本机全机粘不出东西那一段不是 snip 的锅：持有者是别的会话漏下来的一个孤儿 node 采集脚本，
杀掉后第一次复测就 `opened=True`。**「执行环境的锅」要先证再改产品代码**——这句和它怎么证的都在 CLIPBOARD-IMAGE.md。

测试 98 → **103 passed / 0 failed / 7 ignored**（`cargo test --release`，本轮现测）。
出图档数没动（仍是 21 档），像素门 **21 张图 / 196 组断言 GATE=PASS**；
和 0.1.14 那份重出图逐张比：**21 张每张只差 27 个像素**，bbox 5×7 全落在底栏右下角
（480 档 x=463、316 档 x=299、200 档 x=188，y 都是 344..351）= 版本号最后一位数字，
**版式一个像素没动**。这一轮另有一处要留的账：只改 `#[cfg(test)]` 也会改动产物哈希
（panic 位置把源码行号编进了二进制），所以修完夹具后**重出图、重量像素门、重装机**一遍，
下面记录的每个数都指向真正发出去的那颗字节。

### 0.1.15 发版链（2026-10-27 23:12 起，每一环都从服务端/进程表读回）

- 版本号只有一处：`Cargo.toml` 的 `version` 0.1.14 → 0.1.15（界面和托盘读 `env!("CARGO_PKG_VERSION")`）。
- 门与产物：`cargo test --release` **103 passed / 0 failed / 7 ignored**，整份日志里 `warning` 出现 **0 次**；
  23:12:17 落 `target\release\snip.exe` —— **10 165 248 字节**、sha256
  `d795ee6ccd9b1b849c8f8f12fe29c7463163d1ca49538dfa2afc8f8f89bd2951`。
  这一轮有一条新账：**只改 `#[cfg(test)]` 也会换掉产物哈希**（panic 位置把源码行号编进二进制），
  所以修完夹具后重出图、重量像素门、重新装机，下面每个数都指向真正发出去的那颗字节。
- 出图与像素门：用这颗 exe 重出 21 档（23:12:49~50），`measure_shots.py` = **21 张图 / 196 组断言 GATE=PASS**
  （装机后又重量一遍，同数）。和 0.1.14 的重出图（`target/snapshots_0.1.14_regen`）逐张比：
  **21 张每张只差 27 个像素**，bbox 5×7 全在底栏右下角 —— 480 档 x=463、316 档 x=299、200 档 x=188，
  y 一律 344..351，版本号最后一位数字；版式一个像素没动。
- 十一臂取证门：`just clip-image` 装机前一轮（23:12）与装机后一轮（23:2x）**都 `GATE=PASS`**，
  `ARMS arboard=OK snip=OK snip-real=OK arboard-real=OK busy-arboard=OK busy-native=OK
  capture-bitmap=OK capture-png=OK capture-png-raw=OK capture-snip=OK e2e=OK`。
- 真跑门：`tools/live_smoke.ps1 -NoBlur` → `RESULT pid=83488 panel=22022210 alive=True
  staysOpen=True closedByHide=True reopens=True history=False wer=0` → **GATE=PASS**、`CLEANED pid=83488`。
  `history=False` 要说清：这条只是打印、不参与判定，它要那个窗口里真有一次新复制才落文件，
  这一跑没有；0.1.14 那轮量到 `history=True` 是窗口里正好有。**采集线程活着是靠十一臂的
  `capture-*` 四臂证的，不是靠这颗布尔。**
- 装机：`just deploy-workshop` 拷进 `C:\workshop\snip-0.1.15\`，23:12:49、10 165 248 字节，
  sha256 与 target 那份逐字节相同。
- **一处顺序我自己踩了**（脚本注释里第 10 行就写着）：装机起了常驻之后我又去跑 `live_smoke`，
  它走单实例交接、finally 再杀掉自己，跑完这台机器一个 snip 都不剩（回读 `count=0`）。
  补了 `just resident`（`tools/start_resident.ps1`）：起常驻 + 从进程表读回路径 / FileVersion /
  计数 / WER，`-Dir` 不传就按 `Cargo.toml` 算部署目录。**发版链的顺序是「门 → 装机 → 起常驻」，
  门不能放在装机之后跑。** 最终常驻：PID **89356**、`Path=C:\workshop\snip-0.1.15\snip.exe`、
  `FileVersion=0.1.15.0`、`ProductVersion=0.1.15.0`、`SNIP_COUNT=1`、`WS 24.0MB / priv 4.7MB`、
  `cpu=0.078s`、WER 命中 **0 行**（读法是 `(Get-Item $p.Path).VersionInfo`，不是进程对象那个空串坑）。
- 历史没丢：`%APPDATA%\snip\history.json` 122 957 字节、按 `"id":` 数 **139 条**（0.1.14 那轮 83 条，
  中间这两天别的会话也写过），mtime 23:29:27 是这次常驻交接落盘的；
  其中 `"kind":"image"` **0 条** —— 本机 `store_images=false` 的形状，不是这次改坏了。
- 隐私四层（提交前）：工作树 + 那 8 个未跟踪新文件、staged diff（16 个文件、+1779/−23）、
  提交说明本身、`git log origin/main` 已公开历史各扫本机用户目录路径 / 邮箱 / QQ / 长数字 / token 字样
  —— **命中数都是 0**；新增行里唯一 ≥9 位的数字是 `-2147024891`（windows-rate 的 `HRESULT`，就是 0x80070005）。
  文档里出现的路径只有 `C:\workshop\…`（0.1.13 起就已公开、不含用户名）和 `...\housing\.local\beike-profile`
  这种带省略号的形式。
- 提交：`3d98495c369b4920450948289559eeffbe9f4ce7`，author/committer 都是那枚 noreply；
  `git push origin main` = `edded74..3d98495`；附注 tag `v0.1.15` 对象
  `5d8c3b84d02f1528505b0155f7f3ee25c17ba1f9`（本地 `git cat-file -t` = `tag`）。
  服务端读回：`refs/heads/main` = 3d98495、`refs/tags/v0.1.15` = 5d8c3b84，
  `gh api .../git/tags/5d8c3b84` 的 `.object.sha` = 3d98495（指回这颗提交）。
- release：<https://github.com/PT123123/snip/releases/tag/v0.1.15> 服务端读回
  `databaseId=425640541 isDraft=false isPrerelease=false published_at=2026-10-27T15:28:35Z
  target_commitish=main`；资产 `snip-0.1.15.exe`（`id=682006107`）
  **size=10 165 248、state=uploaded、digest=sha256:d795ee6c…2951**。
  再用 `gh release download v0.1.15 --dir <临时目录> --pattern snip-0.1.15.exe` 把字节从服务端拉回来重哈希：
  服务端资产 / `target\release\snip.exe` / `target\release-asset\snip-0.1.15.exe` / `C:\workshop\snip-0.1.15\snip.exe`
  **四处同一个数**。（上一轮那条直接 curl 下载 URL 的读法在本机代理下超时，不算证据；走 `gh` 的 API 通道。）

### 0.1.16（2026-11-06 发版）：图片默认就记进历史，自启项跟着部署目录走

起因还是那句话，但这次读数指向设置而不是写入链：`%APPDATA%\snip\settings.json` 里
`store_images=false`，历史 **216 条 / `is_image` 0 条**，捕获线程在 `s.store_images` 判断处
根本没进图片分支——0.1.15 修的是「选中图片后粘出去」，两件事不是一个方向。打开开关后用
另一个 PowerShell 进程原生 `SetClipboardData` 只发裸 PNG 复制 256×256 图，2 秒后历史
**221 条 / 图片 5 条**（重启时剪贴板里原有的两张被补抓，`source` 读作 `zcode` / `screencapture` /
`quire-gpui`），`img/<id>.bin` 与 `<id>_t.png` 都在盘上。

- `Settings::default().store_images` 改为 `true`；显式存成 `false` 的老配置仍按用户选择不记图，
  单测 `images_are_recorded_by_default_even_with_master_switch_off` 同时钉住这两边。
- 出图基线的 `default` 档显式 `base.store_images = false`：图片行版式仍由 `img_on` 单独拍，
  否则默认值一动 21 张图的布局基线全变。
- 同一版还含另一件事：HKCU Run 从调用 `reg.exe` 改成 `RegGetValueW` / `RegSetKeyValueW`，
  常驻每次启动把自启项对齐到当前 exe；装机到 `snip-0.1.16` 后回读 Run 值已经是新路径。
- 门：`cargo test --release` **105 passed / 0 failed / 7 ignored**；像素门 **21 张图 / 196 组断言
  GATE=PASS**；`just clip-image` **十一臂 GATE=PASS**；`live_smoke -NoBlur` →
  `RESULT pid=26460 panel=17761956 alive=True staysOpen=True closedByHide=True reopens=True
  history=True wer=0` → **GATE=PASS**、`CLEANED pid=26460`。
- **一次旧产物假红**：只跑了 `cargo test --release` 就去 `just shots`，用的是上一轮的
  `target/release/snip.exe`（测试只刷 `deps/snip-*.exe`，不动主二进制）。那一轮每档都报
  `row_h=44`、像素门在正文宽度上红了一片；`just build` 重新出包再出图，`row_h=26`、
  **GATE=PASS**。出图/像素门前必须先确认 exe 时间戳和版本号，这条和 0.1.15 记的
  「只改测试代码也会换产物哈希」是同一类坑。

### 0.1.16 发版链（2026-11-06 00:45 起，每一环都从服务端/进程表读回）

- 版本号只有一处：`Cargo.toml` 的 `version` 0.1.15 → 0.1.16（`Cargo.lock` 未跟踪，界面与托盘读
  `env!("CARGO_PKG_VERSION")`）。
- 跑门前先让旧常驻优雅退场：给 `Local\snip.resident.exit` 发一次 `SetEvent`（PID 101800 退出、
  历史落盘），这样 `clip-image` 写进剪贴板的测试图不会污染真实历史。
- 出包：`just build` 落 `target\release\snip.exe`，**10 166 272 字节**、sha256
  `0c5c175b552bec5011f852b936f6918e70d1bac6e2f1906e8e2d9272b40c65f3`。
- 装机：`just deploy-workshop` 拷进 `C:\workshop\snip-0.1.16\`，与 target 那份逐字节相同。
- 常驻：`just resident` → PID **102504**、`Path=C:\workshop\snip-0.1.16\snip.exe`、
  `FileVersion=0.1.16.0`、`ProductVersion=0.1.16.0`、`SNIP_COUNT=1`、
  `WS 24.5MB / priv 4.9MB / cpu=0.344`、WER **0 行**。
- 自启项回读：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\snip` =
  `"C:\workshop\snip-0.1.16\snip.exe"`（启动时自动对齐，没有再点设置里的「应用」）。
- 历史没丢：`history.json` **221 条 / 图片 5 条**，mtime 00:57:12 是常驻启动落盘；
  最上面一条是 `图片 256x256`、`source=zcode`，即本次端到端复制的那张。
- 隐私四层（提交前）：staged diff（6 个文件、+171/−49）、工作树、提交说明、`git log origin/main`
  已公开历史各扫本机用户目录路径 / 邮箱 / QQ / 长数字 / token 字样——**命中数 0**；
  author/committer 都是那枚 noreply。
- 提交：`5d1a37ac61d0bad19d9a72c30757c89aac385fd5`；`git push origin main` = `836dc8f..5d1a37a`；
  附注 tag `v0.1.16` 对象 `50153a69f5ef9cb1b6556a52f97742badaec7fc2`（`git cat-file -t` = `tag`）。
  服务端读回：`refs/heads/main` = 5d1a37a、`refs/tags/v0.1.16` = 50153a69。
- release：<https://github.com/PT123123/snip/releases/tag/v0.1.16> 服务端读回
  `name=snip 0.1.16 — 图片默认就记进历史 isDraft=false isPrerelease=false target_commitish=main`；
  资产 `snip-0.1.16.exe`（`id=714126864`）**size=10 166 272、state=uploaded、
  digest=sha256:0c5c175b…65f3**。`gh release download v0.1.16` 把字节从服务端拉回来重哈希：
  服务端资产 / `target\release\snip.exe` / `target\release-asset\snip-0.1.16.exe` /
  `C:\workshop\snip-0.1.16\snip.exe` **四处同一个数**。

### 0.1.14（2026-10-25 发版）：把旗子挪到窄面板 / 米色底 / 光标行 / 200 宽上，量出一处真缺陷

出图 17 → **19 档**（`marks_narrow` = 316 宽 + 三面旗，`marks_light` = 暖沙 + 旗子），像素门
**19 张图 / 146 组断言 GATE=PASS**（上一段 17/70，空跑下限 60 → 110）。窄面板没事：旗子组按
「离右边缘多远」写断言，480 和 316 量出来同一个偏移（57..15 / 41..16 / 24..15），正文让位 21/48/29px。
**浅色主题那三面旗是看不见的**（真缺陷，用户碰得到）：暖沙 `dim` (125,116,97) 压在米绿底上，最浓墨点
只有 2.69 对比；旗子颜色改成 `Theme.dark ? dim : text` 后 5.83~10.39，深色一个像素没动。
判定 metric 从「中位墨色」换成「最浓那颗墨点」——📌 是空心轮廓字形，中位把每个抗锯齿像素都算成淡墨，
冤枉了好旗子。control：`tools/mutate_flag_shots.py` 5 条变异（`just flag-controls`）+ 改颜色前的旧图
`target/snapmarks_pre` 恰好红那三面旗 + 源码门 2 条（`just layout-controls`）。
一次事故记进 [APPEARANCE.md](APPEARANCE.md)「一次事故」小节：两个 control run 共用同一份
`target/main.rs.gate-backup` 互相踩，把产品修复覆盖成了变异态——harness 现在开 `O_EXCL` 锁，一次只许一个 run。
`cargo test` 98 passed / 0 failed（加锁后重跑确认）。

再往两档：`marks_sel`（光标压在那行三面旗上，`Palette.selection-foreground` 这支颜色从没被量过）、
`marks_skinny`（200 宽 + 三面旗，那 42px 占面板 21%）。**画面都没事**：旗子位 480/316/200 三档
是同一个「离右边缘 57..15」，选中行上旗子最浓墨点对选中蓝底 4.08~4.64。红的是**门自己两条**：
`bands` 的「实心行」判据在光标格上判错（整格底色被当成文字，左边距量到 x=4），修完才发现
`row_sel` 那一档对光标行的正文一直是半瞎的；`flag_glyphs` 的扫描窗按期望位收死，
control 把旗子往右挪 8px 时那颗字直接掉出窗口、红在隔壁那条断言上。
像素门 **21 张图 / 196 组断言 GATE=PASS**（空跑下限 110 → 160），`just flag-controls` 5 → **8 条**全红对了。

### 0.1.14 发版链（2026-10-25 20:42 起，每一环都从服务端/进程表读回）

- 版本号只有一处：`Cargo.toml` 的 `version` 0.1.13 → 0.1.14（界面和托盘读 `env!("CARGO_PKG_VERSION")`）。
- 门与产物：`cargo test --release` **98 passed / 0 failed**；`cargo build --release` 零 warning，
  20:42:37 落 `target\release\snip.exe` —— **10 169 344 字节**、sha256
  `6e39a223cc5c37b89e7cb609910f1aa66932186c1753318b40c65c7b40751b67`。
- 出图与像素门：用这颗新 exe 重出 21 档，`measure_shots.py` = **21 张图 / 196 组断言 GATE=PASS**。
  逐档和 0.1.13 那一份（`target/snapshots_0.1.13`，21 张齐全）比：**21 张全变，每张只有一处差异**，
  `getbbox()` 量出来是 5×7px，落在底栏右下角 —— 480 档 (463,344)、316 档 (299,344)、200 档 (188,344)，
  版本号最后一位数字。**版式一个像素没动**，那颗数字同时证明夹具真把版本属性灌进了界面。
  新增的 `marks_sel` / `marks_skinny` 两档是这次多的那 26 组断言的来源（上一段 19/146 → 21/196）。
- 真跑门：装机前先跑 `tools/live_smoke.ps1 -NoBlur` →
  `RESULT pid=27252 alive=True staysOpen=True closedByHide=True reopens=True history=True wer=0`
  → **GATE=PASS**、`CLEANED pid=27252`（临时实例自己收干净，没占常驻）。
- 装机：`just deploy-workshop` 拷进 `C:\workshop\snip-0.1.14\`，20:45:35、10 169 344 字节，
  **sha256 与 target 那份逐字节相同**。起进程表回读：起之前 `Get-Process snip` 计数 0，
  起后 PID **91792**、`Path=C:\workshop\snip-0.1.14\snip.exe`、WS 24.6MB、`Responding=True`；
  T+20s 仍是同一个 PID（cpu 0.266s、WS 没涨）、`SNIP_COUNT=1`、WER 命中 **0 行**；
  发版链跑完（约 10 分钟后）再读一次：同一个 PID 91792、`resp=True`、WS 24.5MB、cpu 0.359s。
  链尾又静置采了一次 30 秒：`delta_cpu=0.047s`，而 `WorkingSet64` 掉到 **2.4MB**（`PrivateMemorySize64` 4.2MB）。
  窗口收起后系统会把常驻的工作集裁走，24.6 → 2.4 不是「界面没了」也不是泄漏——
  常驻内存要盯 private 的谷底漂移，别拿 WS 当读数。
- 一处读数要说清（我自己的脚本骗了一次）：装机回读打印的是 `ver=`（空串），
  看着像装了个没版本号的包。取证的读法是进程对象的 `$p.FileVersionInfo.ProductVersion`，
  而脚本头挂着 `$ErrorActionPreference='SilentlyContinue'`，属性取失败就静默成空。
  改从磁盘上那颗 exe 读（`(Get-Item $p.Path).VersionInfo`）现测：`FileVersion=0.1.14.0`、
  `ProductVersion=0.1.14.0`（`LegalCopyright` 本来就是空的）。脚本已按这个读法改掉，
  下一轮别再抄 0.1.13 那段的 `Ver=0.1.13.0` 当同一条路径。
- 历史没丢：`%APPDATA%\snip\history.json` 55 379 字节、按 `"id":` 数 **83 条**（0.1.13 那轮 81 条），
  多的两条 `ts` 分别是 20:38:43 与 20:45:54、`source=qoder`，是本轮会话里真采进剪贴板历史的；
  后一条的 mtime 20:45:54 正是这次常驻落盘的（进程起的时刻 20:45:53）——采集线程在新包上活着。
- 隐私四层（提交前）：工作树 + 那 1 个未跟踪新文件、staged diff（9 个文件、+675/−101）、
  提交说明本身、`git log origin/main` 已公开历史各扫一遍本机用户目录路径 / 邮箱 / QQ / 长数字 /
  token 字样 —— **四层的命中数都是 0**；已公开历史里唯一身份是
  `PT123123 <31439216+PT123123@users.noreply.github.com>`。`C:\workshop` 这个部署目录名
  在 0.1.13 就已公开（justfile 与文档），不含用户名，沿用。
- 提交：`c7d99675fecc65d429c3baba378793e2a4ba8d86`（20:49:03），author/committer 都是那枚 noreply；
  `git push origin main` = `3433556..c7d9967`；附注 tag `v0.1.14` 对象 `1fcc4af2d9cffcc71c96afb6d7163dbae460452c`。
  服务端读回：`refs/heads/main` = c7d9967、`refs/tags/v0.1.14` = 1fcc4af2，
  `gh api .../git/tags/1fcc4af2` 确认这是个 `type=tag` 对象且 `.object.sha` = c7d9967（指回这颗提交）。
- release：<https://github.com/PT123123/snip/releases/tag/v0.1.14> 服务端读回
  `id=423400491 draft=false prerelease=false published_at=2026-10-25T12:49:59Z target_commitish=main`；
  资产 `snip-0.1.14.exe`（`id=675036898`）**size=10 169 344、state=uploaded、
  digest=sha256:6e39a223…751b67**。再从服务端把资产拉回本机哈希（`gh release download`）：
  与 `target\release\snip.exe`、`C:\workshop\snip-0.1.14\snip.exe` 是同一个数 —— **四处一致**。
  （先试的直接 curl 那条下载 URL 在本机代理下超时，不算证据；换 `gh` 的 API 通道才拿到字节。）

### 0.1.13（2026-10-25 发版）：把没拍过的屏拍下来，量出八处缺陷，其中两处是修上一处才露出来的

无头出图从 9 档加到 **17 档**：光标行、空历史、搜索无结果、类型筛选、两行 chips、200 宽面板、
多选态、撤销条、行尾旗子——每一档只动一个变量，各自钉一件事。新量的数：`row_sel` 的 2px 竖条
y=130..155 = 52+3×26、选中底色整行铺满 x=2..479；两行 chips 把导航区的线从 y=51 顶到 y=99、
视口 282 → **234**（「一屏 10 条」那句话在 chips 开着时不成立）；200 宽面板搜索框 180px、右余量 13px。

八处缺陷：

- **底栏那句读数被别人的开关关了**（用户可达）：`set_show_status(s.show_meta)`，而那颗开关在设置页
  叫「行尾显示时间与字数」。本机默认关 → 16 档里 14 档的底栏左侧一个字没有，点了类型 chip 之后
  屏幕上没有任何地方说「现在只在看文本」。读数拆出来常驻，内容由 `status_line()` 决定。
- **行尾三颗小旗子里有一颗是零宽哑字形**：✚（U+271A）在这套字体回退里一个像素都不画，
  「这一行进了解列」只剩整行底色。夹进会真渲染的 Text 逐颗量墨迹才换的 ➕（U+2795），
  现在 📌/➕/✔ 各 10px 墨迹、颗间距 16~17px。
- **字宽按 16px 的 em 估、实际 1em=12px**：每颗字白估大 1/3，长 URL 行只画到 x=282 就挂省略号，
  右边空 174px。改成 1em / 0.55em 后同一行 377 / 441（内容列 456 的 80% / 94%），字号写死
  `font-size: 12px` 并由源码门和 `ROW_LABEL_EM` 钉成同一个数。
- **旗子占的宽度一律扣 24px**：一面旗够用、三面不够、8/9 没旗的行白丢 24px。改成 `marks_w(n)`
  = 0/24/39/54，两头卡门（少扣被旗子硬切、多扣的是白丢的内容）。
- **省略号自己不占格**（修完字宽才炸出来）：贪心填到 292/292 再免费挂一颗 12px 的「…」，
  窄面板的单行档被 Slint 折成两行压到下一行槽位上，行距 26 → 14/18/19/26/27。
  `ellipsize()` 倒回去 pop 让位，行正文再配 `wrap: root.lines <= 1 ? no-wrap` + `overflow: elide`
  做结构兜底（新管道 `ClipList.lines`）。
- 另外三处是**量像素的脚本自己错**：`CHIP_ROWS` 漏登记新档、多选条带按「70% 不是底色」认到的其实
  是别的线、序列行底色那根探针在正文变长之后落在字的抗锯齿边上（读出 (136,132,115)）。
  按「先怀疑自己的验证脚本」改门，不是改代码。

一条被推翻的结论也记在案：上一节写的「凡 `animate` 包着的属性，快照里量到的都是改之前的值」
不成立——chip 下划线确实停在起始帧，可列表行 `Theme.seq` 底色（同样 120ms `animate background`）
实拍画得出来。改成「逐条量，落帧就用、没落再换信号」。

测试与门：`cargo test` **98 passed / 0 failed**（91 → +3），`cargo build --release` 零 warning，
`measure_shots.py` **17 张图 / 70 组断言 GATE=PASS**（空跑下限 60）。control 四份留底：
0.1.12 版旧图 53 条红、✚ 时代 + 16px 估宽的旧图 6 条红、改了字宽还没给省略号留格的中间构建
恰好 3 条行距红；源码侧 M4~M8 五个变异逐个咬住，其中 **M7 还抓出我自己写空的一条门**——
第一版断言「估出来的宽度 ≤ 格子宽」在变异下照样绿，改成数「排一遍要占几个视觉行」才成立。
数字与踩坑见 [APPEARANCE.md](APPEARANCE.md) 的「把没拍过的状态拍下来」「把筛选态拍下来」
「行尾那几面小旗子」三节。

### 0.1.13 发版链（2026-10-25 12:38 起，每一环都从服务端/进程表读回）

- 版本号只有一处：`Cargo.toml` 的 `version` 0.1.12 → 0.1.13（界面和托盘读 `env!("CARGO_PKG_VERSION")`）。
- 门与产物：`cargo test --release` **98 passed / 0 failed**；`touch src/main.rs` 强制重编，
  输出里零 `warning`；12:40:43 落 `target\release\snip.exe` —— **10 168 832 字节**、
  `Ver=0.1.13.0 Prod=0.1.13.0`、sha256 `08688E2CE9631CB76B0029451DA1DA54992D96D1250BA47973905D447BAD4494`。
- 出图与像素门：用这颗新 exe 重出 17 档（12:41:03 落盘），`measure_shots.py` =
  **17 张图 / 70 组断言 GATE=PASS**。逐档和 bump 之前那一份比：md5 全变，但
  `ImageChops.difference().getbbox()` 量出来每一张的差异只有一处 ——
  480 档 (463,344)–(467,350) 的 5×7px、316 档 (299,344)–(303)，就是底栏右下角版本号
  最后一位数字（0.1.12 → 0.1.13）。**版式一个像素没动，动的只有那颗版本号**；
  这颗数字也顺带证明夹具真的把版本属性灌进了界面，不是拍的上一轮旧图。
- 真跑门：`tools/live_smoke.ps1 -NoBlur` → `RESULT pid=74940 panel=19598698 alive=True staysOpen=True
  closedByHide=True reopens=True history=True wer=0` → **GATE=PASS**、`CLEANED pid=74940`
  （临时实例自己收干净，没留常驻）。
- 装机：`just deploy-workshop` 拷进 `C:\workshop\snip-0.1.13\`，12:41:58、10 168 832 字节，
  **sha256 与 target 那份逐字节相同** → 起新 exe 并从进程表回读：起之前 `Get-Process snip` 计数 0
  （上一版常驻早就不在了），起后 PID **103736**、`Path=C:\workshop\snip-0.1.13\snip.exe`、
  Ver 0.1.13.0、WS 24.4MB、`Responding=True`；t+20s 仍是同一个 PID（cpu 0.172s → 0.219s、WS 没涨）、
  `snip_count=1`；发版链跑完（约 5 分钟后）再读一次：同一个 PID、resp=True、WS 24.5MB。
- 历史没丢：`%APPDATA%\snip\history.json` 54 896 字节、按 `"id":` 数 **81 条**（与 0.1.12 那轮一致），
  mtime 12:42:07 是这次常驻自己写的。（`ConvertFrom-Json` 在 PS 5.1 上对这个文件抛
  `System.ArgumentException`、`count=1` 是假读数，所以条数改用正则数 `"id":`。）
- 提交：`85f2724207856903e6622313e1ca522a4a4c7760`（12:46:18），author/committer 都是
  `PT123123 <31439216+PT123123@users.noreply.github.com>`；push 前四层扫过（工作树无未跟踪文件、
  staged diff 2270 行、提交说明、`git log -p --all`）——无本机用户目录路径、无 QQ/邮箱、无 token；
  已公开历史里那 7 处 `password` 命中全是 `1Password` 这个产品名（界面文案与注释），不是口令。
- tag 与 release：`git push origin main` = `1062921..85f2724`，附注 tag `v0.1.13` 对象
  `ca1fa67f647320087174d50e231e1cbd94bec624`；从服务端读回 `refs/heads/main` = 85f2724、
  `refs/tags/v0.1.13` = ca1fa67，`gh api .../git/tags/ca1fa67` 确认 tag 对象 `.object.sha` = 85f2724。
  <https://github.com/PT123123/snip/releases/tag/v0.1.13> `draft=false`，资产 `snip-0.1.13.exe`
  **size=10168832、digest=sha256:08688e2c…4494**——与本机 `target\release\snip.exe`、
  `C:\workshop\snip-0.1.13\snip.exe`、`target\snip-0.1.13.exe` 四个数是同一个。

### 0.1.12（2026-10-25 发版）：开了一条无头出图通道，量出三组版式缺陷（九处界面位置）

0.1.11 那一节末尾写的「像素观感本轮仍然无证据」这一轮还上了。本机不许脚本截屏/点桌面 UI，
所以让程序自己画：`SNIP_SNAPSHOT=<目录> snip.exe` 用 `Window::take_snapshot()` 把九档画面
画进像素缓冲再落 PNG，`tools/measure_shots.py` 只负责量。**87 条 `cargo test` 全绿的代码，
在这条通道下判红 53 条。**

- 五处同一个原因：`.slint` 的 `HorizontalLayout` 写了 `alignment: center`，Slint 就不再拉伸子项，
  `horizontal-stretch: 1` 的撑杆当场塌成 0。搜索行（框只横跨 8% 面板宽）、列表行（短行整组居中、
  文字从 x=124 才开始）、多选栏（内容 x=27..453，左右各余 27/26）、撤销条（2px 竖条跑到 x=239）、
  设置页主题卡色块行——最后一处不是看出来的，是补完前四处之后新加的源码门
  `stretch_rods_survive_because_no_layout_alignment` 自己抓的。
- 一处只有像素能看到的真 bug：行尾那一列以前**无条件**占 104px，而 `label_box` 只在列开着时
  才减它。列关掉时长行以为自己还有全宽 → 折成第二个视觉行压到下一行槽位上 →
  「下标 × 行高」的滚动定位错行。实测：置顶那条在 x=318 就换行、右边还空 127px，行距
  `[25, 26, 27, 34]`。改成 `if root.has-rail : Rectangle`（整格不声明，不是留 0 宽），
  钉它的是 `hidden_rail_gives_its_width_back`；修完行距回到 `[25, 26, 27]`。
- 第三组是三处，Slint 的另一条律：**浮在条带 `Rectangle` 上的 1px 通栏细线不写 `y`，会落在条带的
  竖直中间**，不贴顶。三处全中：底栏的线在 y=347（带子 334..359，正从「N 条 · 已复制」和
  版本号那行字中间划过去）、多选栏在 317（带子 300..333）、预览条在 282（带子 230..333，
  切进正文第一行）；只有导航区下面那根写了 `y: 5px`，它落在设计要的 y=51。三处补 `y: 0px;`，
  门是 `band_dividers_declare_their_y`（源码侧，四根线）+ `measure_shots.py` 的 `DIVIDERS` 表
  （像素侧，逐档钉 `[334]` / `[230,334]` / `[300,334]`），control 是 `target/snapshots-line-centered/`。
- 一条取证脚本自己的空跑也是这一处暴露的：多选栏的条带原本按「整行 70% 都不是底色」认，
  而带子里只有上下两道边框够宽——它认到的其实是那根飘到正中的线，**缺陷图上照样绿**。
  改成按「这一行有没有墨」认之后，修好的图认到条带 y=300..323、内容 x=9..471。
- **更正上一节的一个数**：0.1.11 写「一屏 5 条 → 11 条」，那条算术的分母是 `360 − 46 − 26 = 288`，
  少减了导航区下面那 6px 留白带。像素量下来列表视口是 **282px**（线在 y=51 和 y=334），
  `282 // 26 = 10`——单行是 10 条整槽（第 11 条的字形还在，槽位底被裁 4px），开列 9 条没变，
  带图 6 条、三行 4 条。这个数现在写成一个常量 `LIST_VIEWPORT_H`，Rust 的算术门和像素门共用它。
- 量到的数：单行槽位 26px 里文字带起点差 25/26/27，开列 29/30/31，图片行 43/44/45，
  三行档 60/66/73；搜索框 96% 面板宽且与宽度无关（480 与 316 两档同比例）；
  行左边距 12px；行尾列右边缘离右 13px；多选态文字起点 39px = 内边距 12 + 勾选框 18 + 间距 9。
- 通道本身也被门钉住：`snapshot_probe_stays_off_the_resident`（出图必须排在
  `single::acquire()` 之前、夹具必须落在临时目录、必须核夹具行数），四个 control 变异。
- 测试：`cargo test` = **91 passed / 0 failed**（87 → +2 条源码门 +1 条通道门 +1 条分隔线门），
  `cargo build --release` 零 warning，`tools/measure_shots.py target/snapshots` = `GATE=PASS`。
  四份留底的 control 目录（0.1.11 版 53 条红 / 只修撤销条 3 条红 / 幽灵列还在 1 条红 /
  分隔线还没写 `y` 的 10 条红），源码侧九条变异 control 全红。
- 数字与踩坑记录见 [APPEARANCE.md](APPEARANCE.md) 的「无头出图通道」一节。发版链见下面那一节。

### 0.1.12 发版链（2026-10-25 09:00 起，每一环都从服务端/进程表读回）

- 版本号只有一处：`Cargo.toml` 的 `version` 0.1.11 → 0.1.12（界面和托盘读 `env!("CARGO_PKG_VERSION")`）。
- 门与产物：`cargo test --release` **91 passed / 0 failed**，`cargo build --release` 零 warning，
  重出 480×360 夹具后 `measure_shots.py target/snapshots` = **GATE=PASS**（分隔线 `y=[334]`、视口 282px、
  单行 10 / 开列 9 / 带图 6 / 三行 4）。
- 出包：09:05:47 落 `target\release\snip.exe` —— **10 163 200 字节**、`Ver=0.1.12.0 Prod=0.1.12.0`、
  sha256 `5973E373A9D86AA4F6E6E5B5290D8B0265D6F11662ED5154DF1CC11CFD87F075`。
- 真跑门：`live_smoke.ps1 -NoBlur` → `RESULT pid=92040 panel=3806144 alive=True staysOpen=True
  closedByHide=True reopens=True history=True wer=0` → **GATE=PASS**、`CLEANED`；跑完 `Get-Process snip`
  计数 0（临时实例真的清干净了，没留常驻）。
- 装机：`just deploy-workshop` 拷进 `C:\workshop\snip-0.1.12\`，09:08:09、10 163 200 字节，
  **sha256 与 target 那份逐字节相同** → 起新 exe 并从进程表回读：PID 27088、
  `Path=C:\workshop\snip-0.1.12\snip.exe`、Ver 0.1.12.0、WS 24.3MB、`Responding=True`；
  12 秒后仍是同一个 PID（cpu 0.297s → 0.344s，WS 没涨），`snip_count=1`（交接协议把上一版请下去了）。
- 历史没丢：`%APPDATA%\snip\history.json` 54 914 字节、**81 条**（与 0.1.11 装机那轮记录的条数一致），
  mtime 09:08:24 是这次常驻自己写的，不是上一轮的残留。
- 提交：`2caa539378ff69fc0ddcfa8a0a9cfd977b2d7ef7`，author/committer 都是
  `PT123123 <31439216+PT123123@users.noreply.github.com>`；push 前四层扫过（工作树 / staged diff /
  提交说明 / `git log -p --all`）——无邮箱、无 QQ、无 `%USERPROFILE%` 下的本机路径、无 token；
  `__pycache__/` 这轮补进了 `.gitignore`，两个 `.pyc` 没进包。
- tag 与 release：`git push origin main` = `802fc9b..2caa539`，附注 tag `v0.1.12` 对象
  `68e6b89737d98f77009e628b3593f76e6efe4b56`；从服务端读回 `refs/heads/main` = 2caa539、
  `refs/tags/v0.1.12^{}` = 2caa539（`gh api .../git/tags/68e6b89` 也确认 tag 对象指向这颗 commit）。
  <https://github.com/PT123123/snip/releases/tag/v0.1.12> 不是草稿，资产 `snip-0.1.12.exe`
  **size=10163200、digest=sha256:5973e373…f075**——与本机 `target\release\snip.exe`、
  `C:\workshop\snip-0.1.12\snip.exe`、`target\snip-0.1.12.exe` 四个数是同一个。

### 0.1.11（2026-10-25 发版）：紧凑行 + 行尾列 + 撤销条自己收

设计输入查的是命令面板/启动器那一类界面和两条老原则（Rams「尽可能少的设计」、
NN/g 用留白与对齐表达层级 + 瞬时反馈走渐进披露），落到这个主界面上量出来最值钱的是**行高**：
单行条目钉在 56px，360 高的窗一屏 5 条。

- 「来源 · 时间 · 字数」那一行次要文字改成**行尾右对齐一列**（104px，`ROW_RAIL_W`
  ↔ `.slint` 的 `RowLayout.rail-w`），只留「时间 · 字数」；标签走贴片筛选，
  来源挪到**预览条头部那一行**（`preview_meta`）。单行行高 26px（开列 30px），
  有图片下限 44px。一屏 **5 条 → 11 条**（开列 9 条）。
  ——**这个 11 是算错的**：分母用了 `360 − 46 − 26 = 288`，少减导航区下面那 6px 留白带；
  像素量出来视口 282px，整槽是 10 条。更正写在上面那一节。
- 来源那一处不是原计划：文档先写了「预览面板和右键菜单看得见」，回代码里查发现两处都没画，
  等于这轮把来源彻底弄丢了——补了预览条头部一行 + 一条门钉住它的形状和「未知来源」。
- 行高公式从 `.slint` 挪进 Rust 的 `row_height_px()`，界面只吃灌进来的值——
  滚动定位是「下标 × 行高」，公式写两处迟早漂移。
- 撤销条 9 秒自动作废（`UNDO_TTL_MS` + `undo_gen` 代号），旧删除挂着的延时不会收掉刚顶上来的新浮条。
- 预览条以前只在选中变化时刷，而 Slint 的 `current-changed` 只在下标真的变了才发——
  删掉光标那一条之后下标没动，预览继续显示**已经不存在的那条**。改成界面自己记住下标
  （`remember_cursor`）、每次 `refresh()` 按 `preview_target` 重取，门是
  `preview_follows_the_cursor_not_the_change_event`。
- 设置项「行内显示来源与时间」改叫「行尾显示时间与字数」。
- 代价：内容列少了 104px，省略号会比以前早出现。
- 测试：`cargo test` 87 passed / 0 failed（删 1 条旧门、加 7 条版式/时序/来源去处/文档锚点门）。
  `row_height_and_label_box_agree_with_slint` 的 control **第一次是假绿**（门的字面量 needle 命中了自己），
  改运行时拼锚点 + 伴生门后才红在预期那句。门与数字见 [APPEARANCE.md](APPEARANCE.md)。
- 三份 docs 里 47 个 `src/main.rs:行号` 锚点按符号名重新对回代码；其中 2 个本轮改码之前就已错位。
  这次起它不再靠人眼核对——`doc_line_anchors_still_point_at_their_symbols` 会把每个锚点和它左右两侧
  反引号里的标识符配对，要求目标行 ±3 行内找得回来；±3 是它承认的盲区（整体漂 1 行它不响）。
- 发版链（按顺序，每环都是回读的数字，不是计划）：
  `cargo test` 87 passed / 0 failed → `cargo build --release` 零 warning →
  产物 `target\release\snip.exe` **10 140 160 字节**、mtime 2026-10-25 06:17:14、
  `FileVersion`/`ProductVersion` 都回读出 **0.1.11.0**、SHA-256 `b014c0b8…20393` →
  **先跑真跑门再装机**：`tools\live_smoke.ps1` 打印
  `RESULT pid=74928 panel=5572940 alive=True staysOpen=True closedByHide=True reopens=True history=True wer=0`、
  `GATE=PASS`（它按交接协议顶退了本机常驻的 0.1.10 / PID 8428，`finally` 又杀掉自己，所以跑完 `Get-Process snip` 是 0 个）→
  `just deploy-workshop` 拷进 `C:\workshop\snip-0.1.11\`，**拷贝那份 SHA-256 与 target 那份逐字节相同** →
  起新 exe 并从进程表回读：PID 29496、`Path=C:\workshop\snip-0.1.11\snip.exe`、Ver 0.1.11.0、
  WorkingSet 24.3MB、同名进程 0 个（单实例成立）→ 12 秒后独立存活读数
  CPU +0.047s、WS 24.2MB、`Responding=True` → 历史没丢：`%APPDATA%\snip\history.json` 54 914 字节、
  读盘解析出 **81 条**。
- 版本号仍然只改 `Cargo.toml` 一行（0.1.10 → 0.1.11）；界面右下角和托盘那一行小字吃
  `env!("CARGO_PKG_VERSION")`，不需要另外维护。
- 提交与发布（同样从服务端读回，不是「我应该推上去了」）：`c958911` 一个提交把 0.1.8 → 0.1.11
  的全部改动带上，tag `v0.1.11` 与 `main` 都推到 origin（`git ls-remote --tags` 回读
  `refs/tags/v0.1.11 = c958911…`）；GitHub release **v0.1.11** 建好并被标为 Latest，
  asset `snip-0.1.11.exe` 从服务端读回 **10 140 160 字节 / sha256 `b014c0b8…20393`**，
  与本机 `target\release\snip.exe` 和 `C:\workshop\snip-0.1.11\snip.exe` 是同一个数——
  三份一致才算「发出去的就是刚测过的那份」。
- **顺手纠正一处旧说法**：这一节上面把 0.1.9 和 0.1.10 都写成「发版」，但回仓库读服务端一侧发现
  它们只做到了「装机」——`git tag` 是空的、GitHub 上只有 `v0.1.8` 一条 release、
  而 HEAD 的 `Cargo.toml` 停在 0.1.8（0.1.10 一直躺在未提交的工作树里）。
  也就是说那两轮的门与数字是真的跑过、真的装上了，但**提交、打 tag、出 release 三步没做**。
  本轮 `v0.1.11` 一个提交把 0.1.8 → 0.1.11 之间所有改动一起带上，
  它是第一个真正覆盖这三版的公开发布；往后写「发版」必须四步齐（提交 + tag + release + 装机）。
- 像素观感本轮仍然无证据：装上去之后人眼还没判过 26px 这一行矮不矮、省略号比以前提前多久出现、
  撤销条 9 秒读不读得完。

### 0.1.10（2026-10-25 装机；提交 / tag / release 迟至 0.1.11 才补）

发版号 0.1.10，只为一件事：0.1.9 装上去后「主界面看不到搜索框」。
量过才改——9 套主题的 `field`/`bg` 对比 **1.02–1.08**、`border`/`bg` **1.40–1.61**，
透明底加一条 1.5:1 的 1px 下划线等于没画。搜索框改回直角 1px 描边 + `field` 槽底，
`border` 色位整体拉到 ≥ 2.2（列表分隔线、底栏细线、设置卡片边、菜单框一起跟着清楚），
列表上方补一条通栏 1px 细线。色值和门见 [APPEARANCE.md](APPEARANCE.md)「本轮（把搜索框拉回看得见，0.1.10）」。

- 版本号仍只改 `Cargo.toml` 一行；出包后从产物回读 `FileVersion/ProductVersion = 0.1.10.0`。
- 出包：2026-10-25 04:26 `just deploy-workshop`（`cargo build --release` 2m38s、零 warning），
  `target/release/snip.exe` 与 `C:\workshop\snip-0.1.10\snip.exe` sha256 逐字节相同
  （`683ed5e804023931…`，10140160 字节）。
- 测试：`cargo test` 81 passed / 0 failed（第 81 条是新增的 `theme_input_slot_is_visible`）。
  这条门做过 control：把 `moss` 的 `border` 退回旧值 `#313d2b`，门红在 `theme_input_slot_is_visible`
  并报出「moss: border/bg 只有 1.57，1px 细线等于没画」，改回后重新全绿。
- 真跑门 `tools/live_smoke.ps1` 第一轮 `GATE=PASS`（alive / staysOpen / closedByHide / reopens / history 全 True、wer=0）。
  这六行的 `FG=` 全程是 pid76956（不是 snip 自己的 pid），面板照样 `staysOpen=True` ——
  和 0.1.9 那轮「FG 就是自己」不同，这次的「没被收起」不是靠 snip 占着前台撑出来的。
- 装机顺序照上一轮立的规矩：先跑门。门起的实例把常驻 0.1.9（PID 62500）交接等退，`finally` 又杀掉自己；
  随后起 `C:\workshop\snip-0.1.10\snip.exe`（PID 8428 存活，WorkingSet 24.4MB），
  `snip count` 从盘上读回 81 条，历史没丢。
- 0.1.9 那节记录的 `C:\workshop\snip-0.1.9\snip.exe` 保持原样不动，别拿它当「当前外观」。

### 0.1.9（2026-10-25 装机；提交 / tag / release 迟至 0.1.11 才补）

发版号 0.1.9，发的是「外观收轻」那一轮（见 [APPEARANCE.md](APPEARANCE.md)）：主面板收掉圆角与行底色、
设置/动作下沉托盘，加上 0.1.8 之后落在工作树里的蓝色剪刀图标与托盘菜单明暗钉住。

- 版本号 `0.1.9` 仍只改 `Cargo.toml` 一行，`build.rs` 生成 `version.h`、`snip.rc` 打进 PE 资源；
  装机前从产物回读 `FileVersion/ProductVersion = 0.1.9.0`（真读到了，不是推断）。
- 出包：2026-10-25 03:48 `just deploy-workshop`，`cargo build --release` 2m21s、零 warning；
  `target/release/snip.exe` 与 `C:\workshop\snip-0.1.9\snip.exe` sha256 逐字节相同
  （`7527705357d35234…`，10139648 字节）。
- 测试：`cargo test` 80 passed / 0 failed（0.52s）。
- 真跑门 `tools/live_smoke.ps1` 第一轮就 `GATE=PASS`：alive / staysOpen / closedByHide / reopens / history 全 True、
  WER 0 条，且 `show+2s/4s/8s` 三行的 `FG=` 都是它自己的 pid97900 —— 这次没有别的应用抢前台，
  不需要 `-NoBlur` 夹具。
- 按上一轮立的顺序**先跑门、后装机**：门起的实例把常驻 0.1.8（PID 16644）交接等退了，`finally` 又杀掉自己，
  跑完确实一个 snip 都不剩；随后起 `C:\workshop\snip-0.1.9\snip.exe`（PID 62500 存活，WorkingSet 24MB），
  `snip count` 从盘上读回 81 条，历史没丢。
- 顺带记一笔落差：`C:\workshop\snip-0.1.8\snip.exe` 在 10-25 00:17 被图标那一轮重新覆盖过（10160640 字节），
  已经不是 0.1.8 记录里那个 `2b6f994e…`（10128384 字节）。下一轮别再拿 0.1.8 目录里的文件当 0.1.8 的证据。

### 0.1.8（2026-10-24 发版）

发版号 0.1.8，把 0.1.5 之后攒在工作树里的三轮一起发出去：CopyQ 那批开关（标签页 / 附注 / 自动命令 / 隐私与控制，
见 [COPYQ-PARITY.md](COPYQ-PARITY.md)）、9 套主题与通栏三段外观（见 [APPEARANCE.md](APPEARANCE.md)），
以及本轮的主界面多选与合并。git 里 0.1.6、0.1.7 没有各自的提交（HEAD 一直停在 0.1.5 的 `a66173b`），
所以这里只按功能归属写，不再断言哪个功能落在 0.1.6 还是 0.1.7。

- 版本号 `0.1.8`，唯一来源是 `Cargo.toml`；`build.rs` 写 `version.h`，`snip.rc` 把同一个数字打进 PE 资源，
  装机后从产物回读 `FileVersion/ProductVersion = 0.1.8.0` 才算数。
- 出包：2026-10-24 20:59 `cargo build --release`，`target/release/snip.exe` 与部署目录
  `C:\workshop\snip-0.1.8\snip.exe` sha256 逐字节相同（`2b6f994ecf1f5bb8…`，10128384 字节）。
- 测试：`cargo test --release` 78 passed / 0 failed。
- 真跑门 `tools/live_smoke.ps1`（跑的是 `target/release/snip.exe`，与部署包同哈希，测的就是发出去那份）：
  第二轮 `GATE=PASS`（alive / staysOpen / closedByHide / reopens 全 True，WER 0 条）。
  第一轮 `staysOpen=False` **不是回归**：那一轮的 `show+8s` 行 `FG=pid77236` 说明前台被别的进程抢走，
  而 `hide_on_blur` 默认开，看门狗按设计把面板收起了。判这道门时先看每行的 `FG=` 是不是 snip 自己的 pid。
- 装机的顺序坑（这轮踩过）：这道门自己会走 `src/single.rs` 的交接协议 —— 它起的实例把常驻等退，
  `finally` 又按 PID 杀掉自己那个，于是本机一个 snip 都不剩。所以**先跑门、后装机**。
  实际收尾序列：停旧 0.1.7（PID 83460，按 PID）→ 起 0.1.8（PID 93544）→ 两轮门 → 93544 被交接等退 →
  重新起 `C:\workshop\snip-0.1.8\snip.exe`（PID 72512，存活），`snip count` 从盘上读回 65 条，历史没丢。

### 历史：Ditto 那一轮出包时（0.1.2）

当时 **仍是 0.1.2**：没 bump 版本号，没发版。**已装机**（2026-10-23 23:28）：
`just deploy` 出包后拷进版本化的部署目录，目标文件与 `target/release/snip.exe`
sha256 一致（`5926552f…`，9822208 字节），实例 PID 64960 起来后 15s 仍存活、WER 无 snip 崩溃事件。
要正式发版时说一声，整条链一次跑完。

那之后又过了几轮没装机：`target/release/snip.exe` 到 2026-10-24 00:57 已是 `8e431e4e…`（9842176 字节，
含置顶排序 + 菜单跟随鼠标 + 新图标），而部署目录里那个 0.1.2 包仍是 10-23 的 `5926552f…`。
这个落差在 0.1.8 发版时补齐（见上）。
