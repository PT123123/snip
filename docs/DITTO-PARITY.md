# Ditto 功能对照（snip 0.1.2）

Ditto 设置页里的功能，能落到 snip 这种「单窗口 + 托盘」形态的都搬过来了。这一轮把 `Settings` 扩到 48 项、
分在 7 个标签页里，其中 42 项是新加的。新加的这些默认全是关——两个例外是数值型的
`clip_lines`（1 行）和 `paste_delay_ms`（60 毫秒），它们等于升级前写死的行为，不算开了功能。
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

## 对照矩阵

「标签页」指设置窗口的 Tab；「默认」除 `max_entries`/`always_on_top`/`hide_on_blur` 这几项 0.1.x 老行为外，全是关。

### 捕获（对应 Ditto 的 Options → General / History）

| Ditto 功能 | snip 开关 | 标签页 | 实现位置 |
|---|---|---|---|
| 记录图片剪贴板 + 缩略图 | `store_images` | 捕获 | [src/main.rs:2278](src/main.rs#L2278) `grab_image` |
| 记录复制的文件（CF_HDROP） | `store_files` | 捕获 | [src/store.rs:319](src/store.rs#L319) `add_files` |
| Ignore Duplicates（重复项上移而非新增） | `keep_duplicates` | 捕获 | `src/store.rs` `add()` 的去重分支，受 `Policy::keep_duplicates` 控制 |
| Ignore Consecutive Duplicates | `keep_back_to_back_duplicates` | 捕获 | 同上，`Policy::keep_back_to_back` |
| Max Clip Size（单条体积上限 KB） | `max_clip_kb` | 捕获 | [src/config.rs:538](src/config.rs#L538) `within_size_cap` |
| Expire clips after n days | `expire_days` | 捕获 | [src/store.rs:240](src/store.rs#L240) `prune_expired` |
| 忽略这些程序 / 只记录这些程序 | `exclude_apps` / `include_apps` | 捕获 | [src/config.rs:501](src/config.rs#L501) `app_allowed`，按进程名或窗口标题关键词 |
| 内容命中就不记录（正则） | `ignore_patterns` | 捕获 | [src/config.rs:521](src/config.rs#L521) `content_ignored`；非法正则退化成子串，不会整条链失效 |
| 忽略过快的一串变化 | `debounce_ms` | 捕获 | [src/main.rs:2984](src/main.rs#L2984) 捕获线程里的 `debounced` |
| Pause Copying（托盘一键停记录） | `capture_paused` | 托盘 | [src/main.rs:1986](src/main.rs#L1986) `set_capture_paused`，托盘菜单项在 `run_ctl` 附近切换 |
| 每条目显示来源程序 | `source` 字段 + `show_meta` | 显示与搜索 | 实测抓到 `source: "chatgpt"` |
| ChaiScript 脚本引擎 | `on_copy_command`（命令行，`{}` 换成临时文件路径） | 捕获 | [src/main.rs:1560](src/main.rs#L1560) `run_on_copy` |

### 显示与搜索（对应 Ditto 的主窗口）

| Ditto 功能 | snip 开关 | 标签页 | 备注 |
|---|---|---|---|
| Case sensitive / Regex search | `search_regex` / `search_prefix` | 显示与搜索 | [src/main.rs:1259](src/main.rs#L1259) `Matcher::build`，[src/main.rs:1343](src/main.rs#L1343) `render` 过滤列表 |
| 粘贴后保留搜索词（连着贴） | `keep_search_after_paste` | 显示与搜索 | [src/main.rs:1514](src/main.rs#L1514) |
| 底部预览窗格 | `preview_pane` | 显示与搜索 | 走只读 `TextEdit`，自带换行与滚动 |
| 按列宽显示几行内容 | `clip_lines`（1..8） | 显示与搜索 | 行文案按「这一格放得下多少」填，见 [APPEARANCE.md](APPEARANCE.md) |
| 显示来源/时间/粘贴次数 | `show_meta` / `show_paste_mark` | 显示与搜索 | |
| Format Filter（文本/图片/文件筛选） | `type_filter` | 显示与搜索 | 主界面 chips |
| Special Paste 变换菜单 | `special_paste` | 显示与搜索 | [src/transform.rs:31](src/transform.rs#L31) 的 15 项，进右键菜单 |

### 粘贴（对应 Ditto 的 Options → Paste）

| Ditto 功能 | snip 开关 | 标签页 | 备注 |
|---|---|---|---|
| Load Clipboard Only（不模拟 Ctrl+V） | `copy_only` | 粘贴 | |
| SendKeys 逐字符打字出去 | `type_paste` | 粘贴 | 绕过禁用粘贴的窗口 |
| 粘贴后补发回车 | `send_enter` | 粘贴 | Ditto 的 Quick Paste 送 Enter |
| Save / Restore Clipboard（贴完还原原内容） | `restore_clipboard` | 粘贴 | [src/main.rs:1481](src/main.rs#L1481) |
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
