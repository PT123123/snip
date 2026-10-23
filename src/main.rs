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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::{Image, ModelRc, SharedString, VecModel, Weak};

use config::{
    build_hotkey, data_dir, set_startup, ClipCommand, Config, Settings, HOTKEY_PRESETS,
    SLOT_HOTKEYS, TRAY_CLIP_MAX,
};
use store::{Entry, Policy, Store};

slint::slint! {
    // Dark is the app's fixed default: std-widgets resolve every control from
    // FluentPalette, and the two hardcoded row colors below come from the same
    // palette so the list matches the surrounding chrome.
    #[style = "fluent-dark"]
    import { VerticalBox, HorizontalBox, TextEdit, Button, CheckBox, ComboBox, SpinBox, GroupBox, ScrollView, TabWidget, Palette } from "std-widgets.slint";

    export struct ClipEntry {
        is_image: bool,
        label: string,
        thumb: image,
        pinned: bool,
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
        // Ditto 的「Text lines per clip」：1 = 升级前的单行显示。
        // 行高整列统一，滚动定位才算得对（逐行不同高度要累积偏移，不值这个复杂度）。
        in property <int> lines-per-row: 1;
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
        // 选中项变化要回报给 Rust：预览面板按新选中项取内容。
        callback current-changed(int);

        private property <length> row-height: max(56px, 24px + 16px * max(1, root.lines-per-row));
        private property <int> into-view-item: 0;
        private property <length> into-view-item-y: -root.content-y + root.into-view-item * root.row-height;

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
            for item[index] in root.model : Rectangle {
                height: root.row-height;
                clip: true;
                background: index == root.current-item
                    ? Palette.selection-background
                    : (row-hover.has-hover
                        ? #3d4049
                        : (item.in-sequence ? #23402c : Palette.alternate-background));
                // 悬停进/出、键盘上下移动选中都走这个色变，120ms ease-out 滑过去，
                // 不再是硬切。animate 不写 easing 会退化成线性（发涩），所以钉死。
                animate background { duration: 120ms; easing: ease-out; }

                row-hover := TouchArea {
                    mouse-cursor: MouseCursor.pointer;
                    // 单击：只选中，不粘贴。
                    // 关键：Slint 的 clicked() 在双击时会**先于**
                    // double-clicked() 触发一次，所以「单击直接粘贴」和
                    // 「双击粘贴」不能靠 clicked 里判断——必须靠
                    // double-clicked 单独回调来做粘贴动作。
                    clicked => {
                        root.set-current-item(index);
                        // 序列功能要求 Ctrl+单击，但 TouchArea 这一版拿不到
                        // 修饰键，所以事件照发、由 Rust 侧问 GetAsyncKeyState。
                        // 没开 paste_sequence 时回调直接 return，行为不变。
                        root.sequence-click(index);
                    }
                    // 双击：粘贴。
                    double-clicked => {
                        root.set-current-item(index);
                        root.item-activated(index);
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

                HorizontalLayout {
                    padding: 6px;
                    spacing: 8px;
                    alignment: center;
                    if item.is-image : Rectangle {
                        width: 44px;
                        height: 44px;
                        clip: true;
                        Image {
                            source: item.thumb;
                            width: 44px;
                            height: 44px;
                            image-fit: cover;
                        }
                    }
                    VerticalLayout {
                        horizontal-stretch: 1;
                        spacing: 0;
                        Text {
                            text: (item.pinned ? "📌 " : "")
                                + (item.in-sequence ? "✚ " : "")
                                + (item.pasted ? "✔ " : "")
                                + item.label;
                            vertical-alignment: top;
                            wrap: word-wrap;
                            overflow: clip;
                            color: index == root.current-item ? Palette.selection-foreground : Palette.alternate-foreground;
                        }
                        if item.meta != "" : Text {
                            text: item.meta;
                            font-size: 0.78rem;
                            overflow: elide;
                            // fluent 的 Palette 没有 text-secondary，次要文字
                            // 用一个固定的灰——菜单/行内信息都是深色主题下的。
                            color: index == root.current-item ? Palette.selection-foreground : #9aa0a6;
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
        in property <color> hover-color: #3d4049;
        callback picked();

        height: 26px;
        background: row-hover.has-hover ? root.hover-color : transparent;
        animate background { duration: 90ms; easing: ease-out; }
        border-radius: 4px;
        row-hover := TouchArea {
            mouse-cursor: MouseCursor.pointer;
            clicked => { root.picked(); }
        }
        HorizontalLayout {
            padding-left: 10px;
            padding-right: 6px;
            Text {
                text: root.label;
                color: #e8eaed;
                vertical-alignment: center;
                overflow: elide;
            }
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
            background: #2b2d33;
            border-width: 1px;
            border-color: #4a4d57;
            border-radius: 6px;
        }

        menu-box := VerticalBox {
            padding: 4px;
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
                hover-color: #5c2f34;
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
            background: #2b2d33;
            border-width: 1px;
            border-color: #4a4d57;
            border-radius: 6px;
        }

        VerticalBox {
            padding: 4px;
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
            background: #2b2d33;
            border-width: 1px;
            border-color: #4a4d57;
            border-radius: 6px;
        }

        VerticalBox {
            padding: 4px;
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
                padding: 10px;
                spacing: 8px;
                Text { text: root.heading; font-size: 15px; }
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
        in property <int> lines-per-row: 1;
        // 右键菜单各行的开关，由 Rust 按设置灌进来。
        in property <bool> can-sequence: false;
        in property <bool> can-special: false;
        in property <bool> can-edit: false;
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
        // 「面板总在最前」是 Window 自带的属性，但它被字面量绑定过就不再生成
        // setter，所以套一层自己的属性再绑回去。
        in property <bool> keep-on-top: true;

        always-on-top: root.keep-on-top;
        // 标题是「找到我们自己的 HWND」的唯一依据，必须唯一且固定，别改成动态文案。
        title: "snip";
        // 窗口图标：与 exe 内嵌的 app.ico 同源。任务管理器/资源管理器显示的是
        // PE 资源里的那份，这里控制的是 Slint 侧窗口自己的图标。
        icon: @image-url("../assets/app-icon.png");
        width: 480px;
        height: 360px;

        // 右键菜单。PopupWindow 没有 `visible` 属性，只能用 show()/close()。
        // 各动作在菜单组件内部 close() 自己（见 ContextMenu 定义）。
        context-menu := ContextMenu {
            pos-x: root.menu-x;
            pos-y: root.menu-y;
            area-width: root.width;
            area-height: root.height;
            can-sequence: root.can-sequence;
            can-special: root.can-special;
            can-edit: root.can-edit;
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
                    // 菜单开着时 Esc 只关菜单（逐层退出），否则隐藏整个窗口。
                    if (move-tab-menu.is-open) {
                        move-tab-menu.close();
                    } else if (special-menu.is-open) {
                        special-menu.close();
                    } else if (context-menu.is-open) {
                        context-menu.close();
                    } else {
                        root.request-hide();
                    }
                    accept
                } else if event.text == Key.Return {
                    if (clip-list.current-item < 0) { clip-list.set-current-item(0); }
                    // 有序列时回车贴整串（Ditto 的 multi-paste），否则贴当前条。
                    if (root.can-sequence && root.sequence-count > 0) {
                        root.activate-sequence();
                    } else {
                        root.activate(clip-list.current-item);
                    }
                    accept
                } else if event.text == Key.UpArrow {
                    clip-list.set-current-item(clip-list.current-item - 1);
                    accept
                } else if event.text == Key.DownArrow {
                    clip-list.set-current-item(clip-list.current-item + 1);
                    accept
                } else if event.text == Key.Delete {
                    root.delete-selected(clip-list.current-item);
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

            VerticalBox {
                spacing: 4px;
                padding: 8px;

                // 标签页（CopyQ 的 Tabs）：点击切换，Ctrl+Tab 循环。
                // 每个标签一份独立历史文件，切换不需要重启 snip。
                if root.show-tabs : HorizontalLayout {
                    spacing: 4px;
                    for name[i] in root.tab-names : Rectangle {
                        height: 22px;
                        width: name == "" || name == "default" ? 60px : 76px;
                        border-radius: 6px;
                        border-width: i == root.tab-index ? 1px : 0px;
                        border-color: Palette.accent-background;
                        background: i == root.tab-index
                            ? Palette.accent-background
                            : (tab-hover.has-hover ? #3d4049 : Palette.alternate-background);
                        animate background { duration: 120ms; easing: ease-out; }
                        animate border-width { duration: 120ms; easing: ease-out; }
                        tab-hover := TouchArea {
                            mouse-cursor: MouseCursor.pointer;
                            clicked => { root.tab-changed(i); }
                        }
                        Text {
                            text: name == "" || name == "default" ? "全部" : name;
                            horizontal-alignment: center;
                            vertical-alignment: center;
                            overflow: elide;
                            color: i == root.tab-index
                                ? Palette.accent-foreground
                                : Palette.alternate-foreground;
                        }
                    }
                }

                HorizontalBox {
                    TextEdit {
                        placeholder-text: "搜索…   双击/Enter 粘贴 · 单击选择 · 右键更多 · 失焦自动关闭 (Alt+V 呼出)";
                        edited => { root.search-changed(self.text); }
                    }
                    Button {
                        text: "⚙";
                        preferred-width: 36px;
                        clicked => { root.open-settings(); }
                    }
                    // 常驻版本号：不用窗口标题（标题是找 HWND 的唯一依据，必须固定），
                    // 放搜索行末尾做暗色小字，不抢注意力。
                    Text {
                        text: root.app-version;
                        font-size: 0.72rem;
                        color: Palette.alternate-foreground;
                        vertical-alignment: center;
                    }
                }

                // 类型筛选 chips。不用 Button 的选中态：这里要的是「哪个筛选项
                // 是活的」，自己画更直白，也不用赌 std-widgets 的 API。
                if root.show-filter : HorizontalLayout {
                    spacing: 6px;
                    for kind[index] in ["全部", "文本", "图片", "文件"] : Rectangle {
                        height: 22px;
                        width: 54px;
                        border-radius: 11px;
                        border-width: index == root.filter-kind ? 1px : 0px;
                        border-color: Palette.accent-background;
                        background: index == root.filter-kind
                            ? Palette.accent-background
                            : (chip-hover.has-hover ? #3d4049 : Palette.alternate-background);
                        animate background { duration: 120ms; easing: ease-out; }
                        animate border-width { duration: 120ms; easing: ease-out; }
                        chip-hover := TouchArea {
                            mouse-cursor: MouseCursor.pointer;
                            clicked => { root.filter-changed(index); }
                        }
                        Text {
                            text: kind;
                            horizontal-alignment: center;
                            vertical-alignment: center;
                            color: index == root.filter-kind
                                ? Palette.accent-foreground
                                : Palette.alternate-foreground;
                        }
                    }
                }

                // 标签筛选 chips（CopyQ 的 tag 过滤）。第一颗「全部标签」= 不过滤。
                // 标签可能很多，这行允许横向溢出后裁掉：默认关闭的功能，够用即可。
                if root.show-tag-filter : HorizontalLayout {
                    spacing: 6px;
                    for tag[index] in root.tag-options : Rectangle {
                        height: 22px;
                        width: 72px;
                        border-radius: 11px;
                        border-width: index == root.tag-index ? 1px : 0px;
                        border-color: Palette.accent-background;
                        background: index == root.tag-index
                            ? Palette.accent-background
                            : (tag-hover.has-hover ? #3d4049 : Palette.alternate-background);
                        animate background { duration: 120ms; easing: ease-out; }
                        animate border-width { duration: 120ms; easing: ease-out; }
                        tag-hover := TouchArea {
                            mouse-cursor: MouseCursor.pointer;
                            clicked => { root.tag-changed(index); }
                        }
                        Text {
                            text: tag;
                            horizontal-alignment: center;
                            vertical-alignment: center;
                            overflow: elide;
                            color: index == root.tag-index
                                ? Palette.accent-foreground
                                : Palette.alternate-foreground;
                        }
                    }
                }

                clip-list := ClipList {
                    model: root.items;
                    lines-per-row: root.lines-per-row;
                    current-item <=> root.selected-index;
                    item-activated(index) => { root.activate(index); }
                    sequence-click(index) => { root.ctrl-click-sequence(index); }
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

                if root.show-preview : Rectangle {
                    height: 96px;
                    clip: true;
                    border-width: 1px;
                    border-color: #4a4d57;
                    // TextEdit 自带换行与滚动，比 ScrollView+Text 手搓宽度省事，
                    // 也不会碰到 viewport-width 的弃用告警。
                    TextEdit {
                        read-only: true;
                        text: root.preview-text;
                    }
                }

                if root.show-status : Text {
                    text: root.status-line;
                    font-size: 0.8rem;
                    horizontal-alignment: right;
                }
            }
        }
    }

    export component SettingsWindow inherits Window {
        // 总闸：关掉时运行期一律改用「全默认」的 Settings（见 Config::active）。
        in-out property <bool> enabled: false;
        in-out property <int> tab-index: 0;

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
        in-out property <bool> edit-clips: false;
        in-out property <bool> tags-enabled: false;
        in-out property <bool> new-clip: false;
        in-out property <bool> confirm-delete: false;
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

        callback applied();
        callback close-settings();
        callback clear-unpinned();
        callback open-data-dir();
        callback backup-now();
        callback export-history();
        callback import-history();
        callback prune-expired();

        always-on-top: true;
        title: "snip 设置";
        width: 580px;
        height: 620px;

        VerticalBox {
            padding: 12px;
            spacing: 8px;

            Text { text: "设置"; font-size: 18px; }

            GroupBox {
                title: "Ditto 功能集";
                CheckBox {
                    text: "启用下列新功能（默认全关；不勾时 snip 与升级前行为完全一致）";
                    checked <=> root.enabled;
                }
            }

            TabWidget {
                current-index <=> root.tab-index;
                vertical-stretch: 1;

                Tab {
                    title: "常规";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "面板";
                            GridLayout {
                                Row { Text { text: "历史保留上限 (条)"; } SpinBox { value <=> root.max-entries; minimum: 50; maximum: 10000; } }
                                Row { Text { text: "面板宽度 (0 = 默认 480)"; } SpinBox { value <=> root.panel-width; minimum: 0; maximum: 2400; } }
                                Row { Text { text: "面板高度 (0 = 默认 360)"; } SpinBox { value <=> root.panel-height; minimum: 0; maximum: 2400; } }
                                Row { Text { text: "面板出现在鼠标指针处"; } CheckBox { checked <=> root.show-at-cursor; } }
                                Row { Text { text: "面板总在最前"; } CheckBox { checked <=> root.keep-on-top; } }
                                Row { Text { text: "失焦自动收起面板"; } CheckBox { checked <=> root.hide-on-blur; } }
                            }
                        }
                        GroupBox {
                            title: "启动";
                            GridLayout {
                                Row { Text { text: "开机自动启动"; } CheckBox { checked <=> root.startup; } }
                            }
                        }
                    }
                }

                Tab {
                    title: "捕获";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "记录范围";
                            GridLayout {
                                Row { Text { text: "存储图片 (更占空间)"; } CheckBox { checked <=> root.store-images; } }
                                Row { Text { text: "记录复制的文件列表"; } CheckBox { checked <=> root.store-files; } }
                                Row { Text { text: "允许重复条目"; } CheckBox { checked <=> root.keep-duplicates; } }
                                Row { Text { text: "允许连续重复"; } CheckBox { checked <=> root.keep-back-to-back; } }
                                Row { Text { text: "单条上限 (KB, 0 = 不限)"; } SpinBox { value <=> root.max-clip-kb; minimum: 0; maximum: 100000; } }
                                Row { Text { text: "闲置过期 (天, 0 = 不过期)"; } SpinBox { value <=> root.expire-days; minimum: 0; maximum: 3650; } }
                                Row { Text { text: "忽略快于 (毫秒, 0 = 关)"; } SpinBox { value <=> root.debounce-ms; minimum: 0; maximum: 5000; } }
                            }
                        }
                        GroupBox {
                            title: "忽略名单（每行一条）";
                            VerticalBox {
                                spacing: 3px;
                                Text { text: "不记录这些程序（进程名或窗口标题关键词）"; font-size: 0.8rem; }
                                TextEdit { text <=> root.exclude-apps; wrap: no-wrap; preferred-height: 42px; }
                                Text { text: "只记录这些程序（非空时优先于上一项）"; font-size: 0.8rem; }
                                TextEdit { text <=> root.include-apps; wrap: no-wrap; preferred-height: 42px; }
                                Text { text: "内容命中就不记录（正则写错自动退化成子串）"; font-size: 0.8rem; }
                                TextEdit { text <=> root.ignore-patterns; wrap: no-wrap; preferred-height: 42px; }
                            }
                        }
                        GroupBox {
                            title: "复制后执行";
                            VerticalBox {
                                spacing: 3px;
                                Text { text: "命令行，{} 换成写着条目内容的临时文件路径（空 = 关）。会拉起外部程序，只填自己写的脚本。"; font-size: 0.78rem; wrap: word-wrap; }
                                TextEdit { text <=> root.on-copy-command; wrap: no-wrap; preferred-height: 34px; }
                            }
                        }
                    }
                }

                Tab {
                    title: "显示与搜索";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "搜索";
                            GridLayout {
                                Row { Text { text: "搜索按正则匹配"; } CheckBox { checked <=> root.search-regex; } }
                                Row { Text { text: "改成前缀匹配（默认包含）"; } CheckBox { checked <=> root.search-prefix; } }
                                Row { Text { text: "粘贴后保留搜索词"; } CheckBox { checked <=> root.keep-search-after-paste; } }
                            }
                        }
                        GroupBox {
                            title: "列表";
                            GridLayout {
                                Row { Text { text: "每行显示几行内容"; } SpinBox { value <=> root.clip-lines; minimum: 1; maximum: 8; } }
                                Row { Text { text: "行内显示来源与时间"; } CheckBox { checked <=> root.show-meta; } }
                                Row { Text { text: "已粘贴过的条目加标记"; } CheckBox { checked <=> root.show-paste-mark; } }
                                Row { Text { text: "显示类型筛选 chips"; } CheckBox { checked <=> root.type-filter; } }
                                Row { Text { text: "底部预览选中内容"; } CheckBox { checked <=> root.preview-pane; } }
                                Row { Text { text: "右键菜单加「特殊粘贴」"; } CheckBox { checked <=> root.special-paste; } }
                            }
                        }
                    }
                }

                Tab {
                    title: "粘贴";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "投递方式";
                            GridLayout {
                                Row { Text { text: "只写剪贴板，不模拟 Ctrl+V"; } CheckBox { checked <=> root.copy-only; } }
                                Row { Text { text: "逐字符打字出去（走键盘，不占剪贴板）"; } CheckBox { checked <=> root.type-paste; } }
                                Row { Text { text: "粘贴后补一次回车"; } CheckBox { checked <=> root.send-enter; } }
                                Row { Text { text: "粘贴后恢复原剪贴板内容"; } CheckBox { checked <=> root.restore-clipboard; } }
                                Row { Text { text: "发键前等待 (毫秒)"; } SpinBox { value <=> root.paste-delay-ms; minimum: 0; maximum: 2000; } }
                            }
                        }
                        GroupBox {
                            title: "序列与排序";
                            GridLayout {
                                Row { Text { text: "Ctrl+单击加入多选序列"; } CheckBox { checked <=> root.paste-sequence; } }
                                Row { Text { text: "粘贴后移到最前"; } CheckBox { checked <=> root.move-to-top-on-paste; } }
                                Row { Text { text: "序列分隔符"; } TextEdit { text <=> root.sequence-separator; } }
                            }
                        }
                        Text { text: "「特殊粘贴」（大小写 / 路径 / 当前时间 / GUID 等 15 种变换）在「显示与搜索」页开关，开了之后出现在列表的右键菜单里。"; font-size: 0.78rem; wrap: word-wrap; }
                    }
                }

                Tab {
                    title: "快捷键";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "全局热键";
                            GridLayout {
                                Row { Text { text: "显示/隐藏主窗口"; } ComboBox { model: root.hotkey-options; current-index <=> root.hotkey-index; } }
                                Row { Text { text: "Ctrl+Alt+1..9 直贴前 9 条"; } CheckBox { checked <=> root.slot-hotkeys; } }
                            }
                        }
                        GroupBox {
                            title: "抓取当前选区";
                            VerticalBox {
                                spacing: 3px;
                                Text { text: "写一个全局热键（如 Ctrl+Shift+C），空 = 关。按下会替你向原窗口补发一次 Ctrl+C，再把结果记进历史。"; font-size: 0.78rem; wrap: word-wrap; }
                                TextEdit { text <=> root.capture-hotkey; wrap: no-wrap; }
                            }
                        }
                        GroupBox {
                            title: "面板内按键";
                            GridLayout {
                                Row { Text { text: "选择条目"; } Text { text: "单击 / ↑↓"; } }
                                Row { Text { text: "粘贴选中"; } Text { text: "双击 / Enter"; } }
                                Row { Text { text: "多选序列"; } Text { text: "Ctrl+单击，Enter 一次贴完"; } }
                                Row { Text { text: "编辑选中内容"; } Text { text: "F2 / 右键菜单"; } }
                                Row { Text { text: "新建文本片段"; } Text { text: "Ctrl+N / 托盘菜单"; } }
                                Row { Text { text: "删除选中"; } Text { text: "Delete / 右键菜单"; } }
                                Row { Text { text: "关闭面板"; } Text { text: "Esc / 点击面板外（可关）"; } }
                            }
                        }
                    }
                }

                Tab {
                    title: "条目";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "组织";
                            GridLayout {
                                Row { Text { text: "允许编辑条目内容"; } CheckBox { checked <=> root.edit-clips; } }
                                Row { Text { text: "启用标签（右键设置标签）"; } CheckBox { checked <=> root.tags-enabled; } }
                                Row { Text { text: "提供新建文本片段"; } CheckBox { checked <=> root.new-clip; } }
                                Row { Text { text: "删除要按两次确认"; } CheckBox { checked <=> root.confirm-delete; } }
                                Row { Text { text: "右键另存为文件"; } CheckBox { checked <=> root.save-clip-file; } }
                                Row { Text { text: "右键用默认浏览器搜索"; } CheckBox { checked <=> root.web-search; } }
                                Row { Text { text: "托盘菜单列出几条历史 (0 = 关)"; } SpinBox { value <=> root.tray-clip-count; minimum: 0; maximum: 15; } }
                            }
                        }
                    }
                }

                Tab {
                    title: "标签与命令";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "多标签历史 (CopyQ Tabs)";
                            VerticalBox {
                                spacing: 4px;
                                CheckBox { text: "启用多标签历史（每个标签一份独立文件）"; checked <=> root.tabs-enabled; }
                                Text { text: "标签名，一行一个（第一行留空 = 全部）。Ctrl+Tab 循环、Ctrl+1..9 直达。"; font-size: 0.78rem; wrap: word-wrap; }
                                TextEdit { text <=> root.tabs-text; wrap: word-wrap; }
                            }
                        }
                        GroupBox {
                            title: "附注 / 视图隐藏";
                            VerticalBox {
                                spacing: 4px;
                                CheckBox { text: "允许给条目写附注（右键「写附注」）"; checked <=> root.notes-enabled; }
                                Text { text: "视图隐藏正则（命中的条目只是这一屏不显示，照旧记录和存储）"; font-size: 0.78rem; wrap: word-wrap; }
                                TextEdit { text <=> root.hide-pattern; wrap: no-wrap; }
                            }
                        }
                        GroupBox {
                            title: "自动命令 (CopyQ Commands)";
                            VerticalBox {
                                spacing: 4px;
                                Text { text: "每行一条：名称|匹配正则|命令|旗标。命令里的 {} 换成临时文件路径。旗标留空=自动执行，manual=只手动跑，remove=跑完不入库（可写 manual,remove）。# 开头是注释。"; font-size: 0.75rem; wrap: word-wrap; }
                                TextEdit { text <=> root.commands-text; wrap: word-wrap; }
                            }
                        }
                        GroupBox {
                            title: "隐私与控制";
                            GridLayout {
                                Row { Text { text: "跳过被标记为私有的剪贴板（Chrome/1Password）"; } CheckBox { checked <=> root.skip-excluded-formats; } }
                                Row { Text { text: "历史文件静态加密（DPAPI，绑定当前 Windows 用户）"; } CheckBox { checked <=> root.encrypt-history; } }
                                Row { Text { text: "允许 snip.exe 控制常驻实例（命令行控制）"; } CheckBox { checked <=> root.cli-control; } }
                            }
                        }
                    }
                }

                Tab {
                    title: "数据";
                    VerticalBox {
                        spacing: 8px;
                        GroupBox {
                            title: "位置（改动要重启 snip 才生效）";
                            VerticalBox {
                                spacing: 4px;
                                GridLayout {
                                    Row { Text { text: "便携模式（数据放 exe 旁 snip-data）"; } CheckBox { checked <=> root.portable; } }
                                    Row { Text { text: "独立历史档位 (default = 共用)"; } TextEdit { text <=> root.profile; wrap: no-wrap; } }
                                }
                                Text { text: root.data-dir-text; font-size: 0.78rem; wrap: word-wrap; }
                            }
                        }
                        GroupBox {
                            title: "维护";
                            VerticalBox {
                                spacing: 4px;
                                HorizontalLayout {
                                    Button { text: "清空未置顶"; clicked => { root.clear-unpinned(); } }
                                    Button { text: "清理过期"; clicked => { root.prune-expired(); } }
                                    Button { text: "打开数据目录"; clicked => { root.open-data-dir(); } }
                                }
                                HorizontalLayout {
                                    Button { text: "立即备份"; clicked => { root.backup-now(); } }
                                    Button { text: "导出历史"; clicked => { root.export-history(); } }
                                    Button { text: "导入 import.json"; clicked => { root.import-history(); } }
                                }
                                Text { text: "导入读的是数据目录里的 import.json（先把文件放进去再点）；导出写出 history-export.json。"; font-size: 0.78rem; wrap: word-wrap; }
                            }
                        }
                    }
                }
            }

            // 读数放底栏，不占顶部空间。
            Text {
                text: root.stats-text;
                font-size: 0.8rem;
            }

            HorizontalBox {
                alignment: end;
                Button { text: "应用"; clicked => { root.applied(); } }
                Button { text: "关闭"; clicked => { root.close-settings(); } }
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

/// 「闲置 N 天过期」用的时间差，输出给人看的相对时间。纯函数，可单测。
fn human_age(ts: u64, now: u64) -> String {
    let d = now.saturating_sub(ts);
    if d < 60 {
        "刚刚".to_string()
    } else if d < 3600 {
        format!("{} 分钟前", d / 60)
    } else if d < 86400 {
        format!("{} 小时前", d / 3600)
    } else {
        format!("{} 天前", d / 86400)
    }
}

/// 列表行文案：取前 `lines` 行，行与行之间用「 ⏎ 」连接，总长超 200 字截断。
/// `lines = 1`（默认）时和 0.1.x 一样只显示一行内容。
fn make_label(e: &Entry, lines: u32) -> String {
    if e.is_image {
        return e.text.clone();
    }
    let n = lines.max(1) as usize;
    let flat = e.text.replace("\r\n", "\n").replace('\r', "\n");
    let all: Vec<&str> = flat.split('\n').collect();
    let truncated_by_lines = all.len() > n;
    let mut kept: Vec<&str> = all.iter().take(n).copied().collect();
    let joined = kept.join(" ⏎ ");
    if joined.chars().count() > 200 {
        let head: String = joined.chars().take(200).collect();
        return format!("{head}…");
    }
    if truncated_by_lines {
        kept.push("…");
    }
    kept.join(" ⏎ ")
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
) -> (Vec<ClipEntry>, Vec<u64>) {
    let entries = store.entries();
    let matcher = Matcher::build(query, s);
    let now = now_secs();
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
        let meta = if s.show_meta {
            let src = if e.source.is_empty() { "?" } else { e.source.as_str() };
            let mut m = format!(
                "{} · {} · {} 字",
                src,
                human_age(e.ts, now),
                e.text.chars().count()
            );
            if s.tags_enabled && !e.tags.is_empty() {
                m.push_str("  #");
                m.push_str(&e.tags.join(" #"));
            }
            if s.notes_enabled && !e.note.is_empty() {
                m.push_str("  ✎ ");
                m.push_str(&e.note);
            }
            m
        } else {
            String::new()
        };
        let id = e.id;
        rows.push((
            ClipEntry {
                is_image: e.is_image,
                label: make_label(&e, s.clip_lines).as_str().into(),
                thumb,
                pinned: e.pinned,
                meta: meta.as_str().into(),
                pasted: s.show_paste_mark && e.paste_count > 0,
                in_sequence: seq.contains(&id),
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
    win.set_show_status(s.show_meta);
    win.set_lines_per_row(s.clip_lines.max(1) as i32);
    win.set_can_sequence(s.paste_sequence);
    win.set_can_special(s.special_paste);
    win.set_can_edit(s.edit_clips);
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
    if s.panel_width > 0 && s.panel_height > 0 {
        // 面板尺寸是 Window 的内建属性，被字面量绑定过就没有 setter，
        // 走 slint::Window 的 set_size（逻辑像素）。
        win.window()
            .set_size(slint::LogicalSize::new(
                s.panel_width as f32,
                s.panel_height as f32,
            ));
    }
}

/// 分隔符为空时回退到换行：序列粘成一坨比多一个换行更难查。
fn sep_of(s: &Settings) -> &str {
    if s.sequence_separator.is_empty() {
        "\n"
    } else {
        &s.sequence_separator
    }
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

    let joined = entries
        .iter()
        .map(|e| e.text.clone())
        .collect::<Vec<_>>()
        .join(sep_of(&s));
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
            }
            after.refresh();
        });
    });
}

/// `single` 是单选时的原条目（多选序列时为 None），用来分辨图片/文件两条特殊通道。
fn write_clipboard(store: &Store, single: Option<&Entry>, payload: &str, s: &Settings) {
    if let Some(e) = single {
        if e.is_image {
            if let (Ok(mut cb), Some(img)) = (arboard::Clipboard::new(), store.get_image_data(e.id)) {
                let _ = cb.set_image(img);
            }
            return;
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
    pending_delete: Arc<Mutex<Option<u64>>>,
    clip_before: Arc<Mutex<Option<String>>>,
    filter: Arc<Mutex<i32>>,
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
        let query = self.query.lock().unwrap().clone();
        let filter = *self.filter.lock().unwrap();
        let seq = self.seq.lock().unwrap().clone();
        let tag = self.tag.lock().unwrap().clone();
        let (items, new_ids) = render(&self.store, &query, filter, &s, &seq, &tag);
        *self.ids.lock().unwrap() = new_ids;
        let total = self.store.entries().len();
        let pending = *self.pending_delete.lock().unwrap();
        if let Some(w) = self.ui.upgrade() {
            w.set_items(ModelRc::new(VecModel::from(items)));
            w.set_sequence_count(seq.len() as i32);
            self.apply_tab_bar(&w, &s);
            if s.show_meta {
                let kind = match filter {
                    1 => "文本",
                    2 => "图片",
                    3 => "文件",
                    _ => "全部",
                };
                let mut line = format!("{} 条 · 筛选：{}", total, kind);
                if s.paste_sequence && !seq.is_empty() {
                    line.push_str(&format!(" · 序列 {} 条（Enter 一次贴完）", seq.len()));
                }
                if pending.is_some() && pending == self.selected_id() {
                    line.push_str(" · 再按一次 Delete 确认删除");
                }
                w.set_status_line(line.as_str().into());
            }
        }
        refresh_tray(&s, &self.store);
    }

    fn selected_id(&self) -> Option<u64> {
        let w = self.ui.upgrade()?;
        let idx = w.get_selected_index();
        self.ids.lock().unwrap().get(idx.max(0) as usize).copied()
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
        *self.pending_delete.lock().unwrap() = None;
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
        let id = self.ids.lock().unwrap().get(index.max(0) as usize).copied();
        let text = id
            .and_then(|i| self.store.by_id(i))
            .map(|e| e.text.chars().take(4000).collect::<String>())
            .unwrap_or_default();
        w.set_preview_text(text.as_str().into());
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

    /// 删除一条（含缩略图缓存回收）。
    fn remove_entry(&self, id: u64) {
        if let Some(e) = self.store.remove(id) {
            if e.is_image {
                THUMBS.with(|c| c.borrow_mut().drop_entry(id));
            }
        }
        self.seq.lock().unwrap().retain(|x| *x != id);
        self.store.save();
        self.refresh();
    }

    fn clear_unpinned(&self) {
        self.store.clear_unpinned();
        self.store.save();
        THUMBS.with(|c| c.borrow_mut().clear_all());
        self.seq.lock().unwrap().clear();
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

    sw.set_edit_clips(s.edit_clips);
    sw.set_tags_enabled(s.tags_enabled);
    sw.set_new_clip(s.new_clip);
    sw.set_confirm_delete(s.confirm_delete);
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

    s.edit_clips = sw.get_edit_clips();
    s.tags_enabled = sw.get_tags_enabled();
    s.new_clip = sw.get_new_clip();
    s.confirm_delete = sw.get_confirm_delete();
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

    Config {
        enabled: sw.get_enabled(),
        conf: s,
    }
}

/// 图片通道的抓取。体积上限按原始 RGBA 字节算（和文本同一套「别囤巨物」的意图）。
fn grab_image(
    cb: &mut arboard::Clipboard,
    store: &Store,
    s: &Settings,
    source: &str,
    last_img: &mut u64,
) -> bool {
    let Ok(img) = cb.get_image() else { return false };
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

fn main() {
    // 带子命令时是第二个进程：处理完直接退出，绝不抢常驻实例的剪贴板/历史。
    if cli::run_cli() {
        return;
    }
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
        pending_delete: Arc::new(Mutex::new(None)),
        clip_before: Arc::new(Mutex::new(None)),
        filter: Arc::new(Mutex::new(0)),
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

    // --- 选中项变化：填预览面板 ---
    {
        let a = app.clone();
        ui.on_selection_changed(move |idx| a.refresh_preview(idx));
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

    // --- 删除（可选二次确认）---
    {
        let a = app.clone();
        ui.on_delete_selected(move |idx| {
            let s = a.settings();
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            let Some(id) = id else { return };
            if s.confirm_delete {
                let pending = *a.pending_delete.lock().unwrap();
                if pending != Some(id) {
                    *a.pending_delete.lock().unwrap() = Some(id);
                    a.refresh();
                    return;
                }
                *a.pending_delete.lock().unwrap() = None;
            }
            a.remove_entry(id);
        });
    }

    // --- 右键菜单的其它动作（每个都再判一次开关：键盘入口和菜单入口共用回调）---
    {
        let a = app.clone();
        ui.on_edit_selected(move |idx| {
            if !a.settings().edit_clips {
                return;
            }
            if let Some(w) = a.ui.upgrade() {
                w.set_context_menu_index(idx);
            }
            let id = a.ids.lock().unwrap().get(idx.max(0) as usize).copied();
            let body = id.and_then(|i| a.store.by_id(i)).map(|e| e.text).unwrap_or_default();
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
            *a.pending_delete.lock().unwrap() = None;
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

    /// 默认 clip_lines=1 时只显示第一行（0.1.x 也是单行），换行用 ⏎ 标出。
    #[test]
    fn single_line_label_keeps_only_the_first_line() {
        assert_eq!(make_label(&entry("one\nline"), 1), "one ⏎ …");
        assert_eq!(make_label(&entry("one"), 1), "one");
    }

    #[test]
    fn long_text_is_truncated_at_200_chars() {
        let long = entry(&"x".repeat(300));
        let l = make_label(&long, 1);
        assert_eq!(l.chars().count(), 201);
        assert!(l.ends_with('…'));
    }

    #[test]
    fn multi_line_label_keeps_the_first_n_lines() {
        let e = entry("a\nb\nc\nd");
        assert_eq!(make_label(&e, 3), "a ⏎ b ⏎ c ⏎ …");
        assert_eq!(make_label(&e, 9), "a ⏎ b ⏎ c ⏎ d");
    }

    #[test]
    fn image_label_is_untouched() {
        let mut e = entry("图片 800x600");
        e.is_image = true;
        assert_eq!(make_label(&e, 1), "图片 800x600");
    }

    #[test]
    fn human_age_boundaries() {
        assert_eq!(human_age(100, 130), "刚刚");
        assert_eq!(human_age(0, 120), "2 分钟前");
        assert_eq!(human_age(0, 7200), "2 小时前");
        assert_eq!(human_age(0, 172800), "2 天前");
        // 时钟回拨不能给出负数
        assert_eq!(human_age(500, 100), "刚刚");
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

        let (items, ids) = render(&store, "", 0, &Settings::default(), &[], "");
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
}

