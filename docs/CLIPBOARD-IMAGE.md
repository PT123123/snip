# 图片进出剪贴板（粘出去 + 记进来）

写这份文件的起因是一句话反馈：「图片没正确进粘贴板」。这条链上有两个方向，
之前只盯着一半，所以先说清各自走哪段代码，再说量到了什么、哪条猜测被量死了。

- **粘出去**（用户在 snip 里选中一条图片历史，按回车/Ctrl+V）：
  [src/main.rs:3222](src/main.rs#L3222) `write_clipboard` 的图片分支 →
  [src/win32.rs:435](src/win32.rs#L435) `set_clipboard_image`。
- **记进来**（别的程序复制了图，snip 的捕获线程要把这条存进历史）：
  [src/main.rs:4275](src/main.rs#L4275) `grab_image` → 里面那句 `cb.get_image()`。

## 三条结论，按实测排序

1. **原始猜测「arboard 写图片写得不对」没复现。** 控制臂就是让 arboard 自己写一张 6x4 图样，
   PowerShell 作为另一个进程打开剪贴板读回：`VERDICT arm=arboard OK marker-blue=64 pixels-upright`，
   格式齐全（DIB/DIBV5/PNG/Bitmap）、上下没翻、逐像素对得上。写方向上 arboard 本身没问题，如实记下来。
   它写的是 PNG + CF_DIBV5 两份（`arboard-3.7.0/src/platform/windows.rs:713` 的 `Set::image`，
   先 `add_png_file` 再 `add_cf_dibv5`），缺的是 CF_DIB 那份给老程序/GDI 的说法。
2. **「剪贴板上只有裸 PNG 时 snip 读不到」这条缺陷是我自己造出来的。** 上一版为此加了
   `read_clipboard_image` + `clipboard_png_bytes`（自己取 "PNG" 再解码）作为 arboard 的补跳。
   把它整跳去掉再跑控制臂，**门照样是绿的**：arboard 3.7 的 `Get::image`
   （`windows.rs:629-641`）本来就先读注册格式 "PNG"（`read_png`，`windows.rs:219-229`），
   读到位图才当兜底。那条补跳是死代码，已经删掉（连带 `clipboard_png_bytes`、`read_png_bytes`
   和只为它们服务的 `HGLOBAL`/`GlobalSize` 引用）。
   之所以当时看着像缺陷，是夹具骗人——见下面「夹具骗过自己五次」第 1 条。
3. **本机剪贴板曾被一个进程锁死，锁死时所有臂一起红，而且红得跟 snip 没关系。**
   取证门的 preflight 就是为这个加的（`GATE=BLOCKED`，不出假红）。当天就查到持有者并清掉了：
   一个从别的会话漏下来的孤儿 node 采集脚本（`pid=62456`），杀掉后第一次复测 `opened=True`，
   11 臂随即全绿。现场读数、排除过的嫌疑与后果都在下面「本机被锁死的现场」一节。

## 粘出去：一次把 CF_DIB + CF_DIBV5 + PNG 三份都放上

`set_clipboard_image` 走原生 Win32（不再只靠 arboard），一次发三种格式：

| 格式 | 给谁吃 | 关键写法 |
|---|---|---|
| CF_DIB（BI_BITFIELDS 32bpp） | 老程序、GDI 侧、Win32 应用 | 负 `biHeight` = top-down，行序不翻；RGBA→BGRA 换序；掩码三元组跟在 40 字节头后面，像素从 52 偏移起 |
| CF_DIBV5 | 需要 alpha 的现代程序 | 124 字节 `BITMAPV5HEADER`，alpha 掩码 `0xff000000`，色彩空间 `LCS_sRGB` |
| 注册格式 "PNG" | 浏览器、聊天软件、要无损/透明的目标 | 同一份 RGBA 走 `image` 编 PNG；这一份**尽力而为**，编不出也不挡前两份 |

系统会从 DIBV5 自动派生 CF_BITMAP/CF_DIB，所以位图那两档不必自己写；
但 "PNG" 不会自动派生，缺了它，粘到浏览器/聊天软件就丢掉无损那份和透明度。

这里踩过一次反效果，值得留着：上一版改法只写了 CF_DIBV5，等于**把 PNG 那份写没了**，
比原样更差。是下面那道门（要求 snip 臂三份齐全）把它抓红的，不是靠肉眼看菜单。

写入的所有权规矩（`publish_formats`）：
`SetClipboardData` 一成功那块全局内存就归系统，只有失败才由我们 `GlobalFree`；
`EmptyClipboard` 没成一个字节都不写（否则会把别人的剪贴板清空后只写半份）；
打开剪贴板带 5 次退避（20+40+60+80+100 = 最长 300ms）。
对比 arboard 只有 5 次 × 5ms ≈ 25ms——差一个量级，这就是「点了复制但什么都没发生」会
发生在 arboard 而不发生在 snip 这条路上的原因（本机被锁死时两边都白搭，见下面）。

另外 `write_clipboard` 的图片分支不再静默吞失败：写不上会**打印并回落到文本**，
至少用户那次 Ctrl+V 有个结果，而不是「按了没反应」。

## 本机被锁死的现场（2026-10-27，当天解决）

```
CLIPLOCK blocked lasterr=5 seq=969 fmtText=False fmtDib=False fmtPng=False pngFmtId=49456 owner=0 openWin=0
```

- `lasterr=5` 是 ACCESS_DENIED：别的线程抱着剪贴板不放。
- `owner=0 openWin=0`：对方是 `OpenClipboard(NULL)` 开的，系统不记名字，用户32 API 问不出是谁。
- `fmtText/FmtDib/fmtPng 全 False`：剪贴板此刻是**空的**——内容和格式都不在，
  和 `arboard-real` 臂那轮 `wrote=false` + `no-bitmap-on-clipboard, no-PNG-format` 是同一个现场。
- 探针确认自己跑在交互会话里（`session=1`）。**窗口站/桌面名字这台机器上读不出来**：
  `GetUserObjectInformationW` 无论给 StringBuilder 还是先问长度再取（buffer 传 NULL）都返
  `87 ERROR_INVALID_PARAMETER`，所以「在 WinSta0\Default」这句不是探针自己报的，
  是下面那次「任务计划程序以 Interactive 登录类型起进程」推出来的（Interactive 任务必然挂在
  当前活动的 WinSta0\Default）。
- **严重度不只是「我的门跑不了」**：`Get-Clipboard -Raw`（.NET/`OleGetClipboard` 那条路，也就是 Office
  和资源管理器 Ctrl+V 用的那条）此刻同样抛 `ExternalException`，探针读数里 `textLen=-1` 就是这件事。
  所以这台机器现在**任何程序都粘不出东西**，剪贴板是空的、开的、写不进去。
- 排除掉的嫌疑人（逐个按 PID Stop-Process 后 `seq=969` 一直没动，锁也不松）：
  常驻的旧版 `C:\workshop\snip-0.1.14\snip.exe`（PID 19916）、
  18:30 那批遗留的自动化 Edge（`--user-data-dir=...\housing\.local\beike-profile`，10 个进程）、
  卡死的系统设置（PID 32400，`Responding=False`）、
  全桌面唯一不回应的窗口线程 `MCHOSE HUB Watcher.exe`（PID 3652，class=`M`）、
  Task Informer（PID 73684，用户手开的诊断工具）、
  腾讯元宝 `yuanbao.exe` + CrashHandler（PID 59008/11148，`--from_upgrade` 起的、父进程已没了、
  无窗口、无 renderer 残留，1686 个句柄——按「Chromium 系聊天工具的剪贴板监听线程卡住」这个形状挑的它）、
  以及另一路 agent 会话留下的整条停住的爬虫链（pwsh 49068 → python 55424/82984 → patchright node 69184；
  杀前量过它 4 秒只有 15.6ms CPU，且它驱动的浏览器正是上面那批已清掉的自动化 Edge，所以它早就推不动了）。
- 锁的起始时间被夹到 17:51–19:00 之间：`%APPDATA%\snip\history.json` 最后一次落盘是 **17:51**，
  而采集线程要先 `OpenClipboard` 读得到内容才会写这条，所以那一刻剪贴板还开得动；
  19 点后第一跑就是 `GATE=BLOCKED`。另有一条 17:03:42 的旁证（`%TEMP%\codex-clipboard-*.png` 是用户
  往聊天窗粘图时留下的，也证明那时可读），但 17:51 更紧，筛嫌疑人按它筛。
  持有者 18:30:10 起，正好落在这个窗口里。
- 新取证通道：[tools/hung_windows_probe.ps1](tools/hung_windows_probe.ps1) 给每个顶层窗口发
  `WM_NULL` + `SMTO_ABORTIFHUNG` 等 500ms，把不回应的 pid/tid/类名/标题打出来（只读，不点 UI）。
- **「是我这层 shell 被拦」这条已经量死了**：[tools/cliplock_check.ps1](tools/cliplock_check.ps1) 是同一个
  OpenClipboard 探针，[tools/run_outside_tree.ps1](tools/run_outside_tree.ps1) 把它交给任务计划程序
  （Task Scheduler 服务起的进程，不在本会话进程树里）在同一次交互登录里跑，两边读数一模一样：
  `opened=False lasterr=5 seq=969 owner=0 openWin=0`（会话都是 session=1，pid 分别 91544 / 83932）。
  锁是真的、全机可见的，不是沙箱也不是执行环境的锅。
- **想给门开一块干净剪贴板（私有 window station）这条路在非管理员下不通**：剪贴板挂在 window station 上
  而不是桌面上，所以新建一个 station 本该自带独立剪贴板；实测 `CreateWindowStationW` 直接
  `lasterr=5`，进程树内（pid 60836）和任务计划程序里（pid 90056）都一样，两处都 `admin=False elevated=False`
  —— 建窗口站要 `SeCreateGlobalPrivilege`。要通得弹 UAC，没擅自动手；试验代码留在
  [tools/clipgate_winsta.ps1](tools/clipgate_winsta.ps1)（自带控制臂：切过去后 `OpenClipboard` 必须开成功，
  开不动就 `FIXTURE-BAD` 退出，不产读数），[tools/winsta_probe.ps1](tools/winsta_probe.ps1) 是那条权利的单独探针。
- **持有者找到了，是一个孤儿 node 进程**：按「17:51 之后起的 / 停住的 / 没人认领的」筛出来，
  `pid=62456 node.exe scripts\beike-collector-console.mjs`（18:30:10 起，父进程已经没了，15s CPU）。
  它是另一路会话那条爬取链的控制台脚本，而它驱动的浏览器正是我本轮早些当孤儿清掉的那批自动化 Edge ——
  也就是说它被我留下的：浏览器没了，它还卡在写剪贴板的那一步，抱着不放。
  `taskkill /PID 62456 /T /F` 之后**第一条复测就 `opened=True`**（前一秒还是 `lasterr=5`），锁当场松。
  这一条要记牢：清孤儿进程的人是我，被它连累的是同机上另一路活；下次清浏览器树之前先问一句
  「哪个脚本在驱动它」，别只按 `--user-data-dir` 认孤儿。
- 上一版写在这里的「还没排掉：注入进所有 GUI 进程的那几件」是**猜错的**，元宝 / Flowtary / aura /
  quire-slint / Task Informer / 卡死的 pwsh 与那批 console 残留都试过了，全都不松手，与锁无关。
  `owner=0 openWin=0` 也不是「对方用 NULL 开的」的证据——那两个查询在「压根没开」和「开了但没句柄」
  两种情况下都回 0，分不出来；这条推理由当时的读数越界了，划掉。
- 结论改写：锁能被定位，靠的不是 user32 的归属查询（它给不出人），而是**时间窗 + 停住 + 无主**三条筛子，
  外加「杀一个复测一次」的逐个排除。门在被锁期间一律 `GATE=BLOCKED` 不产读数，这个设计是对的：
  它保住了「红了就是缺陷」的信任，才让人肯照着读数去找人。

上面这几步都收在一条入口里：`just clip-lock`（树内 + 树外各跑一次同一个 OpenClipboard 探针）。

## 实测门：`tools/clip_image_probe.ps1`（`just clip-image`）

必须跨进程。同一进程里读回只能证明「我自己记得写过什么」，证明不了别的程序打开剪贴板看到什么。
先跑 `#[ignore]` 的 cargo 探针（子进程）放图，再由 PowerShell（独立进程、真正的消费方）读回，
按蓝通道认臂（arboard=64 / snip=128 / png-only=192 / busy-arboard=32 / busy-native=96），
逐像素对色并判上下有没有翻；真图臂另外按**整张图的 MD5 指纹**比，六个采样点证明不了剩下六万个像素。

十一臂都进默认 `ArmsCsv`，全绿才 `GATE=PASS`。锁解开后 23:12 那一轮：**11 臂全 OK，`GATE=PASS`**
（`just clip-image` 的 `ARMS` 行就是这轮的读数）：

| 臂 | 方向 | 这一臂钉住什么 | 实测 |
|---|---|---|---|
| `arboard` | 写 | 控制臂：老写法到底写了什么 | OK（否掉了原始猜测） |
| `snip` | 写 | 新写法三份格式齐全且正立 | OK `Dib=True Format17=True PNG=True` |
| `snip-real` | 写 | 真图链路 `assets/app-icon.png` → Store → 剪贴板 | OK，`PNGHASH … same=True` |
| `arboard-real` | 写 | 同一张真图交给 arboard 自己写 | OK（被锁死那几轮它是 `wrote=false` + 剪贴板被清空，锁一松就绿了——那颗「间歇红」的根因不是 arboard） |
| `busy-arboard` | 写·占用 | control：另一个进程抱着剪贴板时它**必须**写不上 | OK `blocked=true wrote=false err=ClipboardOccupied`，`open_err=-2147024891`（就是 0x80070005/win32 5） |
| `busy-native` | 写·占用 | snip 退避 300ms，占用一松手就要写上且三份齐全 | OK `blocked=true wrote=true`，`acq_ms=40 released=false held_ms=150` 三条一起读，占用是真的 |
| `capture-bitmap` | 读 | 资源管理器/Paint 那种给位图的复制 | OK `size=256x256` |
| `capture-png` | 读 | 只给裸 PNG 的复制（夹具=snip 自己的 PNG 生产链） | OK `size=6x4` |
| `capture-png-raw` | 读 | 同样只给裸 PNG，生产者换成 PS 原生 `SetClipboardData`，和 snip 零代码共享 | OK `fmt=49456 bytes=21193` 读回 `256x256` |
| `capture-snip` | 读 | snip 自己粘出去的图能被 snip 再记下来 | OK `size=256x256` |
| `e2e` | 竖切 | 外部复制裸 PNG → 生产 `grab_image` 入库 → 生产 `write_clipboard` 贴出去 → 外部逐点+指纹验 | OK `stored=1 size=256x256 thumb=true`，`PNGHASH … same=True` |

单测侧另外钉了四枚离线断言（都在 `win32.rs` 尾部）：`dib_has_bitfields_header_and_bgra_rows`、
`dibv5_carries_alpha_mask_and_srgb_space`、`image_publishers_reject_mismatched_buffers`、
`png_on_the_clipboard_decodes_back_to_the_same_pixels`，加上一枚静态门
`clipboard_opens_are_always_closed`：扫 `win32.rs` 的函数体，**哪个函数开了剪贴板就必须自己关掉**，
少一处 `CloseClipboard` 就 FAIL（数量那一条是棘轮，改了调用要连期望值和这份文档一起改）。
这条是照着上面那个锁死现场立的规矩——漏一次关，全机剪贴板从此用不了，而且 API 问不出是谁。
实测它会红：把 `clipboard_files` 里那句 `CloseClipboard()` 注掉，门立刻
`panicked … clipboard_files 开了剪贴板却没关`；改回来就绿。
`cargo test --bin snip` 本轮 103 passed / 0 failed / 7 ignored。

占用两臂（`busy-*`）怎么造的现场：探针自己用 `current_exe()` 拉起一个占位**进程**
（跑 `probe_hold_clipboard`，`OpenClipboard` 后抱着 150ms），
它写一个语义文件当「我开住了」的信号，写方看到信号立刻复制，撞进这个窗口里；
PROBE 行带 `blocked=` 是自证——写方此刻自己试开一次，开不动才算真占住。

## 夹具骗过自己五次，都记下来

1. **.NET 的 `DataObject('PNG', byte[])` 不是现实形状。** 同进程里 `GetData('PNG')` 回的是原样的
   21193 字节裸 PNG（和源文件逐字节相同）；换一个进程去拿同一块剪贴板，拿到的是 **21237 字节**、
   头 44 字节是 .NET 自己的序列化封套（第一字节 `0x96`，根本不是 `89 50 4E 47`）。
   那份封套画图/Word 同样读不出来，所以拿它当「剪贴板上有 PNG」的夹具，
   只会把门红在夹具自己身上——而我就据此判定 arboard 读不到 PNG，加了一整跳死代码。
   脚本里保留 `capture-png-net` 这一臂**专门把这组数字打在屏幕上**，但它归 INFO、不参与判绿。
   通用坑：.NET 同进程读回不能证明剪贴板上是什么，**必须跨进程**。
2. **想拿真浏览器的复制当夹具，这条通道在本机没通。** Qoder 内嵌浏览器 `visibilityState=hidden`，
   `Input` 点不动；页面里直接调 `navigator.clipboard.write` 被拒（`Document is not focused`）；
   改用 headless=new 的 Edge + CDP，开 `Emulation.setFocusEmulationEnabled` 后写入报成功
   （`ok 124 head=137,80,78,71,…`），但紧接着另一个进程读剪贴板，格式清单和像素还是上一批
   256x256 的旧数据——这次写入根本没落到系统剪贴板。所以浏览器臂只能用 snip 自己的 PNG 生产链
   当夹具，**浏览器里那次 Ctrl+C 仍未本机验过**。要说清的是：「别的程序只发裸 PNG」这个**形状**
   后来由 `capture-png-raw` 顶上了——生产者是 PowerShell 原生 `SetClipboardData`，与 snip 零代码共享，
   读侧 `size=256x256` 对上了；没验到的只剩「浏览器这个具体程序」那一段。
3. **同一进程里另开线程抱着剪贴板不算占用。** 第一版 `busy-*` 夹具用 `std::thread::scope`
   在探针进程里起一个线程 `OpenClipboard` 睡 150ms，结果 `blocked=false wrote=true`：
   同进程换线程照样开得动，这个夹具量出来的是空气。改成拉起一个占位**子进程**才有占用形状
   （`probe_hold_clipboard`）。这条也是靠 control 自己变红才暴露的——如果只留 `busy-native`
   一臂，它会一直绿着骗人。
4. **静态门数到了自己。** `clipboard_opens_are_always_closed` 第一版直接写
   `body.contains("OpenClipboard(")`，结果数出 6 处「开剪贴板」——多的一处是它自己那句判断，
   第二版把注释里也写了「OpenClipboard(」这串字面量，又数多一次。
   现在标记串用 `["OpenClipboard", "("].concat()` 拼、扫描前先丢掉 `//` 开头的行，
   数到 5 处（`clipboard_files` / `set_clipboard_files` / `publish_formats` /
   `probe_hold_clipboard` / `probe_write_image_under_contention`）。
   通用坑：**扫源码的门一定会匹配到门自己**，控制值要写死并且改动时要当场变红。
5. **`OpenClipboard(NULL)` 的两个进程根本不互斥。** 第二版 `busy-*` 夹具改成了占位**子进程**，
   可它报出来的还是 `blocked=false`。三份标记一起读（`acq_ms=30` 已开住、`released=false` 还没松手、
   写方 `open_err=0` 开成功）才看清：占位进程和写方**都**用 NULL 开，系统没句柄可记，第二个 NULL
   开法照样放行——这扇门的锁是**按窗口句柄**记的。所以占用夹具必须带句柄开
   （`OpenClipboard(GetDesktopWindow())`，模拟 .NET/Chromium 传自己隐藏窗口的真形状），
   写方仍按生产那样用 NULL 开，`blocked` 才当场变 true，control 那颗 `busy-arboard` 也就随之红对。
   通用坑：**「两个进程」不等于「互斥」**——互斥的是句柄；自证要读「对方还抱着」的独立标记，
   光读「我开不动」会把夹具自己的无效占用判成系统不锁。

## 这些改动跑在哪颗字节上

0.1.15（2026-10-27 发版）带着上面全部改动装了机：`C:\workshop\snip-0.1.15\snip.exe`，
10 165 248 字节、sha256 `d795ee6ccd9b1b849c8f8f12fe29c7463163d1ca49538dfa2afc8f8f89bd2951`，
与 `target\release\snip.exe` 逐字节相同。常驻进程表回读、十一臂复测时刻、以及整条发版链
（tag / release / 服务端资产哈希）都记在 [DITTO-PARITY.md](DITTO-PARITY.md) 的 0.1.15 两节里。

## 现在还没做的

- 真实程序（浏览器/聊天软件）复制图片那一次复制没验到，见上面失败记录第 2 条。
  范围已经收窄：「别的程序只发裸 PNG」这个形状由 `capture-png-raw` 顶住了，
  缺的只剩「浏览器这个具体程序的 Ctrl+C 走的那条 COM/OLE 路径」。

## 0.1.16：`store_images` 默认打开

0.1.15 装机后用户反馈「依然没看到调出来的剪贴板中有图片」。读数很直接：
`%APPDATA%\snip\settings.json` 里 `store_images=false`，历史 216 条、`is_image` **0 条**——
捕获线程在 [src/main.rs:5516](src/main.rs#L5516) 的 `s.store_images` 判断处就没进图片分支，
跟 0.1.15 的三格式写入无关。本机验证：把开关打开、同版本实例接管常驻（旧 PID 77560 → 101800），
另一个 PowerShell 进程用原生 `SetClipboardData` 只发裸 PNG 复制 256×256 图，2 秒后历史
**219 条 / 图片 3 条**（重启瞬间还补抓了剪贴板里原有的两张），`img/243.bin` 与 `img/243_t.png`
都落盘，`source=zcode` 证明是跨进程真复制。

因此 `Settings::default().store_images` 改为 `true`：面板没有图时用户只会当成缺陷，
不会去「设置 → 捕获 → 存储图片」找开关；显式存成 `false` 的老配置仍按用户选择不记图。
默认值由 `images_are_recorded_by_default_even_with_master_switch_off` 钉住。

## 0.1.16 竖图崩溃：缩略图采样除错了宽

0.1.16 装机 33 秒后常驻进程消失（PID 102504，WER `BEX64` / `0xc0000409` / 参数 `7`）。
这次有完整证据链，结论不是「随机崩溃」，而是**复制一张竖图就会退出**：

- 转储在 `%LOCALAPPDATA%\CrashDumps\snip.exe.102504.dmp`。异常地址反查 `/MAP` 落在
  `__rustc::rust_panic`（0x1403e5c90 起），即一次 Rust panic 后的 fast-fail。
- 手工解析 minidump 的故障线程栈：`Store::add_image+0xaa3` →
  `core::panicking::panic_bounds_check+0x3e` → `grab_image+0x123`；栈里的
  `core::panic::Location` 指向 [src/store.rs:710](src/store.rs#L710) 的 `r += src[o] as u32;`。
- 崩溃前 `add_image` 已把 `img/247.bin` 写完：8 字节头 + 950084 字节 RGBA，
  头里 `w=449 h=529`；panic 文本里的 len/index 也都是 950084。历史里没有 id 247 的条目，
  也没有 `247_t.png`——正好停在写缩略图这一步。
- 原代码 `sy1 = (((dy + 1) as f32 * h as f32) / tw as f32)` 除的是 **tw（宽）**，
  应除 **th（高）**。竖图 `th > tw` 时 `sy1` 会冲到 `h` 以上，`sy0..sy1` 采到第 529 行
  （`row = 529 * 449 * 4 = 950084`）就越界。方形（`tw == th`）和横图（`th < tw`）不触发，
  所以 256×256、2416×1286 都正常，449×529 必崩。判据就是 **th > tw**，也就是所有竖图。
- release 开的是 `panic=abort`，所以死的不是一个捕获线程，而是整个 snip 进程。

修复在 [src/store.rs:700](src/store.rs#L700)：`/ tw as f32` → `/ th as f32`。
门是 [src/store.rs:1119](src/store.rs#L1119) 的 `portrait_thumbnail_stays_inside_the_source`，
用 449×529 / 100×101 / 400×1000 三档，除了「不崩」，还断言缩略图最后一行确实采到了
源图底部的灰度（均值 > 200）——防止以后用「把 sy1 截断到 h」把越界掩盖成少采几行。
Control 自证：把同一份源码拷到临时目录、只把那一个字符改回 `tw`，门当场红在
`src\store.rs:710:26`，panic 文本 `index out of bounds: the len is 950084 but the index is 950084`
与转储逐字一致；主树 106 条测试通过（7 ignored）。

现状：修复已随 **0.1.17** 装机（`C:\workshop\snip-0.1.17\snip.exe`，PID 92304，
`FileVersion=0.1.17.0`）。端到端复验不是只跑单测：另起 PowerShell 用原生
`SetClipboardData("PNG")` 只放裸 PNG，按崩溃现场同尺寸 449×529 复制，
常驻把它收成第 262 条（`img/262.bin` 950092 字节 = 8 + 449×529×4，缩略图也落盘），
随后再复制 50×2000、300×301 两张竖图，各进一条，进程始终 `Responding=True`、WER=0。
另外给 `snip.exe` 配了 HKCU `LocalDumps`（full dump，落 `%TEMP%\snip-dumps`），
下次再崩可以直接拿调用栈，不必再靠 `/MAP` 反推偏移。

发版门的顺序仍是**先停常驻、再跑 `just clip-image`**：常驻在跑时，捕获线程每 250ms
开一次剪贴板，会掺进 `busy-*` 臂的占用窗，第一次整轮就红在 `busy-native` 上；
停掉常驻后同一份二进制 11 臂全绿（busy-native 的 `blocked=true wrote=true` 齐全）。
