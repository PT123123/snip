// 托盘常驻型应用：release 编译成 GUI 子系统，启动时不再弹命令行黑框。
// debug 保留 console，方便直接看到 panic 信息。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod cli;
mod paste;
mod single;
mod store;
mod transform;
mod win32;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::{Image, ModelRc, SharedString, VecModel, Weak};

use config::{
    build_hotkey, data_dir, set_startup, sync_startup, ClipCommand, Config, Settings,
    HOTKEY_PRESETS, SLOT_HOTKEYS, THEME_NAMES, TRAY_CLIP_MAX,
};
use store::{Entry, Policy, Store};

slint::slint! {
    // 主题机制：std-widgets 的颜色都走 fluent 的 Palette 全局，其中只有
    // color-scheme 可以在运行期改（深/浅切换），各颜色属性是 out——所以
    // 编译期钉 `fluent`（而非 fluent-dark），深浅由 Theme.apply() 在运行期
    // 推给每个窗口；强调色自动跟随 Windows 系统强调色（accentify）。
    // 自绘部分（列表行、菜单、卡片、导航）不依赖 Palette 的具体色值，
    // 一律引用 Theme 全局，由 Rust 侧的主题表灌入（见 THEMES）。
    #[style = "fluent"]
    import { VerticalBox, HorizontalBox, TextEdit, Button, CheckBox, ComboBox, SpinBox, ScrollView, Palette } from "std-widgets.slint";

    export struct NavPage {
        icon: string,
        name: string,
    }

    // 主题选择块（外观页）的一张缩略样本：颜色由 Rust 侧主题表灌入，
    // 不取当前 Theme 全局——要展示的是「选了会变成什么样」。
    export struct ThemeSwatch {
        name: string,
        dark: bool,
        bg: color,
        surface: color,
        alt: color,
        hover: color,
        text: color,
        dim: color,
        border: color,
    }

    // 自绘部分的配色。Rust 侧 THEMES 表把整套颜色灌进来；下面的默认值
    // 就是 dark 主题，保证主题未灌入前（组件刚构造的一瞬）也是成型的。
    export global Theme {
        in property <int> selected: 0;
        in property <bool> dark: true;
        in property <color> bg: #1e1f23;
        in property <color> surface: #282a30;
        in property <color> alt: #232529;
        in property <color> hover: #33363c;
        in property <color> field: #2a2c31;
        in property <color> border: #555965;
        in property <color> text: #e8eaed;
        in property <color> dim: #9aa0a6;
        in property <color> seq: #24422d;
        in property <color> danger: #4a2b30;

        // std-widgets 只吃 fluent 的 Palette：把深浅推过去，强调色仍由
        // 系统强调色决定（accentify）。三个窗口各持有一份 Palette 实例，
        // Rust 在灌完 Theme 后 invoke_apply_theme() 逐窗调用。
        public function apply() {
            Palette.color-scheme = root.dark ? ColorScheme.dark : ColorScheme.light;
        }
    }

    // 主界面布局常量里「Rust 也要拿来算字宽」的那几个，只在这里定义一份。
    // `row_height_px` / `label_box` 读的是同一个数字；再写一份就是漂移的来处。
    export global RowLayout {
        in property <float> rail-w: 104.0; // 行尾「时间 · 字数」列宽
    }

    // 设置窗口自己的界面状态：搜索过滤命中结果由 Rust 算好推进来
    // （Slint 没有子串匹配，逻辑放 Rust 才能单测），页码由侧边导航点击改。
    export global SettingsUi {
        in property <bool> searching: false;
        in property <bool> any-match: true;
        in property <bool> page-has-cards: true;
        in property <int> page: 0;
        in property <[bool]> nav-matched: [];
        in property <[bool]> card-matched: [];
    }

    export struct ClipEntry {
        // 条目类型：0 文本 / 1 图片 / 2 文件。只有图片会在行首画缩略图，
        // 文本和文件不再有类型方片（行首那枚 ¶/▤ 没人认得，已删）。
        // 和「类型筛选」chips 同一套语义（那边是 1/2/3，多一个「全部」）。
        kind: int,
        label: string,
        thumb: image,
        pinned: bool,
        // 多选模式里这一条有没有被勾上。只在 `multi-mode` 为真时画得出勾选框，
        // 关掉多选等于这个字段不存在。
        marked: bool,
        // 下面三项由 Rust 侧按开关填写：开关关闭时留空/false，UI 的 if 条件自然不成立。
        // 所以「新功能默认关闭」不需要在 .slint 里再判一遍标志位。
        meta: string,
        pasted: bool,
        in_sequence: bool,
    }

    // A virtualized list with thumbnails. Replicates the selection/scroll logic of
    // the built-in StandardListView but renders an image preview for image entries.
    component ClipList inherits ScrollView {
        in-out property <[ClipEntry]> model: [];
        in-out property <int> current-item: -1;
        // Ditto 的「Text lines per clip」的**结果**：整列统一的行高（逻辑像素）。
        // 这个值是 Rust 用 `row_height_px()` 按 行数/有没有行尾元数据/有没有图片
        // 一次算出来的，.slint 里不再自己拼公式——滚动定位的数学是「下标 × 行高」，
        // 只要这里和 Rust 各写一份公式，两边迟早漂移（漂移的代价是点错行）。
        in-out property <length> row-height: 26px;
        // 一行显示几行内容（= 设置里的 clip-lines）：单行档的行正文**不许折行**，
        // 只让 Slint 打省略号。留 word-wrap 的话，容量估算一旦差一颗字，第二行就
        // 压在下一行的槽位上，行距从 26px 变成 14/19/32px（narrow/skinny 实拍）。
        in property <int> lines: 1;
        // 列表里有没有图片条目：图片行要装 40×40 缩略图，行高下限只能抬到 44px。
        // 由 Rust 按模型算，和 `row-height` 同一处调用点灌进来。
        in property <bool> has-image: false;
        // 行尾元数据列占不占位：和 `label_box` 的 `rail` 参数同一个来源，
        // 由 AppWindow 灌进来（见那边的注释）。
        in property <bool> has-rail: false;
        // 缩略图边长：只有列表真有图片时才是 40px，否则 0（那一格整个不声明）。
        private property <length> thumb-box: root.has-image ? 40px : 0px;
        // 列表为空时的提示文案（搜索无结果 / 历史为空两种），由 AppWindow 按状态给。
        in property <string> empty-hint: "";
        // 图标跟着状态走。两张屏以前共用一颗 🗂：搜索无结果那里画一个空文件柜，
        // 说的是「你还没复制过东西」，可这句话在下面那行字里已经换了主语了。
        in property <string> empty-icon: "🗂";
        // 多选模式：开着时单击变成「勾选/取消勾选」，双击不再粘贴。
        // 由 Rust 单向灌入（`App.multi` → refresh），这里只读不写。
        in property <bool> multi-mode: false;
        // 双击才粘贴。单击**只选中**——这是剪贴板管理器的通用约定
        // （Ditto/CopyQ 都这样）：单击用于浏览和预览，误触不会直接把内容
        // 顶掉用户剪贴板里的东西。
        callback item-activated(int);
        // 右键菜单：除了目标下标，还要带上**指针相对主窗体**的坐标，
        // PopupWindow 的 x/y 在 show() 时才求值，所以菜单能贴着鼠标出现。
        callback item-context-menu(int, length, length);
        // 单击（可能按住 Ctrl）：交给 Rust 侧判断是否算「加入粘贴序列」。
        // 之所以只报事件不报修饰键：Slint 1.18 的 TouchArea 不暴露 modifiers。
        callback sequence-click(int);
        // 多选模式里的单击：勾选/取消勾选这一行。
        callback mark-toggle(int);
        // 选中项变化要回报给 Rust：预览面板按新选中项取内容。
        callback current-changed(int);

        private property <int> into-view-item: 0;
        // content-y 沿用 Flickable 约定：0 = 顶，向下滚为负。所以条目的
        // 视口 y = content-y + 下标×行高——符号写反会让定位往反方向滚
        // （右键可视区下半的条目时它会飞出视口顶）。
        private property <length> into-view-item-y: root.content-y + root.into-view-item * root.row-height;

        public function set-current-item(index: int) {
            if (root.model.length == 0) { return; }
            root.into-view-item = max(0, min(index, root.model.length - 1));
            if (root.into-view-item-y < 0) {
                root.content-y += 0 - root.into-view-item-y;
            }
            if (root.into-view-item-y + root.row-height > root.visible-height) {
                root.content-y -= root.into-view-item-y + root.row-height - root.visible-height;
            }
            root.current-item = max(0, min(index, root.model.length - 1));
            root.current-changed(root.current-item);
        }

        VerticalLayout {
            spacing: 0;
            // 行通栏、左右不留 padding：一圈缩进加上卡片圆角就是「重」的来处。
            // 内边距全交给行内的 HorizontalLayout（左右各 12px）。
            // 上下**不能**留——下面的滚动定位数学是「下标×行高」，加了内边距
            // 行位就整体偏了。
            if root.model.length == 0 && root.empty-hint != "" : VerticalLayout {
                height: 150px;
                alignment: center;
                spacing: 10px;
                Text {
                    text: root.empty-icon;
                    font-size: 22px;
                    horizontal-alignment: center;
                }
                Text {
                    text: root.empty-hint;
                    wrap: word-wrap;
                    horizontal-alignment: center;
                    color: Theme.dim;
                }
            }
            // 一行的槽位：只管行高和命中测试，看得见的卡片画在下面的 card 里。
            for item[index] in root.model : Rectangle {
                height: root.row-height;
                row-hover := TouchArea {
                    mouse-cursor: MouseCursor.pointer;
                    // 单击：只选中，不粘贴。
                    // 关键：Slint 的 clicked() 在双击时会**先于**
                    // double-clicked() 触发一次，所以「单击直接粘贴」和
                    // 「双击粘贴」不能靠 clicked 里判断——必须靠
                    // double-clicked 单独回调来做粘贴动作。
                    clicked => {
                        root.set-current-item(index);
                        if (root.multi-mode) {
                            // 多选模式下单击就是勾选，不再问 Ctrl。
                            root.mark-toggle(index);
                        } else {
                            // 序列功能要求 Ctrl+单击，但 TouchArea 这一版拿不到
                            // 修饰键，所以事件照发、由 Rust 侧问 GetAsyncKeyState。
                            // 没开 paste_sequence 时回调直接 return，行为不变。
                            root.sequence-click(index);
                        }
                    }
                    // 双击：粘贴。多选模式下不粘贴——Slint 的双击会先派发一次
                    // clicked（=已经勾选上了），这里再动一次就把勾掉的顶回去了。
                    double-clicked => {
                        if (!root.multi-mode) {
                            root.set-current-item(index);
                            root.item-activated(index);
                        }
                    }
                    // 右键：先选中（让菜单作用于用户指的那一项），再弹菜单。
                    // .slint 语言侧的枚举成员是小写（Rust API 才是 PascalCase）：
                    // kind ∈ {down, up, move, cancel}，button ∈ {left, right, middle, none}。
                    pointer-event(event) => {
                        if (event.kind == PointerEventKind.down
                            && event.button == PointerEventButton.right) {
                            root.set-current-item(index);
                            // 菜单位置 = 元素在窗体里的绝对位置 + 指针在元素内的偏移。
                            // absolute-position 已经把 ScrollView 的 content-y 折算进去了。
                            root.item-context-menu(index,
                                self.absolute-position.x + self.mouse-x,
                                self.absolute-position.y + self.mouse-y);
                            // 吃掉这个事件：否则还会继续冒泡给ScrollView，
                            // 变成「右键同时触发了列表的默认行为」。
                            EventResult.accept
                        } else {
                            EventResult.reject
                        }
                    }
                }

                // 平铺行：不缩进、不圆角、不铺行底。默认的行就是窗体底色，
                // 只有悬停/选中/进序列/待删除这四种状态才落颜色——一层色块
                // 说的是「这一行现在怎么了」，而不是每行都自带一颗卡片。
                Rectangle {
                    background: index == root.current-item
                        ? Palette.selection-background
                        : (row-hover.has-hover
                            ? Theme.hover
                            : (item.in-sequence ? Theme.seq : transparent));
                    // 悬停进/出、键盘上下移动选中都走这个色变，120ms ease-out 滑过去，
                    // 不再是硬切。animate 不写 easing 会退化成线性（发涩），所以钉死。
                    animate background { duration: 120ms; easing: ease-out; }

                    // 光标行的左侧强调条：2px 通高竖条，不带圆角。
                    if index == root.current-item : Rectangle {
                        x: 0;
                        width: 2px;
                        height: parent.height;
                        background: Palette.accent-background;
                    }

                    // 勾上的行描一圈强调色边：多选时一眼能扫出哪几条进了名单，
                    // 不用新增主题色（左边那条竖条是「光标在这行」，意义不同）。
                    if item.marked : Rectangle {
                        border-width: 1px;
                        border-color: Palette.accent-background;
                        background: transparent;
                    }

                    HorizontalLayout {
                        padding-left: 12px;
                        padding-right: 12px;
                        spacing: 9px;
                        // 这里不写 alignment：Slint 里只要 alignment 不是默认的 stretch，
                        // 布局就不再拉伸子项，`horizontal-stretch: 1` 直接失效——短行会整组
                        // 居中飘在中间、行尾列跟着离开右边缘。0.1.11 的实拍里就是这样（见
                        // docs/APPEARANCE.md 的取证一节）。行的垂直居中由内层 VerticalLayout 管。
                        // 多选模式的勾选框顶在最前（图片缩略图往后挪一格）：
                        // 只在模式开着时占位，关掉后行的起点和以前完全一样。
                        if root.multi-mode : Rectangle {
                            width: 18px;
                            height: 18px;
                            border-width: 1px;
                            border-color: item.marked ? Palette.accent-background : Theme.border;
                            background: item.marked ? Palette.accent-background : transparent;
                            animate background { duration: 120ms; easing: ease-out; }
                            Text {
                                text: item.marked ? "✓" : "";
                                font-size: 12px;
                                horizontal-alignment: center;
                                vertical-alignment: center;
                                color: Palette.accent-foreground;
                            }
                        }
                        // 行首只有图片放缩略图；文本/文件直接顶到左边距。
                        // 以前给它们也配一枚方片（文本 ¶ / 文件 ▤）求「文字起点对齐」，
                        // 但那两个符号没人认得，只会被当成某种选中控件。
                        // 缩略图尺寸跟着行高走（`thumb-box`）：行高压到 30px 后还塞
                        // 40×40 会把上下各 5px 裁掉，所以只有列表真有图片时才撑到 40px。
                        // 关掉存图时整块要**不成立**而不是宽 0：布局里留一个 0 宽的子项，
                        // 9px 的 spacing 照样算，图片行的文字就比别的行低一格（实拍量出来的）。
                        if item.kind == 1 && root.has-image : Rectangle {
                            width: root.thumb-box;
                            height: root.thumb-box;
                            clip: true;
                            Image {
                                source: item.thumb;
                                width: root.thumb-box;
                                height: root.thumb-box;
                                image-fit: cover;
                            }
                        }
                        VerticalLayout {
                            horizontal-stretch: 1;
                            spacing: 0;
                            alignment: center;
                            Text {
                                text: item.label;
                                // 字号写死，不留给样式默认值：Rust 侧算省略号的 `ROW_LABEL_EM`
                                // 要吃同一个数（两边由 `row_height_and_label_box_agree_with_slint` 钉住）。
                                // 「本来就渲染 12px」不是猜的：加上这一行后，四档 PNG 里那些
                                // **不打省略号**的行（缩略图行、10 个中文的短行…）逐字节没动，
                                // 只有被省略号管着的行变了——见 docs/APPEARANCE.md 的对照。
                                font-size: 12px;
                                vertical-alignment: top;
                                // 单行档不许折行：槽位高是按「几个视觉行」算的，一旦
                                // 这里折出第二行，它就压在下一行身上，行距从 26px 变成
                                // 14/19/32px（narrow.png、skinny.png 实拍）。Rust 侧的
                                // 容量已经给省略号留了格，这条只是兜底：估算再不准也只
                                // 会被 Slint 自己截掉，撑不破行高。多行档反过来必须折。
                                wrap: root.lines <= 1 ? TextWrap.no-wrap : TextWrap.word-wrap;
                                overflow: root.lines <= 1 ? TextOverflow.elide : TextOverflow.clip;
                                color: index == root.current-item ? Palette.selection-foreground : Palette.alternate-foreground;
                            }
                        }
                        // 行尾的「时间 · 字数」列：右对齐、只有一行，不往内容下面叠第二行。
                        // 以前这些字是内容下面的一行次要文字，行高因此被钉死在 56px，
                        // 480×360 一屏只能看 5 条；挪到行尾同一行后，单行行高能压到 30px。
                        // 列宽是定值（`RowLayout.rail-w`，Rust 的 label_box 预留同一个数），
                        // 数字起点才对得齐；容量不够时 rail 自己打省略号，不挤压内容列。
                        // 关掉时整格**不声明**，不是留个 0 宽——缩略图那一格已经踩过：
                        // 布局里只要挂着子项，9px 的 spacing 就照算，内容列白白少一格。
                        if root.has-rail : Rectangle {
                            width: RowLayout.rail-w * 1px;
                            Text {
                                x: 0;
                                y: 0;
                                width: parent.width;
                                height: parent.height;
                                horizontal-alignment: right;
                                vertical-alignment: center;
                                overflow: elide;
                                // 字号沿用次要文字那一行的 0.78rem：这列本来就靠
                                // `dim` 弱一级，再往下缩等于重演「看不见」那次事故。
                                font-size: 0.78rem;
                                text: item.meta;
                                color: index == root.current-item
                                    ? Palette.selection-foreground
                                    : Theme.dim;
                            }
                        }
                        // 状态标记（置顶 / 进序列 / 已粘贴）挪到行尾：以前塞在文字
                        // 最前面，几面小旗子把内容挤掉半截，还让每行起点不齐。
                        // 「进序列」用的是 ➕（U+2795）不是 ✚（U+271A）：无头出图量出来
                        // U+271A 在这套字体回退里**一个字都不画**（不是豆腐块，是零宽空白），
                        // 于是进序列那一行只剩整行底色。同一串里 ✔（U+2714）和 📌 都画得出来，
                        // 只有 ✚ 是哑的——换字形后实测墨迹 10px 宽，和 ✔ 同量级。
                        if item.pinned || item.in-sequence || item.pasted : Text {
                            text: (item.pinned ? "📌" : "")
                                + (item.in-sequence ? " ➕" : "")
                                + (item.pasted ? " ✔" : "");
                            font-size: 10px;
                            vertical-alignment: center;
                            // 浅色主题不用 dim：暖沙的 dim 是 (125,116,97)，压在序列行的
                            // 米绿底 (215,229,187) 上，门判的那颗最浓墨点实测只有 2.69 对比
                            // （marks_light 实拍，下限 3.0），10px 的三面旗等于看不见。
                            // 深色主题留着 dim：同一批旗子在苔黑上最浓墨点 3.71~6.88，够用。
                            color: index == root.current-item
                                ? Palette.selection-foreground
                                : (Theme.dark ? Theme.dim : Theme.text);
                        }
                    }
                }
            }
        }
    }

    // 右键菜单里的一行。做成组件是因为菜单现在最多 10 行，逐行复制
    // Rectangle + TouchArea + Text 的样板代码会盖掉真正要读的菜单逻辑。
    component MenuRow inherits Rectangle {
        in property <string> label;
        in property <color> hover-color: Theme.hover;
        callback picked();

        height: 26px;
        background: row-hover.has-hover ? root.hover-color : transparent;
        animate background { duration: 90ms; easing: ease-out; }
        row-hover := TouchArea {
            mouse-cursor: MouseCursor.pointer;
            clicked => { root.picked(); }
        }
        HorizontalLayout {
            padding-left: 10px;
            padding-right: 6px;
            Text {
                text: root.label;
                color: Theme.text;
                vertical-alignment: center;
                overflow: elide;
            }
        }
    }

    // 下划线式搜索框已经改成「看得见」的版本：直角 1px 细边 + 输入槽底色。
    // 上一轮收轻收到只剩底部一条 1px 细线，实测各主题 field/bg 只有 1.02–1.08、
    // border/bg 只有 1.4–1.6，用户直接反馈「主界面看不到搜索框」。
    // 现在边框拉到 bg/border ≥ 2.2、槽底 ≥ 1.12（见 tests::theme_input_slot_is_visible）。
    // 占位文字和 TextInput 放在同一格、同尺寸叠放，所以打出来的字
    // 和提示语起点一定对齐（以前占位文字写死 x:28px，和布局算出来的输入起点
    // 差几个像素，一眼就看出没对齐）。
    component SearchField inherits Rectangle {
        in property <string> placeholder-text: "";
        in-out property <string> text: "";
        callback edited();

        // Slint 的窗口显示流程不会自动给任何元素分配键盘焦点（翻过
        // i-slint-core 1.18.1 的 Window::show 与 winit 后端，没有这条路径），
        // 呼出面板/打开设置后由 Rust 显式调这里，保证一出现就能打字。
        public function focus-input() {
            input.focus();
        }

        height: 32px;
        background: Theme.field;
        border-width: 1px;
        border-color: input.has-focus ? Palette.accent-background : Theme.border;
        // 窗口级焦点链（窗口刚获得焦点时优先落在搜索框）。
        forward-focus: input;
        // 铺在底下的 TouchArea：点到输入框内的空白也能聚焦。必须声明在
        // HorizontalLayout 之前——Slint 里后声明的子元素在上层，放后面会把
        // TextInput 的点击全部吃掉。
        pad-click := TouchArea {
            clicked => { input.focus(); }
        }
        HorizontalLayout {
            padding-left: 8px;
            padding-right: 8px;
            spacing: 8px;
            Text {
                text: "🔍";
                font-size: 11px;
                color: Theme.dim;
                vertical-alignment: center;
            }
            // 输入格：TextInput 和占位文字都按这一格的尺寸摆，起点天然一致。
            Rectangle {
                horizontal-stretch: 1;
                input := TextInput {
                    x: 0;
                    y: 0;
                    width: parent.width;
                    height: parent.height;
                    vertical-alignment: center;
                    font-size: 0.86rem;
                    color: Theme.text;
                    selection-background-color: Palette.selection-background;
                    selection-foreground-color: Palette.selection-foreground;
                    text <=> root.text;
                    edited => { root.edited(); }
                }
                if root.text == "" && input.preedit-text == "" : Text {
                    x: 0;
                    y: 0;
                    width: parent.width;
                    height: parent.height;
                    vertical-alignment: center;
                    text: root.placeholder-text;
                    font-size: 0.86rem;
                    color: Theme.dim;
                    // Text 默认不参与命中测试，点击会穿透到底下的 pad-click 去聚焦输入框。
                }
            }
            if root.text != "" : Rectangle {
                width: 20px;
                background: clr.has-hover ? Theme.hover : transparent;
                animate background { duration: 90ms; easing: ease-out; }
                clr := TouchArea {
                    mouse-cursor: MouseCursor.pointer;
                    clicked => { root.text = ""; root.edited(); }
                }
                Text {
                    text: "✕";
                    font-size: 10px;
                    color: Theme.dim;
                    horizontal-alignment: center;
                    vertical-alignment: center;
                }
            }
        }
    }

    // 图标按钮（多选开关、撤销条的 ×）：std Button 的最小尺寸/底色压不出
    // 「工具栏小图标」的观感，自己画一个只有悬停底色的方块。
    component IconButton inherits Rectangle {
        in property <string> glyph;
        // 「这是个开关，现在开着」。开启态整块铺强调色，和悬停的灰底一眼分得开，
        // 且在 9 套主题下都成立（不新增颜色）。
        in property <bool> active: false;
        callback clicked();

        width: 26px;
        height: 26px;
        background: root.active
            ? Palette.accent-background
            : (t-area.has-hover ? Theme.hover : transparent);
        animate background { duration: 90ms; easing: ease-out; }
        t-area := TouchArea {
            mouse-cursor: MouseCursor.pointer;
            clicked => { root.clicked(); }
        }
        Text {
            text: root.glyph;
            font-size: 14px;
            color: root.active
                ? Palette.accent-foreground
                : (t-area.has-hover ? Theme.text : Theme.dim);
            horizontal-alignment: center;
            vertical-alignment: center;
        }
    }

    // 动作条上的一颗按钮（多选条里的「复制选中」「删除选中」）。
    // 它是**动作**不是状态：按下就走，不留点亮态。方角 + 一圈细边 + 透明底，
    // 常态不占视觉重量，悬停才落一层色。
    component ActionChip inherits Rectangle {
        in property <string> label;
        in property <color> hover-color: Theme.hover;
        // 条件没满足（比如一条都没勾却要「合并成一条」）时点亮不起来：
        // 灰字 + 不吃点击，比点了没反应更好读。
        in property <bool> enabled: true;
        // 标签的字数（Slint 的表达式里拿不到 string 长度，只能由调用方数）。
        // 宽度按它算：CJK 一字约 13px，再加左右各 10px 内边距。不这么写就只能
        // 所有 chip 钉死同一个宽度，「全选」旁边会空出一大截。
        in property <int> chars: 4;
        callback picked();

        width: Math.max(52px, 20px + root.chars * 13px);
        height: 24px;
        border-width: 1px;
        border-color: Theme.border;
        background: root.enabled && action-hover.has-hover ? root.hover-color : transparent;
        animate background { duration: 120ms; easing: ease-out; }
        action-hover := TouchArea {
            enabled: root.enabled;
            mouse-cursor: MouseCursor.pointer;
            clicked => { root.picked(); }
        }
        Text {
            text: root.label;
            horizontal-alignment: center;
            vertical-alignment: center;
            overflow: elide;
            font-size: 0.78rem;
            color: root.enabled ? Theme.text : Theme.dim;
        }
    }

    // 列表项的右键菜单。
    //
    // 用 PopupWindow 的关键约束（都是踩过的坑）：
    //  1. **它没有 `visible` 属性** —— 只有 `show()` / `close()` 函数。
    //     之前写成 `visible: root.context-menu-open` 编译能过（被当成普通
    //     in property），但菜单永远不显示 / 点了没反应。
    //  2. `close-on-click` 默认 true：点菜单外面会关菜单，正好是我们要的。
    //     但它也会吃掉菜单项自己的点击，所以菜单项必须在 PopupWindow
    //     **内部**处理，不能靠外部关闭。
    //  3. 坐标 `x`/`y` 是**运行时求值**的绑定（Slint 1.18 在 show() 里读它们），
    //     所以菜单能跟随鼠标；主窗体把右键那一刻的窗体坐标灌进 `pos-x`/`pos-y`。
    //     `area-*` 是主窗体的可用范围：winit 后端不给 popup 单独建窗口适配器，
    //     菜单是画在主窗体里的子窗口，超出的部分会被裁掉，所以要自己夹回来。
    component ContextMenu inherits PopupWindow {
        // 功能开关：关掉的项整行不出现。
        in property <bool> can-sequence: false;
        in property <bool> can-special: false;
        // 「编辑内容」不再受开关管（它是 Ditto/CopyQ 的标配动作），
        // 这个属性只表示**当前这一条**能不能改：图片没有可编辑的文本。
        in property <bool> can-edit: false;
        in property <bool> can-tags: false;
        in property <bool> can-save-file: false;
        in property <bool> can-web-search: false;
        in property <bool> can-note: false;
        in property <bool> can-move-tab: false;
        in property <bool> item-pinned: false;
        in property <bool> item-in-sequence: false;
        // 弹出点（主窗体坐标）与可放置范围（= 主窗体的宽高）。
        in property <length> pos-x: 8px;
        in property <length> pos-y: 40px;
        in property <length> area-width: 480px;
        in property <length> area-height: 360px;

        callback pin-toggled();
        callback delete-requested();
        callback paste-requested();
        callback copy-requested();
        callback sequence-toggled();
        // 二级菜单要出现在被点的那一行旁边，所以把该行的 y 一并报出去。
        callback special-requested(length);
        callback edit-requested();
        callback tags-requested();
        callback note-requested();
        callback move-tab-requested(length);
        callback save-file-requested();
        callback web-search-requested();

        // 4 个恒定行：粘贴 / 复制 / 置顶 / 删除。
        private property <int> rows: 4
            + (root.can-sequence ? 1 : 0)
            + (root.can-special ? 1 : 0)
            + (root.can-edit ? 1 : 0)
            + (root.can-tags ? 1 : 0)
            + (root.can-note ? 1 : 0)
            + (root.can-move-tab ? 1 : 0)
            + (root.can-save-file ? 1 : 0)
            + (root.can-web-search ? 1 : 0);

        private property <length> menu-height: 10px + 26px * root.rows;

        // 起点是鼠标，终点不许出面板。这一步不能省：Slint 的 place_popup 发现菜单
        // 越过主窗体时是**把尺寸裁到窗体大小**（超出的行直接看不见），而不是挪位置。
        x: Math.max(0px, Math.min(root.pos-x, root.area-width - menu-box.preferred-width));
        y: Math.max(0px, Math.min(root.pos-y, root.area-height - root.menu-height));
        // 不再写死 width：PopupWindow 不设宽度时按内容首选尺寸收缩，正好贴住
        // 最长的标签（"移入其他标签"这种），不再出现"几个字撑满 168px"的空档。
        height: root.menu-height;
        // 点 popup 外面或按 Esc 就自动关；菜单项在里面点，仍走各自的 picked→close()。
        // 之前用 no-auto-close 是为了"先执行再关"，但那也导致点别处、
        // 甚至收起整个面板后再打开，菜单还赖着不走——那才是关不掉的根因。
        close-policy: close-on-click-outside;

        Rectangle {
            background: Theme.surface;
            border-width: 1px;
            border-color: Theme.border;
        }

        menu-box := VerticalBox {
            padding: 5px;
            spacing: 0;

            MenuRow {
                label: "粘贴";
                picked => { root.paste-requested(); root.close(); }
            }
            MenuRow {
                label: "复制";
                picked => { root.copy-requested(); root.close(); }
            }
            if root.can-sequence : MenuRow {
                label: root.item-in-sequence ? "移出序列" : "加入序列";
                picked => { root.sequence-toggled(); root.close(); }
            }
            MenuRow {
                label: root.item-pinned ? "取消置顶" : "置顶";
                picked => { root.pin-toggled(); root.close(); }
            }
            if root.can-special : MenuRow {
                label: "特殊粘贴 ▸";
                picked => { root.special-requested(self.y); root.close(); }
            }
            if root.can-edit : MenuRow {
                label: "编辑内容";
                picked => { root.edit-requested(); root.close(); }
            }
            if root.can-tags : MenuRow {
                label: "设置标签";
                picked => { root.tags-requested(); root.close(); }
            }
            if root.can-note : MenuRow {
                label: "写附注";
                picked => { root.note-requested(); root.close(); }
            }
            if root.can-move-tab : MenuRow {
                label: "移入其他标签";
                picked => { root.move-tab-requested(self.y); root.close(); }
            }
            if root.can-save-file : MenuRow {
                label: "另存为文件";
                picked => { root.save-file-requested(); root.close(); }
            }
            if root.can-web-search : MenuRow {
                label: "浏览器搜索";
                picked => { root.web-search-requested(); root.close(); }
            }
            MenuRow {
                label: "删除";
                hover-color: Theme.danger;
                picked => { root.delete-requested(); root.close(); }
            }
        }
    }

    // 「特殊粘贴」二级菜单：Ditto 的 Special Paste 变换表，条目由 Rust 侧灌进来。
    // 它是独立 PopupWindow —— Slint 的 Menu 不支持从一个 popup 里再开子菜单。
    component SpecialMenu inherits PopupWindow {
        in property <[string]> options: [];
        // 锚点（主窗体坐标）+ 面板可用范围：二级菜单要出现在点开它的那一行上。
        in property <length> pos-x: 8px;
        in property <length> pos-y: 66px;
        in property <length> area-width: 480px;
        in property <length> area-height: 360px;
        callback chosen(int);

        private property <length> menu-height: 10px + 26px * root.options.length;

        // 一级菜单在 picked 时已经关掉，二级菜单直接盖在它的位置上；
        // 同样夹在面板内，避免长列表（15 项特殊粘贴）贴底时点不到。
        x: Math.max(0px, Math.min(root.pos-x, root.area-width - 196px));
        y: Math.max(0px, Math.min(root.pos-y, root.area-height - root.menu-height));
        width: 196px;
        height: root.menu-height;
        close-policy: close-on-click-outside;

        Rectangle {
            background: Theme.surface;
            border-width: 1px;
            border-color: Theme.border;
        }

        VerticalBox {
            padding: 5px;
            spacing: 0;
            for option[index] in root.options : MenuRow {
                label: option;
                picked => { root.chosen(index); root.close(); }
            }
        }
    }

    // 「移入其他标签」二级菜单：CopyQ 的 Move to tab。目标标签列表由 Rust 灌进来。
    component MoveTabMenu inherits PopupWindow {
        in property <[string]> options: [];
        // 锚点（主窗体坐标）+ 面板可用范围：二级菜单要出现在点开它的那一行上。
        in property <length> pos-x: 8px;
        in property <length> pos-y: 66px;
        in property <length> area-width: 480px;
        in property <length> area-height: 360px;
        callback chosen(int);

        private property <length> menu-height: 10px + 26px * root.options.length;

        // 一级菜单在 picked 时已经关掉，二级菜单直接盖在它的位置上；
        // 同样夹在面板内，避免长列表（15 项特殊粘贴）贴底时点不到。
        x: Math.max(0px, Math.min(root.pos-x, root.area-width - 196px));
        y: Math.max(0px, Math.min(root.pos-y, root.area-height - root.menu-height));
        width: 196px;
        height: root.menu-height;
        close-policy: close-on-click-outside;

        Rectangle {
            background: Theme.surface;
            border-width: 1px;
            border-color: Theme.border;
        }

        VerticalBox {
            padding: 5px;
            spacing: 0;
            for option[index] in root.options : MenuRow {
                label: option;
                picked => { root.chosen(index); root.close(); }
            }
        }
    }

    // 编辑条目 / 新建片段 / 设置标签 共用的输入窗。
    // 不用系统输入框：Slint 的原生对话框在「软件渲染 + 托盘常驻」这套配置里
    // 要额外的父窗口句柄，自己画一个窗口反而可控。
    export component ClipEditor inherits Window {
        in property <string> heading: "";
        in-out property <string> body: "";
        callback committed(string);
        callback cancelled();
        // Rust 灌完 Theme 后调用，把深浅推给 fluent Palette（见 Theme.apply）。
        callback apply-theme();
        apply-theme => { Theme.apply(); }

        background: Theme.bg;
        always-on-top: true;
        title: "snip";
        width: 460px;
        height: 280px;

        FocusScope {
            capture-key-pressed(event) => {
                if (event.text == Key.Escape) {
                    root.cancelled();
                    accept
                } else {
                    reject
                }
            }
            VerticalBox {
                padding: 12px;
                spacing: 8px;
                Text { text: root.heading; font-size: 15px; font-weight: 700; color: Theme.text; }
                TextEdit {
                    text <=> root.body;
                    wrap: word-wrap;
                    vertical-stretch: 1;
                }
                HorizontalBox {
                    alignment: end;
                    Button { text: "确定"; clicked => { root.committed(root.body); } }
                    Button { text: "取消"; clicked => { root.cancelled(); } }
                }
            }
        }
    }

    export component AppWindow inherits Window {
        // 搜索框的文本。Rust 在「粘贴后清空搜索」时要反向写回 UI（老实现
        // 只清 Rust 侧的 query，框里还留着旧词，和列表对不上）。
        in-out property <string> search-text: "";
        // 深浅主题由 Theme 全局驱动；Rust 灌完色值后调这个回调推 Palette。
        callback apply-theme();
        apply-theme => { Theme.apply(); }

        background: Theme.bg;
        in-out property <[ClipEntry]> items: [];
        callback search-changed(string);
        callback activate(int);
        callback copy-to-clipboard(int);
        callback activate-sequence();
        callback toggle-pin(int);
        callback delete-selected(int);
        callback toggle-sequence(int);
        callback ctrl-click-sequence(int);
        callback request-hide();
        callback open-settings();
        callback new-clip();
        callback edit-selected(int);
        callback edit-tags(int);
        callback save-file(int);
        callback web-search(int);
        callback apply-transform(int, int);
        callback selection-changed(int);
        // 类型筛选 chips（Ditto 的 format filter）：0 全部 / 1 文本 / 2 图片 / 3 文件
        in property <bool> show-filter: false;
        in-out property <int> filter-kind: 0;
        callback filter-changed(int);
        // 预览面板（Ditto 的 View Full Description）
        in property <bool> show-preview: false;
        in property <string> preview-text: "";
        // 预览条头部那一行：来源 · 时间 · 字数。
        in property <string> preview-meta: "";
        // 列表行高与「有没有图片」：都由 Rust 按设置和当前模型算好灌进来
        // （`row_height_px` / `has_image_rows`）。
        in property <length> row-height: 26px;
        in property <int> clip-lines: 1;
        in property <bool> has-image: false;
        // 行尾那一列（时间 · 字数）在不在。关掉时整格不声明，宽度还给内容列——
        // 以前它无条件占 104px，`label_box` 却按「没占」算容量，于是长行折成两行
        // 压到下一行的槽位上（多选档实拍量出来的：文字到 x=318 就换行，右边还空着 127px）。
        in property <bool> has-rail: false;
        // 右键菜单各行的开关，由 Rust 按设置灌进来。
        in property <bool> can-sequence: false;
        in property <bool> can-special: false;
        in property <bool> can-tags: false;
        in property <bool> can-save-file: false;
        in property <bool> can-web-search: false;
        // CopyQ 那一套：多标签历史、条目附注、标签筛选。
        in property <bool> show-tabs: false;
        in-out property <[string]> tab-names: [];
        in-out property <int> tab-index: 0;
        callback tab-changed(int);
        callback cycle-tab();
        callback jump-tab(string);
        in property <bool> can-note: false;
        in property <bool> can-move-tab: false;
        callback edit-note(int);
        callback move-to-tab(int);
        in property <[string]> move-tab-options: [];
        in property <bool> show-tag-filter: false;
        in-out property <[string]> tag-options: [];
        in-out property <int> tag-index: 0;
        callback tag-changed(int);
        in property <[string]> special-options: [];
        in property <int> sequence-count: 0;
        // 多选（CopyQ 的多选 + Merge）。`can-multi` = 设置里开没开这个能力，
        // `multi-mode` = 现在是否处于多选状态。两个都由 Rust 单向灌入
        // （状态留在 Rust，刷新列表时一起推下来，UI 不自己存）。
        in property <bool> can-multi: false;
        in property <bool> multi-mode: false;
        in property <int> marked-count: 0;
        // 「已选 N 条」整句由 Rust 拼：Slint 的表达式里整数拼不进字符串。
        in property <string> marked-label: "";
        callback toggle-multi-mode();
        callback mark-toggle(int);
        callback mark-all();
        callback marked-paste();
        callback marked-copy();
        callback marked-merge();
        callback marked-delete();
        // 撤销条：文案由 Rust 写（「已删除 3 条」），「撤销」回调回 Rust 反向写回，
        // 「×」只作废这份快照。不放在顶栏——改动数据的动作，退路跟着动作走。
        in property <string> undo-text: "";
        callback undo-triggered();
        callback undo-dismissed();
        // 底栏右侧的按键提示。多选模式要说的键和平时不一样，写死在 .slint 里
        // 会变成「说了不做的事」，所以这条文案由 Rust 按当前模式给。
        in property <string> key-hint: "↑↓ 选择 · Enter 粘贴 · Esc 收起";
        // 底栏：条数 / 序列 / 待确认删除的提示。
        in property <bool> show-status: false;
        in property <string> status-line: "";
        // 版本号（搜索行末尾常驻小字），Rust 从 CARGO_PKG_VERSION 灌进来。
        in property <string> app-version: "";
        // 当前选中行（Rust 需要它来做 F2 / 二次确认删除的判定）。
        in-out property <int> selected-index: -1;
        // 右键菜单的上下文：目标条目的**列表下标**。
        in-out property <int> context-menu-index: -1;
        // 右键那一刻的指针位置（相对主窗体），三个菜单都从它出发摆放。
        private property <length> menu-x: 8px;
        private property <length> menu-y: 40px;
        // 二级菜单落在一级菜单里被点的那一行：该行在菜单内的 y 偏移。
        private property <length> menu-offset: 0px;

        // 面板收起时（失焦、Esc、切换）连带关掉任何开着的 popup——`close_all_popups()`
        // 只在窗口销毁时跑，hide 不会替我们摘掉它们，光靠 close-policy 也拦不住热键收起。
        public function close-menus() {
            context-menu.close();
            special-menu.close();
            move-tab-menu.close();
        }
        // 显示后把键盘焦点交给搜索框（见 SearchField.focus-input 的说明）。
        public function focus-search() {
            search-box.focus-input();
        }
        // 「面板总在最前」是 Window 自带的属性，但它被字面量绑定过就不再生成
        // setter，所以套一层自己的属性再绑回去。
        in property <bool> keep-on-top: true;

        always-on-top: root.keep-on-top;
        // 标题是「找到我们自己的 HWND」的唯一依据，必须唯一且固定，别改成动态文案。
        title: "snip";
        // 窗口图标：与 exe 内嵌的 app.ico 同源。任务管理器/资源管理器显示的是
        // PE 资源里的那份，这里控制的是 Slint 侧窗口自己的图标。
        icon: @image-url("../assets/app-icon.png");
        // 这里以前写着 480×360 的字面量绑定。Slint 里被绑定过的属性不接受外部写入，
        // 于是 Rust 那句改窗口尺寸的调用只改得到外壳，内容列照旧按 480 排版：
        // 面板调窄到 316（narrow.png）右侧整条被裁，靠右对齐的底栏读数和版本号
        // 一起画到窗口外——底栏一个字都不剩。尺寸只有一个来源（apply_window_flags）。

        // 右键菜单。PopupWindow 没有 `visible` 属性，只能用 show()/close()。
        // 各动作在菜单组件内部 close() 自己（见 ContextMenu 定义）。
        context-menu := ContextMenu {
            pos-x: root.menu-x;
            pos-y: root.menu-y;
            area-width: root.width;
            area-height: root.height;
            can-sequence: root.can-sequence;
            can-special: root.can-special;
            can-edit: root.context-menu-index >= 0
                && root.context-menu-index < root.items.length
                && root.items[root.context-menu-index].kind != 1;
            can-tags: root.can-tags;
            can-note: root.can-note;
            can-move-tab: root.can-move-tab;
            can-save-file: root.can-save-file;
            can-web-search: root.can-web-search;
            item-pinned: root.context-menu-index >= 0
                && root.context-menu-index < root.items.length
                ? root.items[root.context-menu-index].pinned
                : false;
            item-in-sequence: root.context-menu-index >= 0
                && root.context-menu-index < root.items.length
                ? root.items[root.context-menu-index].in-sequence
                : false;
            pin-toggled() => { root.toggle-pin(root.context-menu-index); }
            paste-requested() => { root.activate(root.context-menu-index); }
            copy-requested() => { root.copy-to-clipboard(root.context-menu-index); }
            delete-requested() => { root.delete-selected(root.context-menu-index); }
            sequence-toggled() => { root.toggle-sequence(root.context-menu-index); }
            edit-requested() => { root.edit-selected(root.context-menu-index); }
            tags-requested() => { root.edit-tags(root.context-menu-index); }
            note-requested() => { root.edit-note(root.context-menu-index); }
            move-tab-requested(offset) => {
                root.menu-offset = offset;
                move-tab-menu.show();
            }
            save-file-requested() => { root.save-file(root.context-menu-index); }
            web-search-requested() => { root.web-search(root.context-menu-index); }
            // 「特殊粘贴」在同一组件作用域里能直接引用兄弟节点的名字。
            special-requested(offset) => {
                root.menu-offset = offset;
                special-menu.show();
            }
        }

        special-menu := SpecialMenu {
            options: root.special-options;
            pos-x: root.menu-x;
            pos-y: root.menu-y + root.menu-offset;
            area-width: root.width;
            area-height: root.height;
            chosen(index) => { root.apply-transform(root.context-menu-index, index); }
        }

        // 目标标签列表（不含当前标签）由 Rust 灌进来；chosen 的 index 是这份列表的下标。
        move-tab-menu := MoveTabMenu {
            options: root.move-tab-options;
            pos-x: root.menu-x;
            pos-y: root.menu-y + root.menu-offset;
            area-width: root.width;
            area-height: root.height;
            chosen(index) => { root.move-to-tab(index); }
        }

        FocusScope {
            capture-key-pressed(event) => {
                if event.text == Key.Escape {
                    // 菜单开着时 Esc 只关菜单（逐层退出）；退完菜单再退多选模式
                    // （退出模式会清掉勾选）；都没有才隐藏整个窗口。
                    if (move-tab-menu.is-open) {
                        move-tab-menu.close();
                    } else if (special-menu.is-open) {
                        special-menu.close();
                    } else if (context-menu.is-open) {
                        context-menu.close();
                    } else if (root.multi-mode) {
                        root.toggle-multi-mode();
                    } else {
                        root.request-hide();
                    }
                    accept
                } else if event.text == Key.Return {
                    if (clip-list.current-item < 0) { clip-list.set-current-item(0); }
                    // 多选模式里回车贴「勾上的那几条」（按勾选顺序拼）；
                    // 否则有序列时回车贴整串（Ditto 的 multi-paste），再否则贴当前条。
                    if (root.multi-mode && root.marked-count > 0) {
                        root.marked-paste();
                    } else if (root.can-sequence && root.sequence-count > 0) {
                        root.activate-sequence();
                    } else {
                        root.activate(clip-list.current-item);
                    }
                    accept
                } else if root.multi-mode && event.text == Key.Space {
                    // 空格勾选当前行。放这里而不是给行加复选框控件：多选模式不开时
                    // 一个键都不多吃，面板仍是「打字就搜索」。
                    if (clip-list.current-item < 0) { clip-list.set-current-item(0); }
                    root.mark-toggle(clip-list.current-item);
                    accept
                } else if root.multi-mode && event.modifiers.control && event.text == "a" {
                    root.mark-all();
                    accept
                } else if event.text == Key.UpArrow {
                    clip-list.set-current-item(clip-list.current-item - 1);
                    accept
                } else if event.text == Key.DownArrow {
                    clip-list.set-current-item(clip-list.current-item + 1);
                    accept
                } else if event.text == Key.Delete {
                    // 多选模式且有勾选 → 删整批；否则维持老行为（删光标那条）。
                    if (root.multi-mode && root.marked-count > 0) {
                        root.marked-delete();
                    } else {
                        root.delete-selected(clip-list.current-item);
                    }
                    accept
                } else if (event.modifiers.control && event.text == "n") {
                    root.new-clip();
                    accept
                } else if event.text == Key.F2 {
                    root.edit-selected(clip-list.current-item);
                    accept
                } else if event.modifiers.control && event.text == Key.Tab {
                    root.cycle-tab();
                    accept
                } else if event.modifiers.control
                    && (event.text == "1"
                        || event.text == "2"
                        || event.text == "3"
                        || event.text == "4"
                        || event.text == "5"
                        || event.text == "6"
                        || event.text == "7"
                        || event.text == "8"
                        || event.text == "9") {
                    root.jump-tab(event.text);
                    accept
                } else {
                    reject
                }
            }

            // 通栏平铺：搜索 → 贴片行（标签/筛选）→ 列表 → 底栏。
            // 每一段之间只用 1px 细线和留白分层，不铺色带、不做圆角卡片：
            // 这是个随按随收的小组件，重量都花在列表上，别的地方越安静越好。
            VerticalLayout {
                spacing: 0;

                // ── 顶部：只有搜索框，落在窗体底色上。以前这里是一条 52px 的
                // 渐变色带，里面塞搜索框 + 多选 + 设置三样东西；色带加圆角
                // 输入框把一个小弹窗撑成了「一个窗口应用」的分量。设置本来就能从
                // 托盘菜单进，主界面不再放这个按钮。
                // 46 = 7 + 32（搜索框高） + 7，框不贴边、也不飘。
                Rectangle {
                    height: 46px;
                    HorizontalLayout {
                        padding-left: 12px;
                        padding-right: 8px;
                        padding-top: 7px;
                        padding-bottom: 7px;
                        spacing: 6px;
                        // 同列表行：写了 alignment 就不再拉伸子项，搜索框会缩成一小块
                        // 飘在中间（0.1.11 实拍如此）。框的垂直位置由上下 7px 内边距管。
                        search-box := SearchField {
                            horizontal-stretch: 1;
                            // 按键提示挪到底栏了，占位文字只说「这里是搜索」。
                            placeholder-text: "搜索历史…";
                            text <=> root.search-text;
                            edited => { root.search-changed(self.text); }
                        }
                        // 版本号以前常驻搜索行末尾，现在收进底栏（读数/状态一律下沉）。
                        // 多选开关是主界面的一个模式，不是设置页的表单，所以留在这里；
                        // 只在设置里开了这个能力才出现。
                        if root.can-multi : IconButton {
                            glyph: "☑";
                            active: root.multi-mode;
                            clicked => { root.toggle-multi-mode(); }
                        }
                    }
                }

                // ── 标签页（CopyQ 的 Tabs）：点击切换，Ctrl+Tab 循环。
                // 每个标签一份独立历史文件，切换不需要重启 snip。
                // 贴片一律「文字 + 选中时底部 2px 强调色横线」：不铺底色方块、不描边，
                // 这行只是导航，不该比列表更抢眼。左边距和行的文字起点对齐（12px）。
                if root.show-tabs : HorizontalLayout {
                    spacing: 16px;
                    padding-left: 12px;
                    padding-right: 12px;
                    padding-top: 2px;
                    for name[i] in root.tab-names : Rectangle {
                        height: 22px;
                        width: name == "" || name == "default" ? 40px : 66px;
                        background: transparent;
                        tab-hover := TouchArea {
                            mouse-cursor: MouseCursor.pointer;
                            clicked => { root.tab-changed(i); }
                        }
                        Text {
                            text: name == "" || name == "default" ? "全部" : name;
                            horizontal-alignment: center;
                            vertical-alignment: center;
                            overflow: elide;
                            font-size: 0.78rem;
                            color: i == root.tab-index || tab-hover.has-hover
                                ? Theme.text
                                : Theme.dim;
                        }
                        Rectangle {
                            y: parent.height - 2px;
                            width: parent.width;
                            height: 2px;
                            background: i == root.tab-index
                                ? Palette.accent-background
                                : transparent;
                            animate background { duration: 120ms; easing: ease-out; }
                        }
                    }
                }

                // 类型筛选 chips（Ditto 的 format filter）。汇总那颗也在这行里，
                // 不常驻单独一条线：默认就点亮「全部」，筛选时点回去。
                if root.show-filter : HorizontalLayout {
                    spacing: 16px;
                    padding-left: 12px;
                    padding-right: 12px;
                    padding-top: 2px;
                    for kind[index] in ["全部", "文本", "图片", "文件"] : Rectangle {
                        height: 22px;
                        width: 30px;
                        background: transparent;
                        chip-hover := TouchArea {
                            mouse-cursor: MouseCursor.pointer;
                            clicked => { root.filter-changed(index); }
                        }
                        Text {
                            text: kind;
                            horizontal-alignment: center;
                            vertical-alignment: center;
                            font-size: 0.78rem;
                            color: index == root.filter-kind || chip-hover.has-hover
                                ? Theme.text
                                : Theme.dim;
                        }
                        Rectangle {
                            y: parent.height - 2px;
                            width: parent.width;
                            height: 2px;
                            background: index == root.filter-kind
                                ? Palette.accent-background
                                : transparent;
                            animate background { duration: 120ms; easing: ease-out; }
                        }
                    }
                }

                // 标签筛选 chips（CopyQ 的 tag 过滤）。第一颗「全部标签」= 不过滤。
                // 标签可能很多，这行允许横向溢出后裁掉：默认关闭的功能，够用即可。
                if root.show-tag-filter : HorizontalLayout {
                    spacing: 16px;
                    padding-left: 12px;
                    padding-right: 12px;
                    padding-top: 2px;
                    for tag[index] in root.tag-options : Rectangle {
                        height: 22px;
                        width: 66px;
                        background: transparent;
                        tag-hover := TouchArea {
                            mouse-cursor: MouseCursor.pointer;
                            clicked => { root.tag-changed(index); }
                        }
                        Text {
                            text: tag;
                            horizontal-alignment: center;
                            vertical-alignment: center;
                            overflow: elide;
                            font-size: 0.78rem;
                            color: index == root.tag-index || tag-hover.has-hover
                                ? Theme.text
                                : Theme.dim;
                        }
                        Rectangle {
                            y: parent.height - 2px;
                            width: parent.width;
                            height: 2px;
                            background: index == root.tag-index
                                ? Palette.accent-background
                                : transparent;
                            animate background { duration: 120ms; easing: ease-out; }
                        }
                    }
                }

                // 导航区（搜索 + 贴片）和列表之间钉一条通栏 1px 细线。
                // 这一档开着时贴片全是灰字，没有这根线，搜索框下面直接就是列表，
                // 整块读起来是一坨。
                Rectangle {
                    height: 6px;
                    background: transparent;
                    Rectangle {
                        y: 5px;
                        width: parent.width;
                        height: 1px;
                        background: Theme.border;
                    }
                }

                clip-list := ClipList {
                    vertical-stretch: 1;
                    model: root.items;
                    row-height: root.row-height;
                    lines: root.clip-lines;
                    has-image: root.has-image;
                    has-rail: root.has-rail;
                    multi-mode: root.multi-mode;
                    empty-hint: root.search-text != ""
                        ? "没有匹配的条目，换个词试试"
                        : "剪贴板历史还是空的\n\n去别处复制点内容，再按呼出热键打开这里";
                    empty-icon: root.search-text != "" ? "🔍" : "🗂";
                    current-item <=> root.selected-index;
                    item-activated(index) => { root.activate(index); }
                    sequence-click(index) => { root.ctrl-click-sequence(index); }
                    mark-toggle(index) => { root.mark-toggle(index); }
                    current-changed(index) => { root.selection-changed(index); }
                    // 右键：先记下坐标和目标下标，再 show()——菜单的 x/y 是
                    // show() 时才求值的绑定，所以这两行必须在 show 之前。
                    item-context-menu(index, x, y) => {
                        root.menu-x = x;
                        root.menu-y = y;
                        root.context-menu-index = index;
                        context-menu.show();
                    }
                }

                // 多选的动条：只在模式开着时出现（`if` 在 Slint 里真的不占高度，
                // 关掉多选面板和以前一样高）。动条不塞顶栏——顶栏只有搜索，
                // 这一排动作的对象是「勾上的这几条」，就该贴着列表。
                // 通栏一条细线与列表分隔，里面不铺底色方块：按钮自己有细边。
                if root.multi-mode : Rectangle {
                    height: 34px;
                    Rectangle {
                        // y 必须写死：不写 y 的细线不会贴在条带顶上，而是落在**竖直中间**
                        // （0.1.11 实拍：这根线跑到 y=317，条带是 300..333，正好压在一排按钮
                        // 的腰上；底栏那根、预览条那根同病，见「无头出图通道」一节）。
                        y: 0px;
                        width: parent.width;
                        height: 1px;
                        background: Theme.border;
                    }
                    HorizontalLayout {
                        x: 8px;
                        width: parent.width - 16px;
                        height: parent.height;
                        spacing: 6px;
                        // 不写 alignment：写了就不再拉伸子项，右边那根撑杆塌成 0，
                        // 整排动作会连「退出多选」一起飘到中间（0.1.11 实拍：内容
                        // 从 x=27 到 x=453，左右各剩 27px，正好是居中的对称数）。
                        Text {
                            text: root.marked-label;
                            font-size: 0.78rem;
                            color: Theme.dim;
                            vertical-alignment: center;
                        }
                        ActionChip {
                            label: "复制选中";
                            chars: 4;
                            enabled: root.marked-count >= 1;
                            picked => { root.marked-copy(); }
                        }
                        ActionChip {
                            label: "合并成一条";
                            chars: 5;
                            enabled: root.marked-count >= 2;
                            picked => { root.marked-merge(); }
                        }
                        ActionChip {
                            label: "删除选中";
                            chars: 4;
                            hover-color: Theme.danger;
                            enabled: root.marked-count >= 1;
                            picked => { root.marked-delete(); }
                        }
                        ActionChip {
                            label: "全选";
                            chars: 2;
                            picked => { root.mark-all(); }
                        }
                        Rectangle { horizontal-stretch: 1; }
                        ActionChip {
                            label: "退出多选";
                            chars: 4;
                            picked => { root.toggle-multi-mode(); }
                        }
                    }
                }

                // 撤销条：只有攒着一份可逆的动作时才出现。文字就是这次动作的反面
                // 描述（「已删除 3 条」），点「撤销」由 Rust 反向写回存储。
                // 左边一道 2px 强调色竖条表示「这里有个退路」，不画整圈边框。
                if root.undo-text != "" : Rectangle {
                    height: 32px;
                    background: Theme.surface;
                    Rectangle {
                        x: 0px;
                        width: 2px;
                        height: parent.height;
                        background: Palette.accent-background;
                    }
                    HorizontalLayout {
                        x: 8px;
                        width: parent.width - 16px;
                        height: parent.height;
                        spacing: 8px;
                        // 不写 alignment：写了就不再拉伸子项，中间那根
                        // `horizontal-stretch: 1` 的撑杆会塌成 0，整组字飘到中间。
                        Text {
                            text: root.undo-text;
                            font-size: 0.78rem;
                            color: Theme.text;
                            vertical-alignment: center;
                            overflow: elide;
                        }
                        Rectangle { horizontal-stretch: 1; }
                        ActionChip {
                            label: "撤销";
                            chars: 2;
                            picked => { root.undo-triggered(); }
                        }
                        IconButton {
                            glyph: "×";
                            clicked => { root.undo-dismissed(); }
                        }
                    }
                }

                // 预览（选中条目的全文）：通栏一条，顶部细线分隔，不缩进不圆角。
                if root.show-preview : Rectangle {
                    height: 104px;
                    background: Theme.surface;
                    Rectangle {
                        // 同上：不写 y 就落在条带竖直中间（0.1.11 实拍这根线在 y=282，
                        // 条带 230..333，正切预览正文第一行）。
                        y: 0px;
                        width: parent.width;
                        height: 1px;
                        background: Theme.border;
                    }
                    // 头部那一行放「来源 · 时间 · 字数」：来源以前挤在行内次要文字里，
                    // 行尾列只留「哪条刚复制、这条多长」两个数，「从哪来」是详情问题，
                    // 归预览。不受「行尾显示时间与字数」开关管——那一列关掉时更得有地方看来源。
                    Text {
                        x: 8px;
                        y: 5px;
                        width: parent.width - 16px;
                        height: 18px;
                        vertical-alignment: center;
                        overflow: elide;
                        font-size: 0.78rem;
                        text: root.preview-meta;
                        color: Theme.dim;
                    }
                    // TextEdit 自带换行与滚动，比 ScrollView+Text 手搓宽度省事，
                    // 也不会碰到 viewport-width 的弃用告警。
                    TextEdit {
                        x: 8px;
                        y: 24px;
                        width: parent.width - 16px;
                        height: parent.height - 30px;
                        read-only: true;
                        text: root.preview-text;
                    }
                }

                // ── 底栏：常驻。读数/状态靠左，按键提示与版本号靠右。
                // 这些字以前散在搜索框占位符里、列表下面（还带着「出现/不出现」
                // 两种形态），收进底部一条固定位置后，眼睛只用往下找。
                // 只有顶上一条细线，不铺渐变——底栏是读数区，不该比列表更抢眼。
                Rectangle {
                    height: 26px;
                    Rectangle {
                        // 同上：以前不写 y，这条线跑到底栏正中（0.1.11 实拍 y=347，
                        // 底栏 334..359），把「N 条 · 已复制」和版本号从中间划断。
                        y: 0px;
                        height: 1px;
                        width: parent.width;
                        background: Theme.border;
                    }
                    HorizontalLayout {
                        padding-left: 12px;
                        padding-right: 12px;
                        spacing: 10px;
                        if root.show-status : Text {
                            text: root.status-line;
                            font-size: 0.72rem;
                            color: Theme.dim;
                            vertical-alignment: center;
                            overflow: elide;
                        }
                        Rectangle { horizontal-stretch: 1; }
                        Text {
                            text: root.key-hint;
                            font-size: 0.72rem;
                            color: Theme.dim;
                            vertical-alignment: center;
                        }
                        // 版本号不能写进窗口标题（标题是找 HWND 的唯一依据，必须固定）。
                        Text {
                            text: root.app-version;
                            font-size: 0.68rem;
                            color: Theme.dim;
                            vertical-alignment: center;
                        }
                    }
                }
            }
        }
    }

    // 设置页的一张卡片：顶替 std GroupBox（它自带的一圈灰底在自绘主题下
    // 压不出质感，也没法参与搜索过滤）。标题 + @children；搜索时按
    // card-matched 整卡显隐，match-index 对应 main.rs 里 SETTING_CARD_KEYS
    // 的下标，两边顺序必须一一对应（测试 setting_search_index_is_consistent 钉住）。
    component Card inherits Rectangle {
        in property <string> title;
        in property <int> match-index: -1;
        background: Theme.surface;
        border-width: 1px;
        border-color: Theme.border;
        visible: !SettingsUi.searching
            || (root.match-index >= 0
                && root.match-index < SettingsUi.card-matched.length
                && SettingsUi.card-matched[root.match-index]);
        VerticalLayout {
            padding: 12px;
            padding-top: 10px;
            spacing: 8px;
            if root.title != "" : Text {
                text: root.title;
                font-size: 0.8rem;
                font-weight: 700;
                color: Theme.dim;
            }
            @children
        }
    }

    // 卡片里 GridLayout 左列的设置项名称：靠 horizontal-stretch 把控件列
    // 顶到卡片右侧，形成「标签左、控件右」的两栏排版。
    component RowLabel inherits Text {
        color: Theme.text;
        vertical-alignment: center;
        horizontal-stretch: 1;
    }

    export component SettingsWindow inherits Window {
        // 总闸：关掉时运行期一律改用「全默认」的 Settings（见 Config::active）。
        in-out property <bool> enabled: false;

        // 常规
        in-out property <int> max-entries: 1000;
        in-out property <bool> startup: false;
        in-out property <bool> keep-on-top: true;
        in-out property <bool> hide-on-blur: true;
        in-out property <bool> show-at-cursor: false;
        in-out property <int> panel-width: 0;
        in-out property <int> panel-height: 0;

        // 捕获
        in-out property <bool> store-images: false;
        in-out property <bool> store-files: false;
        in-out property <bool> keep-duplicates: false;
        in-out property <bool> keep-back-to-back: false;
        in-out property <int> max-clip-kb: 0;
        in-out property <int> expire-days: 0;
        in-out property <int> debounce-ms: 0;
        in-out property <string> exclude-apps: "";
        in-out property <string> include-apps: "";
        in-out property <string> ignore-patterns: "";
        in-out property <string> on-copy-command: "";

        // 显示与搜索
        in-out property <bool> search-regex: false;
        in-out property <bool> search-prefix: false;
        in-out property <bool> keep-search-after-paste: false;
        in-out property <bool> preview-pane: false;
        in-out property <bool> type-filter: false;
        in-out property <bool> show-meta: false;
        in-out property <bool> show-paste-mark: false;
        in-out property <bool> special-paste: false;
        in-out property <int> clip-lines: 1;

        // 粘贴
        in-out property <bool> copy-only: false;
        in-out property <bool> send-enter: false;
        in-out property <bool> restore-clipboard: false;
        in-out property <bool> type-paste: false;
        in-out property <bool> paste-sequence: false;
        in-out property <bool> move-to-top-on-paste: false;
        in-out property <string> sequence-separator: "\n";
        in-out property <int> paste-delay-ms: 60;

        // 快捷键
        in-out property <[string]> hotkey-options: [];
        in-out property <int> hotkey-index: 0;
        in-out property <bool> slot-hotkeys: false;
        in-out property <string> capture-hotkey: "";

        // 条目组织
        in-out property <bool> tags-enabled: false;
        in-out property <bool> new-clip: false;
        in-out property <bool> confirm-delete: false;
        in-out property <bool> multi-select: false;
        in-out property <bool> save-clip-file: false;
        in-out property <bool> web-search: false;
        in-out property <int> tray-clip-count: 0;

        // CopyQ 功能集：多标签历史、附注、视图隐藏、自动命令、格式排除、静态加密、命令行控制。
        in-out property <bool> tabs-enabled: false;
        in-out property <string> tabs-text: "";
        in-out property <bool> notes-enabled: false;
        in-out property <string> hide-pattern: "";
        in-out property <string> commands-text: "";
        in-out property <bool> skip-excluded-formats: false;
        in-out property <bool> encrypt-history: false;
        in-out property <bool> cli-control: false;

        // 数据
        in-out property <bool> portable: false;
        in-out property <string> profile: "default";
        in property <string> data-dir-text: "";
        in property <string> stats-text: "";

        // 侧边导航（CopyQ 偏好窗的左列）。顺序 = SettingsUi.page 的取值，
        // 也 = main.rs 里 SETTING_PAGE_KEYS 的下标。
        in property <[NavPage]> nav-pages: [
            { icon: "🎚", name: "常规" },
            { icon: "📥", name: "捕获" },
            { icon: "👁", name: "显示与搜索" },
            { icon: "📋", name: "粘贴" },
            { icon: "⌨", name: "快捷键" },
            { icon: "🏷", name: "条目" },
            { icon: "🎨", name: "外观" },
            { icon: "🗂", name: "标签与命令" },
            { icon: "💾", name: "数据" },
        ];
        // 外观页的主题选择块：Rust 把每套主题的缩略配色灌进来。
        in property <[ThemeSwatch]> theme-swatches: [];
        in-out property <int> theme-id: 0;
        // 设置搜索框的文本镜像：重开窗口时 Rust 清空它（顺带复位过滤态）。
        in-out property <string> settings-filter: "";

        callback applied();
        callback close-settings();
        callback clear-unpinned();
        callback open-data-dir();
        callback backup-now();
        callback export-history();
        callback import-history();
        callback prune-expired();
        // 搜索框输入：子串匹配放 Rust 做（.slint 没有子串判断，也没法单测），
        // 命中结果推进 SettingsUi 全局。
        callback filter-changed(string);
        // 点侧边导航换页后让 Rust 重算「当前页有没有命中的卡片」（提示条用）。
        callback page-changed(int);
        // 点主题块：立即生效并落盘，不等「应用」按钮。
        callback theme-picked(int);
        // Rust 灌完 Theme 色值后调用，把深浅推给 fluent Palette。
        callback apply-theme();
        apply-theme => { Theme.apply(); }
        // 打开设置窗后把键盘焦点交给搜索框。
        public function focus-search() {
            settings-search.focus-input();
        }

        background: Theme.bg;
        always-on-top: true;
        title: "snip 设置";
        width: 680px;
        height: 560px;

        VerticalLayout {
            spacing: 0;

            // 顶栏：标题 + 设置搜索（学 VS Code：设置项多了以后，搜索比记住
            // 在哪一页快得多；CopyQ 的偏好窗也是侧边导航 + 少量页）。
            VerticalLayout {
                padding: 12px;
                padding-bottom: 10px;
                spacing: 10px;
                HorizontalLayout {
                    spacing: 8px;
                    Text {
                        text: "snip 设置";
                        font-size: 15px;
                        font-weight: 700;
                        color: Theme.text;
                        vertical-alignment: center;
                    }
                    Rectangle { horizontal-stretch: 1; }
                    Text {
                        text: "其余改动点「应用」生效，主题即时生效";
                        font-size: 0.72rem;
                        color: Theme.dim;
                        vertical-alignment: center;
                    }
                }
                settings-search := SearchField {
                    placeholder-text: "搜索设置… 试试「正则」「热键」「主题」";
                    text <=> root.settings-filter;
                    edited => { root.filter-changed(self.text); }
                }
            }

            HorizontalLayout {
                spacing: 0;
                vertical-stretch: 1;

                // 侧边导航：图标 + 名称，点击换页（页码在 SettingsUi.page）。
                // 搜索时只显示命中的页（命中结果由 Rust 算好推进 nav-matched）。
                Rectangle {
                    width: 148px;
                    VerticalLayout {
                        padding: 4px;
                        padding-left: 8px;
                        padding-right: 8px;
                        spacing: 2px;
                        for nav[i] in root.nav-pages : Rectangle {
                            visible: !SettingsUi.searching
                                || (i < SettingsUi.nav-matched.length && SettingsUi.nav-matched[i]);
                            height: 34px;
                            background: SettingsUi.page == i
                                ? Theme.hover
                                : (nv.has-hover ? Theme.alt : transparent);
                            animate background { duration: 100ms; easing: ease-out; }
                            nv := TouchArea {
                                mouse-cursor: MouseCursor.pointer;
                                clicked => {
                                    SettingsUi.page = i;
                                    root.page-changed(i);
                                }
                            }
                            HorizontalLayout {
                                padding-left: 9px;
                                padding-right: 6px;
                                spacing: 8px;
                                Rectangle {
                                    width: 2px;
                                    height: 16px;
                                    background: Palette.accent-background;
                                    visible: SettingsUi.page == i;
                                }
                                Text {
                                    text: nav.icon;
                                    font-size: 13px;
                                    vertical-alignment: center;
                                }
                                Text {
                                    text: nav.name;
                                    font-size: 0.84rem;
                                    color: Theme.text;
                                    vertical-alignment: center;
                                    overflow: elide;
                                }
                            }
                        }
                        if SettingsUi.searching && !SettingsUi.any-match : Text {
                            text: "无匹配的设置";
                            font-size: 0.78rem;
                            color: Theme.dim;
                            horizontal-alignment: center;
                        }
                        Rectangle { vertical-stretch: 1; }
                    }
                }
                // 导航与内容之间的分隔线
                Rectangle { width: 1px; background: Theme.border; }

                // 内容区：按页码只实例化当前页的卡片（if 条件里的元素是真的
                // 不参与布局），搜索命中没到的卡由 Card 自己的 visible 隐藏。
                ScrollView {
                    VerticalLayout {
                        padding: 12px;
                        padding-right: 14px;
                        spacing: 10px;

                        if SettingsUi.page == 0 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "功能总开关";
                                match-index: 0;
                                CheckBox {
                                    text: "启用下列新功能（默认全关；不勾时 snip 与升级前行为完全一致）";
                                    checked <=> root.enabled;
                                }
                            }
                            Card {
                                title: "面板";
                                match-index: 1;
                                GridLayout {
                                    spacing: 8px;
                                    Row {
                                        RowLabel { text: "历史保留上限 (条)"; }
                                        SpinBox { value <=> root.max-entries; minimum: 50; maximum: 10000; }
                                    }
                                    Row {
                                        RowLabel { text: "面板宽度 (0 = 默认 480)"; }
                                        SpinBox { value <=> root.panel-width; minimum: 0; maximum: 2400; }
                                    }
                                    Row {
                                        RowLabel { text: "面板高度 (0 = 默认 360)"; }
                                        SpinBox { value <=> root.panel-height; minimum: 0; maximum: 2400; }
                                    }
                                    Row {
                                        RowLabel { text: "面板出现在鼠标指针处"; }
                                        CheckBox { checked <=> root.show-at-cursor; }
                                    }
                                    Row {
                                        RowLabel { text: "面板总在最前"; }
                                        CheckBox { checked <=> root.keep-on-top; }
                                    }
                                    Row {
                                        RowLabel { text: "失焦自动收起面板"; }
                                        CheckBox { checked <=> root.hide-on-blur; }
                                    }
                                }
                            }
                            Card {
                                title: "启动";
                                match-index: 2;
                                CheckBox { text: "开机自动启动"; checked <=> root.startup; }
                            }
                        }

                        if SettingsUi.page == 1 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "记录范围";
                                match-index: 3;
                                GridLayout {
                                    spacing: 8px;
                                    Row { RowLabel { text: "存储图片 (更占空间)"; } CheckBox { checked <=> root.store-images; } }
                                    Row { RowLabel { text: "记录复制的文件列表"; } CheckBox { checked <=> root.store-files; } }
                                    Row { RowLabel { text: "允许重复条目"; } CheckBox { checked <=> root.keep-duplicates; } }
                                    Row { RowLabel { text: "允许连续重复"; } CheckBox { checked <=> root.keep-back-to-back; } }
                                    Row { RowLabel { text: "单条上限 (KB, 0 = 不限)"; } SpinBox { value <=> root.max-clip-kb; minimum: 0; maximum: 100000; } }
                                    Row { RowLabel { text: "闲置过期 (天, 0 = 不过期)"; } SpinBox { value <=> root.expire-days; minimum: 0; maximum: 3650; } }
                                    Row { RowLabel { text: "忽略快于 (毫秒, 0 = 关)"; } SpinBox { value <=> root.debounce-ms; minimum: 0; maximum: 5000; } }
                                }
                            }
                            Card {
                                title: "忽略名单（每行一条）";
                                match-index: 4;
                                VerticalLayout {
                                    spacing: 4px;
                                    Text { text: "不记录这些程序（进程名或窗口标题关键词）"; font-size: 0.8rem; color: Theme.dim; }
                                    TextEdit { text <=> root.exclude-apps; wrap: no-wrap; preferred-height: 42px; }
                                    Text { text: "只记录这些程序（非空时优先于上一项）"; font-size: 0.8rem; color: Theme.dim; }
                                    TextEdit { text <=> root.include-apps; wrap: no-wrap; preferred-height: 42px; }
                                    Text { text: "内容命中就不记录（正则写错自动退化成子串）"; font-size: 0.8rem; color: Theme.dim; }
                                    TextEdit { text <=> root.ignore-patterns; wrap: no-wrap; preferred-height: 42px; }
                                }
                            }
                            Card {
                                title: "复制后执行";
                                match-index: 5;
                                VerticalLayout {
                                    spacing: 4px;
                                    Text { text: "命令行，{} 换成写着条目内容的临时文件路径（空 = 关）。会拉起外部程序，只填自己写的脚本。"; font-size: 0.78rem; color: Theme.dim; wrap: word-wrap; }
                                    TextEdit { text <=> root.on-copy-command; wrap: no-wrap; preferred-height: 34px; }
                                }
                            }
                        }

                        if SettingsUi.page == 2 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "搜索";
                                match-index: 6;
                                GridLayout {
                                    spacing: 8px;
                                    Row { RowLabel { text: "搜索按正则匹配"; } CheckBox { checked <=> root.search-regex; } }
                                    Row { RowLabel { text: "改成前缀匹配（默认包含）"; } CheckBox { checked <=> root.search-prefix; } }
                                    Row { RowLabel { text: "粘贴后保留搜索词"; } CheckBox { checked <=> root.keep-search-after-paste; } }
                                }
                            }
                            Card {
                                title: "列表";
                                match-index: 7;
                                GridLayout {
                                    spacing: 8px;
                                    Row { RowLabel { text: "每行显示几行内容"; } SpinBox { value <=> root.clip-lines; minimum: 1; maximum: 8; } }
                                    Row { RowLabel { text: "行尾显示时间与字数"; } CheckBox { checked <=> root.show-meta; } }
                                    Row { RowLabel { text: "已粘贴过的条目加标记"; } CheckBox { checked <=> root.show-paste-mark; } }
                                    Row { RowLabel { text: "显示类型筛选 chips"; } CheckBox { checked <=> root.type-filter; } }
                                    Row { RowLabel { text: "底部预览选中内容"; } CheckBox { checked <=> root.preview-pane; } }
                                    Row { RowLabel { text: "右键菜单加「特殊粘贴」"; } CheckBox { checked <=> root.special-paste; } }
                                }
                            }
                        }

                        if SettingsUi.page == 3 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "投递方式";
                                match-index: 8;
                                GridLayout {
                                    spacing: 8px;
                                    Row { RowLabel { text: "只写剪贴板，不模拟 Ctrl+V"; } CheckBox { checked <=> root.copy-only; } }
                                    Row { RowLabel { text: "逐字符打字出去（走键盘，不占剪贴板）"; } CheckBox { checked <=> root.type-paste; } }
                                    Row { RowLabel { text: "粘贴后补一次回车"; } CheckBox { checked <=> root.send-enter; } }
                                    Row { RowLabel { text: "粘贴后恢复原剪贴板内容"; } CheckBox { checked <=> root.restore-clipboard; } }
                                    Row { RowLabel { text: "发键前等待 (毫秒)"; } SpinBox { value <=> root.paste-delay-ms; minimum: 0; maximum: 2000; } }
                                }
                            }
                            Card {
                                title: "序列与排序";
                                match-index: 9;
                                GridLayout {
                                    spacing: 8px;
                                    Row { RowLabel { text: "Ctrl+单击加入多选序列"; } CheckBox { checked <=> root.paste-sequence; } }
                                    Row { RowLabel { text: "粘贴后移到最前"; } CheckBox { checked <=> root.move-to-top-on-paste; } }
                                    Row {
                                        RowLabel { text: "序列分隔符"; }
                                        TextEdit { text <=> root.sequence-separator; wrap: no-wrap; preferred-height: 28px; }
                                    }
                                }
                            }
                            Text {
                                text: "「特殊粘贴」（大小写 / 路径 / 当前时间 / GUID 等 15 种变换）在「显示与搜索」页开关，开了之后出现在列表的右键菜单里。";
                                font-size: 0.78rem;
                                color: Theme.dim;
                                wrap: word-wrap;
                            }
                        }

                        if SettingsUi.page == 4 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "全局热键";
                                match-index: 10;
                                GridLayout {
                                    spacing: 8px;
                                    Row {
                                        RowLabel { text: "显示/隐藏主窗口"; }
                                        ComboBox { model: root.hotkey-options; current-index <=> root.hotkey-index; }
                                    }
                                    Row { RowLabel { text: "Ctrl+Alt+1..9 直贴前 9 条"; } CheckBox { checked <=> root.slot-hotkeys; } }
                                }
                            }
                            Card {
                                title: "抓取当前选区";
                                match-index: 11;
                                VerticalLayout {
                                    spacing: 4px;
                                    Text { text: "写一个全局热键（如 Ctrl+Shift+C），空 = 关。按下会替你向原窗口补发一次 Ctrl+C，再把结果记进历史。"; font-size: 0.78rem; color: Theme.dim; wrap: word-wrap; }
                                    TextEdit { text <=> root.capture-hotkey; wrap: no-wrap; }
                                }
                            }
                            Card {
                                title: "面板内按键";
                                match-index: 12;
                                GridLayout {
                                    spacing: 6px;
                                    Row { RowLabel { text: "选择条目"; } Text { text: "单击 / ↑↓"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "粘贴选中"; } Text { text: "双击 / Enter"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "多选序列"; } Text { text: "Ctrl+单击，Enter 一次贴完"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "进出多选模式"; } Text { text: "顶栏 ☑ / Esc 退出"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "多选里勾选"; } Text { text: "单击 / 空格，Ctrl+A 全选"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "多选里贴已选"; } Text { text: "Enter（按勾选顺序拼）"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "编辑选中内容"; } Text { text: "F2 / 右键菜单"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "新建文本片段"; } Text { text: "Ctrl+N / 托盘菜单"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "删除选中"; } Text { text: "Delete / 右键菜单"; color: Theme.dim; vertical-alignment: center; } }
                                    Row { RowLabel { text: "关闭面板"; } Text { text: "Esc / 点击面板外（可关）"; color: Theme.dim; vertical-alignment: center; } }
                                }
                            }
                        }

                        if SettingsUi.page == 5 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "组织";
                                match-index: 13;
                                GridLayout {
                                    spacing: 8px;
                                    Row { RowLabel { text: "启用标签（右键设置标签）"; } CheckBox { checked <=> root.tags-enabled; } }
                                    Row { RowLabel { text: "提供新建文本片段"; } CheckBox { checked <=> root.new-clip; } }
                                    Row { RowLabel { text: "主界面多选（勾选多条一起复制/合并/删除）"; } CheckBox { checked <=> root.multi-select; } }
                                    Row { RowLabel { text: "删除要按两次确认"; } CheckBox { checked <=> root.confirm-delete; } }
                                    Row { RowLabel { text: "右键另存为文件"; } CheckBox { checked <=> root.save-clip-file; } }
                                    Row { RowLabel { text: "右键用默认浏览器搜索"; } CheckBox { checked <=> root.web-search; } }
                                    Row { RowLabel { text: "托盘菜单列出几条历史 (0 = 关)"; } SpinBox { value <=> root.tray-clip-count; minimum: 0; maximum: 15; } }
                                }
                            }
                        }

                        if SettingsUi.page == 6 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "主题";
                                match-index: 14;
                                // 9 套主题一行排不下，改成 3 列网格；下标算行列
                                // （Slint 的 `/` 出浮点，所以行号要 floor）。
                                GridLayout {
                                    spacing: 8px;
                                    for sw[i] in root.theme-swatches : Rectangle {
                                        col: Math.mod(i, 3);
                                        row: Math.floor(i / 3);
                                        width: 116px;
                                        height: 86px;
                                        clip: true;
                                        border-width: root.theme-id == i ? 2px : 1px;
                                        border-color: root.theme-id == i ? Palette.accent-background : sw.border;
                                        background: sw.bg;
                                        animate border-color { duration: 120ms; easing: ease-out; }
                                        // 缩略图按主界面的实际层级画：浮层（surface，
                                        // 菜单/撤销条/预览用）、悬停行（hover）、光标行
                                        // （窗体底 + 一道强调色竖条）。普通行不铺底色。
                                        // 色块取的是该主题自己的颜色，不是当前主题的。
                                        tile-t := TouchArea {
                                            mouse-cursor: MouseCursor.pointer;
                                            clicked => {
                                                root.theme-id = i;
                                                root.theme-picked(i);
                                            }
                                        }
                                        VerticalLayout {
                                            padding: 8px;
                                            spacing: 4px;
                                            Rectangle {
                                                height: 14px;
                                                background: sw.surface;
                                            }
                                            Rectangle {
                                                height: 12px;
                                                background: sw.hover;
                                            }
                                            Rectangle {
                                                height: 12px;
                                                background: sw.bg;
                                                Rectangle {
                                                    width: 2px;
                                                    height: parent.height;
                                                    background: Palette.accent-background;
                                                }
                                            }
                                            HorizontalLayout {
                                                spacing: 4px;
                                                // 同主界面那四处：写了 alignment 就不再拉伸子项，
                                                // 下面那根撑杆塌成 0，「深/浅」和 ✓ 就不贴右边缘了。
                                                Text { text: sw.name; font-size: 11px; color: sw.text; vertical-alignment: center; }
                                                Text { text: sw.dark ? "深" : "浅"; font-size: 8px; color: sw.dim; vertical-alignment: center; }
                                                Rectangle { horizontal-stretch: 1; }
                                                if root.theme-id == i : Text {
                                                    text: "✓";
                                                    font-size: 11px;
                                                    color: sw.text;
                                                    vertical-alignment: center;
                                                }
                                            }
                                        }
                                    }
                                }
                                Text {
                                    text: "点一下立即生效并保存。强调色（选中、按钮）跟随 Windows 系统强调色。";
                                    font-size: 0.78rem;
                                    color: Theme.dim;
                                    wrap: word-wrap;
                                }
                            }
                        }

                        if SettingsUi.page == 7 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "多标签历史 (CopyQ Tabs)";
                                match-index: 15;
                                VerticalLayout {
                                    spacing: 4px;
                                    CheckBox { text: "启用多标签历史（每个标签一份独立文件）"; checked <=> root.tabs-enabled; }
                                    Text { text: "标签名，一行一个（第一行留空 = 全部）。Ctrl+Tab 循环、Ctrl+1..9 直达。"; font-size: 0.78rem; color: Theme.dim; wrap: word-wrap; }
                                    TextEdit { text <=> root.tabs-text; wrap: word-wrap; }
                                }
                            }
                            Card {
                                title: "附注 / 视图隐藏";
                                match-index: 16;
                                VerticalLayout {
                                    spacing: 4px;
                                    CheckBox { text: "允许给条目写附注（右键「写附注」）"; checked <=> root.notes-enabled; }
                                    Text { text: "视图隐藏正则（命中的条目只是这一屏不显示，照旧记录和存储）"; font-size: 0.78rem; color: Theme.dim; wrap: word-wrap; }
                                    TextEdit { text <=> root.hide-pattern; wrap: no-wrap; }
                                }
                            }
                            Card {
                                title: "自动命令 (CopyQ Commands)";
                                match-index: 17;
                                VerticalLayout {
                                    spacing: 4px;
                                    Text { text: "每行一条：名称|匹配正则|命令|旗标。命令里的 {} 换成临时文件路径。旗标留空=自动执行，manual=只手动跑，remove=跑完不入库（可写 manual,remove）。# 开头是注释。"; font-size: 0.75rem; color: Theme.dim; wrap: word-wrap; }
                                    TextEdit { text <=> root.commands-text; wrap: word-wrap; }
                                }
                            }
                            Card {
                                title: "隐私与控制";
                                match-index: 18;
                                GridLayout {
                                    spacing: 8px;
                                    Row { RowLabel { text: "跳过被标记为私有的剪贴板（Chrome/1Password）"; } CheckBox { checked <=> root.skip-excluded-formats; } }
                                    Row { RowLabel { text: "历史文件静态加密（DPAPI，绑定当前 Windows 用户）"; } CheckBox { checked <=> root.encrypt-history; } }
                                    Row { RowLabel { text: "允许 snip.exe 控制常驻实例（命令行控制）"; } CheckBox { checked <=> root.cli-control; } }
                                }
                            }
                        }

                        if SettingsUi.page == 8 : VerticalLayout {
                            spacing: 10px;
                            Card {
                                title: "位置（改动要重启 snip 才生效）";
                                match-index: 19;
                                VerticalLayout {
                                    spacing: 4px;
                                    GridLayout {
                                        spacing: 8px;
                                        Row { RowLabel { text: "便携模式（数据放 exe 旁 snip-data）"; } CheckBox { checked <=> root.portable; } }
                                        Row {
                                            RowLabel { text: "独立历史档位 (default = 共用)"; }
                                            TextEdit { text <=> root.profile; wrap: no-wrap; preferred-height: 28px; }
                                        }
                                    }
                                    Text { text: root.data-dir-text; font-size: 0.78rem; color: Theme.dim; wrap: word-wrap; }
                                }
                            }
                            Card {
                                title: "维护";
                                match-index: 20;
                                VerticalLayout {
                                    spacing: 6px;
                                    HorizontalLayout {
                                        spacing: 8px;
                                        Button { text: "清空未置顶"; clicked => { root.clear-unpinned(); } }
                                        Button { text: "清理过期"; clicked => { root.prune-expired(); } }
                                        Button { text: "打开数据目录"; clicked => { root.open-data-dir(); } }
                                    }
                                    HorizontalLayout {
                                        spacing: 8px;
                                        Button { text: "立即备份"; clicked => { root.backup-now(); } }
                                        Button { text: "导出历史"; clicked => { root.export-history(); } }
                                        Button { text: "导入 import.json"; clicked => { root.import-history(); } }
                                    }
                                    Text { text: "导入读的是数据目录里的 import.json（先把文件放进去再点）；导出写出 history-export.json。"; font-size: 0.78rem; color: Theme.dim; wrap: word-wrap; }
                                }
                            }
                        }

                        // 搜索态的兜底提示：当前页一张卡都没命中
                        if SettingsUi.searching && SettingsUi.any-match && !SettingsUi.page-has-cards : Text {
                            text: "这一页没有匹配的设置项，换个词试试。";
                            font-size: 0.82rem;
                            color: Theme.dim;
                        }
                        if SettingsUi.searching && !SettingsUi.any-match : VerticalLayout {
                            height: 160px;
                            alignment: center;
                            spacing: 4px;
                            Text { text: "🔍"; font-size: 20px; horizontal-alignment: center; }
                            Text {
                                text: "没有找到匹配的设置";
                                horizontal-alignment: center;
                                color: Theme.dim;
                            }
                        }
                    }
                }
            }

            // 底栏：统计读数 + 应用/关闭（读数放底栏，不占顶部空间）。
            Rectangle { height: 1px; background: Theme.border; }
            Rectangle {
                height: 48px;
                background: Theme.surface;
                HorizontalLayout {
                    padding-left: 14px;
                    padding-right: 12px;
                    spacing: 8px;
                    Text {
                        text: root.stats-text;
                        font-size: 0.74rem;
                        color: Theme.dim;
                        vertical-alignment: center;
                        wrap: word-wrap;
                        horizontal-stretch: 1;
                        overflow: elide;
                    }
                    Button { text: "应用"; clicked => { root.applied(); } }
                    Button { text: "关闭"; clicked => { root.close-settings(); } }
                }
            }
        }
    }

    // 托盘图标。用 Slint 1.18 内建的 SystemTrayIcon 元素：它在 Windows 上直接
    // 调 Shell_NotifyIconW，消息走 winit 已经在转的 PeekMessage 泵，不用像
    // tray-icon crate 那样自己额外开一个 Win32 事件循环。
    export component TrayIcon inherits SystemTrayIcon {
        // 图标必须在组件构造时就是非空的：Slint 的托盘后端只有拿到可解码的
        // 位图才会去注册 Shell_NotifyIcon，构造后再补会导致图标出不来。
        icon: @image-url("../assets/tray-icon.png");
        // 版本号由 Rust 从 CARGO_PKG_VERSION 灌进来；tooltip 绑定到属性而非
        // 字面量，属性变化才会经 ChangeTracker 推给 Shell_NotifyIconW(NIM_MODIFY)。
        in property <string> app-version: "";
        tooltip: "snip " + root.app-version + " — 剪贴板历史";
        title: "snip";

        // 动态部分：「最近 N 条」列表、「暂停记录」的文案都跟着设置变。
        in property <bool> capture-paused: false;
        in property <bool> can-new-clip: false;
        in property <[string]> recent: [];

        // 左键单击托盘图标 -> 显示主界面
        clicked => { root.show-main(); }

        Menu {
            MenuItem {
                title: "显示主界面";
                activated => { root.show-main(); }
            }
            MenuItem {
                title: root.capture-paused ? "继续记录" : "暂停记录";
                activated => { root.toggle-pause(); }
            }
            if root.can-new-clip : MenuItem {
                title: "新建文本片段";
                activated => { root.new-clip(); }
            }
            MenuItem {
                title: "选项…";
                activated => { root.open-settings(); }
            }
            if root.recent.length > 0 : MenuSeparator { }
            for clip[index] in root.recent : MenuItem {
                title: clip;
                activated => { root.paste-recent(index); }
            }
            MenuSeparator { }
            MenuItem {
                title: "清空未置顶历史";
                activated => { root.clear-history(); }
            }
            MenuItem {
                title: "立即备份";
                activated => { root.backup-now(); }
            }
            MenuItem {
                title: "打开数据目录";
                activated => { root.open-data-dir(); }
            }
            MenuSeparator { }
            MenuItem {
                title: "退出 snip";
                activated => { root.quit-app(); }
            }
        }

        callback show-main();
        callback open-settings();
        callback clear-history();
        callback open-data-dir();
        callback quit-app();
        callback toggle-pause();
        callback new-clip();
        callback backup-now();
        callback paste-recent(int);
    }
}

// Thumbnail cache. Only ever touched on the UI thread (inside `render`), and
// `slint::Image` is not `Send`, so it must not live in a cross-thread `Arc`.
//
// 容量上限是必需的：缓存原本只增不减，删条目也不清，1000 张图时能堆到
// ~36MB 常驻（每张 96*96*4 字节）。128 张足够滚完整个列表的高频项，
// 又把常驻压在 ~2MB 以内。
const THUMB_CACHE_MAX: usize = 128;

thread_local! {
    static THUMBS: RefCell<ThumbCache> = RefCell::new(ThumbCache::default());
}

/// 有界缩略图缓存。超限时淘汰「最久没用到」的那张——纯 LRU 用一个 Vec
/// 维护即可，条目数上限 128，线性扫描的成本可以忽略。
#[derive(Default)]
struct ThumbCache {
    map: HashMap<u64, Image>,
    /// 记录访问顺序，队首是最久未使用的。
    order: Vec<u64>,
}

impl ThumbCache {
    fn get_or_insert_with(&mut self, id: u64, make: impl FnOnce() -> Image) -> Image {
        if let Some(im) = self.map.get(&id) {
            // 命中即刷新新鲜度：把 id 挪到队尾。
            if let Some(pos) = self.order.iter().position(|&x| x == id) {
                self.order.remove(pos);
            }
            self.order.push(id);
            return im.clone();
        }
        let im = make();
        self.map.insert(id, im.clone());
        self.order.push(id);
        while self.order.len() > THUMB_CACHE_MAX {
            let evict = self.order.remove(0);
            self.map.remove(&evict);
        }
        im
    }

    /// 条目被删除/清空时顺手清掉它的缩略图，否则缓存里会留下永远用不到的
    /// 位图（list 删了，cache 还在）。
    fn drop_entry(&mut self, id: u64) {
        self.map.remove(&id);
        if let Some(pos) = self.order.iter().position(|&x| x == id) {
            self.order.remove(pos);
        }
    }

    fn clear_all(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

/// 搜索用的匹配器。一次渲染只构造一次：正则每条都 compile 的话，
/// 1000 条历史 × 每次按键 = 明显卡手。
enum Matcher {
    All,
    Contains(String),
    Prefix(String),
    Regex(regex::Regex),
}

impl Matcher {
    fn build(query: &str, s: &Settings) -> Matcher {
        if query.is_empty() {
            return Matcher::All;
        }
        if s.search_regex {
            // 非法正则退化成包含匹配：搜索框里半个括号不该让列表全空。
            if let Ok(re) = regex::RegexBuilder::new(query).case_insensitive(true).build() {
                return Matcher::Regex(re);
            }
        }
        let q = query.to_lowercase();
        if s.search_prefix {
            Matcher::Prefix(q)
        } else {
            Matcher::Contains(q)
        }
    }

    fn hits(&self, text: &str) -> bool {
        match self {
            Matcher::All => true,
            Matcher::Contains(q) => text.to_lowercase().contains(q.as_str()),
            Matcher::Prefix(q) => text.to_lowercase().starts_with(q.as_str()),
            Matcher::Regex(re) => re.is_match(text),
        }
    }
}

/// 类型筛选：0 全部 / 1 文本 / 2 图片 / 3 文件。
fn kind_matches(e: &Entry, filter: i32) -> bool {
    match filter {
        1 => !e.is_image && !e.is_file,
        2 => e.is_image,
        3 => e.is_file,
        _ => true,
    }
}

/// 底栏左侧那句读数：整列状态说人话。筛掉/搜掉之后显示「剩的 / 全部」，
/// 没筛就只报总数；「筛选：全部」是废话，不占屏幕。
/// 单独抽成函数是因为它以前整句被 `show_meta`（列表行尾那列的开关）罩着，
/// 默认设置下底栏一个字都不画——那部分现在由 `apply_window_flags` 常驻打开。
fn status_line(
    s: &Settings,
    shown: usize,
    total: usize,
    filter: i32,
    seq_len: usize,
    mode: bool,
    marked: usize,
    pending: usize,
) -> String {
    let mut line = if shown == total {
        format!("{total} 条")
    } else {
        format!("{shown} / {total} 条")
    };
    if filter != 0 {
        let kind = match filter {
            1 => "文本",
            2 => "图片",
            3 => "文件",
            _ => "未知类型",
        };
        line.push_str(&format!(" · 筛选：{kind}"));
    }
    if s.paste_sequence && seq_len > 0 {
        line.push_str(&format!(" · 序列 {seq_len} 条（Enter 一次贴完）"));
    }
    if mode {
        line.push_str(&format!(" · 多选已勾 {marked} 条"));
    }
    if pending > 0 {
        line.push_str(&format!(" · 再按一次 Delete 确认删除 {pending} 条"));
    }
    line
}

/// 行尾那一列的短相对时间。「闲置 N 天过期」那套设置文案用的是完整说法
/// （「N 分钟前」），行里只有 104px，得压到「3分 / 2小时」这种宽度才不挤掉内容列。
fn human_age_compact(ts: u64, now: u64) -> String {
    let d = now.saturating_sub(ts);
    if d < 60 {
        "刚刚".to_string()
    } else if d < 3600 {
        format!("{}分", d / 60)
    } else if d < 86400 {
        format!("{}小时", d / 3600)
    } else {
        format!("{}天", d / 86400)
    }
}

/// 预览该填哪一条：光标 -1（没选过 / 列表空了）和越界都不给 id。
/// 抽成自由函数是因为「预览跟着光标走、不跟着回调走」这条规则得能离线钉住。
fn preview_target(ids: &[u64], cursor: i32) -> Option<u64> {
    if cursor < 0 {
        return None;
    }
    ids.get(cursor as usize).copied()
}

/// 预览条头部那一行。以前「来源」是行内次要文字的一部分，行尾列只留「哪条刚复制、
/// 这条多长」之后它就没有界面入口了——来源回答的是「从哪来」，属于详情，放这里。
/// 空来源（手动新增、旧历史文件没这个字段）要说出来，不能画成「来源 」。
fn preview_meta(e: &Entry, now: u64) -> String {
    let source = if e.source.is_empty() {
        "未知来源"
    } else {
        e.source.as_str()
    };
    format!(
        "来源 {} · {} · {}字",
        source,
        human_age_compact(e.ts, now),
        e.text.chars().count()
    )
}

/// 列表那一行正文的字号（逻辑像素）。`.slint` 里那颗 `Text` 写着同一个数，
/// `row_height_and_label_box_agree_with_slint` 把两边钉在一起。
/// 12 不是挑的，是量出来的：`default.png` 上「刚刚复制的一行短文本」10 个中文
/// 的墨迹宽 120px，一个格子 12.0px（中文是等宽的 1em）。
const ROW_LABEL_EM: f32 = 12.0;

/// 行文字的估算字宽：CJK／全角／emoji（UTF-8 里 3 字节以上）按 1em，其余按 0.55em。
/// 这只是容量估算，不是排版——目的只有一个：别把还放得下的内容截掉。
/// 以前这两个数是按 16px 的 em 写的（16 / 9），可这一行的字其实 12px：
/// 于是每颗字白估大 1/3，长 URL 那条只画到 x=282 就挂省略号，右边 150px 空着
/// （`marks_on` 那一档量出来的，见 docs/APPEARANCE.md）。
fn char_px(c: char) -> f32 {
    if c.len_utf8() >= 3 {
        ROW_LABEL_EM
    } else {
        ROW_LABEL_EM * 0.55
    }
}

/// 行尾元数据列要不要占位：等于设置里的 `show_meta`。
/// 这一列只放「时间 · 字数」——来源、标签、附注不再进主界面那一行（来源看预览条
/// 头部那一行，标签走贴片那行筛选，附注走右键「写附注」，打开就是现有内容）。
fn rail_shown(s: &Settings) -> bool {
    s.show_meta
}

/// 列表里会不会出现图片行：按设置判断，不按当前模型——行高和 `make_label` 的
/// 容量必须用同一个数，跟着模型抖会让滚动定位「下标 × 行高」失效。
fn has_image_rows(s: &Settings) -> bool {
    s.store_images
}

/// 槽位行高：`.slint` 侧的 `ClipList.row-height` 由 Rust 灌进来，公式只有一份。
/// 单行不再钉死 56px——元数据挪进行尾一列后，内容只有一行，上下各 20px 的留白
/// 纯属浪费（480×360 一屏从 5 条变 10 条）。一视觉行是 20px，槽位上下各留 3px；
/// 行尾那一列是小字，为了让数字和正文基线不打架，有它时下限抬到 30px。
/// 图片行要装 40px 缩略图，下限再抬到 44px。
fn row_height_px(lines: u32, rail: bool, thumb: bool) -> f32 {
    let lines = lines.max(1) as f32;
    let h = (6.0 + 20.0 * lines).max(if rail { 30.0 } else { 26.0 });
    if thumb {
        h.max(44.0)
    } else {
        h
    }
}

/// 列表视口的高度（逻辑像素，面板 480×360 那一档）。
/// 这个数不是算出来的，是无头出图在 `default.png` 上量出来的：
/// 导航区下面那根 1px 细线在 y=51（所以第一行从 52 起），底栏的分隔线在 y=334，
/// 334 − 52 = 282。上一轮「一屏几条」用的是 360 − 46 − 26 = 288，把导航区下面
/// 那 6px 的留白带算进了列表容量，于是报出 11 条——实际整槽只放得下 10 条。
/// 运行时不需要它（滚动定位用的是内容偏移），只有那条算术门要，所以标 `cfg(test)`
/// 不带进二进制。
#[cfg(test)]
const LIST_VIEWPORT_H: f32 = 282.0;

/// 一行筛选 chips 吃掉的高度：22px 的 chip + 2px 的 padding-top。
/// `.slint` 里 `if root.show-filter` / `if root.show-tag-filter` 两个 HorizontalLayout
/// 写的是同一对数字，`chip_rows_shrink_the_viewport` 从源码里把这两份读回来钉住。
/// 0.1.12 补 chips_on 出图档才量出来：两行 chips 都开时导航区的线从 y=51 掉到 y=99，
/// 视口只有 234px——「一屏 10 条」那句话在 chips 开着时是不成立的。
#[cfg(test)]
const CHIP_ROW_H: f32 = 24.0;

/// 列表视口高：每多一行 chips 就少 24px。
#[cfg(test)]
fn list_viewport_h(chip_rows: u32) -> f32 {
    LIST_VIEWPORT_H - CHIP_ROW_H * chip_rows as f32
}

/// 行尾「时间 · 字数」列的宽度（逻辑像素）。单一来源：`label_box` 用它算内容列
/// 容量，`.slint` 的 `RowLayout.rail-w` 拿同一个数摆那一格，
/// `row_height_and_label_box_agree_with_slint` 钉住两边不打架。
const ROW_RAIL_W: f32 = 104.0;

/// 多选态行首那个勾选框占掉的宽度：18px 方框 + 9px 间距。
/// `.slint` 里 `if root.multi-mode : Rectangle { width: 18px }` + HorizontalLayout
/// 的 `spacing: 9px` 是同一个数的另一处来源，两边由 `row_height_and_label_box_agree_with_slint` 钉住。
/// 不算它，进多选态时长行会以为自己有全宽、折成两行压到下一行上（实拍量出来的）。
const ROW_CHECK_W: f32 = 27.0;

/// 行尾那几面小旗子（📌 置顶 / ➕ 进序列 / ✔ 已粘贴）占掉的宽度：**每颗旗子 15px，
/// 外加布局的 9px 间距；没有旗子的行占 0**。
/// 15 不是估的，是 `marks_on` 那一档量出来的：三面旗的墨迹 x=423..465（43px）、
/// 两面 439..464（26px）、一面 456..465（10px）——每多一颗加 16~17px，
/// 取 15 再留一点，宁可让省略号早出现半个字，也不要让文字被行尾的旗子硬切掉。
/// 以前这里是个不分情况的 `MARKS = 24`：一面旗够用，两面以上就不够，
/// 而 8/9 没有旗子的行白丢 24px。
const ROW_MARK_W: f32 = 15.0;

/// 一面旗 / 两面旗 / 三面旗各占多宽：`marks_w(n)`。
fn marks_w(n: usize) -> f32 {
    if n == 0 {
        0.0
    } else {
        9.0 + n as f32 * ROW_MARK_W
    }
}

/// 一行内容真正能给文字用的「每行宽度 × 行数」。数字来自 `.slint` 里 ClipList
/// 的同一套布局：行通栏（列表左右 padding 0）、行内左右各 12px、行尾状态标记预留、
/// 行尾元数据列 `ROW_RAIL_W`、缩略图 `thumb-box`、勾选框 `ROW_CHECK_W`、槽位高 `row_height_px`。
/// **改了那边的布局必须同步改这里**，否则省略号会出现得过早或过晚
/// （`row_height_and_label_box_agree_with_slint` 把两边钉在一起）。
fn label_box(lines: u32, panel_width: u32, rail: bool, thumb: bool, check: bool, marks: usize) -> (f32, usize) {
    const ROW_X: f32 = 24.0; // 行内左右各 12px（列表本身通栏，不再缩进）

    let win_w = if panel_width > 0 { panel_width as f32 } else { 480.0 };
    let thumb_w = if thumb { 40.0 } else { 0.0 };
    let rail_w = if rail { ROW_RAIL_W } else { 0.0 };
    let check_w = if check { ROW_CHECK_W } else { 0.0 };
    let line_px = (win_w - ROW_X - marks_w(marks) - thumb_w - rail_w - check_w).max(60.0);
    // 元数据在行尾同一列，不再吃掉一行可视高度：容量就是「几个视觉行」。
    (line_px, lines.max(1) as usize)
}

/// 往行文案里追加 `chunk`；放不下的部分不收，返回 false 表示「到这里就满了」。
fn push_fit(kept: &mut String, used: &mut f32, rows: &mut usize, line_px: f32, max_rows: usize, chunk: &str) -> bool {
    for c in chunk.chars() {
        let w = char_px(c);
        if *used + w > line_px {
            *rows += 1;
            *used = 0.0;
            if *rows > max_rows {
                return false;
            }
        }
        *used += w;
        kept.push(c);
    }
    true
}

/// 按 `line_px` 的格子宽排一遍 `kept`：回（要占几个视觉行，最后一行占了多少像素）。
/// 和 `push_fit` 用的是同一套折行规则：装不下的字整个挪到下一行，不留半颗。
fn laid_out(kept: &str, line_px: f32) -> (usize, f32) {
    let (mut w, mut rows) = (0.0f32, 1usize);
    for c in kept.chars() {
        let cw = char_px(c);
        if w + cw > line_px {
            rows += 1;
            w = 0.0;
        }
        w += cw;
    }
    (rows, w)
}

/// 行文案末尾挂的省略号本身也要占一格：以前贪心填把格子填到 292/292 就收尾，
/// 再往上「补」一颗 12px 的「…」，整条比格子宽一个字。宽面板那一档看不出来
/// （填的时候最后一行本来就留了空），窄面板（narrow 316、skinny 200）就露馅：
/// 单行档被 Slint 折成两行，第二行压在下一行身上，行距从 26px 变成 14/19/32px。
/// 所以截断之后要倒回去让位，而不是把省略号当免费午餐。
/// 截断点可能正好落在分隔符中间，半个「 ⏎ 」也在这里一起扫掉。
fn ellipsize(kept: &mut String, line_px: f32) {
    while kept.ends_with(' ') || kept.ends_with('⏎') {
        kept.pop();
    }
    let ell = char_px('…');
    while !kept.is_empty() && laid_out(kept, line_px).1 + ell > line_px {
        kept.pop();
    }
    kept.push('…');
}

/// 列表行文案：按「这一格放得下多少」贪心填，真放不下才打省略号。
/// 以前是按 `clip_lines` 数**源文本**的行数，第一行很短的条目（地址、标题、
/// 代码片段首行）行里空着一大半却已经挂了「…」。
/// 行与行之间仍用「 ⏎ 」连接，总长上限由行高和面板宽度算出来。
fn make_label(e: &Entry, lines: u32, panel_width: u32, rail: bool, thumb: bool, check: bool, marks: usize) -> String {
    if e.is_image {
        return e.text.clone();
    }
    let (line_px, max_rows) = label_box(lines, panel_width, rail, thumb, check, marks);
    let flat = e.text.replace("\r\n", "\n").replace('\r', "\n");
    let mut kept = String::new();
    let (mut used, mut rows, mut cut, mut first) = (0.0f32, 1usize, false, true);
    for line in flat.split('\n') {
        if !first && !push_fit(&mut kept, &mut used, &mut rows, line_px, max_rows, " ⏎ ") {
            cut = true;
            break;
        }
        first = false;
        if !push_fit(&mut kept, &mut used, &mut rows, line_px, max_rows, line) {
            cut = true;
            break;
        }
    }
    if cut {
        ellipsize(&mut kept, line_px);
    }
    kept
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Render the visible list (filtered by `query`) plus a parallel id mapping so a
/// displayed row can be mapped back to the real entry. Image entries get a cached
/// thumbnail so we never keep full-resolution bitmaps in RAM.
///
/// 置顶的条目排在最前（Ditto 的 Sticky 就是这么排的），其余保持存储顺序（新→旧）。
fn render(
    store: &Store,
    query: &str,
    filter: i32,
    s: &Settings,
    seq: &[u64],
    tag: &str,
    marked: &[u64],
    multi: bool,
) -> (Vec<ClipEntry>, Vec<u64>) {
    let entries = store.entries();
    let matcher = Matcher::build(query, s);
    let now = now_secs();
    // 整列统一的两个量：行尾列占不占位、有没有缩略图。放在循环外是因为它们
    // 只来自设置——行高必须全列一致，滚动定位才算得对。
    let rail = rail_shown(s);
    let thumb_px = has_image_rows(s);
    // items 与 ids 成对搬运：UI 侧选中、右键菜单、预览全按显示下标寻址，
    // 两者一旦错位，菜单就会作用到别的条目上。
    let mut rows: Vec<(ClipEntry, u64)> = Vec::new();
    for e in entries {
        // 类型 chips → 搜索词 → 标签 → 「隐藏命中」的正则（CopyQ 的 Hide items：
        // 只影响这一屏的显示，条目照旧记录和存储）。
        if !kind_matches(&e, filter) || !matcher.hits(&e.text) {
            continue;
        }
        if !tag.is_empty() && !e.tags.iter().any(|t| t == tag) {
            continue;
        }
        if s.hides(&e.text) {
            continue;
        }
        let thumb = if e.is_image {
            THUMBS.with(|cache| {
                let mut cache = cache.borrow_mut();
                cache.get_or_insert_with(e.id, || {
                    Image::load_from_path(&store.image_thumb_path(e.id))
                        .unwrap_or_else(|_| Image::default())
                })
            })
        } else {
            Image::default()
        };
        // 行尾一列只有「时间 · 字数」两个数：回答的是「哪一条是刚复制的、
        // 这条多长」。来源/标签/附注不进这一列——塞进 104px 只会把内容列挤没，
        // 它们各自的入口是预览条头部（来源）、贴片筛选行（标签）、右键「写附注」。
        let meta = if rail {
            format!("{} · {}字", human_age_compact(e.ts, now), e.text.chars().count())
        } else {
            String::new()
        };
        let id = e.id;
        // 这一行挂几面旗子：内容列的容量要按它扣，扣少了就会被旗子硬切（`marks_w`）。
        let pasted = s.show_paste_mark && e.paste_count > 0;
        let in_seq = seq.contains(&id);
        let flags = [e.pinned, pasted, in_seq].iter().filter(|b| **b).count();
        rows.push((
            ClipEntry {
                kind: if e.is_image {
                    1
                } else if e.is_file {
                    2
                } else {
                    0
                },
                label: make_label(&e, s.clip_lines, s.panel_width, rail, thumb_px, multi, flags).as_str().into(),
                thumb,
                pinned: e.pinned,
                marked: marked.contains(&id),
                meta: meta.as_str().into(),
                pasted,
                in_sequence: in_seq,
            },
            id,
        ));
    }
    // 稳定排序：只把置顶整体提到前面，组内仍是存储顺序（新→旧）。
    rows.sort_by(|a, b| b.0.pinned.cmp(&a.0.pinned));
    rows.into_iter().unzip()
}

/// 把「生效设置」灌进主窗口。每个分支都只在对应开关打开时才偏离 0.1.x 的形态。
fn apply_window_flags(win: &AppWindow, s: &Settings) {
    win.set_keep_on_top(s.always_on_top);
    win.set_show_filter(s.type_filter);
    win.set_show_preview(s.preview_pane);
    // 底栏读数常驻：它说的是「筛掉/勾掉之后还剩几条」这类整列状态，不属于「行尾那一列」
    // 那颗开关（`show_meta` 只管列表行尾的时间和字数，见 `refresh` 里那句读数的注释）。
    win.set_show_status(true);
    win.set_row_height(row_height_px(s.clip_lines, rail_shown(s), has_image_rows(s)).into());
    // 单行/多行决定行正文许不许折行（见 ClipList.lines），所以这个数也得灌下去。
    win.set_clip_lines(s.clip_lines as i32);
    win.set_has_image(has_image_rows(s));
    win.set_has_rail(rail_shown(s));
    win.set_can_sequence(s.paste_sequence);
    win.set_can_special(s.special_paste);
    win.set_can_tags(s.tags_enabled);
    win.set_can_note(s.notes_enabled);
    win.set_can_save_file(s.save_clip_file);
    win.set_can_web_search(s.web_search);
    win.set_special_options(
        ModelRc::new(VecModel::from(
            transform::MENU
                .iter()
                .map(|(t, _)| SharedString::from(*t))
                .collect::<Vec<_>>(),
        )),
    );
    // 面板尺寸的唯一写入点。界面上不许再有 480×360 那种字面量绑定：
    // 被绑定过的属性不吃这里的写入（narrow.png 实拍到的是整条底栏没画出来）。
    let (w, h) = if s.panel_width > 0 && s.panel_height > 0 {
        (s.panel_width as f32, s.panel_height as f32)
    } else {
        (480.0, 360.0)
    };
    win.window().set_size(slint::LogicalSize::new(w, h));
}

/// 分隔符为空时回退到换行：序列粘成一坨比多一个换行更难查。
fn sep_of(s: &Settings) -> &str {
    if s.sequence_separator.is_empty() {
        "\n"
    } else {
        &s.sequence_separator
    }
}

/// 按传入顺序把若干条内容拼成一串。粘贴序列和多选的「复制选中 / 合并成一条」
/// 共用这一份拼接——分隔符都跟着「序列分隔符」那个设置走，两条路不能各拼各的。
fn join_texts(entries: &[Entry], sep: &str) -> String {
    entries
        .iter()
        .map(|e| e.text.as_str())
        .collect::<Vec<_>>()
        .join(sep)
}

/// 一次动了数据的操作留下的退路。浮条上写的就是它的反面描述。
///
/// `removed` 是 `(操作前的下标, 条目)`：撤销时按下标放回原位，
/// 所以摘之前必须先用 `store.entries()` 记好下标（见 `Store::detach` 的说明）。
/// `added` 是这次新造的条目（合并出来的那一条），撤销时先删掉它。
/// `gen` 是这份快照的代号，见 `App::undo_gen`。
struct Undo {
    label: String,
    removed: Vec<(usize, Entry)>,
    added: Vec<u64>,
    gen: u64,
}

/// 撤销浮条在屏幕上停留的上限（毫秒）。到点自动作废，不靠人记得去点 ×。
const UNDO_TTL_MS: u64 = 9000;

/// 到期时这份退路还算不算「最新那一份」。对不上号 = 中间又攒了新的快照，
/// 或用户已经点过「撤销」/「×」，那条延时就不该动现在的浮条。纯函数，可单测。
fn undo_expiry_live(gen: u64, current: u64) -> bool {
    gen == current
}

// --- 主题 ---
//
// std-widgets 的颜色由 fluent 的 Palette 决定，运行期只能整体切深/浅
// （Palette.color-scheme），单色属性是 out 改不了；所以主题 = 一套自绘
// 颜色（列表/菜单/卡片走 Theme 全局）+ 一个深浅标记（推给 Palette）。
// 强调色不进这张表：fluent 的 accentify 会自动跟随 Windows 系统强调色。

/// 一套主题的全部自绘颜色（0xRRGGBB）。
struct ThemeDef {
    name: &'static str,
    label: &'static str,
    dark: bool,
    bg: u32,
    surface: u32,
    alt: u32,
    hover: u32,
    field: u32,
    border: u32,
    text: u32,
    dim: u32,
    seq: u32,
    danger: u32,
}

/// 顺序 = `THEME_NAMES`（config.rs）的下标 = 设置页主题块的下标。
/// 深色 8 套 + 浅色 1 套；每套都是「bg 最深 → alt 行底 → surface 卡片 →
/// hover 抬起」的一层明度阶梯，seq/danger 是序列行/待删行的底色，
/// 必须和所在主题的 bg 拉得开（`dark_themes_are_distinguishable` 钉住）。
const THEMES: [ThemeDef; 9] = [
    // 石墨：默认深色。中性偏冷的深灰，深浅过渡比纯 fluent-dark 柔和。
    ThemeDef {
        name: "dark",
        label: "石墨",
        dark: true,
        bg: 0x1e1f23,
        surface: 0x282a30,
        alt: 0x232529,
        hover: 0x33363c,
        field: 0x2a2c31,
        border: 0x555965,
        text: 0xe8eaed,
        dim: 0x9aa0a6,
        seq: 0x24422d,
        danger: 0x4a2b30,
    },
    // 曜石：纯黑背景（OLED 屏友好），层级全靠明度差。
    ThemeDef {
        name: "black",
        label: "曜石",
        dark: true,
        bg: 0x0c0d0f,
        surface: 0x17181c,
        alt: 0x121316,
        hover: 0x22242a,
        field: 0x1a1e24,
        border: 0x4c4f5a,
        text: 0xe6e8ea,
        dim: 0x878d96,
        seq: 0x16301e,
        danger: 0x3a2025,
    },
    // 墨蓝： navy 深蓝底，长时间盯屏比纯灰更不刺眼。
    ThemeDef {
        name: "navy",
        label: "墨蓝",
        dark: true,
        bg: 0x0f1522,
        surface: 0x18202f,
        alt: 0x141b28,
        hover: 0x1f2838,
        field: 0x18233c,
        border: 0x415470,
        text: 0xe6ecf6,
        dim: 0x8f9db4,
        seq: 0x1c3a30,
        danger: 0x452430,
    },
    // 砚青：偏青绿的深底，冷色但比墨蓝更暗一档。
    ThemeDef {
        name: "teal",
        label: "砚青",
        dark: true,
        bg: 0x0d1a1a,
        surface: 0x152423,
        alt: 0x11201f,
        hover: 0x1c2e2d,
        field: 0x122929,
        border: 0x395b59,
        text: 0xe2f0ee,
        dim: 0x8aa5a2,
        seq: 0x1b3b2c,
        danger: 0x46262a,
    },
    // 苔黑：橄榄绿底。序列/待删改用琥珀与砖红，免得在同色系里看不出来。
    ThemeDef {
        name: "moss",
        label: "苔黑",
        dark: true,
        bg: 0x121810,
        surface: 0x1a2217,
        alt: 0x161d13,
        hover: 0x222c1e,
        field: 0x1c2718,
        border: 0x48593f,
        text: 0xe9efe1,
        dim: 0x97a48c,
        seq: 0x3a3317,
        danger: 0x462a1e,
    },
    // 暮紫：低饱和紫底。
    ThemeDef {
        name: "plum",
        label: "暮紫",
        dark: true,
        bg: 0x15111f,
        surface: 0x1e1829,
        alt: 0x1a1424,
        hover: 0x272035,
        field: 0x271d3a,
        border: 0x584c71,
        text: 0xeae5f3,
        dim: 0x9f96b3,
        seq: 0x233a29,
        danger: 0x4a2338,
    },
    // 柴炭：暖棕深底，和暖沙同一色相、反过来用。
    ThemeDef {
        name: "espresso",
        label: "柴炭",
        dark: true,
        bg: 0x181210,
        surface: 0x221915,
        alt: 0x1d1512,
        hover: 0x2c211b,
        field: 0x2b2019,
        border: 0x644d40,
        text: 0xf0e5d9,
        dim: 0xa8927e,
        seq: 0x2d3a20,
        danger: 0x4d271c,
    },
    // 极夜：OLED 纯黑 + 高对比描边/文字，给需要强层级的人。
    ThemeDef {
        name: "contrast",
        label: "极夜",
        dark: true,
        bg: 0x000000,
        surface: 0x0d0f12,
        alt: 0x060708,
        hover: 0x1f2328,
        field: 0x161616,
        border: 0x6e7681,
        text: 0xffffff,
        dim: 0xc9d1d9,
        seq: 0x174a24,
        danger: 0x6e2230,
    },
    // 暖沙：米黄护眼，唯一浅色，放在名单末尾收尾。
    // dim/seq/danger 比另两版更重：米黄底上再浅就看不清了（层级门会 FAIL）。
    ThemeDef {
        name: "warm",
        label: "暖沙",
        dark: false,
        bg: 0xf1ead9,
        surface: 0xf9f4e7,
        alt: 0xeae1cc,
        hover: 0xded2b8,
        field: 0xe8d9b1,
        border: 0xad9764,
        text: 0x3b342a,
        dim: 0x7d7461,
        seq: 0xd7e5bb,
        danger: 0xf1c9b6,
    },
];

fn theme_color(hex: u32) -> slint::Color {
    slint::Color::from_rgb_u8(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// 把一套主题灌进一个窗口：Theme 全局（自绘部分）+ apply-theme 回调
/// （把深浅推给 fluent Palette，std-widgets 部分跟着换）。
/// 三个窗口各持有一份全局实例，所以每个都要灌。
macro_rules! paint_theme {
    ($win:expr, $t:expr, $idx:expr) => {{
        let th = $win.global::<Theme>();
        th.set_selected($idx as i32);
        th.set_dark($t.dark);
        th.set_bg(theme_color($t.bg));
        th.set_surface(theme_color($t.surface));
        th.set_alt(theme_color($t.alt));
        th.set_hover(theme_color($t.hover));
        th.set_field(theme_color($t.field));
        th.set_border(theme_color($t.border));
        th.set_text(theme_color($t.text));
        th.set_dim(theme_color($t.dim));
        th.set_seq(theme_color($t.seq));
        th.set_danger(theme_color($t.danger));
        $win.invoke_apply_theme();
    }};
}

/// 三个窗口一起换主题。`id` 越/未知值回退深色（与 Settings::theme_id 同一约定）。
fn apply_theme_all(ui: &AppWindow, sw: &SettingsWindow, editor: &ClipEditor, id: usize) {
    let idx = id.min(THEMES.len() - 1);
    let t = &THEMES[idx];
    paint_theme!(ui, t, idx);
    paint_theme!(sw, t, idx);
    paint_theme!(editor, t, idx);
    // 托盘右键菜单是 muda 用原生 TrackPopupMenu 画的，只认进程在 uxtheme 里的
    // 深浅模式，上面灌的 Slint 变量对它无效——得单独钉一次。
    win32::set_native_menus_dark(t.dark);
}

// --- 设置搜索 ---
//
// .slint 没有子串判断，匹配放 Rust：命中结果推成 bool 模型，UI 只管显隐。
// 下标约定（两边必须一致，`setting_search_index_is_consistent` 钉住）：
//   SETTING_PAGE_KEYS 的下标 = SettingsWindow.nav-pages 的顺序 = SettingsUi.page；
//   SETTING_CARD_KEYS 的下标 = 卡片声明顺序（按页分组），CARD_PAGE 给出所属页。

/// 每页的搜索关键词（小写；中文直接写、英文给常见别名）。
const SETTING_PAGE_KEYS: [&str; 9] = [
    "常规 总开关 面板 窗口 宽度 高度 大小 指针 跟随鼠标 总在最前 失焦 收起 启动 开机 自启 general panel startup",
    "捕获 记录 复制 图片 文件 重复 上限 过期 去抖 忽略 名单 程序 命令 capture",
    "显示 搜索 正则 前缀 列表 行数 来源 时间 预览 筛选 display search",
    "粘贴 投递 打字 回车 恢复 序列 多选 分隔符 排序 paste",
    "快捷键 热键 呼出 槽位 抓取 选区 按键 hotkey key",
    "条目 组织 编辑 标签 新建 删除 另存 浏览器搜索 托盘 item",
    "外观 主题 颜色 配色 深色 浅色 theme appearance color",
    "标签 命令 标签页 附注 隐藏 自动 私有 加密 控制行 tabs commands",
    "数据 目录 便携 档位 备份 导出 导入 清空 维护 data backup",
];

/// 每张卡片的搜索关键词，按页分组、与 .slint 里 match-index 一一对应。
const SETTING_CARD_KEYS: [&str; 21] = [
    // 常规 0..2
    "总开关 ditto 功能集 启用 新功能 默认关闭 enable",
    "面板 宽度 高度 大小 480 360 指针 跟随鼠标 总在最前 置顶 失焦 收起 隐藏 panel width height",
    "启动 开机 自动启动 自启 startup",
    // 捕获 3..5
    "记录 范围 图片 文件 重复 连续 大小 上限 kb 限额 过期 天 去抖 毫秒 image file expire debounce",
    "忽略 名单 排除 白名单 只记录 程序 进程 窗口标题 正则 内容 ignore exclude include",
    "复制后执行 命令 脚本 on-copy command hook",
    // 显示与搜索 6,7
    "搜索 正则 regex 前缀 包含 保留搜索词 search",
    "列表 行数 多行 来源 时间 字数 行尾 列 已粘贴 标记 筛选 chips 预览 特殊粘贴 lines meta preview",
    // 粘贴 8,9
    "投递 只写剪贴板 不模拟 逐字符 打字 回车 恢复 原剪贴板 延迟 毫秒 enter delay type",
    "序列 多选 分隔符 排序 移到最前 sequence",
    // 快捷键 10..12
    "全局热键 呼出 显示 隐藏 主窗口 直贴 槽位 ctrl+alt slot toggle hotkey",
    "抓取 选区 ctrl+c capture selection hotkey",
    "面板内按键 单击 双击 回车 序列 编辑 f2 新建 ctrl+n 删除 delete 关闭 esc",
    // 条目 13
    "编辑 标签 新建 二次确认 另存为文件 浏览器搜索 托盘 菜单 列出 edit tag",
    // 外观 14
    "主题 配色 深色 浅色 纯黑 暖沙 石墨 曜石 墨蓝 砚青 苔黑 暮紫 柴炭 极夜 高对比 强调色 theme",
    // 标签与命令 15..18
    "多标签 标签页 独立历史 ctrl+tab tabs",
    "附注 视图 隐藏 正则 note hide",
    "自动命令 匹配 正则 命令 旗标 manual remove commands",
    "隐私 私有 密码 1password chrome 加密 dpapi 命令行 控制 cli encrypt",
    // 数据 19,20
    "位置 便携 exe snip-data 独立 档位 档案 profile portable 目录",
    "维护 清空 未置顶 过期 备份 导出 导入 import export backup",
];

/// SETTING_CARD_KEYS[i] 属于哪一页。
const CARD_PAGE: [usize; 21] = [0, 0, 0, 1, 1, 1, 2, 2, 3, 3, 4, 4, 4, 5, 6, 7, 7, 7, 7, 8, 8];

/// 纯匹配：查询词 → (卡片命中表, 页命中表)。页命中 = 自己的关键词命中
/// 或任一所属卡片命中。空查询返回全 false（调用方以 searching=false 区分）。
fn settings_search_match(query: &str) -> (Vec<bool>, Vec<bool>) {
    let q = query.trim().to_lowercase();
    let searching = !q.is_empty();
    let card_match: Vec<bool> = if searching {
        SETTING_CARD_KEYS.iter().map(|k| k.contains(&q)).collect()
    } else {
        vec![false; SETTING_CARD_KEYS.len()]
    };
    let mut page_match: Vec<bool> = if searching {
        SETTING_PAGE_KEYS.iter().map(|k| k.contains(&q)).collect()
    } else {
        vec![false; SETTING_PAGE_KEYS.len()]
    };
    for (i, m) in card_match.iter().enumerate() {
        if *m {
            page_match[CARD_PAGE[i]] = true;
        }
    }
    (card_match, page_match)
}

/// 处理设置搜索：算出页/卡的命中结果并推进 SettingsUi，必要时把页面
/// 自动跳到第一个有卡片命中的页。`sw` 用来读写 SettingsUi 全局。
fn apply_settings_filter(sw: &SettingsWindow, raw_query: &str, last_cards: &Mutex<Vec<bool>>) {
    let (card_match, page_match) = settings_search_match(raw_query);
    let searching = !raw_query.trim().is_empty();

    let ui = sw.global::<SettingsUi>();
    if searching {
        let mut target = ui.get_page().max(0) as usize;
        if target >= page_match.len() || !page_match[target] {
            // 优先跳到「有卡片命中」的页（页关键词命中但卡片全没中多半不是
            // 用户要找的），其次退到只有页关键词命中的页。
            target = (0..SETTING_PAGE_KEYS.len())
                .find(|&p| CARD_PAGE.iter().zip(&card_match).any(|(cp, m)| *cp == p && *m))
                .or_else(|| (0..SETTING_PAGE_KEYS.len()).find(|&p| page_match[p]))
                .unwrap_or(target);
            ui.set_page(target as i32);
        }
        let page_has_cards = CARD_PAGE
            .iter()
            .zip(&card_match)
            .any(|(cp, m)| *cp == target && *m);
        ui.set_page_has_cards(page_has_cards);
        ui.set_any_match(page_match.iter().any(|x| *x));
    } else {
        ui.set_any_match(true);
        ui.set_page_has_cards(true);
    }
    ui.set_searching(searching);
    ui.set_nav_matched(ModelRc::new(VecModel::from(page_match)));
    ui.set_card_matched(ModelRc::new(VecModel::from(card_match.clone())));
    *last_cards.lock().unwrap() = card_match;
}

/// 换页后重算「当前页有没有命中的卡片」（只在搜索态有意义）。
fn refresh_page_has_cards(sw: &SettingsWindow, last_cards: &Mutex<Vec<bool>>) {
    let page = sw.global::<SettingsUi>().get_page().max(0) as usize;
    let has = last_cards
        .lock()
        .unwrap()
        .iter()
        .zip(CARD_PAGE)
        .any(|(m, cp)| *m && cp == page);
    sw.global::<SettingsUi>().set_page_has_cards(has);
}

/// 一个把条目送出去的完整动作：写剪贴板 → 收起面板 → 交还焦点 → 按设置投递。
///
/// `ids` 长度 > 1 就是多选序列，按 `sequence_separator` 拼成一串再贴。
fn paste_ids(app: &App, ids: &[u64], transform: Option<usize>) {
    let s = app.settings();
    let entries: Vec<Entry> = ids.iter().filter_map(|i| app.store.by_id(*i)).collect();
    if entries.is_empty() {
        return;
    }

    let joined = join_texts(&entries, sep_of(&s));
    let payload = match transform.and_then(|i| transform::MENU.get(i).map(|(_, t)| *t)) {
        Some(t) => transform::apply(t, &joined),
        None => joined,
    };
    let single: Option<&Entry> = if entries.len() == 1 {
        entries.first()
    } else {
        None
    };

    // 「粘贴后恢复剪贴板」要在覆写之前把原内容抓下来。
    if s.restore_clipboard {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            *app.clip_before.lock().unwrap() = cb.get_text().ok();
        }
    }

    let mode = if s.type_paste {
        // 逐字符打字不占剪贴板：内容直接当按键注入。
        paste::PasteMode::TypeText(payload.clone())
    } else {
        write_clipboard(&app.store, single, &payload, &s);
        if s.copy_only {
            paste::PasteMode::ClipboardOnly
        } else {
            paste::PasteMode::Keys
        }
    };

    for e in &entries {
        app.store.mark_pasted(e.id);
        if s.move_to_top_on_paste {
            app.store.move_to_top(e.id);
        }
    }
    app.store.save();
    app.seq.lock().unwrap().clear();
    app.marked.lock().unwrap().clear();
    app.hide();

    let plan = paste::PastePlan {
        mode,
        delay_ms: s.paste_delay_ms,
        enter_after: s.send_enter,
    };
    let keep_search = s.keep_search_after_paste;
    let after = app.clone();
    // hide() 只是发了个请求，得等窗口真的收掉才能抢前台，所以整段投递放后台线程；
    // 投完再回事件循环刷新列表。
    std::thread::spawn(move || {
        paste::deliver(&plan);
        if s.restore_clipboard {
            if let Some(text) = after.clip_before.lock().unwrap().take() {
                std::thread::sleep(Duration::from_millis(120));
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(text);
                }
            }
        }
        let _ = slint::invoke_from_event_loop(move || {
            if !keep_search {
                *after.query.lock().unwrap() = String::new();
                // 搜索框 UI 也要清：老实现只清 Rust 侧的 query，框里留着
                // 旧词，和已经放开的列表对不上。
                if let Some(w) = after.ui.upgrade() {
                    w.set_search_text(SharedString::from(""));
                }
            }
            after.refresh();
        });
    });
}

/// `single` 是单选时的原条目（多选序列时为 None），用来分辨图片/文件两条特殊通道。
fn write_clipboard(store: &Store, single: Option<&Entry>, payload: &str, s: &Settings) {
    if let Some(e) = single {
        if e.is_image {
            // 写不成（位图文件已被清掉、剪贴板被别的进程占着）不能让用户点了没反应：
            // 落到下面把「图片 800x600」这行描述写进剪贴板，至少粘贴有结果、也能看出问题。
            let wrote = match store.get_image_data(e.id) {
                Some(img) => win32::set_clipboard_image(img.width, img.height, img.bytes.as_ref()),
                None => false,
            };
            if wrote {
                return;
            }
        }
        if e.is_file && s.store_files {
            let paths: Vec<String> = payload.lines().map(|l| l.to_string()).collect();
            if !paths.is_empty() && win32::set_clipboard_files(&paths) {
                return;
            }
        }
    }
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set_text(payload);
    }
}

/// 「复制后执行」的命令行。`{}` 换成写着条目内容的临时文件——Ditto 是直接把
/// 内容当参数传，这里走临时文件是为了不把用户的内容拼进 shell 命令行里。
fn run_on_copy(cmd: &str, content: &str, dir: &Path) {
    if cmd.trim().is_empty() {
        return;
    }
    let path = dir.join("last-copy.txt");
    if std::fs::write(&path, content).is_err() {
        return;
    }
    let line = cmd.replace("{}", &format!("\"{}\"", path.to_string_lossy()));
    let _ = std::thread::spawn(move || {
        let _ = Command::new("cmd").args(["/C", &line]).spawn();
    });
}

fn open_in_explorer(dir: PathBuf) {
    let _ = Command::new("explorer").arg(dir).status();
}

/// 自动命令（CopyQ 的 Commands）用的执行。和 `run_on_copy` 同一套临时文件约定
/// （不把复制来的文本拼进命令行），但每条命令写自己的文件：一条内容同时命中
/// 多条命令时，共用一个文件会互相覆盖。
fn run_clip_command(cmd: &ClipCommand, slot: usize, content: &str, dir: &Path) {
    if cmd.cmd.trim().is_empty() {
        return;
    }
    let path = dir.join(format!("cmd-{slot}.txt"));
    if std::fs::write(&path, content).is_err() {
        return;
    }
    let line = cmd.cmd.replace("{}", &format!("\"{}\"", path.to_string_lossy()));
    let _ = std::thread::spawn(move || {
        let _ = Command::new("cmd").args(["/C", &line]).spawn();
    });
}

/// 面板内切标签：Ctrl+Tab 顺序循环，Ctrl+1..9 直达第 N 个标签。
/// 数字键只走面板内（全局那套是 Ctrl+Alt+数字，两条通道不撞车）。
fn switch_tab(app: &App, key: &str) {
    let names = app.tabs.lock().unwrap().clone();
    if names.len() < 2 {
        return;
    }
    let cur = tab_index_of(&names, &app.store.tab()).unwrap_or(0);
    let next = match key {
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
            (key.as_bytes()[0] - b'1') as usize
        }
        _ => (cur + 1) % names.len(),
    };
    app.set_tab(&names[next.min(names.len() - 1)]);
}

fn tab_index_of(names: &[String], want: &str) -> Option<usize> {
    names.iter().position(|t| t == want)
}

/// 上次停在哪个标签（CopyQ 记住 active tab）。默认标签存空串，读到别的就当没记过。
fn read_active_tab(dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join("active-tab.txt")).ok()?;
    let t = raw.trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

fn write_active_tab(dir: &Path, tab: &str) {
    let _ = std::fs::write(dir.join("active-tab.txt"), tab);
}

fn policy_of(s: &Settings) -> Policy {
    Policy {
        max: s.max_entries,
        keep_duplicates: s.keep_duplicates,
        keep_back_to_back: s.keep_back_to_back_duplicates,
        expire_days: s.expire_days,
        encrypt: s.encrypt_history,
    }
}

/// 编辑窗的三种用途，决定回填内容与提交后写哪个字段。
#[derive(Clone, Copy, PartialEq)]
enum EditorPurpose {
    Edit,
    New,
    Tags,
    Note,
}

/// 编辑窗 + 当前用途。
#[derive(Clone)]
struct Editor {
    win: Weak<ClipEditor>,
    purpose: Arc<Mutex<EditorPurpose>>,
}

impl Editor {
    fn open(&self, purpose: EditorPurpose, heading: &str, body: &str) {
        *self.purpose.lock().unwrap() = purpose;
        if let Some(w) = self.win.upgrade() {
            w.set_heading(heading.into());
            w.set_body(body.into());
            let _ = w.show();
        }
    }
}

/// 共享状态。`Weak<AppWindow>` 实现 Send，`upgrade()` 只在创建线程有效，
/// 所以跨线程搬的是 App 本身，而碰 UI 一律走 `invoke_from_event_loop`。
#[derive(Clone)]
struct App {
    ui: Weak<AppWindow>,
    store: Arc<Store>,
    settings: Arc<Mutex<Settings>>,
    ids: Arc<Mutex<Vec<u64>>>,
    query: Arc<Mutex<String>>,
    visible: Arc<Mutex<bool>>,
    seq: Arc<Mutex<Vec<u64>>>,
    /// 「删除要按两次确认」里第一次按下的名单。用 Vec 而不是单个 id：
    /// 多选一次删多条时也要走同一套确认，名单变了就等于重新计数。
    pending_delete: Arc<Mutex<Vec<u64>>>,
    /// 多选模式：顶栏 ☑ 的开关状态（设置没开这个能力时恒为 false）。
    multi: Arc<Mutex<bool>>,
    /// 勾上的条目 id，**按勾选先后**排序——合并和粘贴都按这个顺序拼。
    marked: Arc<Mutex<Vec<u64>>>,
    /// 最近一次删除/合并的退路，浮条点「撤销」时照这份反向写回。
    undo: Arc<Mutex<Option<Undo>>>,
    /// 「当前那份退路」的代号：任何让快照消失或换新的动作都递增它。
    /// 挂在旧代号上的延时到期时先对一次号，对不上就说明这条退路早作废了，不该动手。
    undo_gen: Arc<AtomicU64>,
    clip_before: Arc<Mutex<Option<String>>>,
    filter: Arc<Mutex<i32>>,
    /// 列表光标所在行（-1 = 还没选过）。界面只在「下标变了」时报 `current-changed`，
    /// 而 `refresh()` 重画整列时不会报，所以这里自己存一份，删完条目后预览才知道该填谁。
    cursor: Arc<Mutex<i32>>,
    /// 标签页名单（CopyQ 的 Tabs）。关着时是 `[""]`，即单份历史。
    tabs: Arc<Mutex<Vec<String>>>,
    /// 当前只看这个标签（空 = 不过滤）。对应 CopyQ 点标签上的 tag 筛选。
    tag: Arc<Mutex<String>>,
    editor: Editor,
}

impl App {
    fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    /// 重画列表、状态栏和托盘的「最近 N 条」。必须在 UI 线程调用。
    fn refresh(&self) {
        let s = self.settings();
        // 设置里关掉这个能力 = 模式连带勾选一起作废（浮条留着，那是另一件事的退路）。
        if !s.multi_select {
            *self.multi.lock().unwrap() = false;
            self.marked.lock().unwrap().clear();
        }
        let query = self.query.lock().unwrap().clone();
        let filter = *self.filter.lock().unwrap();
        let seq = self.seq.lock().unwrap().clone();
        let tag = self.tag.lock().unwrap().clone();
        let marked = self.marked.lock().unwrap().clone();
        let mode = *self.multi.lock().unwrap();
        let (items, new_ids) = render(&self.store, &query, filter, &s, &seq, &tag, &marked, mode);
        let shown = new_ids.len();
        *self.ids.lock().unwrap() = new_ids;
        let total = self.store.entries().len();
        let pending = self.pending_delete.lock().unwrap().clone();
        let undo_label = self
            .undo
            .lock()
            .unwrap()
            .as_ref()
            .map(|u| u.label.clone())
            .unwrap_or_default();
        if let Some(w) = self.ui.upgrade() {
            w.set_items(ModelRc::new(VecModel::from(items)));
            w.set_sequence_count(seq.len() as i32);
            w.set_can_multi(s.multi_select);
            w.set_multi_mode(mode);
            w.set_marked_count(marked.len() as i32);
            w.set_marked_label(
                if marked.is_empty() {
                    "未勾选".to_string()
                } else {
                    format!("已选 {} 条", marked.len())
                }
                .as_str()
                .into(),
            );
            w.set_undo_text(undo_label.as_str().into());
            w.set_key_hint(
                if mode {
                    "空格 勾选 · Ctrl+A 全选 · Enter 贴已选 · Esc 退出多选"
                } else {
                    "↑↓ 选择 · Enter 粘贴 · Esc 收起"
                }
                .into(),
            );
            self.apply_tab_bar(&w, &s);
            // 底栏那句读数以前写在 `if s.show_meta` 里：设置页上那颗叫「行尾显示时间与字数」，
            // 说的是列表行尾那一列，跟底栏没关系。本机默认它是关的，于是默认装机后
            // 底栏左侧一个字都没有（chips_on.png 实拍：7 簇、左簇起 x=317 = 只剩右侧的按键提示），
            // 按下筛选 chip 之后屏幕上没有任何地方说「现在只在看文本」。读数改由内容自己决定。
            let line = status_line(&s, shown, total, filter, seq.len(), mode, marked.len(), pending.len());
            w.set_status_line(line.as_str().into());
            // 预览条（正文 + 头部那行来源）跟着整列一起重画，理由见 `remember_cursor`。
            let cursor = *self.cursor.lock().unwrap();
            self.refresh_preview(cursor);
        }
        refresh_tray(&s, &self.store);
    }

    /// 标签栏与标签筛选 chips 的可见性和选中态。
    ///
    /// 两个都不显示时整行会移出布局（`if` 在 Slint 里是真的不占空间），
    /// 所以关掉新功能的面板和 0.1.x 一样高。
    fn apply_tab_bar(&self, w: &AppWindow, s: &Settings) {
        let names = self.tabs.lock().unwrap().clone();
        let shared: Vec<SharedString> = names
            .iter()
            .map(|t| SharedString::from(t.as_str()))
            .collect();
        w.set_show_tabs(s.tabs_enabled && names.len() > 1);
        w.set_can_move_tab(s.tabs_enabled && names.len() > 1);
        w.set_tab_names(ModelRc::new(VecModel::from(shared)));
        w.set_tab_index(
            tab_index_of(&names, &self.store.tab()).unwrap_or(0) as i32,
        );
        // 「移入其他标签」的候选：当前标签以外的所有标签，显示名归一化成「全部」。
        let cur = self.store.tab();
        let others: Vec<SharedString> = names
            .iter()
            .filter(|t| **t != cur)
            .map(|t| SharedString::from(if t.is_empty() { "全部" } else { t.as_str() }))
            .collect();
        w.set_move_tab_options(ModelRc::new(VecModel::from(others)));

        let tags = self.all_tags();
        let mut options: Vec<SharedString> = Vec::with_capacity(tags.len() + 1);
        options.push(SharedString::from("全部标签"));
        options.extend(tags.iter().map(|t| SharedString::from(t.as_str())));
        let cur = self.tag.lock().unwrap().clone();
        w.set_show_tag_filter(s.tags_enabled && options.len() > 1);
        w.set_tag_index(if cur.is_empty() {
            0
        } else {
            tags.iter().position(|t| *t == cur).map(|i| i + 1).unwrap_or(0) as i32
        });
        w.set_tag_options(ModelRc::new(VecModel::from(options)));
    }

    /// 现有条目里出现过的标签，按名称排序（chips 要稳定顺序，不然每次刷新都在跳）。
    fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = Vec::new();
        for e in self.store.entries() {
            for t in e.tags {
                if !t.trim().is_empty() && !tags.contains(&t) {
                    tags.push(t);
                }
            }
        }
        tags.sort();
        tags
    }

    /// 切标签（CopyQ 的 Tabs）：先落盘当前标签，再读目标标签的历史。
    /// 粘贴序列与待确认删除都属于「当前这一屏」的状态，切走就清掉，
    /// 否则另一个标签里的同序号条目会被误当成序列成员。
    fn set_tab(&self, name: &str) {
        self.store.use_tab(name);
        write_active_tab(self.store.dir(), name);
        *self.seq.lock().unwrap() = Vec::new();
        self.pending_delete.lock().unwrap().clear();
        // 勾选和撤销快照都记的是**上一个标签**的 id：留着会在切回来的标签里
        // 凑出错号。撤销作废时那份位图文件补删掉，不留孤儿。
        self.marked.lock().unwrap().clear();
        self.drop_undo();
        *self.tag.lock().unwrap() = String::new();
        self.refresh();
    }

    /// 读走并清空信箱文件（`snip.exe` 写来的命令）。常驻实例只在轮询里调用，
    /// 读一次就删，避免重复执行同一条命令。
    fn take_ctl(&self) -> Option<String> {
        let p = self.store.dir().join("ctl.txt");
        let raw = std::fs::read_to_string(&p).ok()?;
        let _ = std::fs::remove_file(&p);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Config::parse_ctl(&raw, now)
    }

    /// 执行一条命令行控制（CopyQ 的 command line）。在 UI 线程调用。
    fn run_ctl(&self, verb: &str) {
        let mut it = verb.splitn(2, ' ');
        let head = it.next().unwrap_or("").trim();
        let arg = it.next().unwrap_or("").trim();
        let s = self.settings();
        match head {
            "show" => self.show(),
            "hide" => self.hide(),
            "toggle" => {
                if *self.visible.lock().unwrap() {
                    self.hide();
                } else {
                    self.show();
                }
            }
            "add" => {
                if !arg.is_empty() {
                    self.store.insert_manual(arg.to_string(), "cli");
                    self.refresh();
                }
            }
            "monitor" => {
                self.set_paused(arg != "on");
            }
            "tab" if !arg.is_empty() => {
                let names = self.tabs.lock().unwrap().clone();
                if tab_index_of(&names, arg).is_some() {
                    self.set_tab(arg);
                }
            }
            _ => {}
        }
        let _ = s;
    }

    /// 暂停/恢复记录（Ditto 的 Connect to Clipboard），并落回配置文件。
    fn set_paused(&self, paused: bool) {
        let mut cfg = Config::load();
        cfg.conf.capture_paused = paused;
        cfg.save();
        *self.settings.lock().unwrap() = cfg.active();
        if let Some(w) = self.ui.upgrade() {
            apply_window_flags(&w, &cfg.active());
        }
        self.refresh();
    }

    fn refresh_preview(&self, index: i32) {
        let s = self.settings();
        if !s.preview_pane {
            return;
        }
        let Some(w) = self.ui.upgrade() else { return };
        // -1 = 还没选过（刚启动、或列表空了）。这时两条都清空，别拿 0 行的内容冒充选中项。
        let id = preview_target(&self.ids.lock().unwrap(), index);
        let picked = id.and_then(|i| self.store.by_id(i));
        let now = now_secs();
        let (text, head) = match &picked {
            Some(e) => (
                e.text.chars().take(4000).collect::<String>(),
                preview_meta(e, now),
            ),
            None => (String::new(), String::new()),
        };
        w.set_preview_text(text.as_str().into());
        w.set_preview_meta(head.as_str().into());
    }

    /// 记下光标行。`current-changed` 只在「下标变了」时报，`refresh()` 重画整列时
    /// 报不到——删掉一条后光标还是 0，条目却换了一个，只靠回调预览会停在被删的那条上。
    fn remember_cursor(&self, index: i32) {
        *self.cursor.lock().unwrap() = index;
    }

    /// 显示面板：先记前台窗口，再按设置决定出现位置。
    fn show(&self) {
        paste::remember_foreground();
        let Some(w) = self.ui.upgrade() else { return };
        let s = self.settings();
        apply_window_flags(&w, &s);
        if s.show_at_cursor {
            if let (Some((cx, cy)), Some(area)) =
                (win32::cursor_pos(), win32::cursor_monitor_work_area())
            {
                // 光标、可用区、窗口尺寸全是物理像素，算完直接用物理坐标定位，
                // 不要再除 scale_factor。
                let size = w.window().size();
                let (x, y) = win32::clamp_into_area(
                    cx,
                    cy,
                    size.width as i32,
                    size.height as i32,
                    area,
                );
                w.window()
                    .set_position(slint::PhysicalPosition::new(x, y));
            }
        }
        let _ = w.show();
        *self.visible.lock().unwrap() = true;
        // show() 只负责「摆出来」：Windows 的前台锁会拒绝后台进程的激活请求，
        // 窗口出现了焦点却还留在原程序——搜索框打不了字，watchdog 也永远
        // 等不到「拿过一次焦点」，失焦自动收起整个失效。所以每次显示都
        // 显式把焦点抢过来（见 win32::activate_own_window 的完整说明）。
        win32::activate_own_window("snip");
        // OS 焦点进来之后还要落到搜索框上：Slint 的 show 流程不会自动给
        // 任何元素分配键盘焦点（见 SearchField.focus-input 的说明）。
        w.invoke_focus_search();
        self.refresh();
        if s.hide_on_blur {
            spawn_focus_watchdog(self.ui.clone(), self.visible.clone());
        }
    }

    fn hide(&self) {
        if let Some(w) = self.ui.upgrade() {
            w.invoke_close_menus();
            let _ = w.hide();
        }
        *self.visible.lock().unwrap() = false;
    }

    fn toggle(&self) {
        if *self.visible.lock().unwrap() {
            self.hide();
        } else {
            self.show();
        }
    }

    /// 顶栏 ☑：进出多选模式。退出时清掉勾选（名单是这一轮的，不该跨轮留），
    /// 但**不动**撤销浮条——那是上一件事的退路，和当前模式无关。
    fn toggle_multi(&self) {
        if !self.settings().multi_select {
            return;
        }
        let next = {
            let mut g = self.multi.lock().unwrap();
            *g = !*g;
            *g
        };
        if !next {
            self.marked.lock().unwrap().clear();
        }
        self.refresh();
    }

    /// 列表第 `idx` 行进/出勾选名单（按点击先后记序）。
    fn toggle_mark(&self, idx: i32) {
        let id = self
            .ids
            .lock()
            .unwrap()
            .get(idx.max(0) as usize)
            .copied();
        let Some(id) = id else { return };
        let mut marked = self.marked.lock().unwrap();
        if let Some(pos) = marked.iter().position(|x| *x == id) {
            marked.remove(pos);
        } else {
            marked.push(id);
        }
        drop(marked);
        self.refresh();
    }

    /// 「全选」勾的是**当前这一屏**（筛选/搜索后的可见行），不是整份历史：
    /// 和列表里看到的东西对齐，才不会勾出看不见的条目被一起删掉。
    fn mark_all(&self) {
        let ids = self.ids.lock().unwrap().clone();
        if ids.is_empty() {
            return;
        }
        *self.marked.lock().unwrap() = ids;
        self.refresh();
    }

    /// 攒一份撤销快照，并给这条退路上个「时限」。
    /// 浮条是瞬时反馈，不该常驻占着列表下方的布局（NN/g 的渐进披露）；
    /// 9 秒后由 `schedule_undo_expiry` 自动作废。撤销快照本身不受影响——
    /// 作废只是丢掉这份退路（连带真删暂留的位图），数据没有丢。
    fn arm_undo(&self, label: String, removed: Vec<(usize, Entry)>, added: Vec<u64>) {
        if removed.is_empty() && added.is_empty() {
            return;
        }
        self.drop_undo();
        let snap = Undo {
            label,
            removed,
            added,
            gen: self.undo_gen.fetch_add(1, Ordering::SeqCst) + 1,
        };
        self.schedule_undo_expiry(snap.gen);
        *self.undo.lock().unwrap() = Some(snap);
    }

    /// 到点自动作废：只有「这份快照还是最新的那份」才动手，否则说明中间又删了
    /// 一批（新的浮条顶上来了）或用户已经点过撤销/×，这条延时就该作废。
    /// 沿用本文件其他延时动作的线程模型：后台 sleep + `invoke_from_event_loop` 回 UI 线程。
    fn schedule_undo_expiry(&self, gen: u64) {
        let a = self.clone();
        let _ = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(UNDO_TTL_MS));
            let _ = slint::invoke_from_event_loop(move || {
                if !undo_expiry_live(gen, a.undo_gen.load(Ordering::SeqCst)) {
                    return;
                }
                a.drop_undo();
                a.refresh();
            });
        });
    }

    /// 撤销作废：把 `Store::detach` 暂留的位图文件真删掉。
    /// 任何让快照消失的路径（点撤销、点 ×、被新快照顶替、到点自动收）都要递增
    /// `undo_gen`，否则挂在旧序号上的那条延时会在下一次删除时提前把新浮条收掉。
    fn drop_undo(&self) {
        self.undo_gen.fetch_add(1, Ordering::SeqCst);
        let old = self.undo.lock().unwrap().take();
        if let Some(u) = old {
            let files: Vec<Entry> = u.removed.into_iter().map(|(_, e)| e).collect();
            self.store.discard_files(&files);
        }
    }

    /// 摘走这些条目，返回 `(摘之前的下标, 条目)` 快照。
    /// 下标必须在动手前从同一份 `entries()` 里取，边摘边取会把靠后的越摘越靠前。
    fn detach_ids(&self, ids: &[u64]) -> Vec<(usize, Entry)> {
        let snapshot = self.store.entries();
        let mut out = Vec::new();
        for id in ids {
            let Some(pos) = snapshot.iter().position(|x| x.id == *id) else {
                continue;
            };
            if let Some(e) = self.store.detach(*id) {
                if e.is_image {
                    THUMBS.with(|c| c.borrow_mut().drop_entry(*id));
                }
                self.seq.lock().unwrap().retain(|x| x != id);
                out.push((pos, e));
            }
        }
        out
    }

    /// 「删除要按两次确认」这一开关的闸门：返回 true 才真删。
    /// 名单和上次按下的不一致（换了勾选）就重新计数，不拿旧名单凑数。
    fn confirm_gate(&self, ids: &[u64]) -> bool {
        if !self.settings().confirm_delete {
            return true;
        }
        let pending = self.pending_delete.lock().unwrap().clone();
        if pending == ids {
            self.pending_delete.lock().unwrap().clear();
            return true;
        }
        *self.pending_delete.lock().unwrap() = ids.to_vec();
        self.refresh();
        false
    }

    /// 删掉这些条目（一条也是走这里），并留下撤销浮条。
    fn delete_ids(&self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        if !self.confirm_gate(ids) {
            return;
        }
        let snap = self.detach_ids(ids);
        let n = snap.len();
        if n == 0 {
            return;
        }
        self.marked.lock().unwrap().clear();
        self.arm_undo(format!("已删除 {n} 条"), snap, Vec::new());
        self.store.save();
        self.refresh();
    }

    /// 「合并成一条」：按勾选顺序把内容拼好新建一条，原来几条摘走（可撤销）。
    /// 合并串走的是和粘贴序列同一个分隔符设置，两条路拼出来的东西必须一致。
    fn merge_marked(&self) {
        let ids = self.marked.lock().unwrap().clone();
        if ids.len() < 2 {
            return;
        }
        let s = self.settings();
        let entries: Vec<Entry> = ids.iter().filter_map(|i| self.store.by_id(*i)).collect();
        if entries.len() < 2 {
            return;
        }
        let joined = join_texts(&entries, sep_of(&s));
        let snap = self.detach_ids(&ids);
        let n = snap.len();
        let added = self.store.insert_manual(joined, "多选合并").map(|e| e.id);
        self.marked.lock().unwrap().clear();
        self.arm_undo(
            format!("已把 {n} 条合并成一条"),
            snap,
            added.into_iter().collect(),
        );
        self.store.save();
        self.refresh();
    }

    /// 「复制选中」：按勾选顺序拼好写进剪贴板。不收起面板、不发 Ctrl+V、
    /// 不记粘贴次数——就是右键菜单「复制」的批量版（Ditto 的 load clipboard only）。
    fn copy_marked(&self) {
        let ids = self.marked.lock().unwrap().clone();
        if ids.is_empty() {
            return;
        }
        let s = self.settings();
        let entries: Vec<Entry> = ids.iter().filter_map(|i| self.store.by_id(*i)).collect();
        if entries.is_empty() {
            return;
        }
        let payload = join_texts(&entries, sep_of(&s));
        // 剪贴板一次只放得下一张位图，所以只有「恰好勾了一条图片/文件」才走
        // 原格式通道；勾多条一律拼文本（和粘贴序列同一套取舍）。
        let single: Option<&Entry> = if entries.len() == 1 { entries.first() } else { None };
        write_clipboard(&self.store, single, &payload, &s);
    }

    /// 浮条「撤销」：先删掉这次新造的条目，再把摘走的按原下标放回去。
    fn undo_last(&self) {
        let taken = self.undo.lock().unwrap().take();
        let Some(u) = taken else { return };
        // 退路已经走过一次，递增代号让挂在它上面的那条延时作废
        // （`drop_undo` 此时手里没快照，只做这件事）。
        self.drop_undo();
        for id in u.added {
            if let Some(e) = self.store.remove(id) {
                if e.is_image {
                    THUMBS.with(|c| c.borrow_mut().drop_entry(id));
                }
            }
        }
        self.store.restore(&u.removed);
        self.store.save();
        self.refresh();
    }

    fn clear_unpinned(&self) {
        self.store.clear_unpinned();
        self.store.save();
        THUMBS.with(|c| c.borrow_mut().clear_all());
        self.seq.lock().unwrap().clear();
        self.marked.lock().unwrap().clear();
        self.pending_delete.lock().unwrap().clear();
        self.refresh();
    }
}

/// 把列表第 `idx` 行对应的条目在粘贴序列里进/出。
/// 调用方负责确认 `paste_sequence` 已开（菜单项与 Ctrl+单击的门槛不同）。
fn toggle_seq(app: &App, idx: i32) {
    let id = app
        .ids
        .lock()
        .unwrap()
        .get(idx.max(0) as usize)
        .copied();
    let Some(id) = id else { return };
    let mut seq = app.seq.lock().unwrap();
    if let Some(pos) = seq.iter().position(|x| *x == id) {
        seq.remove(pos);
    } else {
        seq.push(id);
    }
    drop(seq);
    app.refresh();
}

/// 刷新托盘的动态部分：最近 N 条 + 「暂停记录」文案。
fn refresh_tray(s: &Settings, store: &Store) {
    let tray = TRAY.with(|t| t.borrow().as_ref().and_then(|w| w.upgrade()));
    let Some(tray) = tray else {
        return;
    };
    let n = s.tray_clip_count.min(TRAY_CLIP_MAX) as usize;
    let labels: Vec<SharedString> = if n == 0 {
        Vec::new()
    } else {
        store
            .entries()
            .into_iter()
            .take(n)
            .map(|e| {
                let one = e.text.replace(['\r', '\n'], " ");
                let head: String = one.chars().take(38).collect();
                format!("{}{}", head, if one.chars().count() > 38 { "…" } else { "" }).into()
            })
            .collect()
    };
    tray.set_recent(ModelRc::new(VecModel::from(labels)));
    tray.set_capture_paused(s.capture_paused);
    tray.set_can_new_clip(s.new_clip);
}

/// 起一个失焦监视线程。窗口隐藏后线程自行退出（下一轮看到 visible==false）。
///
/// 轮询而不是事件：Windows 没有「任意窗口失焦」的广播消息，`WM_ACTIVATE`
/// 只发给自己的窗口。50ms 间隔对「点了别处就消失」这个交互完全够用，
/// 而窗口本来就是「点开→选中→双击」的操作，50ms 的延迟感知不到。
fn spawn_focus_watchdog(ui: Weak<AppWindow>, visible: Arc<Mutex<bool>>) {
    std::thread::spawn(move || {
        // 阶段一：等窗口真的拿到前台焦点。show() 那一下 WM_ACTIVATE 还没走完，
        // 这时候「不是前台」不等于「用户点了别处」——就这么判定会把面板
        // 一出现就关掉。所以先等到确认拿到过一次焦点；期间面板被别的途径
        // 关掉就退出。show() 里的 activate_own_window 通常让这一步几十毫秒
        // 内成立；万一焦点被前台锁挡住始终进不来（前台是提权窗口之类），
        // 最多等 2s 就进入阶段二——带着「原前台豁免」兜底，失焦收起不能
        // 因为一次抢焦点失败就整个瘫痪。
        let mut focused_at_all = false;
        let mut waited = 0u32;
        loop {
            std::thread::sleep(Duration::from_millis(40));
            if !*visible.lock().unwrap() {
                return;
            }
            if paste::foreground_is_ours() {
                focused_at_all = true;
                break;
            }
            waited += 40;
            if waited >= 2000 {
                break;
            }
        }
        // 阶段二：焦点一旦跑到别的进程 → 收起面板。
        // 没拿到过焦点就进来的（上面 2s 兜底路径）：焦点还停在 show() 之前
        // 那个窗口属于「用户还没点任何地方」，不收；点去了别的程序才收。
        loop {
            std::thread::sleep(Duration::from_millis(50));
            if !*visible.lock().unwrap() {
                return;
            }
            if paste::foreground_is_ours() {
                continue;
            }
            if !focused_at_all && paste::foreground_is_previous() {
                continue;
            }
            // 焦点跑到别的程序了 → 收起面板。真正的 hide() 必须回事件循环线程做。
            *visible.lock().unwrap() = false;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui.upgrade() {
                    // 与 App::hide 同一套收尾：hide 不会替我们摘掉开着的 popup，
                    // 光靠 close-policy 拦不住这种「面板已不见、菜单还赖着」。
                    w.invoke_close_menus();
                    let _ = w.hide();
                }
            });
            return;
        }
    });
}

// 托盘组件句柄。`App::refresh` 要改托盘菜单，而托盘在 main 里才构造，
// 所以走一个 UI 线程的 thread_local 传进去（别的线程取到 None，静默跳过）。
// 存 `Weak` 而不是组件本身：Slint 生成的组件没实现 Clone，Weak 是。
thread_local! {
    static TRAY: RefCell<Option<Weak<TrayIcon>>> = const { RefCell::new(None) };
}

/// 「抓取当前选区」：向原窗口补发 Ctrl+C，再读回剪贴板入库。
fn grab_selection(app: App) {
    let s = app.settings();
    std::thread::spawn(move || {
        paste::capture_selection(s.paste_delay_ms.max(80));
        std::thread::sleep(Duration::from_millis(200));
        let text = arboard::Clipboard::new()
            .ok()
            .and_then(|mut cb| cb.get_text().ok());
        if let Some(t) = text {
            if !t.is_empty() {
                let source = win32::foreground_info().process;
                let _ = app.store.add(t, &source);
                app.store.save();
                let _ = slint::invoke_from_event_loop(move || app.refresh());
            }
        }
    });
}

/// 重新注册全部全局热键：呼出键 + 可选槽位键 + 可选抓取选区键。
///
/// 每次都全量注销再注册，比「算差集」少一大段容易写错的代码，而这条路只在
/// 点「应用」时走一次。
fn resync_hotkeys(
    mgr: &Arc<Mutex<Option<global_hotkey::GlobalHotKeyManager>>>,
    registered: &Arc<Mutex<Vec<global_hotkey::hotkey::HotKey>>>,
    actions: &Arc<Mutex<HashMap<u32, HotAction>>>,
    s: &Settings,
) {
    let guard = match mgr.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let Some(m) = guard.as_ref() else { return };
    for hk in registered.lock().unwrap().drain(..) {
        let _ = m.unregister(hk);
    }
    let mut want: Vec<(&str, HotAction)> = vec![(&s.toggle_hotkey, HotAction::Toggle)];
    if s.slot_hotkeys {
        want.extend(SLOT_HOTKEYS.iter().enumerate().map(|(i, k)| (*k, HotAction::Slot(i))));
    }
    if !s.capture_selection_hotkey.trim().is_empty() {
        want.push((s.capture_selection_hotkey.as_str(), HotAction::Capture));
    }
    let mut map = HashMap::new();
    {
        let mut reg = registered.lock().unwrap();
        for (text, action) in want {
            if let Some(hk) = build_hotkey(text) {
                if m.register(hk).is_ok() {
                    map.insert(hk.id(), action);
                    reg.push(hk);
                }
            }
        }
    }
    *actions.lock().unwrap() = map;
}

#[derive(Clone, Copy)]
enum HotAction {
    Toggle,
    Slot(usize),
    Capture,
}

/// 只读项（数据目录、统计）回填。
fn fill_readonly(sw: &SettingsWindow, store: &Store) {
    let st = store.stats();
    sw.set_data_dir_text(store.dir().to_string_lossy().to_string().into());
    sw.set_stats_text(
        format!(
            "共 {} 条（图片 {} · 文件 {} · 标签 {}）· history.json {:.1} KB",
            st.total,
            st.images,
            st.files,
            st.tags,
            st.json_bytes as f64 / 1024.0
        )
        .as_str()
        .into(),
    );
}

/// 打开设置窗口：先把磁盘上的 Config 摊进控件，再补只读项。
fn open_settings_window(sw: &SettingsWindow, store: &Store) {
    let cfg = Config::load();
    let s = &cfg.conf;
    sw.set_enabled(cfg.enabled);
    sw.set_theme_id(s.theme_id() as i32);
    // 上次开窗留下的搜索过滤不复用：每次打开都是干净的全量视图。
    sw.set_settings_filter(SharedString::from(""));
    let ui = sw.global::<SettingsUi>();
    ui.set_searching(false);
    ui.set_any_match(true);
    ui.set_page_has_cards(true);

    sw.set_max_entries(s.max_entries as i32);
    sw.set_startup(s.launch_at_startup);
    sw.set_keep_on_top(s.always_on_top);
    sw.set_hide_on_blur(s.hide_on_blur);
    sw.set_show_at_cursor(s.show_at_cursor);
    sw.set_panel_width(s.panel_width as i32);
    sw.set_panel_height(s.panel_height as i32);

    sw.set_store_images(s.store_images);
    sw.set_store_files(s.store_files);
    sw.set_keep_duplicates(s.keep_duplicates);
    sw.set_keep_back_to_back(s.keep_back_to_back_duplicates);
    sw.set_max_clip_kb(s.max_clip_kb as i32);
    sw.set_expire_days(s.expire_days as i32);
    sw.set_debounce_ms(s.debounce_ms as i32);
    sw.set_exclude_apps(Settings::join_lines(&s.exclude_apps).as_str().into());
    sw.set_include_apps(Settings::join_lines(&s.include_apps).as_str().into());
    sw.set_ignore_patterns(Settings::join_lines(&s.ignore_patterns).as_str().into());
    sw.set_on_copy_command(s.on_copy_command.as_str().into());

    sw.set_search_regex(s.search_regex);
    sw.set_search_prefix(s.search_prefix);
    sw.set_keep_search_after_paste(s.keep_search_after_paste);
    sw.set_preview_pane(s.preview_pane);
    sw.set_type_filter(s.type_filter);
    sw.set_show_meta(s.show_meta);
    sw.set_show_paste_mark(s.show_paste_mark);
    sw.set_special_paste(s.special_paste);
    sw.set_clip_lines(s.clip_lines as i32);

    sw.set_copy_only(s.copy_only);
    sw.set_send_enter(s.send_enter);
    sw.set_restore_clipboard(s.restore_clipboard);
    sw.set_type_paste(s.type_paste);
    sw.set_paste_sequence(s.paste_sequence);
    sw.set_move_to_top_on_paste(s.move_to_top_on_paste);
    sw.set_sequence_separator(s.sequence_separator.as_str().into());
    sw.set_paste_delay_ms(s.paste_delay_ms as i32);

    sw.set_hotkey_index(
        HOTKEY_PRESETS
            .iter()
            .position(|x| *x == s.toggle_hotkey)
            .unwrap_or(0) as i32,
    );
    sw.set_slot_hotkeys(s.slot_hotkeys);
    sw.set_capture_hotkey(s.capture_selection_hotkey.as_str().into());

    sw.set_tags_enabled(s.tags_enabled);
    sw.set_new_clip(s.new_clip);
    sw.set_confirm_delete(s.confirm_delete);
    sw.set_multi_select(s.multi_select);
    sw.set_save_clip_file(s.save_clip_file);
    sw.set_web_search(s.web_search);
    sw.set_tray_clip_count(s.tray_clip_count as i32);

    sw.set_tabs_enabled(s.tabs_enabled);
    sw.set_tabs_text(Settings::join_lines(&s.tabs).as_str().into());
    sw.set_notes_enabled(s.notes_enabled);
    sw.set_hide_pattern(s.hide_pattern.as_str().into());
    sw.set_commands_text(Settings::join_commands(&s.commands).as_str().into());
    sw.set_skip_excluded_formats(s.skip_excluded_formats);
    sw.set_encrypt_history(s.encrypt_history);
    sw.set_cli_control(s.cli_control);

    sw.set_portable(s.portable);
    sw.set_profile(s.profile.as_str().into());
    fill_readonly(sw, store);
    let _ = sw.show();
    // 与主面板同理：首次 show 的激活请求可能被前台锁拒掉，设置窗出现却没焦点。
    win32::activate_own_window("snip 设置");
    sw.invoke_focus_search();
}

/// 从设置控件读回一份 Config。`capture_paused` 不在控件上（它由托盘切换），
/// 所以由调用方把运行期的值传进来，别被「应用」按钮悄悄重置。
fn collect_config(sw: &SettingsWindow, capture_paused: bool) -> Config {
    let mut s = Settings::default();
    s.store_images = sw.get_store_images();
    s.store_files = sw.get_store_files();
    s.keep_duplicates = sw.get_keep_duplicates();
    s.keep_back_to_back_duplicates = sw.get_keep_back_to_back();
    s.max_clip_kb = sw.get_max_clip_kb().max(0) as u32;
    s.expire_days = sw.get_expire_days().max(0) as u32;
    s.debounce_ms = sw.get_debounce_ms().max(0) as u32;
    s.exclude_apps = Settings::parse_lines(sw.get_exclude_apps().as_str());
    s.include_apps = Settings::parse_lines(sw.get_include_apps().as_str());
    s.ignore_patterns = Settings::parse_lines(sw.get_ignore_patterns().as_str());
    s.on_copy_command = sw.get_on_copy_command().as_str().trim().to_string();
    s.capture_paused = capture_paused;
    s.capture_selection_hotkey = sw.get_capture_hotkey().as_str().trim().to_string();

    s.search_regex = sw.get_search_regex();
    s.search_prefix = sw.get_search_prefix();
    s.keep_search_after_paste = sw.get_keep_search_after_paste();
    s.preview_pane = sw.get_preview_pane();
    s.clip_lines = sw.get_clip_lines().max(1) as u32;
    s.show_meta = sw.get_show_meta();
    s.show_paste_mark = sw.get_show_paste_mark();
    s.type_filter = sw.get_type_filter();
    s.special_paste = sw.get_special_paste();

    s.copy_only = sw.get_copy_only();
    s.send_enter = sw.get_send_enter();
    s.restore_clipboard = sw.get_restore_clipboard();
    s.type_paste = sw.get_type_paste();
    s.paste_sequence = sw.get_paste_sequence();
    s.move_to_top_on_paste = sw.get_move_to_top_on_paste();
    s.sequence_separator = sw.get_sequence_separator().as_str().to_string();
    s.paste_delay_ms = sw.get_paste_delay_ms().max(0) as u32;

    s.slot_hotkeys = sw.get_slot_hotkeys();
    s.toggle_hotkey = HOTKEY_PRESETS
        .get(sw.get_hotkey_index().max(0) as usize)
        .copied()
        .unwrap_or("Alt+V")
        .to_string();

    s.tags_enabled = sw.get_tags_enabled();
    s.new_clip = sw.get_new_clip();
    s.confirm_delete = sw.get_confirm_delete();
    s.multi_select = sw.get_multi_select();
    s.save_clip_file = sw.get_save_clip_file();
    s.web_search = sw.get_web_search();
    s.tray_clip_count = sw.get_tray_clip_count().clamp(0, TRAY_CLIP_MAX as i32) as u32;

    s.tabs_enabled = sw.get_tabs_enabled();
    s.tabs = Settings::parse_lines(sw.get_tabs_text().as_str());
    s.notes_enabled = sw.get_notes_enabled();
    s.hide_pattern = sw.get_hide_pattern().as_str().trim().to_string();
    s.commands = Settings::parse_commands(sw.get_commands_text().as_str());
    s.skip_excluded_formats = sw.get_skip_excluded_formats();
    s.encrypt_history = sw.get_encrypt_history();
    s.cli_control = sw.get_cli_control();

    s.show_at_cursor = sw.get_show_at_cursor();
    s.panel_width = sw.get_panel_width().max(0) as u32;
    s.panel_height = sw.get_panel_height().max(0) as u32;
    s.portable = sw.get_portable();
    s.profile = sw.get_profile().as_str().trim().to_string();
    s.always_on_top = sw.get_keep_on_top();
    s.hide_on_blur = sw.get_hide_on_blur();
    s.max_entries = sw.get_max_entries().max(50) as usize;
    s.launch_at_startup = sw.get_startup();
    // 主题是即时生效的，这里读回窗口上的当前值兜个底（正常点「应用」时
    // 两者一致；越界下标回退深色，和 theme_id 的约定对齐）。
    s.theme = THEME_NAMES
        .get(sw.get_theme_id().max(0) as usize)
        .copied()
        .unwrap_or("dark")
        .to_string();

    Config {
        enabled: sw.get_enabled(),
        conf: s,
    }
}

/// 图片通道的抓取。体积上限按原始 RGBA 字节算（和文本同一套「别囤巨物」的意图）。
///
/// 这里只调 `cb.get_image()`，不再自己补一条 PNG 读取：实测 arboard 3.7 的
/// `get_image` **先**读注册格式 "PNG"（`windows.rs` 里 `register_format("PNG")` →
/// `read_png`，位图那份是它的兜底），所以「剪贴板只给 PNG」这种复制它本来就吃得下。
/// 以前判它吃不下，是夹具的错（.NET 把 byte[] 序列化成私有封套，不是裸 PNG）——
/// 详见 docs/CLIPBOARD-IMAGE.md。这条依赖由 `tools/clip_image_probe.ps1` 的
/// `capture-png` / `capture-png-raw` 两臂看着：哪天 arboard 改了就红。
fn grab_image(
    cb: &mut arboard::Clipboard,
    store: &Store,
    s: &Settings,
    source: &str,
    last_img: &mut u64,
) -> bool {
    let Ok(img) = cb.get_image() else {
        return false;
    };
    let h = hash_image(&img);
    if h == *last_img {
        return false;
    }
    *last_img = h;
    if s.max_clip_kb > 0 && (img.bytes.len() as u64) > (s.max_clip_kb as u64 * 1024) {
        return false;
    }
    store.add_image(&img, source).is_some()
}

/// Cheap FNV-1a hash over the image bytes (used only to detect a *new* image).
fn hash_image(img: &arboard::ImageData) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    hash ^= img.width as u64;
    hash = hash.wrapping_mul(0x100000001b3);
    hash ^= img.height as u64;
    hash = hash.wrapping_mul(0x100000001b3);
    for &b in img.bytes.as_ref().iter().step_by(1024) {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 无头出图取证通道：`SNIP_SNAPSHOT=<出图目录>` 时，把主面板用软件渲染器画进内存缓冲区、
/// 逐档存成 PNG 后退出。不调 `Window::show`，所以屏幕上不会闪出面板。
///
/// 两条硬约束，都有门钉着（`snapshot_probe_stays_off_the_resident`）：
///  - 调用点必须排在 `single::acquire()` **之前**——取证不许把本机常驻顶掉；
///  - 条目只写临时目录里的合成历史，真实 `history.json` 一个字都不碰。
///
/// 为什么这一条只能靠像素：这台机器不许脚本截屏/模拟点桌面 UI，而「26px 这一行读不读得下去」
/// 「长行是省略号还是硬切」「行尾列右边缘对不对齐」「那根通栏细线贴在条带顶上还是压在正中」
/// 只有像素能回答。`cargo test` 那 91 条门看不见像素。
///
/// 面板尺寸设成 0（自动）时 Slint 的窗口在 `show` 之前是 0×0，`take_snapshot` 直接报
/// invalid size，所以取证一律钉死一个尺寸。宽度取 `label_box` 里那个 480——算省略号的宽
/// 和拍出来的宽必须是同一个数，否则量到的截断位置是假的；高度用 360，就是
/// 「一屏几条」那道算术里的 360，别拍成 600 让证据和真实面板不是同一块地方。
const SNAP_W: u32 = 480;
const SNAP_H: u32 = 360;

fn snapshot_mode() {
    let Some(out_dir) = std::env::var_os("SNIP_SNAPSHOT") else {
        return;
    };
    let out_dir = PathBuf::from(out_dir);
    if std::fs::create_dir_all(&out_dir).is_err() {
        eprintln!("SNAPSHOT_ERROR=出图目录建不出来：{}", out_dir.display());
        std::process::exit(1);
    }
    let mut base = Config::load().active();
    // 面板尺寸固定用夹具这一对，不跟本机配置走：取证要的是「和 360 高的真实面板同一块地方」
    // （一屏几条那个数就是按 360 算的），而 600 高的窗口下面那一截是空的，
    // 换台机器配置不同、PNG 就长得不一样，像素门跟着抖。
    base.panel_width = SNAP_W;
    base.panel_height = SNAP_H;
    // 出图基线与机器配置解耦：图片行的版式由 img_on 那一档单独拍，
    // default 必须没有缩略图，否则 store_images 的默认值一动 21 张图全变。
    base.store_images = false;
    let dir = std::env::temp_dir().join(format!("snip-snapshot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Arc::new(Store::new(dir.clone(), policy_of(&base)));
    fill_snapshot_fixture(&store);

    let ui = AppWindow::new().unwrap();
    // 版本号是 main() 在单实例交接之后才灌的，而这条通道排在交接之前就直接 exit——
    // 不在这儿补一句，底栏右侧那一格永远是空字，「底栏画了什么」的像素断言就会
    // 一直在量一张真窗口不会出现的屏（0.1.12 出图通道自己踩的，靠版本号没画出来才发现）。
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    let editor = ClipEditor::new().unwrap();
    let settings_win = SettingsWindow::new().unwrap();
    let mut app = App {
        ui: ui.as_weak(),
        store: store.clone(),
        settings: Arc::new(Mutex::new(base.clone())),
        ids: Arc::new(Mutex::new(Vec::new())),
        query: Arc::new(Mutex::new(String::new())),
        visible: Arc::new(Mutex::new(false)),
        seq: Arc::new(Mutex::new(Vec::new())),
        pending_delete: Arc::new(Mutex::new(Vec::new())),
        multi: Arc::new(Mutex::new(false)),
        marked: Arc::new(Mutex::new(Vec::new())),
        undo: Arc::new(Mutex::new(None)),
        undo_gen: Arc::new(AtomicU64::new(0)),
        clip_before: Arc::new(Mutex::new(None)),
        filter: Arc::new(Mutex::new(0)),
        cursor: Arc::new(Mutex::new(-1)),
        tabs: Arc::new(Mutex::new(base.tab_names())),
        tag: Arc::new(Mutex::new(String::new())),
        editor: Editor {
            win: editor.as_weak(),
            purpose: Arc::new(Mutex::new(EditorPurpose::Edit)),
        },
    };

    // 每档只改一个开关：改完那一屏和上一屏的差别才是这一档的证据。
    // 注意 `rail_on` 是**开**而不是关——本机实际设置里行尾列是关的，
    // 拿「关掉它」当对照组会跟 default 长得一模一样，等于没拍。
    //
    // `rows` 是每档自带的期望行数，不是全局 `FIXTURE_ROWS`：后面那三档（历史为空、
    // 搜索无结果、搜索命中一部分）本来就不是 9 行，共用一个 9 会把一张**画对了的**
    // 空屏当夹具失败拒掉，而「空屏画得对不对」正是这一轮要拍的东西。
    // `sel` 那一列是光标行（-1 = 不摆光标）：选中行的 2px 强调竖条落在哪一格，
    // 只有像素能证——它就是「列表起点 + 下标 × 行高」这套滚动定位的实拍验收。
    // `kind` 那一列是类型筛选 chips 点在第几颗（0 = 全部，1 文本，2 图片，3 文件）：
    // 它是运行期状态，不在 Settings 里，和 `sel` 一样必须每档无条件落一次。
    // (档名, 只改这一个设置, 搜索框里的字, 该有几行, 换空 store, 光标行, 筛选 chip)
    let specs: Vec<(&str, fn(&mut Settings), &str, usize, bool, i32, i32)> = vec![
        ("default", |_| {}, "", FIXTURE_ROWS, false, -1, 0),
        ("rail_on", |s| s.show_meta = true, "", FIXTURE_ROWS, false, -1, 0),
        // 存图开着才会有 40px 缩略图和 44px 行高下限——出图基线的 default 档
        // 显式关了图，这一档是唯一能拍到图片行版式的地方。
        ("img_on", |s| s.store_images = true, "", FIXTURE_ROWS, false, -1, 0),
        ("preview_on", |s| s.preview_pane = true, "", FIXTURE_ROWS, false, -1, 0),
        ("lines3", |s| s.clip_lines = 3, "", FIXTURE_ROWS, false, -1, 0),
        ("light", |s| s.theme = "warm".into(), "", FIXTURE_ROWS, false, -1, 0),
        // 这一档不只是「能力开着」：还要真进多选态、真勾两条，
        // 否则行首的勾选框和那条动作栏都进不了画面。
        ("multi_on", |s| s.multi_select = true, "", FIXTURE_ROWS, false, -1, 0),
        ("undo_bar", |s| s.multi_select = true, "", FIXTURE_ROWS, false, -1, 0),
        ("narrow", |s| s.panel_width = (s.panel_width as f32 * 0.66) as u32, "", FIXTURE_ROWS, false, -1, 0),
        // 再窄一档（200）：narrow 那一档只证明 316 能塞下底栏那两个数，
        // 这一档证明内容列是真的跟着窗口走，而不是「恰好还够宽」。
        ("skinny", |s| s.panel_width = 200, "", FIXTURE_ROWS, false, -1, 0),
        // 贴片行（类型筛选 + 标签筛选）：这两颗开关在本机设置里都是关的，
        // 于是整个导航区下面那一截从来没有像素证据。它们是一「区」不是两开关，
        // 所以合在一档里拍——要证的是这一区长什么样，不是哪个开关单独的作用。
        ("chips_on", |s| {
            s.type_filter = true;
            s.tags_enabled = true;
        }, "", FIXTURE_ROWS, false, -1, 0),
        // 上一档只拍到「chips 亮在第一颗」。这一档真按下去：图片行和文件行被筛走，
        // 列表从 9 掉到 7，点亮的那条下划线从「全部」挪到「文本」，底栏那句读数跟着换字。
        // 三样都是这一档的证据，缺一说明筛选只改了数据没改界面（或反过来）。
        ("text_only", |s| {
            s.type_filter = true;
            s.tags_enabled = true;
        }, "", 7, false, -1, 1),
        // 行尾那三面小旗子（📌 置顶 / ✚ 进序列 / ✔ 粘贴过）。置顶是数据、不用开关，
        // 所以另外两面从来没有进过画面：`show_paste_mark` 和 `paste_sequence`
        // 在本机设置里都关着。这一档把两颗开关一起开、并把长 URL 那条塞进序列，
        // 于是同一屏里同时有「一面旗」「两面旗」「没旗」三种行——
        // 旗子是布局里的固定元素，量它就量得出内容列被咬掉多宽。
        ("marks_on", |s| {
            s.show_paste_mark = true;
            s.paste_sequence = true;
        }, "", FIXTURE_ROWS, false, -1, 0),
        // 旗子的预留宽度（每颗 15px + 布局 9px）是在 480 宽上量的。面板缩到 316 时
        // 内容列只剩 238px，两头都得量：正文会不会被三面旗顶到硬切，
        // 旗子自己会不会被 HorizontalLayout 挤掉一格（它没有 elide，切了就是没字）。
        ("marks_narrow", |s| {
            s.panel_width = (s.panel_width as f32 * 0.66) as u32;
            s.show_paste_mark = true;
            s.paste_sequence = true;
        }, "", FIXTURE_ROWS, false, -1, 0),
        // 浅底 + 旗子：旗子的字形走 `Theme.dim`，深色底上量过它和行底分得开；
        // 暖沙那套的 dim 比它自己的 seq 只深一点点，而「进序列 + 置顶 + 已粘贴」
        // 那三面旗正好压在 seq 底色上——这一档量的就是最低的那组对比。
        ("marks_light", |s| {
            s.theme = "warm".into();
            s.show_paste_mark = true;
            s.paste_sequence = true;
        }, "", FIXTURE_ROWS, false, -1, 0),
        // 旗子 × 光标行：`Palette.selection-foreground` 是旗子唯一一次换色，从来没被量过。
        // 光标就停在那面三面旗上（第 0 行），要量的是选中底色对旗子墨迹的对比，
        // 还有那道 2px 竖条、整格选中底和右边缘那 42px 旗子位会不会互相挤。
        ("marks_sel", |s| {
            s.show_paste_mark = true;
            s.paste_sequence = true;
        }, "", FIXTURE_ROWS, false, 0, 0),
        // 旗子 × 200 宽：三面旗钉死 42px（离右边缘 57..15，不随窗口缩），
        // 内容列咬完只剩 122px。这一档问的是「面板再窄也不许把旗子挤出画面、
        // 也不许让正文压上旗子」——42px 在 480 上是 9%，在 200 上是 21%。
        ("marks_skinny", |s| {
            s.panel_width = 200;
            s.show_paste_mark = true;
            s.paste_sequence = true;
        }, "", FIXTURE_ROWS, false, -1, 0),
        // 以下四档是运行期状态，不是设置开关：以前这屏里最常被看到的状态没拍过。
        ("empty_hist", |_| {}, "", 0, true, -1, 0),
        ("no_match", |_| {}, "zzz 夹具里没有的词", 0, false, -1, 0),
        ("search_on", |_| {}, "取证", 1, false, -1, 0),
        ("row_sel", |_| {}, "", FIXTURE_ROWS, false, 3, 0),
    ];

    // 「历史为空」那一档要的是**真的空 store**，不是把上面那颗清空：图片行的缩略图
    // 已经进了 THUMBS 缓存，清完再填会拍出一张半空半图的屏。
    let bare = Arc::new(Store::new(dir.join("empty-hist"), policy_of(&base)));
    for (name, tweak, query, want_rows, use_bare, sel, kind) in specs {
        let mut s = base.clone();
        tweak(&mut s);
        *app.settings.lock().unwrap() = s.clone();
        app.store = if use_bare { bare.clone() } else { store.clone() };
        *app.query.lock().unwrap() = query.to_string();
        // 筛选 chip 和光标一样每档无条件落一次：只写「点下去」那一档的话，
        // 上一档筛掉的类型会漏进下一张屏，那些档的量就全废了。
        *app.filter.lock().unwrap() = kind;
        ui.set_filter_kind(kind);
        apply_window_flags(&ui, &s);
        apply_theme_all(&ui, &settings_win, &editor, s.theme_id());
        // 两条浮条（多选栏、撤销退路）是运行期状态，不在 Settings 里，直接摆好。
        *app.multi.lock().unwrap() = name == "multi_on";
        *app.marked.lock().unwrap() = Vec::new();
        // 序列和上面两样一样每档无条件落一次，只写「开」那一档会让这条 id 漏进后面所有屏。
        // 2 = 长 URL 行（两面旗），4 = 置顶行（三面旗）：一面旗的对照是 6（已粘贴）。
        // 按前缀认：marks_narrow / marks_light 拍的是同一组旗子，只是换了宽度或主题。
        *app.seq.lock().unwrap() =
            if name.starts_with("marks_") { vec![2u64, 4] } else { Vec::new() };
        *app.undo.lock().unwrap() = (name == "undo_bar").then(|| Undo {
            label: "已删除 2 条 · 点撤销放回".to_string(),
            removed: Vec::new(),
            added: Vec::new(),
            gen: 0,
        });
        app.refresh();
        // 空态文案判的是 UI 那一侧的 `root.search-text`，不是 Rust 里的 query 镜像，
        // 两边不同步就会拍到「有搜索词却显示历史为空」的分支——那是假的。
        ui.set_search_text(query.into());
        // 每档都无条件落一次光标行（-1 = 没有光标）：这属性是 in-out，
        // 只在 `sel >= 0` 时才写的话，光标会从上一档**漏**到下一档里去，
        // 于是「默认屏」拍出来带一条选中蓝底——单变量这条律不能破在运行期状态上。
        ui.set_selected_index(sel);
        if name == "multi_on" {
            let two: Vec<u64> = app.ids.lock().unwrap().iter().take(2).copied().collect();
            *app.marked.lock().unwrap() = two;
            app.refresh();
        }
        // 夹具真进了画面才算证据：设置里带「隐藏命中」正则时，行会少而画面看不出来，
        // 量到的行高就只代表剩下的那几颗。这里直接拒绝出图。
        let shown = app.ids.lock().unwrap().len();
        if shown != want_rows {
            eprintln!("SNAPSHOT_ERROR=夹具只画出 {shown}/{want_rows} 行（{name}）——本机设置里有匹配到取证文本的正则，或这一档的期望行数写错了，量到的行高不作数");
            std::process::exit(1);
        }
        // 预览条要有内容，否则拍不到头部那一行「来源 · 时间 · 字数」。
        // 有光标那一档就跟着光标走，和真实点一行的路径一致。
        app.refresh_preview(if sel >= 0 { sel } else { 0 });
        let buf = match ui.window().take_snapshot() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("SNAPSHOT_ERROR=take_snapshot 失败（{name}）：{e}");
                std::process::exit(1);
            }
        };
        let Some(img) = image::RgbaImage::from_raw(buf.width() as u32, buf.height() as u32, buf.as_bytes().to_vec())
        else {
            eprintln!("SNAPSHOT_ERROR=像素缓冲对不上尺寸（{name}）");
            std::process::exit(1);
        };
        let path = out_dir.join(format!("{name}.png"));
        if img.save(&path).is_err() {
            eprintln!("SNAPSHOT_ERROR=PNG 写不出去：{}", path.display());
            std::process::exit(1);
        }
        println!(
            "SHOT name={name} png={} w={} h={} shown={}/{} sel={} query={} row_h={} rail={} preview={} filter={}",
            path.display(),
            buf.width(),
            buf.height(),
            shown,
            want_rows,
            sel,
            query,
            row_height_px(s.clip_lines, rail_shown(&s), has_image_rows(&s)),
            rail_shown(&s),
            s.preview_pane,
            // 从界面那一侧读回来，不吃 Rust 里那份 kind：写进去没生效（属性被字面量
            // 绑定罩住）时，这一列会显示 0，而数据那列 shown 已经筛过了——两边一对就露。
            ui.get_filter_kind(),
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("SNAPSHOT_DIR={}", out_dir.display());
    std::process::exit(0);
}

/// 取证夹具：一屏里每类行都要有一颗，否则量出来的行高只代表「最顺眼的那种行」。
/// 覆盖单行/长行（测省略号）/中文行长/多行/置顶/已粘贴/标签/文件/图片/空来源，
/// 时间戳拉开档距（刚刚 · 2小时 · 昨天 · 3天）好让行尾那一列的字形也进画面。
/// 内容全是编的，不取真实历史——PNG 会留在磁盘上。
///
/// 走 `import_json` 整份写入，而不是 `insert_manual` + `set_ts`：后者只存在于
/// `cfg(test)`（运行期没有「改时间」这回事），而这段要在 release 二进制里跑。
const FIXTURE_ROWS: usize = 9;

fn fill_snapshot_fixture(store: &Store) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let row = |id: u64, text: &str, source: &str, age: u64| Entry {
        id,
        text: text.into(),
        pinned: false,
        ts: now - age,
        is_image: false,
        image_path: None,
        source: source.into(),
        is_file: false,
        tags: vec![],
        paste_count: 0,
        note: String::new(),
    };
    let mut rows: Vec<Entry> = Vec::new();
    // 顺序 = 画面顺序（存储不重排）。图片行由下面的 add_image 插到最前。
    let mut r = row(1, "刚刚复制的一行短文本", "chrome", 8);
    r.tags = vec!["取证".to_string()];
    r.note = "取证夹具的附注".to_string();
    rows.push(r);
    // 这一颗是夹具里「必定打省略号」的长行。顺手给它挂上粘贴次数：`marks_on` 那一档
    // 它会同时带 ✔（粘贴过）和 ✚（进序列）两面旗子。旗子是布局里的真实元素、要从
    // 内容列嘴里咬走宽度，而 Rust 算省略号吃的是另一份预留量——两边对不上，
    // 就在这一行的行尾露出硬切，所以挑它当探针。其它档里 `show_paste_mark` 关着，
    // 这个次数一个字都不画。
    let mut r = row(2, "https://example.com/a-much-longer-path-that-will-not-fit-in-one-row-of-the-panel-and-has-to-be-elided-somewhere-in-the-middle", "chrome", 60 * 30);
    r.paste_count = 2;
    rows.push(r);
    rows.push(row(3, "项目周报：这一行故意写满中文，用来量 26px 行高里 0.78rem 的中文字形会不会被上下切掉", "WeChat", 60 * 120));
    let mut r = row(4, "第一条被置顶，看它在中段会不会被排序挪走\n第二行\n第三行", "notepad", 60 * 5);
    r.pinned = true;
    // 三面旗子凑齐在这一行（置顶 + 进序列 + 已粘贴）：`marks_on` 那一档要一次量出
    // 「一面旗 / 两面旗 / 三面旗」各占多宽，Rust 侧给内容列预留的数才有依据。
    r.paste_count = 3;
    rows.push(r);
    // 空来源：预览头部那一行该说「未知来源」。
    rows.push(row(5, "这条的来源留空，用来量预览头部的缺省文案", "", 60 * 60 * 26));
    let mut r = row(6, "这条被粘贴过好几次，看已粘贴标记占不占宽度", "Code", 60 * 60 * 24 * 3);
    r.paste_count = 7;
    rows.push(r);
    // 文件行（CF_HDROP 那种）：多行路径，行高走 clip_lines 那套公式。
    let mut r = row(7, "取证目录/甲.txt\n取证目录/乙.png", "explorer", 60 * 60);
    r.is_file = true;
    rows.push(r);
    // 最短的一行：行尾列右边缘对齐的参照。
    rows.push(row(8, "ok", "chrome", 60 * 60 * 6));
    store.import_json(&serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into()));

    // 图片行：行高有 44px 下限，缩略图占行首 40px，这一档不进画面就不叫证据。
    let img = arboard::ImageData {
        width: 64,
        height: 24,
        bytes: std::borrow::Cow::Owned(vec![220u8; 64 * 24 * 4]),
    };
    store.add_image(&img, "ScreenClipping");
}

fn main() {
    // 带子命令时是第二个进程：处理完直接退出，绝不抢常驻实例的剪贴板/历史。
    if cli::run_cli() {
        return;
    }
    // 无头出图取证：必须排在单实例交接**之前**，否则一次拍图就把本机常驻顶掉了。
    snapshot_mode();
    // 单实例交接（协议见 single.rs 顶部注释）：已有常驻时，新实例要么把它
    // 等退、自己接班，要么（自己更旧）弹窗说明后退出。必须放在碰任何数据
    // 文件之前，否则会跟还没退场的旧实例抢同一份 history.json。
    match single::acquire() {
        single::Outcome::Primary => {}
        single::Outcome::Superseded(running) => {
            single::say(&format!(
                "已有更新版本的 snip 在运行（v{running}），本次启动（v{}）已退出。",
                env!("CARGO_PKG_VERSION")
            ));
            return;
        }
        single::Outcome::HandoverTimeout => {
            single::say(
                "检测到另一个 snip 实例正在运行，但 10 秒内没有退场（可能是还没有\
                 交接协议的旧版本）。请先在托盘菜单退出旧实例，再重新启动。",
            );
            return;
        }
    }
    let cfg = Config::load();
    let settings = cfg.active();
    // 自启项记的是上次点「应用」时的 exe 路径，装机换目录后要跟着换。
    // 每次主实例启动都对齐一次，用户不必再进设置页点应用。
    let _ = sync_startup(settings.launch_at_startup);
    let dir = data_dir(&settings);
    let _ = std::fs::create_dir_all(&dir);
    let store = Arc::new(Store::new(dir.clone(), policy_of(&settings)));
    store.prune_expired();

    // 多标签历史（CopyQ 的 Tabs）：名单从设置来，上次停在哪个标签记在 active-tab.txt。
    let tabs = settings.tab_names();
    let active = read_active_tab(&dir)
        .filter(|t| tabs.iter().any(|x| x == t))
        .unwrap_or_default();
    if active != store.tab() {
        store.use_tab(&active);
    }

    let ui = AppWindow::new().unwrap();
    let editor = ClipEditor::new().unwrap();
    let app = App {
        ui: ui.as_weak(),
        store: store.clone(),
        settings: Arc::new(Mutex::new(settings.clone())),
        ids: Arc::new(Mutex::new(Vec::new())),
        query: Arc::new(Mutex::new(String::new())),
        visible: Arc::new(Mutex::new(false)),
        seq: Arc::new(Mutex::new(Vec::new())),
        pending_delete: Arc::new(Mutex::new(Vec::new())),
        multi: Arc::new(Mutex::new(false)),
        marked: Arc::new(Mutex::new(Vec::new())),
        undo: Arc::new(Mutex::new(None)),
        undo_gen: Arc::new(AtomicU64::new(0)),
        clip_before: Arc::new(Mutex::new(None)),
        filter: Arc::new(Mutex::new(0)),
        cursor: Arc::new(Mutex::new(-1)),
        tabs: Arc::new(Mutex::new(tabs)),
        tag: Arc::new(Mutex::new(String::new())),
        editor: Editor {
            win: editor.as_weak(),
            purpose: Arc::new(Mutex::new(EditorPurpose::Edit)),
        },
    };

    let settings_win = SettingsWindow::new().unwrap();
    let settings_win_weak = settings_win.as_weak();

    // 版本号单一来源是 Cargo.toml：主界面小字与托盘 tooltip 都从这里拿。
    let version: SharedString = format!("v{}", env!("CARGO_PKG_VERSION")).into();
    ui.set_app_version(version.clone());
    apply_window_flags(&ui, &settings);
    // 主题：三个窗口各持一份全局实例，挨个灌；设置页顺带灌主题缩略色块。
    apply_theme_all(&ui, &settings_win, &editor, settings.theme_id());
    settings_win.set_theme_swatches(ModelRc::new(VecModel::from(
        THEMES.iter()
            .map(|t| ThemeSwatch {
                name: t.label.into(),
                dark: t.dark,
                bg: theme_color(t.bg),
                surface: theme_color(t.surface),
                alt: theme_color(t.alt),
                hover: theme_color(t.hover),
                text: theme_color(t.text),
                dim: theme_color(t.dim),
                border: theme_color(t.border),
            })
            .collect::<Vec<_>>(),
    )));
    let opts: Vec<SharedString> = HOTKEY_PRESETS.iter().map(|s| (*s).into()).collect();
    settings_win.set_hotkey_options(ModelRc::new(VecModel::from(opts)));
    app.refresh();

    // --- 编辑窗：确定 / 取消 ---
    {
        let a = app.clone();
        editor.on_committed(move |body| {
            let purpose = *a.editor.purpose.lock().unwrap();
            if let Some(w) = a.editor.win.upgrade() {
                let _ = w.hide();
            }
            let id = a.ui.upgrade().and_then(|w| {
                let idx = w.get_context_menu_index();
                a.ids.lock().unwrap().get(idx.max(0) as usize).copied()
            });
            let text = body.to_string();
            match purpose {
                EditorPurpose::New => {
                    if !text.trim().is_empty() {
                        a.store.insert_manual(text.clone(), "手动新建");
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(text);
                        }
                    }
                }
                EditorPurpose::Edit => {
                    if let Some(id) = id {
                        a.store.set_text(id, text);
                    }
                }
                EditorPurpose::Tags => {
                    if let Some(id) = id {
                        let tags: Vec<String> = text
                            .split([',', ' ', '#'])
                            .map(|t| t.trim().to_string())
                            .filter(|t| !t.is_empty())
                            .collect();
                        a.store.set_tags(id, tags);
                    }
                }
                EditorPurpose::Note => {
                    if let Some(id) = id {
                        a.store.set_note(id, text.trim());
                    }
                }
            }
            a.store.save();
            a.refresh();
        });
    }
    {
        let a = app.clone();
        editor.on_cancelled(move || {
            if let Some(w) = a.editor.win.upgrade() {
                let _ = w.hide();
            }
        });
    }

    // --- search ---
    {
        let a = app.clone();
        ui.on_search_changed(move |text| {
            *a.query.lock().unwrap() = text.to_string();
            a.refresh();
        });
    }

    // --- 类型筛选 chips ---
    {
        let a = app.clone();
        ui.on_filter_changed(move |kind| {
            *a.filter.lock().unwrap() = kind;
            if let Some(w) = a.ui.upgrade() {
                w.set_filter_kind(kind);
            }
            a.refresh();
        });
    }

    // --- 标签页切换（CopyQ 的 Tabs）：点标签条 / Ctrl+1..9 ---
    {
        let a = app.clone();
        ui.on_tab_changed(move |idx| {
            let name = a.tabs.lock().unwrap().get(idx.max(0) as usize).map(|s| s.clone());
            if let Some(name) = name {
                if name != a.store.tab() {
                    a.set_tab(&name);
                }
            }
        });
    }
    // --- Ctrl+Tab 循环到下一个标签 ---
    {
        let a = app.clone();
        ui.on_cycle_tab(move || switch_tab(&a, "cycle"));
    }
    // --- Ctrl+1..9 直接跳标签；switch_tab 认得数字串 ---
    {
        let a = app.clone();
        ui.on_jump_tab(move |key| switch_tab(&a, key.as_str()));
    }
    // --- 标签筛选 chips（下标 0 = 全部标签，不过滤）---
    {
        let a = app.clone();
        ui.on_tag_changed(move |idx| {
            let tags = a.all_tags();
            let next = if idx <= 0 {
                String::new()
            } else {
                tags.get((idx - 1) as usize).cloned().unwrap_or_default()
            };
            *a.tag.lock().unwrap() = next;
            a.refresh();
        });
    }
    // --- 写附注（CopyQ 的 note）---
    {
        let a = app.clone();
        ui.on_edit_note(move |idx| {
            if !a.settings().notes_enabled {
                return;
            }
            if let Some(w) = a.ui.upgrade() {
                w.set_context_menu_index(idx);
            }
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            let body = id
                .and_then(|i| a.store.by_id(i))
                .map(|e| e.note)
                .unwrap_or_default();
            a.editor.open(EditorPurpose::Note, "写附注", &body);
        });
    }
    // --- 移入其他标签（CopyQ 的 Move to tab）：入参是「其他标签」列表的下标 ---
    {
        let a = app.clone();
        ui.on_move_to_tab(move |target| {
            if !a.settings().tabs_enabled {
                return;
            }
            let names = a.tabs.lock().unwrap().clone();
            let cur = a.store.tab();
            let others: Vec<String> = names.iter().filter(|t| **t != cur).cloned().collect();
            let Some(name) = others.get(target.max(0) as usize).map(|s| s.clone()) else {
                return;
            };
            let idx = a
                .ui
                .upgrade()
                .map(|w| w.get_context_menu_index())
                .unwrap_or(-1);
            let Some(id) = a.ids.lock().unwrap().get(idx.max(0) as usize).copied() else {
                return;
            };
            a.store.move_to_tab(id, &name);
            a.seq.lock().unwrap().retain(|x| *x != id);
            a.store.save();
            a.refresh();
        });
    }

    // --- 选中项变化：记光标下标 + 填预览面板 ---
    {
        let a = app.clone();
        ui.on_selection_changed(move |idx| {
            a.remember_cursor(idx);
            a.refresh_preview(idx);
        });
    }

    // --- 粘贴（双击 / Enter / 菜单 / 槽位热键）---
    //
    // 完整链路（缺一不可）：写剪贴板 → 隐藏自己 → 把前台窗口还给用户原来所在的
    // 程序 → 按设置投递。只写剪贴板是不够的，那只完成了搬运的「装」，
    // 缺了「卸」——用户光标处的输入框根本收不到任何按键事件。
    {
        let a = app.clone();
        ui.on_activate(move |idx| {
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            if let Some(id) = id {
                paste_ids(&a, &[id], None);
            }
        });
    }
    // 右键菜单「复制」：只把那条内容写进剪贴板占位，不隐藏面板、不模拟 Ctrl+V、
    // 不记 paste 次数——就是 Ditto/CopyQ 的 "copy"（Load Clipboard Only 但不粘贴）。
    {
        let a = app.clone();
        ui.on_copy_to_clipboard(move |idx| {
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            let Some(id) = id else { return };
            let Some(e) = a.store.by_id(id) else { return };
            let s = a.settings();
            let payload = e.text.clone();
            write_clipboard(&a.store, Some(&e), &payload, &s);
        });
    }
    {
        let a = app.clone();
        ui.on_activate_sequence(move || {
            let ids = a.seq.lock().unwrap().clone();
            if !ids.is_empty() {
                paste_ids(&a, &ids, None);
            }
        });
    }
    {
        let a = app.clone();
        ui.on_apply_transform(move |idx, which| {
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            if let Some(id) = id {
                paste_ids(&a, &[id], Some(which.max(0) as usize));
            }
        });
    }

    // --- 右键菜单「加入/移出序列」：明确的动作，不需要按 Ctrl ---
    {
        let a = app.clone();
        ui.on_toggle_sequence(move |idx| {
            if !a.settings().paste_sequence {
                return;
            }
            toggle_seq(&a, idx);
        });
    }

    // --- Ctrl+单击：加入/移出粘贴序列（Ditto 的 Multi-paste）---
    {
        let a = app.clone();
        ui.on_ctrl_click_sequence(move |idx| {
            if !a.settings().paste_sequence || !win32::ctrl_down() {
                return;
            }
            toggle_seq(&a, idx);
        });
    }

    // --- 置顶 ---
    {
        let a = app.clone();
        ui.on_toggle_pin(move |idx| {
            if let Some(id) = a.ids.lock().unwrap().get(idx.max(0) as usize).copied() {
                a.store.toggle_pin(id);
                a.store.save();
            }
            a.refresh();
        });
    }

    // --- 删除（可选二次确认，删完留一条撤销浮条）---
    {
        let a = app.clone();
        ui.on_delete_selected(move |idx| {
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            if let Some(id) = id {
                a.delete_ids(&[id]);
            }
        });
    }

    // --- 多选：☑ 进/出模式、勾选、动条上的四个动作 ---
    {
        let a = app.clone();
        ui.on_toggle_multi_mode(move || a.toggle_multi());
    }
    {
        let a = app.clone();
        ui.on_mark_toggle(move |idx| {
            if !a.settings().multi_select {
                return;
            }
            a.toggle_mark(idx);
        });
    }
    {
        let a = app.clone();
        ui.on_mark_all(move || {
            if a.settings().multi_select {
                a.mark_all();
            }
        });
    }
    {
        let a = app.clone();
        ui.on_marked_paste(move || {
            let ids = a.marked.lock().unwrap().clone();
            if !ids.is_empty() {
                paste_ids(&a, &ids, None);
            }
        });
    }
    {
        let a = app.clone();
        ui.on_marked_copy(move || {
            if a.settings().multi_select {
                a.copy_marked();
            }
        });
    }
    {
        let a = app.clone();
        ui.on_marked_merge(move || {
            if a.settings().multi_select {
                a.merge_marked();
            }
        });
    }
    {
        let a = app.clone();
        ui.on_marked_delete(move || {
            if !a.settings().multi_select {
                return;
            }
            let ids = a.marked.lock().unwrap().clone();
            a.delete_ids(&ids);
        });
    }
    {
        let a = app.clone();
        ui.on_undo_triggered(move || a.undo_last());
    }
    {
        let a = app.clone();
        ui.on_undo_dismissed(move || {
            a.drop_undo();
            a.refresh();
        });
    }

    // --- 右键菜单的其它动作（每个都再判一次开关：键盘入口和菜单入口共用回调）---
    {
        let a = app.clone();
        ui.on_edit_selected(move |idx| {
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            // 图片条目没有可编辑的文本（`store.set_text` 也会拒），F2 按下去不响应。
            let body = match id.and_then(|i| a.store.by_id(i)) {
                Some(e) if !e.is_image => e.text,
                _ => return,
            };
            if let Some(w) = a.ui.upgrade() {
                w.set_context_menu_index(idx);
            }
            a.editor.open(EditorPurpose::Edit, "编辑内容", &body);
        });
    }
    {
        let a = app.clone();
        ui.on_edit_tags(move |idx| {
            if !a.settings().tags_enabled {
                return;
            }
            if let Some(w) = a.ui.upgrade() {
                w.set_context_menu_index(idx);
            }
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            let body = id
                .and_then(|i| a.store.by_id(i))
                .map(|e| e.tags.join(" "))
                .unwrap_or_default();
            a.editor.open(EditorPurpose::Tags, "设置标签", &body);
        });
    }
    {
        let a = app.clone();
        ui.on_new_clip(move || {
            if !a.settings().new_clip {
                return;
            }
            a.editor.open(EditorPurpose::New, "新建文本片段", "");
        });
    }
    {
        let a = app.clone();
        ui.on_save_file(move |idx| {
            if !a.settings().save_clip_file {
                return;
            }
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            if let Some(e) = id.and_then(|i| a.store.by_id(i)) {
                let dir = a.store.dir().join("exports");
                let _ = std::fs::create_dir_all(&dir);
                if std::fs::write(dir.join(format!("clip-{}.txt", e.id)), &e.text).is_ok() {
                    open_in_explorer(dir);
                }
            }
        });
    }
    {
        let a = app.clone();
        ui.on_web_search(move |idx| {
            if !a.settings().web_search {
                return;
            }
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            if let Some(e) = id.and_then(|i| a.store.by_id(i)) {
                let head: String = e.text.chars().take(120).collect();
                let url = format!("https://duckduckgo.com/?q={}", win32::url_encode(&head));
                let _ = Command::new("cmd").args(["/C", "start", "", &url]).spawn();
            }
        });
    }

    // --- Esc: hide ---
    {
        let a = app.clone();
        ui.on_request_hide(move || a.hide());
    }

    // --- open settings window ---
    {
        let sw = settings_win_weak.clone();
        let store = app.store.clone();
        ui.on_open_settings(move || {
            if let Some(s) = sw.upgrade() {
                open_settings_window(&s, &store);
            }
        });
    }

    // --- keep resident: Alt+F4 hides instead of quitting ---
    // 注意：这里必须同步 visible 标志，否则按热键时仍以为窗口可见，
    // 会去执行 hide()，表现为「热键没反应」。
    {
        let visible = app.visible.clone();
        ui.window().on_close_requested(move || {
            *visible.lock().unwrap() = false;
            slint::CloseRequestResponse::HideWindow
        });
    }

    // --- global hotkey manager (shared so settings can re-register at runtime) ---
    let hotkey_mgr: Arc<Mutex<Option<global_hotkey::GlobalHotKeyManager>>> =
        Arc::new(Mutex::new(global_hotkey::GlobalHotKeyManager::new().ok()));
    let hotkey_registered: Arc<Mutex<Vec<global_hotkey::hotkey::HotKey>>> =
        Arc::new(Mutex::new(Vec::new()));
    let hotkey_actions: Arc<Mutex<HashMap<u32, HotAction>>> = Arc::new(Mutex::new(HashMap::new()));
    resync_hotkeys(&hotkey_mgr, &hotkey_registered, &hotkey_actions, &settings);
    {
        let a = app.clone();
        let actions = hotkey_actions.clone();
        let ids = app.ids.clone();
        std::thread::spawn(move || {
            let receiver = global_hotkey::GlobalHotKeyEvent::receiver();
            for event in receiver.iter() {
                if event.state() != global_hotkey::HotKeyState::Pressed {
                    continue;
                }
                let action = actions.lock().unwrap().get(&event.id()).copied();
                match action {
                    Some(HotAction::Toggle) => {
                        let a2 = a.clone();
                        let _ = slint::invoke_from_event_loop(move || a2.toggle());
                    }
                    Some(HotAction::Capture) => {
                        // 抓取选区：先收起面板，才有余地给原窗口发 Ctrl+C。
                        let a2 = a.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            a2.hide();
                            grab_selection(a2);
                        });
                    }
                    Some(HotAction::Slot(n)) => {
                        // 槽位热键贴的是「当前列表里的第 n 条」，不是历史第 n 条：
                        // 这样搜索后按槽位才和 Ditto 的 Paste Position 对得上。
                        if let Some(id) = ids.lock().unwrap().get(n).copied() {
                            let a2 = a.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                paste_ids(&a2, &[id], None)
                            });
                        }
                    }
                    None => {}
                }
            }
        });
    }

    // --- settings window callbacks ---
    {
        let a = app.clone();
        let sw_weak = settings_win_weak.clone();
        let mgr = hotkey_mgr.clone();
        let reg = hotkey_registered.clone();
        let actions = hotkey_actions.clone();
        settings_win.on_applied(move || {
            let Some(sw) = sw_weak.upgrade() else { return };
            let paused = a.settings().capture_paused;
            let cfg = collect_config(&sw, paused);
            let startup = cfg.conf.launch_at_startup;
            let old_profile = Config::load().conf;
            cfg.save();
            let s = cfg.active();
            *a.settings.lock().unwrap() = s.clone();
            a.store.set_policy(policy_of(&s));
            // 标签名单可能刚被增删：先落盘当前标签，再刷新列表；当前标签若已不在
            // 名单里就退回默认标签，避免面板停在一份「孤儿」历史上。
            let names = s.tab_names();
            let cur = a.store.tab();
            *a.tabs.lock().unwrap() = names.clone();
            if !names.iter().any(|t| *t == cur) {
                a.store.use_tab("");
                write_active_tab(a.store.dir(), "");
            }
            set_startup(startup);
            resync_hotkeys(&mgr, &reg, &actions, &s);
            a.seq.lock().unwrap().clear();
            a.pending_delete.lock().unwrap().clear();
            a.marked.lock().unwrap().clear();
            a.refresh();
            fill_readonly(&sw, &a.store);
            if old_profile.portable != s.portable || old_profile.profile != s.profile {
                sw.set_stats_text(
                    format!(
                        "数据目录要重启才切换：{}（重启后生效）",
                        a.store.dir().to_string_lossy()
                    )
                    .as_str()
                    .into(),
                );
            }
        });
    }
    // --- 设置搜索：命中结果由 Rust 算（.slint 没有子串判断）---
    // last_cards 是 filter 与 page-changed 两个回调的共享状态：换页重算
    // 「本页有没有命中」时用的是最后一次搜索的卡片命中表。
    {
        let sw_weak = settings_win_weak.clone();
        let last_cards: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
        let last_cards2 = last_cards.clone();
        let sw_weak2 = sw_weak.clone();
        settings_win.on_filter_changed(move |q| {
            if let Some(sw) = sw_weak.upgrade() {
                apply_settings_filter(&sw, q.as_str(), &last_cards);
            }
        });
        settings_win.on_page_changed(move |_| {
            if let Some(sw) = sw_weak2.upgrade() {
                refresh_page_has_cards(&sw, &last_cards2);
            }
        });
    }
    // --- 主题点选：立即生效并落盘（只动 theme 字段，不带走没「应用」的改动）---
    {
        let a = app.clone();
        let sw_weak = settings_win_weak.clone();
        let ui_weak = ui.as_weak();
        let ed_weak = editor.as_weak();
        settings_win.on_theme_picked(move |idx| {
            let id = (idx.max(0) as usize).min(THEMES.len() - 1);
            let mut cfg = Config::load();
            cfg.conf.theme = THEMES[id].name.to_string();
            cfg.save();
            *a.settings.lock().unwrap() = cfg.active();
            if let (Some(w), Some(sww), Some(ed)) =
                (ui_weak.upgrade(), sw_weak.upgrade(), ed_weak.upgrade())
            {
                apply_theme_all(&w, &sww, &ed, id);
            }
        });
    }
    {
        let sw_weak = settings_win_weak.clone();
        settings_win.on_close_settings(move || {
            if let Some(s) = sw_weak.upgrade() {
                let _ = s.hide();
            }
        });
    }
    {
        let a = app.clone();
        settings_win.on_clear_unpinned(move || a.clear_unpinned());
    }
    {
        let store = app.store.clone();
        settings_win.on_open_data_dir(move || open_in_explorer(store.dir().to_path_buf()));
    }
    {
        let a = app.clone();
        settings_win.on_backup_now(move || {
            a.store.backup();
            a.store.save();
            if let Some(w) = a.ui.upgrade() {
                let _ = w;
            }
            a.refresh();
        });
    }
    {
        let a = app.clone();
        settings_win.on_export_history(move || {
            let path = a.store.dir().join("history-export.json");
            if std::fs::write(&path, a.store.export_json()).is_ok() {
                open_in_explorer(path.parent().unwrap_or(Path::new(".")).to_path_buf());
            }
        });
    }
    {
        let a = app.clone();
        settings_win.on_import_history(move || {
            let path = a.store.dir().join("import.json");
            if let Ok(json) = std::fs::read_to_string(&path) {
                if a.store.import_json(&json) > 0 {
                    let _ = std::fs::remove_file(&path);
                    a.store.save();
                    a.refresh();
                }
            }
        });
    }
    {
        let a = app.clone();
        settings_win.on_prune_expired(move || {
            a.store.prune_expired();
            a.store.save();
            THUMBS.with(|c| c.borrow_mut().clear_all());
            a.refresh();
        });
    }

    // --- system tray ---
    //
    // 用 Slint 1.18 内建的 SystemTrayIcon 元素，而不是 tray-icon crate：
    //  - crate 版的 TrayIcon 必须在 win32 事件循环线程上使用，而 slint 的
    //    winit 后端已经把消息泵占住了，两套循环会互相抢消息；
    //  - 内建实现直接调 Shell_NotifyIconW，菜单/点击事件回到 slint 事件循环，
    //    与主窗口共用一套线程模型，不需要 invoke_from_event_loop 跨线程投递。
    //
    // `tray` 必须活到 main 结束：组件被 drop 时托盘图标会从系统栏消失。
    let tray = TrayIcon::new().unwrap();
    // 构造后立刻补版本号：tooltip 绑定在 app-version 上，属性一变，
    // Slint 的 tooltip_tracker 就会走 Shell_NotifyIconW(NIM_MODIFY) 更新气泡。
    tray.set_app_version(version.clone());
    TRAY.with(|t| *t.borrow_mut() = Some(tray.as_weak()));
    {
        {
            let a = app.clone();
            tray.on_show_main(move || a.show());
        }
        {
            let sw = settings_win_weak.clone();
            let store = app.store.clone();
            tray.on_open_settings(move || {
                if let Some(s) = sw.upgrade() {
                    open_settings_window(&s, &store);
                }
            });
        }
        {
            let a = app.clone();
            tray.on_clear_history(move || a.clear_unpinned());
        }
        {
            let store = app.store.clone();
            tray.on_open_data_dir(move || open_in_explorer(store.dir().to_path_buf()));
        }
        {
            let a = app.clone();
            tray.on_backup_now(move || {
                a.store.backup();
                a.store.save();
            });
        }
        {
            let a = app.clone();
            tray.on_toggle_pause(move || {
                let mut cfg = Config::load();
                cfg.conf.capture_paused = !cfg.conf.capture_paused;
                cfg.save();
                *a.settings.lock().unwrap() = cfg.active();
                a.refresh();
            });
        }
        {
            let a = app.clone();
            tray.on_new_clip(move || {
                if a.settings().new_clip {
                    a.editor.open(EditorPurpose::New, "新建文本片段", "");
                }
            });
        }
        {
            let a = app.clone();
            tray.on_paste_recent(move |idx| {
                let id = a.store.entries().into_iter().nth(idx.max(0) as usize).map(|e| e.id);
                if let Some(id) = id {
                    paste_ids(&a, &[id], None);
                }
            });
        }
        {
            let store = app.store.clone();
            tray.on_quit_app(move || {
                store.save();
                let _ = slint::quit_event_loop();
            });
        }

        let _ = tray.show();
        refresh_tray(&settings, &app.store);
    }
    // `tray` 保持存活直到 main 结束，托盘图标才会一直在系统栏。
    let _tray_guard = tray;

    // --- clipboard monitor (background) ---
    {
        let a = app.clone();
        std::thread::spawn(move || {
            let mut cb = match arboard::Clipboard::new() {
                Ok(c) => c,
                Err(_) => return,
            };
            let mut last_text = String::new();
            let mut last_files: Vec<String> = Vec::new();
            let mut last_img: u64 = 0;
            let mut last_accept: Option<Instant> = None;
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let s = a.settings.lock().unwrap().clone();
                if s.capture_paused {
                    continue;
                }
                let fg = win32::foreground_info();
                if !s.app_allowed(&fg.process, &fg.title) {
                    continue;
                }
                let source = fg
                    .process
                    .strip_suffix(".exe")
                    .unwrap_or(&fg.process)
                    .to_string();
                let debounced = last_accept
                    .map(|t| {
                        s.debounce_ms > 0 && t.elapsed() < Duration::from_millis(s.debounce_ms as u64)
                    })
                    .unwrap_or(false);
                let dir = a.store.dir().to_path_buf();

                // 被标记为私有的剪贴板（Chrome/Edge/1Password 复制口令时挂的
                // `Clipboard Viewer Ignore`）：整轮跳过，不记录。Ditto 和 CopyQ 都这么做。
                if s.skip_excluded_formats && win32::clipboard_marked_private() {
                    continue;
                }

                // Text channel takes priority; only fall back to files/image when no text.
                let text = cb.get_text().ok().filter(|t| !t.is_empty());
                let mut accept = false;
                if let Some(t) = text {
                    if t != last_text {
                        last_text = t.clone();
                        last_files.clear();
                        if !debounced && s.within_size_cap(&t) && !s.content_ignored(&t) {
                            // 自动命令（CopyQ 的 Commands）：命中正则且勾了「自动」就跑。
                            let autos: Vec<&ClipCommand> = s.auto_commands(&t);
                            let remove = autos.iter().any(|c| c.remove);
                            // add() 返回 None 是「重复内容被挪到最前」——顺序照样变了，
                            // 所以这里仍然要刷新。有命令要 Remove 时条目不进历史。
                            if remove {
                                accept = false;
                            } else {
                                let _ = a.store.add(t.clone(), &source);
                                accept = true;
                            }
                            last_accept = Some(Instant::now());
                            run_on_copy(&s.on_copy_command, &t, &dir);
                            for (slot, c) in autos.iter().enumerate() {
                                run_clip_command(c, slot, &t, &dir);
                            }
                        }
                    }
                } else if s.store_files {
                    if let Some(files) = win32::clipboard_files() {
                        let joined = files.join("\n");
                        if files != last_files && !debounced {
                            last_files = files.clone();
                            accept = a.store.add_files(files, &source).is_some();
                            last_accept = Some(Instant::now());
                            run_on_copy(&s.on_copy_command, &joined, &dir);
                        }
                    } else if s.store_images && !debounced {
                        if grab_image(&mut cb, &a.store, &s, &source, &mut last_img) {
                            accept = true;
                            last_accept = Some(Instant::now());
                        }
                    }
                } else if s.store_images && !debounced {
                    if grab_image(&mut cb, &a.store, &s, &source, &mut last_img) {
                        accept = true;
                        last_accept = Some(Instant::now());
                    }
                }

                if accept {
                    a.store.save();
                    let a2 = a.clone();
                    let _ = slint::invoke_from_event_loop(move || a2.refresh());
                }
            }
        });
    }

    // --- 命令行控制信箱轮询（CopyQ 的 command line）---
    //
    // 客户端进程（`snip.exe show` 等）只往 ctl.txt 写一行，这里把它读走、删掉，
    // 再投递回 UI 线程执行——run_ctl 会碰窗口，必须在事件循环线程上跑。
    // 没开「命令行控制」时 take_ctl 直接返回 None，等于这条线程在空转睡眠。
    {
        let a = app.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(200));
            if !a.settings().cli_control {
                continue;
            }
            if let Some(verb) = a.take_ctl() {
                let a2 = a.clone();
                let _ = slint::invoke_from_event_loop(move || a2.run_ctl(&verb));
            }
        });
    }

    // --- 单实例交接的接收端 ---
    //
    // 新版本实例启动时会置位退出事件（single.rs 的协议），这条守护线程等到
    // 它就存盘、退事件循环——与托盘「退出 snip」同一条优雅退场路径，托盘
    // 图标随进程结束由系统收走。store.save() 在轮询线程里本来就在跑，这里
    // 的调用线程是安全的。
    {
        let store = store.clone();
        single::spawn_exit_watcher(move || {
            store.save();
            let _ = slint::quit_event_loop();
        });
    }

    // Start hidden (resident in tray), run the event loop.
    let _ = slint::run_event_loop();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str) -> Entry {
        Entry {
            id: 1,
            text: text.to_string(),
            pinned: false,
            ts: 0,
            is_image: false,
            image_path: None,
            source: String::new(),
            is_file: false,
            tags: Vec::new(),
            paste_count: 0,
            note: String::new(),
        }
    }

    /// 短的多行内容：一行装得下就整条显示完，不再因为「源文本有好几行」挂省略号。
    #[test]
    fn short_multiline_label_fills_the_row_instead_of_eliding() {
        assert_eq!(make_label(&entry("one\nline"), 1, 480, false, false, false, 0), "one ⏎ line");
        assert_eq!(make_label(&entry("one"), 1, 480, false, false, false, 0), "one");
    }

    /// 省略号只在「按这一格容量真的放不下」时出现，而且长度远小于原来的 200 字死上限。
    #[test]
    fn long_text_is_truncated_by_row_capacity() {
        let long = entry(&"x".repeat(300));
        let l = make_label(&long, 1, 480, false, false, false, 0);
        assert!(l.ends_with('…'));
        assert!(l.chars().count() < 120, "容量截断不该留到 {} 字", l.chars().count());
        assert!(!l.contains('⏎'));
    }

    /// 中文按整角宽算：同样 1 行 2 视觉行，480px 面板装不下 60 个汉字。
    #[test]
    fn wide_chars_cost_more_room() {
        let zh = entry(&"汉".repeat(60));
        let l = make_label(&zh, 1, 480, false, false, false, 0);
        assert!(l.ends_with('…'));
        assert!(l.chars().count() <= 55, "汉字每行约 26 字，两行封顶");
    }

    #[test]
    fn multi_line_label_keeps_the_first_n_rows() {
        let e = entry("a\nb\nc\nd");
        assert_eq!(make_label(&e, 3, 480, false, false, false, 0), "a ⏎ b ⏎ c ⏎ d");
        // 面板拉窄到 120px：容量只剩几十像素，第 2 行就放不下要标出来。
        assert_eq!(make_label(&e, 1, 120, true, false, false, 0).chars().last(), Some('…'));
    }

    /// 行尾那一列（rail）吃的是**宽度**，不再是高度：`clip_lines` 说几行就几行。
    /// 这一条替掉了旧的「meta 占一行可视高度」——那件事正是行高钉死 56px 的来处。
    #[test]
    fn rail_costs_width_not_height() {
        assert_eq!(label_box(1, 480, false, false, false, 0).1, 1);
        assert_eq!(label_box(4, 480, true, false, false, 0).1, 4);
        // 关掉列 = 内容拿回那 104px；图片行还要再让出 40px 缩略图。
        let plain = label_box(1, 480, false, false, false, 0).0;
        assert_eq!(label_box(1, 480, true, false, false, 0).0, plain - 104.0);
        assert_eq!(label_box(1, 480, false, true, false, 0).0, plain - 40.0);
        // 多选态还要再让出勾选框那一格：不给它，长行会在勾选态里折第二行、
        // 压到下一行上面（multi_on.png 实拍）。
        assert_eq!(label_box(1, 480, false, false, true, 0).0, plain - ROW_CHECK_W);
    }

    /// 行高只有一份公式（Rust 的 `row_height_px`），`.slint` 那边吃灌进来的值；
    /// 行尾列宽在 Rust（`ROW_RAIL_W`）和 `.slint`（`RowLayout.rail-w`）各写了一次，
    /// 这里把两边比回同一个数。以前只靠注释约束，注释会漂移。
    ///
    /// 锚点是拼出来的：字面量写在本文件里会让 `include_str!` 的门命中自己
    /// （单边改 `.slint` 那份照样绿——control 真跑出来过，见 APPEARANCE.md）。
    #[test]
    fn row_height_and_label_box_agree_with_slint() {
        let src = include_str!("main.rs");
        let anchor = ["property <float> rail-", "w:"].concat();
        let at = src
            .find(anchor.as_str())
            .unwrap_or_else(|| panic!("界面里找不到 {anchor}：行尾列那格改名了，这条门要同步改"));
        let declared = src[at + anchor.len()..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect::<String>()
            .parse::<f32>()
            .unwrap_or_else(|e| panic!("行尾列宽读不出数字：{e}"));
        assert!(
            (declared - ROW_RAIL_W).abs() < 0.01,
            "行尾列宽成了两个数：.slint 里 {declared}，Rust 的 ROW_RAIL_W 里 {ROW_RAIL_W}"
        );

        // 勾选框那一格：.slint 里「方框宽 + 布局间距」必须等于 Rust 的 ROW_CHECK_W。
        // 少算这一格，多选态里的长行会以为自己还有全宽，折成两行压到下一行上——
        // 这个错是 0.1.11 的实拍（multi_on.png）量出来的，注释拦不住。
        let check = ["root.", "multi-mode : Rectangle {"].concat();
        let cat = src
            .find(check.as_str())
            .unwrap_or_else(|| panic!("界面里找不到 {check}：勾选框那一格改名了，这条门要同步改"));
        let digits = |s: &str| -> f32 {
            s.trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
                .parse::<f32>()
                .unwrap_or_else(|e| panic!("宽度数字读不出来：{e}"))
        };
        let box_w = src[cat..]
            .split_once("width: ")
            .map(|(_, r)| digits(r))
            .unwrap_or(0.0);
        let spacing = src[..cat]
            .rsplit_once("spacing: ")
            .map(|(_, r)| digits(r))
            .unwrap_or(0.0);
        let declared_check = box_w + spacing;
        assert!(
            box_w > 0.0 && spacing > 0.0,
            "勾选框那一格的 width / 行内 spacing 没读到数字（{box_w} + {spacing}）"
        );
        assert!(
            (declared_check - ROW_CHECK_W).abs() < 0.01,
            "勾选框占位成了两个数：.slint 里 方框+间距 = {declared_check}，Rust 的 ROW_CHECK_W 里 {ROW_CHECK_W}"
        );

        assert_eq!(row_height_px(1, false, false), 26.0);
        assert_eq!(row_height_px(1, true, false), 30.0);
        assert_eq!(row_height_px(3, true, false), 66.0);
        // 图片行：缩略图 40px + 上下各 2px，撑到 44px 为止。
        assert_eq!(row_height_px(1, false, true), 44.0);
        assert_eq!(row_height_px(2, false, true), 46.0);
        // 单行比旧形态（56px）省出来的高度，一屏要多看得到 4 条以上。
        let old = 56.0f32;
        let rows_old = (LIST_VIEWPORT_H / old).floor();
        let rows_new = (LIST_VIEWPORT_H / row_height_px(1, false, false)).floor();
        assert!(
            rows_new - rows_old > 4.0,
            "紧凑行没省出屏幕：{rows_old} → {rows_new}"
        );
        // 一屏几条：视口 282px 是像素量出来的，不是 360 减两个常式的余数。
        assert_eq!(rows_new, 10.0, "单行一屏整槽 {rows_new} 条");
        assert_eq!((LIST_VIEWPORT_H / row_height_px(1, true, false)).floor(), 9.0);
        assert_eq!((LIST_VIEWPORT_H / row_height_px(1, false, true)).floor(), 6.0);
        assert_eq!((LIST_VIEWPORT_H / row_height_px(3, true, false)).floor(), 4.0);
    }

    /// 行尾那几面小旗子（📌 置顶 / ➕ 进序列 / ✔ 已粘贴）：Rust 扣掉的宽度要和界面画出来
    /// 的宽度是同一个数，而且「进序列」那颗必须是**画得出来**的字形。
    /// 三条依据全来自 `marks_on` 那一档的实拍（见 docs/APPEARANCE.md）：
    ///  - U+271A 在这套字体回退里一个字都不画（不是豆腐块，是零宽空白），
    ///    换成 U+2795 才量出 10px 墨；
    ///  - 一面 / 两面 / 三面旗分别占 22 / 37 / 54px，而 `label_box` 以前不分情况一律
    ///    扣 24px：两面旗以上的行会被旗子硬切，没有旗的 8/9 行白丢一截内容；
    ///  - 行正文实测 1em = 12px（10 个中文宽 120px），以前按 16px 估字宽，
    ///    省略号早出现三分之一行。
    #[test]
    fn row_tail_flags_cost_width_and_render() {
        let src = include_str!("main.rs");
        let digits = |s: &str, key: &str| -> f32 {
            s.split_once(key)
                .map(|(_, r)| {
                    r.trim_start()
                        .chars()
                        .take_while(|c| c.is_ascii_digit() || *c == '.')
                        .collect::<String>()
                })
                .and_then(|n| n.parse::<f32>().ok())
                .unwrap_or_else(|| panic!("{key} 后面读不出数字"))
        };
        // 「进序列」那颗旗子的字形：锚点分段拼出来，免得这条门命中自己的字面量。
        let guard = ["item.in-sequence ?", " \" ", "\u{2795}"].concat();
        let hits = src.matches(guard.as_str()).count();
        assert_eq!(
            hits, 1,
            "「进序列」的 ➕ 出现 {hits} 处（应为 1）：换回 U+271A 了？那个字形实拍画不出来"
        );
        // 行正文的字号：界面写的那个数必须等于 Rust 算字宽吃的 `ROW_LABEL_EM`。
        let lab = ["text: item.", "label;"].concat();
        let at = src
            .find(lab.as_str())
            .unwrap_or_else(|| panic!("界面里找不到 {lab}：行正文改名了，这条门要同步改"));
        let em = digits(&src[at..], "font-size: ");
        assert!(
            (em - ROW_LABEL_EM).abs() < 0.01,
            "行正文字号成了两个数：界面里 {em}，Rust 的 ROW_LABEL_EM 里 {ROW_LABEL_EM}"
        );
        // 单行档不许折行：容量估算只要差一颗字，第二行就压在下一行的槽位上（窄面板实拍）。
        // 这条只钉「开关在不在、挂在哪颗 Text 上」，效果由 measure_shots 的行距一致性钉。
        let wrap = ["wrap: root.lines <= 1 ? TextWrap.", "no-wrap"].concat();
        let wrap_at = src[at..]
            .find(wrap.as_str())
            .unwrap_or_else(|| panic!("界面里找不到 {wrap}：行正文又回到无条件 word-wrap，窄面板会折行压到下一行"));
        // 它必须挂在行正文这颗 Text 上，不是后面那列元数据的：按先后顺序认，不写死字符数
        // （中间隔着几行注释是常事，数字一钉就假红）。
        let meta_at = src[at..]
            .find(["text: item.", "meta;"].concat().as_str())
            .expect("找不到行尾元数据那格的 text: item.meta");
        assert!(
            wrap_at < meta_at,
            "wrap 开关挂在行尾元数据那颗 Text 上（{wrap_at} ≥ {meta_at}），行正文还是无条件折行"
        );
        // 旗子的字号：每颗扣的宽度要盖得住它，又不能让太多。
        let mblock = ["if item.pinned || item.in-", "sequence || item.pasted"].concat();
        let mat = src
            .find(mblock.as_str())
            .unwrap_or_else(|| panic!("界面里找不到 {mblock}：旗子那格的判断条件改了，这条门要同步改"));
        let mark_em = digits(&src[mat..], "font-size: ");
        assert!(
            ROW_MARK_W >= mark_em + 2.0,
            "旗子 {mark_em}px 宽，每颗只扣 {ROW_MARK_W}：两面以上的行会被旗子硬切"
        );
        assert!(
            ROW_MARK_W <= mark_em + 5.0,
            "旗子 {mark_em}px 宽，每颗却扣 {ROW_MARK_W}：内容列白丢一截"
        );
        // 实拍宽度：0/1/2/3 面旗各占多少（含布局那 9px 间距）。宁可多扣 2px，不可少扣。
        let measured = [0.0f32, 22.0, 37.0, 54.0];
        for n in 0..4usize {
            let w = marks_w(n);
            assert!(
                w >= measured[n],
                "{n} 面旗实拍占 {}px，Rust 只扣 {w}：这一行的尾巴会被旗子切掉",
                measured[n]
            );
            assert!(
                w - measured[n] <= 2.0,
                "{n} 面旗实拍占 {}px，Rust 却扣 {w}：多让的部分是白丢的内容",
                measured[n]
            );
        }
        assert_eq!(
            label_box(1, 480, false, false, false, 0).0,
            456.0,
            "没有旗子的行还在白扣旧的那 24px"
        );
        // 旗子的落墨色必须跟着主题的深浅走。暖沙的 dim 是 (125,116,97)，压在序列行的
        // 米绿底 (215,229,187) 上，10px 字形画出来最浓那颗只有 2.69 对比
        // （marks_light 那一档实拍，见 docs/APPEARANCE.md），人眼看就是「这一行没旗子」。
        // 这条只钉「界面里写的是哪个表达式」，效果由 measure_shots 的
        // FLAG_CONTRAST_MIN 在 marks_on / marks_light 两档上逐颗字形量。
        let col_at = mat + src[mat..]
            .find("color: ")
            .expect("旗子那一格没有 color: 了？");
        let col_expr = &src[col_at..col_at + src[col_at..].find(';').unwrap()];
        let want = ["Theme.dark ? Theme.", "dim : Theme.text"].concat();
        assert!(
            col_expr.contains(want.as_str()),
            "旗子的颜色写成了 {col_expr}：浅色主题得换成 Theme.text，\
             沿用 dim 在米底上实测只有 2.69 对比"
        );
    }

    /// 扣宽度这件事要真的走到 `render`：同一颗长条目，旗子越多、行里显示的字越少。
    #[test]
    fn more_flags_mean_a_shorter_label() {
        let dir = std::env::temp_dir().join(format!("snip-flags-w-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(dir.clone(), Policy::default());
        store.add("x".repeat(300), "test");
        let id = store.entries()[0].id;
        let mut s = Settings::default();
        s.show_paste_mark = true;
        let len = |seq: &[u64]| {
            render(&store, "", 0, &s, seq, "", &[], false).0[0]
                .label
                .as_str()
                .chars()
                .count()
        };
        let zero = len(&[]);
        store.mark_pasted(id); // → ✔
        let one = len(&[]);
        store.toggle_pin(id); // → 📌 ✔
        let two = len(&[]);
        let three = len(&[id]); // → 📌 ✔ ➕
        assert!(
            zero > one && one > two && two > three,
            "旗子没扣宽度：{zero} → {one} → {two} → {three}"
        );
        // 每颗 15px、一颗 `x` 6.6px → 三面旗该少 6~12 个字。少太多说明扣重了。
        let drop = zero - three;
        assert!((6..=12).contains(&drop), "三面旗扣掉了 {drop} 个字，和 45px 对不上");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 省略号自己也要占一格：贪心填把格子填到刚好满、再往上挂一颗「…」，整条就比
    /// 格子宽一个字。宽面板看不出来，窄面板的单行档会被 Slint 折成两行压到下一行
    /// 身上（narrow.png / skinny.png 实拍：行距从 26px 变成 14/19/32px）。
    /// 这条门把「排一遍不许多占一个视觉行」钉成不变式，不分面板宽、不分几行、不分几面旗。
    #[test]
    fn elided_labels_fit_their_box() {
        let dir = std::env::temp_dir().join(format!("snip-fit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(dir.clone(), Policy::default());
        for t in [
            "https://example.com/a-much-longer-path-that-keeps-going-and-going-2026-10-25-final.zip",
            "项目周报：这一行故意写满中文，用来量 26px 行高里的容量上限，多写一点才看得出省略号让没让位",
            "第一行短\n第二行很长很长很长很长很长很长很长很长很长很长很长很长很长很长",
            "刚刚复制的一行短文本",
            "emoji 混在中文里也按 1em 估 🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉",
        ] {
            store.add(t.to_string(), "test");
        }
        let entries = store.entries();
        let mut cut = 0;
        for e in &entries {
            for &w in &[200u32, 240, 316, 480, 800] {
                for &lines in &[1u32, 2, 3] {
                    for marks in 0..4usize {
                        let (line_px, max_rows) = label_box(lines, w, false, false, false, marks);
                        let label = make_label(e, lines, w, false, false, false, marks);
                        let (rows, _) = laid_out(&label, line_px);
                        assert!(
                            rows <= max_rows,
                            "「{}」在宽 {w}／{lines} 行／{marks} 旗：排出来要占 {rows} 个视觉行，\
                             槽位只有 {max_rows} 行——多出来的那一行会压在下一行身上（末尾 {label}）",
                            e.text.chars().take(12).collect::<String>()
                        );
                        if label.ends_with('…') {
                            cut += 1;
                        }
                    }
                }
            }
        }
        assert!(cut > 0, "一组都没截断，这条门是空跑的");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 面板尺寸只有一个写入点：`apply_window_flags` 里那一次改尺寸。
    /// 钉两条：界面上不许再出现通栏尺寸的字面量绑定（Slint 里被绑定过的属性不吃外部
    /// 写入，「面板宽度」这项设置只会改到窗口外壳），也不许有第二处改尺寸的地方。
    /// 0.1.12 补 narrow 出图档时实拍到的：面板调窄到底栏整条一个字都没画出来。
    #[test]
    fn panel_size_has_one_source() {
        let src = include_str!("main.rs");
        for lit in [
            ["\n        width: 480", "px;"].concat(),
            ["\n        height: 360", "px;"].concat(),
        ] {
            assert!(
                !src.contains(lit.as_str()),
                "界面上又写了通栏尺寸的字面量绑定「{lit}」：那种绑定不吃外部写入，面板尺寸设置只改得到窗口外壳"
            );
        }
        let setter = ["set_size(slint::Logical", "Size::new"].concat();
        let n = src.matches(setter.as_str()).count();
        assert_eq!(n, 1, "改窗口尺寸的地方有 {n} 处，应是 apply_window_flags 里那 1 处");
    }

    /// 底栏那句读数：默认设置（行尾列关着）也必须说话，筛选态要说清「剩几条 / 共几条」。
    /// `text_only` 出图档量的就是这一句的字形换了没有；像素那边只能看出「不一样」，
    /// 具体是哪一个数变了靠这条门钉。
    #[test]
    fn footer_readout_survives_the_rail_switch() {
        let s = Settings::default();
        assert!(!s.show_meta, "本机默认关着行尾列——底栏读数以前正是被这颗开关一起关掉的");
        assert_eq!(status_line(&s, 9, 9, 0, 0, false, 0, 0), "9 条");
        assert_eq!(status_line(&s, 7, 9, 1, 0, false, 0, 0), "7 / 9 条 · 筛选：文本");
        assert_eq!(status_line(&s, 1, 9, 3, 0, false, 0, 0), "1 / 9 条 · 筛选：文件");
        assert_eq!(status_line(&s, 0, 9, 2, 0, false, 0, 0), "0 / 9 条 · 筛选：图片");
        let mut seq = Settings::default();
        seq.paste_sequence = true;
        assert_eq!(
            status_line(&seq, 9, 9, 0, 2, true, 3, 1),
            "9 条 · 序列 2 条（Enter 一次贴完） · 多选已勾 3 条 · 再按一次 Delete 确认删除 1 条"
        );
    }

    /// 底栏读数的可见性不许再跟「行尾显示时间与字数」那颗开关绑：钉源码。
    /// 那颗开关说的是列表行尾那一列，0.1.12 之前它顺手把整句读数也关了，
    /// 于是默认装机的底栏只剩右侧按键提示（chips_on.png：左簇起 x=317）。
    #[test]
    fn footer_visibility_is_not_the_rail_switch() {
        let src = include_str!("main.rs");
        let banned = ["set_show_status(s.", "show_meta)"].concat();
        assert!(
            !src.contains(banned.as_str()),
            "底栏可见性又被绑回行尾列开关了（{banned}）：那颗开关只管列表行尾那一列"
        );
        let n = src.matches(["set_show_status(", "true)"].concat().as_str()).count();
        assert_eq!(n, 1, "底栏可见性写了 {n} 处，应只有 apply_window_flags 里常驻那 1 处");
        // needle 拆两段拼：不然这条门自己的源码就算进 matches 的数了。
        let writes = ["w.set_status", "_line("].concat();
        assert_eq!(
            src.matches(writes.as_str()).count(),
            1,
            "底栏那句读数被写了两遍，两处会各自漂移"
        );
    }

    /// chips 每开一行把列表视口压矮 24px。
    /// 24px 这个数从 `.slint` 里读回来（chip 高 22 + padding-top 2），两份来源钉死；
    /// 视口 282 / 234 是 chips_on.png 与 default.png 实拍量出来的导航区下线位置
    /// （y=51 / y=99）推出来的。docs 里「一屏 10 条」那句只在不筛 chips 时成立。
    #[test]
    fn chip_rows_shrink_the_viewport() {
        let src = include_str!("main.rs");
        let number_after = |key: &str, from: usize| -> f32 {
            let at = src[from..]
                .find(key)
                .unwrap_or_else(|| panic!("界面里找不到 {key}：chips 行改版了，这条门要同步改"))
                + from;
            src[at + key.len()..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
                .parse::<f32>()
                .unwrap_or_else(|e| panic!("{key} 后面读不出数字：{e}"))
        };
        let mut rows = 0u32;
        for (what, anchor) in [
            ("类型筛选", ["if root.show-", "filter : HorizontalLayout"].concat()),
            ("标签筛选", ["if root.show-tag-", "filter : HorizontalLayout"].concat()),
        ] {
            let at = src
                .find(anchor.as_str())
                .unwrap_or_else(|| panic!("界面里找不到 {anchor}：{what} chips 那行改名了，这条门要同步改"));
            let chip_h = number_after("height: ", at);
            let pad = number_after("padding-top: ", at);
            assert!(
                (chip_h + pad - CHIP_ROW_H).abs() < 0.01,
                "{what} chips 行高成了两个数：.slint 里 {chip_h}+{pad}，Rust 的 CHIP_ROW_H 里 {CHIP_ROW_H}"
            );
            rows += 1;
        }
        assert_eq!(rows, 2, "只认出 {rows} 行 chips：加行时要同步这里的算式");

        assert_eq!(list_viewport_h(0), 282.0, "不开 chips 时视口要和 default.png 量出来的同一个数");
        assert_eq!(list_viewport_h(2), 234.0, "两行 chips 全开时视口要和 chips_on.png 量出来的同一个数");
        // 一屏几条：chips 全开时每一档都比不开时少看得到（282→234 省不掉行数，只能少几行）。
        let both = list_viewport_h(2);
        assert_eq!((both / row_height_px(1, false, false)).floor(), 9.0, "chips 全开：单行一屏");
        assert_eq!((both / row_height_px(1, true, false)).floor(), 7.0, "chips 全开：带行尾列一屏");
        assert_eq!((both / row_height_px(1, false, true)).floor(), 5.0, "chips 全开：带缩略图一屏");
        assert_eq!((both / row_height_px(3, true, false)).floor(), 3.0, "chips 全开：三行一屏");
    }

    /// control：锚点必须只命中 `.slint` 那一行声明，不能被门自己的文案顶替。
    #[test]
    fn rail_width_anchor_does_not_match_itself() {
        let src = include_str!("main.rs");
        let anchor = ["property <float> rail-", "w:"].concat();
        let n = src.matches(anchor.as_str()).count();
        assert_eq!(n, 1, "行尾列宽的锚点在文件里出现 {n} 次，门会读到错的那行");
    }

    /// 把一段布局正文里「嵌套的子布局」整块挖掉，只留下这一层自己写的东西。
    /// 不挖的话，行内层 VerticalLayout 那句合法的 `alignment: center` 会被外层
    /// HorizontalLayout 的门误判成缺陷。注释也一并去掉：本文件里到处在解释这条规则。
    fn this_layer_only(block: &str) -> String {
        let b = block.as_bytes();
        let mut keep: Vec<u8> = Vec::new();
        let mut i = 0usize;
        while i < b.len() {
            if b[i..].starts_with(b"Layout {") {
                let mut depth = 1i32;
                i += "Layout {".len();
                while i < b.len() && depth > 0 {
                    match b[i] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                continue;
            }
            if b[i..].starts_with(b"//") {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            keep.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&keep).into_owned()
    }

    /// 找到 `{` 之后与它配对的那个 `}`，返回中间那段（不含大括号）。
    fn brace_body(src: &str, open_at: usize) -> &str {
        let b = src.as_bytes();
        let mut i = open_at + 1;
        let mut depth = 1i32;
        while i < b.len() && depth > 0 {
            match b[i] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        &src[open_at + 1..(i - 1).min(src.len())]
    }

    /// Slint 的律：`HorizontalLayout` 只要写了 `alignment`（非默认 stretch），
    /// 布局就不再拉伸子项，里面的 `horizontal-stretch: 1` 撑杆当场失效。
    /// 0.1.11 的实拍里这个错同时出现在搜索行、列表行、多选栏、撤销条四处，
    /// 而 `cargo test` 那几十条门一条都看不见——所以把它降级成源码门。
    #[test]
    fn stretch_rods_survive_because_no_layout_alignment() {
        let src = include_str!("main.rs");
        let open = ["HorizontalLayout", " {"].concat();
        let mut checked = 0usize;
        let mut hits = Vec::new();
        for (at, _) in src.match_indices(open.as_str()) {
            let code = this_layer_only(brace_body(src, at + open.len() - 1));
            if !code.contains("horizontal-stretch") {
                continue;
            }
            checked += 1;
            for (n, _) in code.match_indices("alignment:") {
                if code[..n].chars().last() != Some('-') {
                    hits.push(format!(
                        "第 {} 字节处的 HorizontalLayout 写了 alignment，它那根撑杆会被布局忽略",
                        at
                    ));
                }
            }
        }
        assert!(
            checked >= 5,
            "只查到 {checked} 个带撑杆的 HorizontalLayout，门等于空跑（解析漂了）"
        );
        assert!(hits.is_empty(), "撑杆被 alignment 掐死：\n  {}", hits.join("\n  "));
    }

    /// 行尾那一列关掉时必须整格不声明，而不是留个 0 宽：布局里挂着子项，
    /// `spacing: 9px` 照样算，内容列白白少一格。更要命的是 Rust 的 `label_box`
    /// 本来就不减这 104px——两边各算一套，长行折成两行压到下一行上面，
    /// 「下标 × 行高」的滚动定位跟着错行（multi_on.png 实拍）。
    #[test]
    fn hidden_rail_gives_its_width_back() {
        let src = include_str!("main.rs");
        let cond = ["if root.", "has-rail : Rectangle {"].concat();
        let wired = ["has-", "rail: root.has-rail;"].concat();
        let pushed = ["set_has_", "rail(rail_shown(s))"].concat();
        assert_eq!(
            src.matches(cond.as_str()).count(),
            1,
            "行尾那一格的开关锚点命中了 {} 次（应为 1）",
            src.matches(cond.as_str()).count()
        );
        assert!(src.contains(cond.as_str()), "行尾那一格又变成无条件声明了：{cond}");
        assert!(
            src.contains(wired.as_str()),
            "AppWindow 的开关没接到 ClipList：{wired}——接不上时界面按一套、Rust 按另一套算容量"
        );
        assert!(
            src.contains(pushed.as_str()),
            "Rust 灌开关的那句不在了：{pushed}——它必须和 label_box 用同一个 rail_shown"
        );
        // 两边真的是同一个数：关列时内容拿回 104px，开列时让出 104px。
        assert_eq!(
            label_box(1, 480, true, false, false, 0).0 + ROW_RAIL_W,
            label_box(1, 480, false, false, false, 0).0
        );
    }

    /// Slint 的另一条律：**浮在条带上的 1px 分隔线必须写 y**。
    /// 不写 y 时它不贴在条带顶上，而是落在条带的竖直中间——0.1.11 实拍三处全中：
    /// 底栏的分隔线在 y=347（条带 334..359，正把「N 条 · 已复制」和版本号从中间划断）、
    /// 多选栏的在 y=317（条带 300..333，切在一排按钮的腰上）、
    /// 预览条的在 y=282（条带 230..333，切进预览正文第一行）。
    /// 只有导航区下面那根写了 `y: 5px`，它落在 y=51，位置就是设计要的那个。
    #[test]
    fn band_dividers_declare_their_y() {
        let src = include_str!("main.rs");
        let open = ["Rectangle", " {"].concat();
        let wide = ["width: parent.", "width;"].concat();
        let thin = ["height: ", "1px;"].concat();
        let mut checked = 0usize;
        let mut hits = Vec::new();
        for (at, _) in src.match_indices(open.as_str()) {
            let code = this_layer_only(brace_body(src, at + open.len() - 1));
            // 只认「这一层自己就是一根线」的那种 Rectangle：通栏 + 1px 高 + 没有嵌套子元素。
            // 条带本身（多选栏、预览条、底栏）也含这两个属性，但它的正文里挂着子 Rectangle，
            // 那一层该由它自己的子元素去判，不能在这里重复计。
            if !code.contains(wide.as_str()) || !code.contains(thin.as_str()) {
                continue;
            }
            if code.contains(open.as_str()) {
                continue;
            }
            checked += 1;
            if !code.contains(["y:", " "].concat().as_str()) {
                hits.push(format!(
                    "第 {} 字节处的 1px 分隔线没写 y，它会落在条带正中",
                    at
                ));
            }
        }
        assert!(
            checked >= 4,
            "只查到 {checked} 根通栏 1px 分隔线，门等于空跑（解析漂了）"
        );
        assert!(
            hits.is_empty(),
            "分隔线会飘到条带中间：\n  {}",
            hits.join("\n  ")
        );
    }

    #[test]
    fn image_label_is_untouched() {
        let mut e = entry("图片 800x600");
        e.is_image = true;
        assert_eq!(make_label(&e, 1, 480, false, false, false, 0), "图片 800x600");
    }

    #[test]
    fn human_age_boundaries() {
        assert_eq!(human_age_compact(100, 130), "刚刚");
        assert_eq!(human_age_compact(0, 120), "2分");
        assert_eq!(human_age_compact(0, 7200), "2小时");
        assert_eq!(human_age_compact(0, 172800), "2天");
        // 时钟回拨不能给出负数
        assert_eq!(human_age_compact(500, 100), "刚刚");
        // 行尾列只有 104px：最坏的一档也得装得下（7 个全角 ≈ 112px 就已经超了）
        assert!(human_age_compact(0, 86_400 * 30).chars().count() <= 5);
    }

    /// 来源被挪出行尾列之后，界面上只剩预览条头部这一处能看到它。
    /// 这一条门钉住那句话还在、空来源也得说成「未知来源」而不是画个空格。
    #[test]
    fn preview_header_is_the_only_home_for_source() {
        let mut e = entry("hello");
        e.source = "chrome".to_string();
        e.ts = 0;
        assert_eq!(
            preview_meta(&e, 7200),
            "来源 chrome · 2小时 · 5字",
            "预览头部那句话变了——同步改 rail_shown 的注释和 APPEARANCE.md"
        );
        e.source = String::new();
        assert_eq!(preview_meta(&e, 10), "来源 未知来源 · 刚刚 · 5字");
        // 字数按字符不按字节：中文条目报「3字」，不是 9。
        let zh = entry("剪贴板");
        assert_eq!(preview_meta(&zh, 0), "来源 未知来源 · 刚刚 · 3字");
    }

    /// 无头出图通道只许读自己的临时夹具，且不许顶掉本机常驻。
    /// 它跑完调 `std::process::exit(0)`，一旦排在 `single::acquire()` 之后，拍一次图
    /// 就把用户正在跑的 snip 交接掉——而它不走 `Window::show`，屏幕上什么都不闪，
    /// 现场极难归因。这条只能从源码次序钉死，运行期不留痕迹。
    ///
    /// needle 全部在运行期用 `format!` 拼：这个门自己就住在 `main.rs` 里，
    /// 写成字面量会被自己的代码抢先命中，测到的就不是 `main()` 了。
    #[test]
    fn snapshot_probe_stays_off_the_resident() {
        let src = include_str!("main.rs");
        let call = format!("{}();", "snapshot_mode");
        let acquire = format!("{}::{}()", "single", "acquire");
        let temp = format!("std::env::{}_dir()", "temp");
        let real_dir = format!("{}_dir(", "data");
        let guard = format!("{} != {}", "shown", "want_rows");

        let complaints = |src: &str| -> Vec<String> {
            let mut bad = Vec::new();
            let Some(main_at) = src.find(&format!("\nfn {}() {{", "main")) else {
                return vec!["找不到 fn main()，门没在测任何东西".to_string()];
            };
            let Some(def_at) = src.find(&format!("fn {}() {{", "snapshot_mode")) else {
                return vec!["找不到拍图通道的定义".to_string()];
            };
            // 夹具的落盘位置：定义到函数尾（下一个顶格 `}）之间。
            let end = def_at + src[def_at..].find("\n}\n").unwrap_or(src.len() - def_at);
            let body = &src[def_at..end];
            let tail = &src[main_at..];
            match (tail.find(&call), tail.find(&acquire)) {
                (None, _) => bad.push("main() 里没有调用拍图通道".to_string()),
                (_, None) => bad.push("main() 里没有单实例交接".to_string()),
                (Some(c), Some(a)) => {
                    if c > a {
                        bad.push("拍图通道排在交接之后：拍一次图就顶掉本机常驻".to_string());
                    }
                }
            }
            if !body.contains(&temp) {
                bad.push("夹具历史不写在临时目录里，会动真实 history.json".to_string());
            }
            if body.contains(&real_dir) {
                bad.push("拍图通道解析了真实数据目录".to_string());
            }
            if !body.contains(&guard) {
                bad.push("拍图通道不再核对夹具行数（本机设置能悄悄吞掉行）".to_string());
            }
            bad
        };

        let real = complaints(src);
        assert!(real.is_empty(), "拍图通道越界了：\n{}", real.join("\n"));

        // control：四个假状态各自都得让门红一次，否则上面那条绿是空跑。
        // ① 次序对调；② 夹具落回真实数据目录；③ main() 里不调用了；④ 删掉行数核对。
        let probe_end = {
            let d = src.find("fn snapshot_mode() {").unwrap();
            d + src[d..].find("\n}\n").unwrap()
        };
        let main_at = src.find("\nfn main() {").unwrap();
        let head = &src[..main_at];
        let swapped = {
            let t = src[main_at..].replacen(&call, "", 1);
            complaints(&format!("{}{}", head, t.replacen(&acquire, &format!("{acquire}\n    {call}"), 1)))
        };
        let on_real_dir = {
            let t = src[..probe_end].replace(&temp, &real_dir);
            complaints(&format!("{}{}", t, &src[probe_end..]))
        };
        let no_call = complaints(&format!("{}{}", head, src[main_at..].replacen(&call, "", 1)));
        let no_guard = complaints(&src.replace(&guard, "shown > 0"));
        for (name, bad) in [
            ("次序对调", swapped),
            ("夹具落回真实目录", on_real_dir),
            ("main() 里不再调用（等于拍不到图）", no_call),
            ("删掉行数核对", no_guard),
        ] {
            assert!(!bad.is_empty(), "control「{name}」没让门红——上面那条绿是空跑");
        }
    }

    /// 预览取的是**记忆里的光标行**，不是「下标变过一次」那个事件：
    /// 删掉一条后下标没变、条目换了人，只靠 `current-changed` 预览会停在被删的那条上。
    #[test]
    fn preview_follows_the_cursor_not_the_change_event() {
        assert_eq!(preview_target(&[7, 8, 9], 1), Some(8));
        // 还没选过 / 列表空了：不给 id，预览清空而不是冒充第 0 行。
        assert_eq!(preview_target(&[7, 8, 9], -1), None);
        assert_eq!(preview_target(&[], 0), None);
        // 删到只剩两条时光标可能还停在 5：越界同样清空。
        assert_eq!(preview_target(&[7, 8], 5), None);
    }

    /// 三份 docs 里的 `src/main.rs:行号` 锚点必须还指着它旁边说的那个符号。
    /// 本轮改码两次把整片锚点挪错位（另有 2 个锚点在改动之前就已经指错），
    /// 行号锚点没有门 = 写完即坏，读文档的人照着跳过去会看到无关的代码。
    ///
    /// 配对方式：**就近**——每个锚点拿它左右两侧那段文字里反引号括起来的标识符当候选，
    /// 要求候选里至少一个出现在目标行 ±3 行内。这样才拦得住「单个锚点指错」，
    /// 而不只是「整片漂移」——先前按行做「本行任一锚点命中即算过」的或判定，
    /// control 把一个锚点改成 `:100` 照样绿（同一行另一个好锚点把它的错盖掉了）。
    /// 两侧都没有英文标识符的锚点（`☑`、「选项…」这种）核不了，跳过并计数。
    /// 比较时把 `-` 和 `_` 当一个字符：Slint 侧写 kebab（`capture-paused`），文档写 snake。
    #[test]
    fn doc_line_anchors_still_point_at_their_symbols() {
        let flat = |s: &str| s.replace('-', "_");
        let lines: Vec<String> = include_str!("main.rs").lines().map(|l| flat(l)).collect();
        let docs = [
            ("APPEARANCE.md", include_str!("../docs/APPEARANCE.md")),
            ("DITTO-PARITY.md", include_str!("../docs/DITTO-PARITY.md")),
            ("COPYQ-PARITY.md", include_str!("../docs/COPYQ-PARITY.md")),
            ("CLIPBOARD-IMAGE.md", include_str!("../docs/CLIPBOARD-IMAGE.md")),
        ];
        let words = |seg: &str| -> Vec<String> {
            seg.split('`')
                .skip(1)
                .step_by(2)
                .flat_map(|s| s.split(|c: char| !c.is_alphanumeric() && c != '_'))
                .filter(|t| t.len() >= 5 && t.starts_with(|c: char| c.is_ascii_alphabetic()))
                .map(|t| flat(t))
                .collect()
        };
        let mut checked = 0usize;
        let mut unchecked = 0usize;
        let mut stale: Vec<String> = Vec::new();
        for (name, body) in docs {
            for line in body.lines() {
                // 每个锚点 = 一个 `main.rs:数字`（链接的文字部分），span_end 把它的
                // `](../src/main.rs#L数字)` 一起吞掉，这样左右两段文字才只属于这一个锚点。
                let hits: Vec<(usize, usize, usize)> = line
                    .match_indices("main.rs:")
                    .filter_map(|(at, _)| {
                        let head = &line[at + "main.rs:".len()..];
                        let digits: String = head.chars().take_while(|c| c.is_ascii_digit()).collect();
                        let n = digits.parse::<usize>().ok()?;
                        let num_end = at + "main.rs:".len() + digits.len();
                        let span_end = match line[num_end..].split_once(')') {
                            Some((pre, _)) if pre.starts_with("](") => num_end + pre.len() + 1,
                            _ => num_end,
                        };
                        Some((at, n, span_end))
                    })
                    .collect();
                for (k, (at, n, span_end)) in hits.iter().enumerate() {
                    let seg_left = if k == 0 {
                        &line[..*at]
                    } else {
                        &line[hits[k - 1].2..*at]
                    };
                    let seg_right = match hits.get(k + 1) {
                        Some((next_at, _, _)) => &line[*span_end..*next_at],
                        None => &line[*span_end..],
                    };
                    let mut candidates = words(seg_left);
                    candidates.extend(words(seg_right));
                    checked += 1;
                    assert!(
                        *n >= 1 && *n <= lines.len(),
                        "{name}:{n} 越界（main.rs 只有 {} 行）",
                        lines.len()
                    );
                    if candidates.is_empty() {
                        unchecked += 1;
                        continue;
                    }
                    let lo = (*n - 1).saturating_sub(3);
                    let window = lines[lo..(*n + 2).min(lines.len())].join("\n");
                    if !candidates.iter().any(|c| window.contains(c.as_str())) {
                        stale.push(format!(
                            "{name}:{n} 附近找不回它旁边说的 {}（本行：{}）",
                            candidates.join("/"),
                            line.trim()
                        ));
                    }
                }
            }
        }
        // 至少 35 个：docs 里带符号名的锚点有四十多处，掉到这个数以下说明锚点写法
        // 或 docs 结构变了，门已经核不到东西（本轮 control 真撞出来过一次「门在空跑」）。
        assert!(checked > 35, "只核对了 {checked} 个锚点，八成是锚点写法变了、门没在测东西");
        assert!(stale.is_empty(), "文档锚点漂了：\n{}", stale.join("\n"));
        println!(
            "锚点核对：{checked} 个，其中 {unchecked} 个两侧没有英文标识符（核不了）"
        );
    }

    /// 撤销条的自动作废只认「最新那份退路」：代号对不上就不动手，
    /// 否则上一次删除挂着的延时会把刚顶上来的新浮条提前收掉。
    #[test]
    fn undo_expiry_only_fires_for_the_newest_snapshot() {
        assert!(undo_expiry_live(3, 3));
        assert!(!undo_expiry_live(3, 4), "新快照顶上来后，旧延时不该动手");
        assert!(!undo_expiry_live(4, 3), "代号倒退同样要挡住");
        // 时限要「读得完又不用一直等」：跑出这个区间就是两头都不成立。
        assert!(
            (4000..=15000).contains(&UNDO_TTL_MS),
            "撤销条停留时限跑偏：{UNDO_TTL_MS}ms"
        );
    }

    #[test]
    fn matchers_follow_the_two_search_switches() {
        let mut s = Settings::default();
        let text = "Hello World";
        assert!(Matcher::build("", &s).hits(text));
        assert!(Matcher::build("world", &s).hits(text));
        assert!(!Matcher::build("lorem", &s).hits(text));

        s.search_prefix = true;
        assert!(Matcher::build("hello", &s).hits(text));
        assert!(!Matcher::build("world", &s).hits(text));

        s.search_prefix = false;
        s.search_regex = true;
        assert!(Matcher::build("^hello", &s).hits(text));
        // 半个括号：非法正则退化成「按字面包含」。既不 panic，也不因为
        // 建不起正则就把整张列表判空——但字面串是什么就匹配什么，
        // 所以 "^hello(" 在 "Hello World" 里当然找不到。
        assert!(!Matcher::build("^hello(", &s).hits(text));
        assert!(Matcher::build("^hello(", &s).hits("say ^hello( now"));
    }

    #[test]
    fn type_filter_splits_text_image_and_file() {
        let text = entry("abc");
        let mut img = entry("图片");
        img.is_image = true;
        let mut file = entry("C:/a.txt");
        file.is_file = true;
        assert!(kind_matches(&text, 1) && !kind_matches(&img, 1) && !kind_matches(&file, 1));
        assert!(kind_matches(&img, 2));
        assert!(kind_matches(&file, 3));
        assert!(kind_matches(&text, 0) && kind_matches(&img, 0));
    }

    /// 置顶排在最前，组内仍是存储顺序（新→旧）；ids 必须跟着一起动，
    /// 否则右键菜单会作用到别的条目上。
    #[test]
    fn pinned_entries_sort_to_the_top() {
        let dir = std::env::temp_dir().join(format!("snip-render-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(dir.clone(), Policy::default());
        for t in ["a", "b", "c", "d"] {
            store.add(t.to_string(), "test");
        }
        let stored = store.entries(); // 新→旧：d c b a
        let id_b = stored[2].id;
        store.toggle_pin(id_b);

        let (items, ids) = render(&store, "", 0, &Settings::default(), &[], "", &[], false);
        let labels: Vec<String> = items.iter().map(|i| i.label.as_str().to_string()).collect();
        assert_eq!(labels, ["b", "d", "c", "a"]);
        assert_eq!(ids[0], id_b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 分隔符为空时不能让序列粘成一坨：回退到换行。
    #[test]
    fn empty_separator_falls_back_to_newline() {
        let mut s = Settings::default();
        assert_eq!(sep_of(&s), "\n");
        s.sequence_separator = String::new();
        assert_eq!(sep_of(&s), "\n");
        s.sequence_separator = "\t".into();
        assert_eq!(sep_of(&s), "\t");
    }

    /// 粘贴序列、复制选中、合并成一条共用这一份拼接：顺序就是传进来的顺序
    /// （多选按勾选先后），分隔符跟着设置走。
    #[test]
    fn join_texts_keeps_the_given_order_and_separator() {
        let a = entry("one");
        let b = entry("two");
        assert_eq!(join_texts(&[a.clone(), b.clone()], "\n"), "one\ntwo");
        assert_eq!(join_texts(&[b, a], " | "), "two | one");
        assert_eq!(join_texts(&[], "\n"), "");
        let s = Settings::default();
        assert_eq!(join_texts(&[entry("x"), entry("y")], sep_of(&s)), "x\ny");
    }

    /// 勾选标记必须落在自己那一行上（items 与 ids 成对搬运）：错位会让
    /// 「删除选中」动到没勾的条目。
    #[test]
    fn render_marks_only_the_marked_rows() {
        let dir = std::env::temp_dir().join(format!("snip-render-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(dir.clone(), Policy::default());
        for t in ["a", "b", "c"] {
            store.add(t.to_string(), "test");
        }
        // 新→旧：c b a，勾中间那条 b
        let marked_id = store.entries()[1].id;
        let (items, ids) = render(&store, "", 0, &Settings::default(), &[], "", &[marked_id], false);
        let flags: Vec<bool> = items.iter().map(|i| i.marked).collect();
        assert_eq!(flags, [false, true, false]);
        assert_eq!(ids[1], marked_id);
        // 名单里的 id 已经不存在（别的窗口删掉了）也不能崩，只是没人被勾上
        let (items, _) = render(&store, "", 0, &Settings::default(), &[], "", &[999_999], false);
        assert!(items.iter().all(|i| !i.marked));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 默认设置的 Policy 必须还是「1000 条 + 去重 + 不过期」，即升级前那套行为。
    #[test]
    fn default_policy_is_the_legacy_one() {
        let p = policy_of(&Settings::default());
        assert_eq!(p.max, 1000);
        assert!(!p.keep_duplicates);
        assert!(!p.keep_back_to_back);
        assert_eq!(p.expire_days, 0);
    }

    /// 默认设置下主窗口不该出现任何新功能元素，尺寸也保持 480x360。
    #[test]
    fn default_flags_keep_the_legacy_panel() {
        let s = Settings::default();
        assert!(!s.type_filter);
        assert!(!s.preview_pane);
        assert!(!s.show_meta);
        assert!(!s.paste_sequence);
        assert_eq!(s.clip_lines, 1);
        assert_eq!((s.panel_width, s.panel_height), (0, 0));
    }

    /// 设置搜索索引的两端（Rust 关键词表 ↔ .slint 里卡片的 match-index /
    /// 导航页码）必须对得上：页数、卡数、页归属连续、关键词小写。
    /// 改了 .slint 里的卡片顺序而不改这里，这条会 FAIL。
    #[test]
    fn setting_search_index_is_consistent() {
        assert_eq!(SETTING_PAGE_KEYS.len(), 9);
        assert_eq!(SETTING_CARD_KEYS.len(), CARD_PAGE.len());
        for p in SETTING_PAGE_KEYS.iter().chain(SETTING_CARD_KEYS.iter()) {
            assert_eq!(*p, p.to_lowercase(), "搜索关键词必须小写: {p}");
        }
        for (i, page) in CARD_PAGE.iter().enumerate() {
            assert!(*page < SETTING_PAGE_KEYS.len(), "card {i} 页码越界");
        }
        for p in 0..SETTING_PAGE_KEYS.len() {
            let in_page: Vec<usize> =
                (0..CARD_PAGE.len()).filter(|&i| CARD_PAGE[i] == p).collect();
            assert!(!in_page.is_empty(), "page {p} 没有卡片");
            assert!(
                in_page.windows(2).all(|w| w[1] == w[0] + 1),
                "page {p} 的卡片下标必须连续（.slint 里按页分组声明）: {in_page:?}"
            );
        }
    }

    /// 设置搜索按小写子串命中：中英文关键词都行；空查询 = 不在搜索态。
    #[test]
    fn settings_search_matches_by_substring() {
        // 「正则」应命中显示页的搜索卡（6）和忽略名单卡（4），页 1、2 命中。
        let (cards, pages) = settings_search_match("正则");
        assert!(cards[4] && cards[6]);
        assert!(!cards[0] && !cards[20]);
        assert!(pages[1] && pages[2]);
        assert!(!pages[0]);
        // 英文别名同样命中。
        let (cards, _) = settings_search_match("regex");
        assert!(cards[6]);
        let (cards, _) = settings_search_match("HOTKEY");
        assert!(cards[10] && cards[11]);
        // 空查询 / 纯空白 = 全 false（searching 由调用方用 trim 判断）。
        let (cards, pages) = settings_search_match("  ");
        assert!(cards.iter().all(|x| !*x) && pages.iter().all(|x| !*x));
        // 卡命中会把它所在的页一并点亮：查「主题」命中外观卡（14）→ 页 6。
        let (cards, pages) = settings_search_match("主题");
        assert!(cards[14] && pages[6]);
        assert!(!pages[0] && !pages[8]);
        // 查得到页关键词但没有任何卡片命中（"display" 只在页关键词里）：
        // 页也要亮，别让导航整个空掉。
        let (cards, pages) = settings_search_match("display");
        assert!(pages[2]);
        assert!(cards.iter().all(|x| !*x));
    }

    /// 主题的名字要和 THEME_NAMES 对齐（UI 下标直接用这个顺序）。
    #[test]
    fn themes_align_with_theme_names() {
        assert_eq!(THEMES.len(), THEME_NAMES.len());
        for (t, name) in THEMES.iter().zip(THEME_NAMES.iter()) {
            assert_eq!(t.name, *name);
        }
    }

    /// WCAG 相对亮度（0..1），只用来给主题表把关，不参与渲染。
    fn luma(hex: u32) -> f64 {
        let ch = |shift: u32| {
            let v = ((hex >> shift) & 0xff) as f64 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (hi, lo) = if luma(a) >= luma(b) { (a, b) } else { (b, a) };
        (luma(hi) + 0.05) / (luma(lo) + 0.05)
    }

    /// 每套主题的主文字必须读得清（>=7 = WCAG AAA），次要文字兜底 >=3.5。
    /// 加新配色时被这条挡住的，是「好看但糊」的那一类，所以宁可卡住。
    #[test]
    fn theme_text_contrast_is_readable() {
        for t in THEMES.iter() {
            assert!(
                contrast(t.text, t.bg) >= 7.0,
                "{}: text/bg 对比只有 {:.2}",
                t.name,
                contrast(t.text, t.bg)
            );
            assert!(
                contrast(t.dim, t.bg) >= 3.5,
                "{}: dim/bg 对比只有 {:.2}",
                t.name,
                contrast(t.dim, t.bg)
            );
            // 输入槽底色必须夹在窗底与悬停色之间：深色抬起、浅色沉下。
            // 上一轮写的是「field 必须比 bg 更凹」，但深色主题本来就贴着黑，
            // 往下没有余量（bg 明度 0.004 时算不出更暗还能有对比的颜色），
            // 所以凹向只留给浅色，深色的槽改成抬起。
            if t.dark {
                assert!(
                    luma(t.bg) < luma(t.field) && luma(t.field) < luma(t.hover),
                    "{}: 深色主题的 field 必须抬起在 bg 与 hover 之间",
                    t.name
                );
            } else {
                assert!(
                    luma(t.hover) < luma(t.field) && luma(t.field) < luma(t.bg),
                    "{}: 浅色主题的 field 必须沉在 hover 与 bg 之间",
                    t.name
                );
            }
        }
    }

    /// 搜索框必须一眼看着就是「输入的地方」。上一轮把它收成透明底 + 一条 1px
    /// 下划线，实测 9 套主题 bg/field 只有 1.02–1.08（等于同色）、bg/border 只有
    /// 1.4–1.6，用户直接反馈「主界面看不到搜索框」。这条门钉死三个数：
    /// 描边对窗底 >= 2.2（1px 线要看得见）、槽底对窗底 >= 1.12（框有起伏感）、
    /// 描边对槽底 >= 1.6（框的内外两侧都得有边）。
    #[test]
    fn theme_input_slot_is_visible() {
        for t in THEMES.iter() {
            assert!(
                contrast(t.border, t.bg) >= 2.2,
                "{}: border/bg 只有 {:.2}，1px 细线等于没画",
                t.name,
                contrast(t.border, t.bg)
            );
            assert!(
                contrast(t.field, t.bg) >= 1.12,
                "{}: field/bg 只有 {:.2}，搜索框和窗底糊成一片",
                t.name,
                contrast(t.field, t.bg)
            );
            assert!(
                contrast(t.border, t.field) >= 1.6,
                "{}: border/field 只有 {:.2}，框边贴着自己的底色就看不出边界",
                t.name,
                contrast(t.border, t.field)
            );
        }
    }

    /// 分层阶梯：卡片（surface）永远抬起于窗体（bg），列表行（alt）和悬停
    /// （hover）按深浅两个方向排。主界面的通栏 header + 卡片式列表就是靠这条
    /// 阶梯读出来的，顺序错了界面就糊成一坨。
    #[test]
    fn theme_layer_ramp_is_ordered() {
        for t in THEMES.iter() {
            let (bg, alt, hover, surface) = (luma(t.bg), luma(t.alt), luma(t.hover), luma(t.surface));
            assert!(surface > bg, "{}: surface 没比 bg 抬起", t.name);
            if t.dark {
                assert!(bg < alt && alt < hover, "{}: 深色层级乱了", t.name);
            } else {
                assert!(alt < bg && hover < alt, "{}: 浅色层级乱了", t.name);
            }
        }
    }

    /// 序列行 / 待删行是状态色，必须和它要盖住的普通行底色（alt）拉开，
    /// 不然「加了序列」这件事在界面上等于没发生。
    #[test]
    fn theme_state_colors_are_distinct() {
        let far = |a: u32, b: u32| -> u32 {
            let d = |s: u32| (((a >> s) & 0xff) as i32 - ((b >> s) & 0xff) as i32).unsigned_abs() as u32;
            d(16).max(d(8)).max(d(0))
        };
        for t in THEMES.iter() {
            assert!(
                far(t.seq, t.alt) >= 18 && far(t.seq, t.bg) >= 18,
                "{}: seq 和普通行分不开",
                t.name
            );
            assert!(
                far(t.danger, t.alt) >= 18 && far(t.danger, t.bg) >= 18,
                "{}: danger 和普通行分不开",
                t.name
            );
        }
    }

    /// 深色是这套界面主打：至少 7 套深色，且名单里第一个必须是深色（未识别
    /// 主题时回退下标 0，回退到的必须是默认那套深色）。
    #[test]
    fn dark_theme_lineup_is_kept() {
        assert!(THEMES.iter().filter(|t| t.dark).count() >= 7);
        assert!(THEMES[0].dark);
        assert!(!THEMES[THEMES.len() - 1].dark);
    }

    /// 自绘表面一律直角：这条界面是个随按随收的小组件，圆角卡片 + 渐变色带把它
    /// 撑成了「窗口应用」的分量（见 docs/APPEARANCE.md「没有圆角」）。
    /// 层级只许用 1px 细线、留白和状态色表达。要破这条规矩就改这个测试并写清理由。
    ///
    /// 两个属性名是拼出来的：这个测试用 `include_str!` 把本文件读成字符串再搜，
    /// 字面量要是写在自己写的代码或说明里，搜索结果必然命中自己，门永远红。
    #[test]
    fn no_self_drawn_corner_radius_or_gradient() {
        let src = include_str!("main.rs");
        let rounded = ["border-", "radius"].concat();
        let shade = ["@", "linear", "-gradient"].concat();
        assert!(
            !src.contains(rounded.as_str()),
            "界面里出现了圆角半径属性：自绘表面一律直角，不要用圆角卡片"
        );
        assert!(
            !src.contains(shade.as_str()),
            "界面里出现了渐变：分层只走 1px 细线和主题阶梯，不铺色带"
        );
    }

    /// 真图端到端探针（`--ignored`，由 `tools/clip_image_probe.ps1 -Arms snip-real` 跑）：
    /// 拿一张真的带 alpha 的 PNG（assets/app-icon.png）走完整链路 —— 解码 → `Store::add_image`
    /// 落盘 → `get_image_data` 读回 → `win32::set_clipboard_image` 发上剪贴板。
    ///
    /// 六像素的小方图只能证明字节序和行序，证明不了「用户那张 512 的截图贴出去还是不是它」：
    /// 尺寸、alpha、跨行缓冲这三件事只有在真图上才会一起出现。读回交给外部进程。
    #[test]
    #[ignore = "会覆写本机系统剪贴板，只在 tools/clip_image_probe.ps1 里按需跑"]
    fn probe_paste_real_image_from_store() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("app-icon.png");
        let rgba = image::open(&src)
            .expect("assets/app-icon.png 应当能打开")
            .to_rgba8();
        let (w, h) = (rgba.width() as usize, rgba.height() as usize);
        let dir = std::env::temp_dir().join(format!("snip-clip-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(dir.clone(), Policy::default());
        let img = arboard::ImageData {
            width: w,
            height: h,
            bytes: std::borrow::Cow::Owned(rgba.as_raw().clone()),
        };
        let e = store.add_image(&img, "probe").expect("真图应当入库存盘");
        let back = store.get_image_data(e.id).expect("存进去的图应当读得回来");
        assert_eq!((back.width, back.height), (w, h), "读回尺寸错了，粘贴必然错位");
        // SNIP_PROBE_ARM=arboard-real 时改用 arboard 自己的写法，其余照旧：
        // 这一臂专门量「不换回原生写入行不行」，全图指纹由外部进程比。
        let arm = std::env::var("SNIP_PROBE_ARM").unwrap_or_else(|_| "snip-real".into());
        let wrote = if arm == "arboard-real" {
            arboard::Clipboard::new()
                .and_then(|mut cb| cb.set_image(back))
                .is_ok()
        } else {
            win32::set_clipboard_image(back.width, back.height, back.bytes.as_ref())
        };
        let px = |x: usize, y: usize| {
            let p = &rgba.as_raw()[((y * w + x) * 4)..((y * w + x) * 4 + 4)];
            format!("{},{},{},{}", p[0], p[1], p[2], p[3])
        };
        println!(
            "PROBE arm={arm} size={}x{} wrote={} alpha0={} src={} tl={} br={}",
            w,
            h,
            wrote,
            px(0, 0),
            src.display(),
            px(0, 0),
            px(w - 1, h - 1)
        );
        assert!(wrote, "真图没能写上剪贴板");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 反方向探针（`--ignored`，由 `tools/clip_image_probe.ps1 -ArmsCsv capture-*` 跑）：
    /// 剪贴板上现在是别人放的图，走捕获线程用的**同一句** `cb.get_image()` 读一次。
    ///
    /// 故意不 assert：这条的任务是把「读得到吗、读回来多大」报成一行读数，判对错交给脚本。
    /// 读不到时把 arboard 的原始报错带出来——以前只报 `no-image`，
    /// 红在这儿却分不清是剪贴板没图、还是解码失败。
    #[test]
    #[ignore = "读的是本机真实剪贴板，只在 tools/clip_image_probe.ps1 里按需跑"]
    fn probe_read_image_from_clipboard() {
        let arm = std::env::var("SNIP_PROBE_ARM").unwrap_or_else(|_| "?".into());
        let mut cb = match arboard::Clipboard::new() {
            Ok(cb) => cb,
            Err(e) => {
                println!("CAPTURE arm={arm} ok=0 err=clipboard:{e}");
                return;
            }
        };
        match cb.get_image() {
            Ok(img) => {
                let n = img.bytes.len().min(4);
                println!(
                    "CAPTURE arm={arm} ok=1 size={}x{} bytes={} first={:?}",
                    img.width,
                    img.height,
                    img.bytes.len(),
                    &img.bytes.as_ref()[..n]
                );
            }
            Err(e) => println!("CAPTURE arm={arm} ok=0 err=image:{e}"),
        }
    }

    /// 一整条竖切（`--ignored`，由 `tools/clip_image_probe.ps1 -ArmsCsv e2e` 跑）：
    /// 外部程序复制一张裸 PNG → 生产的 `grab_image` 记进**临时库** → 生产的 `write_clipboard`
    /// 再把它贴回剪贴板，两头都由 PowerShell 那个独立进程验。
    ///
    /// 前面每一臂各测一段（写格式 / 读格式），这条测的是用户实际走的那一下：
    /// 「在别处复制一张图 → 回 snip 选中它 → 粘进第三个程序」。
    /// 入库、读库、粘贴分支任何一环接不上，这里就红。
    /// 库落在临时目录，一条都不写进本机历史。
    #[test]
    #[ignore = "读写本机真实剪贴板，只在 tools/clip_image_probe.ps1 里按需跑"]
    fn probe_image_roundtrip_through_store() {
        let mut s = Settings::default();
        s.store_images = true;
        let dir = std::env::temp_dir().join(format!("snip-clip-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(dir.clone(), Policy::default());
        let mut cb = arboard::Clipboard::new().expect("剪贴板应当连得上");
        let mut last = 0u64;
        let grabbed = grab_image(&mut cb, &store, &s, "e2e-probe", &mut last);
        let entries = store.entries();
        let hit = entries.iter().find(|e| e.is_image).cloned();
        let Some(e) = hit else {
            // 把「库里到底有几条」一起报出来：0 条 = 复制的图根本没被记下来。
            println!("E2E arm=e2e grabbed={grabbed} stored=0 entries={}", entries.len());
            let _ = std::fs::remove_dir_all(&dir);
            panic!("e2e：外部复制的裸 PNG 没能进库（grab_image 返回 {grabbed}）");
        };
        let back = store.get_image_data(e.id).expect("入库的图应当读得回来");
        let thumb = store.image_thumb_path(e.id);
        println!(
            "E2E arm=e2e grabbed=1 stored=1 id={} size={}x{} bytes={} thumb={} desc={:?}",
            e.id,
            back.width,
            back.height,
            back.bytes.len(),
            thumb.exists(),
            e.text
        );
        write_clipboard(&store, Some(&e), &e.text, &s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

