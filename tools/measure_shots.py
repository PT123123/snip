"""读 snip 的无头出图（`SNIP_SNAPSHOT=<目录>` 产出的 PNG），把版式断言落在像素上。

为什么要有这个脚本：`cargo test` 那 91 条门看不见像素，而「搜索框占不占满一行」
「短行是不是飘在中间」「行尾列贴不贴右边缘」「那根通栏细线贴在条带顶上还是压在正中」
只有像素能回答。本机又不许脚本截屏，所以图由程序自己画进内存缓冲区，这里只负责量。

0.1.11 的实拍就是靠这个脚本判红的：搜索框只横跨 8% 面板宽、短行的文字从 x=124
才开始、行尾列离右边距 178px——三条 `.slint` 里的 `alignment: center` 造成的
（Slint 只要写了 alignment 就不再拉伸子项，`horizontal-stretch: 1` 跟着失效）。
同一批图还量出另一条律：浮在条带上的 1px 细线不写 `y` 会落在条带竖直正中，
底栏那根因此从「N 条 · 已复制」那行字中间划过去（y=347，带子 334..359）。

用法：python tools/measure_shots.py <PNG 目录>
退出码：0 = 全过；1 = 有条断言红（打印每一条的实测值）。
"""

import os
import sys

from PIL import Image

# 顶部搜索行 46px 高（框占 y 7..39）；面板按 SNAP_H=360 拍，底栏分隔线在 y≈343。
HEADER_TOP, HEADER_BOTTOM = 6, 40
LIST_TOP = 50
LIST_BOTTOM = 335
# 预览条开着时，列表只到 y≈240，再往下是预览自己的正文（那边不讲行的左边距）。
LIST_BOTTOM_PREVIEW = 240
# 多选档：动作栏压在列表下面，y=300 起，所以列表只量到 296。
LIST_BOTTOM_MULTI = 296
# 多选档的行首多了 18px 勾选框 + 9px 间距（Rust 里的 ROW_CHECK_W），文字从 39 起。
# 扫描只能从 34 起：再往左就扫到勾选框的边框，最左墨列会被夹成 29，看不出真起点。
MULTI_SCAN_X0, MULTI_TEXT_X = 34, 39
# 标签列：缩略图/勾选框占掉左边 56px，量行距只看这一列，免得被 40px 图块带偏。
# 多选档还要用它躲开行首那道 2px 选中竖条——竖条会把上下两条选中行的带粘成一条。
LABEL_X0 = 56
# 行的左边距是 12px（.slint 里 padding-left），字形还有 1~2px 的左侧空隙。
LEFT_PAD, LEFT_TOL = 12, 6
# 行尾列右边缘：padding-right 12px；这一档没有勾选框，图钉另算。
RIGHT_SLACK = 46
# 浮条右边缘：带边框的按钮会顶到 x=471，但裸字形（撤销条末尾的 ×）在自己
# 的按钮框里还留 ~10px 空隙，所以这里只能收到 24，不能跟左边距一样收死。
BAR_RIGHT_SLACK = 24
# 深色主题的 Theme.border 实测值（导航区下面那根线整行都是它）。
# 分隔线的断言按颜色认，不按亮度：它和面板底只差 22，用 `bands()` 那套阈值 40 认不出来。
# warm 档是同一根线在米色主题下的实测值——线的位置两档必须一样，所以颜色也得按档取。
BORDER_RGB = {"dark": (72, 89, 63), "warm": (173, 151, 100)}
BORDER_TOL = 12
# 一行的槽位高、底栏高：用来把「像素里的分隔线位置」和 Rust 里的算术对上。
FOOTER_H, NAV_LINE_Y, LIST_TOP_MEASURED = 26, 51, 52
# chips 每开一行把导航区撑高 24px（chip 22 + padding-top 2）。Rust 的 CHIP_ROW_H 是同一个数，
# 由 `chip_rows_shrink_the_viewport` 从 .slint 读回来钉；这里只认像素。
CHIP_ROW_H = 24
# 视口高 → 一屏整槽条数（单行 / 带行尾列 / 带缩略图 / 三行）。Rust 的 list_viewport_h 算同一件事。
ROWS_PER_SCREEN = {282: (10, 9, 6, 4), 234: (9, 7, 5, 3)}
# 带缩略图的那一档，行的文字起点本来就该往后挪一格，左边距断言不适用。
THUMB_X0, THUMB_X1 = 12, 52
# 底栏右下版本号那一格：右边缘离边框的余量（padding-right 12 + 字形右侧空隙 ~1）。
VERSION_SLACK_MIN, VERSION_SLACK_MAX = 6, 16
VERSION_W_MIN = 16
# 空态整组内容必须水平居中：允许 2px 的抖动。
CENTER_TOL = 2
# 选中行底色（深色主题下 Palette.selection-background 的实测值）。
SELECTION_RGB = (0, 120, 212)
SELECTION_TOL = 12
# 类型筛选 chips：一颗 30px 宽、间隔 16px，四颗（全部 / 文本 / 图片 / 文件）。
CHIP_W, CHIP_GAP, CHIP_N = 30, 16, 4
# 点亮那颗是 Theme.text（实测 206~230），没点的是 Theme.dim（实测 135~178）。
CHIP_LIT_MIN, CHIP_DIM_MAX = 200, 190
# 底栏左侧读数：右侧按键提示组从 x=317 才开始（实拍），左簇按这条线切。
FOOTER_LEFT_ZONE_END = 300


def load(path):
    im = Image.open(path).convert("L")
    w, h = im.size
    px = im.load()
    vals = sorted(px[x, y] for y in range(0, h, 3) for x in range(0, w, 3))
    return px, w, h, vals[len(vals) // 2]


def bands(px, w, h, bg, y0, y1, x0, x1, skip_solid=True, sel=None):
    """[y0,y1)×[x0,x1) 里的文字带：每段是 (起, 止, 最左墨列, 最右墨列)。

    `skip_solid`：整行 90% 以上都是墨的那一行不算文字，是结构线（选中行的通栏
    描边、分隔线）——留着它会把上下两行的带粘成一条，行距就假抖。
    量缩略图那一格时要关掉：图块本身就是一整块实心。

    `sel=(起, 止, 格底)`：光标那一格的「底」是选中色，不是面板底。拿面板底当参照，
    整格底色每一列都算墨，实心判定只在**没有字的空档行**成立；一旦落到有字的那几行
    （字和选中底的差 < 40 的那些列掉出去），这一格就不再算实心，于是左边距量到 x=4
    ——那是底色，不是文字（marks_sel 实拍：y=59..70 只有 289~415 列命中，90% 线在 427）。
    """
    def hit(x, y):
        ref = sel[2] if sel and sel[0] <= y < sel[1] else bg
        return abs(px[x, y] - ref) > 40  # noqa: E731  底色与面板底差 22，字差 90+

    span = max(1, x1 - x0)
    out, start = [], None
    for y in range(y0, y1):
        cols = [x for x in range(x0, x1) if hit(x, y)]
        # 写反过一次：`skip_solid or …` 让「跳过实心行」这个开关永远是开的，
        # 光标行那种整行通栏的选中底色因此被当成一行文字（row_sel 实拍暴露）。
        on = bool(cols) and (not skip_solid or len(cols) < 0.9 * span)
        if on and start is None:
            start = y
        if not on and start is not None:
            out.append((start, y - 1))
            start = None
    if start is not None:
        out.append((start, y1 - 1))
    spans = []
    for (a, b) in out:
        cols = [x for x in range(x0, x1) if any(hit(x, y) for y in range(a, b + 1))]
        if cols:
            spans.append((a, b, cols[0], cols[-1]))
    return spans


def measure(name, path, rail, thumb, list_bottom, pitch=True, x0=0, pad=LEFT_PAD,
            list_top=LIST_TOP, sel_row=None):
    px, w, h, bg = load(path)
    fails = []
    # 搜索框那一格是通栏的 1px 边框，正好是「实心行」——按 skip_solid 的默认会被跳掉，
    # 于是只剩占位文字被当成框宽（narrow 档实拍量出 26%，看着像缺陷其实是门在骗自己）。
    hdr = bands(px, w, h, bg, HEADER_TOP, HEADER_BOTTOM, 0, w, skip_solid=False)
    box = max((s[3] - s[2] + 1) for s in hdr) if hdr else 0
    if box < 0.6 * w:
        fails.append(f"{name}: 搜索框只横跨 {box}px（{box / w:.0%} 面板宽），没占满一行")
    # 右边缘还得留出一个右边距：贴到 x=w-1 = 内容列比窗口还宽、右边整条被裁
    # （narrow.png 实拍 316 窗口里框画到 x=315，因为通栏尺寸的绑定压过了设置）。
    if hdr:
        slack = w - 1 - max(s[3] for s in hdr)
        if not (6 <= slack <= 16):
            fails.append(f"{name}: 搜索框右边缘离边框 {slack}px，应是右边距 12px 上下（≤0 = 内容列没跟着窗口缩）")

    # 认「行」：不带缩略图的那几档整行宽度扫（短标签只有几个字，从 x=56 扫会把
    # 它漏掉、只剩行尾列，行距就跟着假抖）；带缩略图/勾选框的那两档反过来必须
    # 只扫标签列，否则 40px 的图块和行首选中竖条会把上下两行的带粘成一条。
    # 右边界收到 w-2：选中行外面那一圈 1px 描边在 x=0 和 x=479 各留一根竖线，
    # 两条选中行相邻时会被它粘成一条 53px 的高带（多选档实拍）。
    # 有光标那一档：把那一格的底当成那一格的参照（marks_sel 实拍，否则左边距量到 x=4 的底色）。
    sel = None
    if sel_row is not None:
        y0c, y1c = list_top + sel_row * 26, list_top + (sel_row + 1) * 26
        strip = sorted(px[x, y0c + 2] for x in range(x0 + 4, w - 2))
        sel = (y0c, y1c, strip[len(strip) // 2])
    ls = [s for s in bands(px, w, h, bg, list_top, list_bottom, x0, w - 2, sel=sel)
          if s[1] - s[0] >= 6]
    if len(ls) < 5:
        fails.append(f"{name}: 只认出 {len(ls)} 条文字带，夹具本该有 9 行")
    if not thumb:
        for a, b, left, x1 in ls:
            if abs(left - pad) > LEFT_TOL:
                fails.append(f"{name}: y={a}..{b} 那行的文字从 x={left} 才开始（左边距应是 {pad}±{LEFT_TOL}）")
    else:
        # 这一档只核缩略图真画出来了：图块要顶在左边距上、宽约 40px。
        tb = bands(px, w, h, bg, list_top, list_bottom, 0, LABEL_X0, skip_solid=False)
        got = [s for s in tb if s[2] <= LEFT_PAD + 2 and s[3] >= THUMB_X1 - 14]
        if not got:
            fails.append(f"{name}: 没在 x={THUMB_X0}..{THUMB_X1} 认出 40px 缩略图")
    if len(ls) >= 2:
        pitchv = [ls[i + 1][0] - ls[i][0] for i in range(len(ls) - 1)]
        # 行距必须全列一致：滚动定位算的是「内容起点 + 下标 × 行高」，只要有一行
        # 自己撑高，点第 5 行就会选中第 6 行。多行档（lines3）量不出这个，跳过。
        if pitch and max(pitchv) - min(pitchv) > 2:
            fails.append(f"{name}: 行距不一致 {sorted(set(pitchv))}——槽位高不再是一个数，滚动定位会错行")
        last = ls[-1]
        if rail and w - last[3] > RIGHT_SLACK:
            fails.append(f"{name}: 最短一行的行尾列右边缘在 x={last[3]}，离右边距 {w - last[3]}px（应 ≤{RIGHT_SLACK}）")
        print(f"  {name:11s} 面板 {w}x{h}  搜索框 {box}px({box / w:.0%})  文字带 {len(ls)} 条  "
              f"行距 {sorted(set(pitchv))}  最左 x={min(s[2] for s in ls)}  末行右边缘 x={last[3]}")
    return fails


# 每档 y≥200 段该出现的通栏分隔线；没列在这里的档只该有底栏那一条。
# 334 = 面板 360 − 底栏 26：底栏那根线必须贴在条带**顶上**。
# 修之前它在 y=347（= 334+13，条带的竖直中间），把底栏那行读数从中间划断；
# 多选栏的在 317（条带 300..333 的正中）、预览条的在 282（条带 230..333 的正中）。
DIVIDERS = {
    "preview_on": [230, 334],
    "multi_on": [300, 334],
}
# 每档开几行 chips（类型筛选 + 标签筛选）：默认 0，chips_on 两行都开。
CHIP_ROWS = {"chips_on": 2, "text_only": 2}


def measure_dividers(name, path, theme="dark"):
    """导航区下面那根线 + 通栏分隔线落在哪一行，以及列表视口到底多高。"""
    rgb = Image.open(path).convert("RGB")
    w, h = rgb.size
    px = rgb.load()
    want = BORDER_RGB[theme]
    near = lambda c: sum(abs(a - b) for a, b in zip(c, want)) <= BORDER_TOL  # noqa: E731
    full = [y for y in range(h) if sum(1 for x in range(w) if near(px[x, y])) > 0.85 * w]
    fails = []
    # 搜索框的上下边框（y=7 / 38）也是通栏的，从 40 起才算导航区下面那根。
    nav = [y for y in full if 40 <= y < 200]
    nav_want = [NAV_LINE_Y + CHIP_ROW_H * CHIP_ROWS.get(name, 0)]
    if nav != nav_want:
        fails.append(f"{name}: 导航区下面的线在 y={nav}，应是 {nav_want}——列表起点跟着它走")
    got = [y for y in full if y >= 200]
    if got != DIVIDERS.get(name, [334]):
        fails.append(f"{name}: 通栏分隔线在 y={got}，应是 {DIVIDERS.get(name, [334])}——不写 y 的线会掉到条带正中")
    # 视口高 = 底栏那根线 − 列表起点。Rust 的 list_viewport_h 必须和这个是同一个数，
    # 「一屏几条」两边才算的一件事。
    if got and got[-1] == h - FOOTER_H and nav:
        vp = got[-1] - (nav[0] + 1)
        want_rows = ROWS_PER_SCREEN.get(vp)
        if want_rows is None:
            fails.append(f"{name}: 列表视口量出来 {vp}px，{sorted(ROWS_PER_SCREEN)} 里没有这一档")
        else:
            rows = tuple(vp // k for k in (26, 30, 44, 66))
            print(f"  {name:11s} 线 y={nav[0]}/{got}  视口 {vp}px  一屏整槽 "
                  f"单行{rows[0]} 开列{rows[1]} 带图{rows[2]} 三行{rows[3]}")
            if rows != want_rows:
                fails.append(f"{name}: 一屏条数 {rows} 和 docs 里的 {want_rows} 不符")
    elif got:
        fails.append(f"{name}: 底栏分隔线不在 y={h - FOOTER_H}（最后一条 {got[-1]}），底栏那格的位置不对")
    return fails


def measure_bar(name, path, accent):
    """量底部那一条浮动的动作条（多选栏 / 撤销条）。

    条子本身没有固定 y 可写（列表长短会推它），所以按「这一行有任何墨」认：
    取 y∈[250, 底栏分隔线) 里最长的一段，允许 2px 的缝。
    这里以前用的是「整行 70% 都不是底色」，那是踩在缺陷上的：多选栏里只有按钮的
    上下边框够宽，中间那些行只有 10 个像素（按钮的竖边），于是门量的其实是
    那根飘到条带正中的分隔线（y=317）——线修回 y=300 之后门当场变成空跑。
    """
    px, w, h, bg = load(path)
    fails = []
    line = [y for y in range(250, h - FOOTER_H) if sum(1 for x in range(w) if abs(px[x, y] - bg) > 8) >= 3]
    runs = []
    for y in line:
        if runs and y - runs[-1][1] <= 2:
            runs[-1][1] = y
        else:
            runs.append([y, y])
    if not runs:
        return [f"{name}: 在 y=250..{h - FOOTER_H} 没认出任何一条通栏的条（多选栏/撤销条没画出来？）"]
    y0, y1 = max(runs, key=lambda r: r[1] - r[0])
    hit = lambda x, y: abs(px[x, y] - bg) > 40  # noqa: E731
    # 撤销条从 x=4 起扫：那道竖条自己就是墨迹，留着它「贴左边距」这条断言会永远为真。
    cols = [x for x in range(4 if accent else 0, w) if any(hit(x, y) for y in range(y0 + 1, y1))]
    if len(cols) < 40:
        return [f"{name}: 条带 y={y0}..{y1} 里只认出 {len(cols)} 列墨迹，夹具里这一条该有文字加三四个按钮"]
    left, right = cols[0], cols[-1]
    # 左边距 8px（条内的 HorizontalLayout 写死 x: 8px），按钮自己还有 1px 边框。
    if left > 14:
        fails.append(f"{name}: 条带 y={y0}..{y1} 的内容从 x={left} 才开始，没贴着左边距（应 ≤14）——十有八九是 alignment 又写回来了")
    if w - 1 - right > BAR_RIGHT_SLACK:
        fails.append(f"{name}: 条带最右一个按钮的右边缘在 x={right}，离右边距 {w - 1 - right}px（应 ≤{BAR_RIGHT_SLACK}）——中间那根撑杆没吃到宽度")
    if accent:
        rgb = Image.open(path).convert("RGB").load()
        stripe = [x for x in range(w) if any(
            rgb[x, y][2] > 180 and rgb[x, y][1] > 150 and rgb[x, y][0] < 180
            for y in range(y0, y1 + 1))]
        if not stripe:
            fails.append(f"{name}: 条带 y={y0}..{y1} 里没有强调色竖条")
        elif max(stripe) > 2:
            fails.append(f"{name}: 强调色竖条跑到 x={min(stripe)}..{max(stripe)}，应贴在 x=0..1（竖条就是这条的「这里有个退路」记号）")
    print(f"  {name:11s} 条带 y={y0}..{y1}  内容 x={left}..{right}  余量 左{left} 右{w - 1 - right}"
          + ("  竖条 x=0..1" if accent and stripe else ""))
    return fails


def xclusters(px, w, y0, y1, bg, gap=3, thresh=40):
    """[y0,y1) 横条里按 x 分成几簇文字（簇间留白 >gap 就断开）。"""
    cols = [x for x in range(w) if any(abs(px[x, y] - bg) > thresh for y in range(y0, y1))]
    out = []
    for x in cols:
        if out and x - out[-1][1] <= gap:
            out[-1][1] = x
        else:
            out.append([x, x])
    return [(a, b) for a, b in out]


def measure_footer(name, path):
    """底栏右下那一格版本号画没画、贴不贴右边距；左侧那句读数必须贴左边距。

    0.1.12 补这条是因为出图通道自己漏灌了 `set_app_version`：那条通道在单实例交接
    之前就 exit，而版本号是 main() 在交接之后才灌的，于是底栏右格一直是空的，
    「底栏画了什么」以前根本没有像素断言在管。
    左侧那句从本轮起每档都该有：以前它被「行尾显示时间与字数」那颗开关连带关掉，
    默认装机的底栏只剩右侧按键提示（实拍：左簇起 x=317）。
    """
    px, w, h, bg = load(path)
    cls = xclusters(px, w, h - FOOTER_H + 1, h - 1, bg)
    fails = []
    if not cls:
        return [f"{name}: 底栏 y={h - FOOTER_H + 1}..{h - 2} 里没有任何文字簇，那行读数没画出来"]
    right = cls[-1][1]
    slack = w - 1 - right
    if right - cls[-1][0] + 1 < VERSION_W_MIN:
        fails.append(f"{name}: 底栏最右一簇只有 {right - cls[-1][0] + 1}px 宽，版本号那么长的串画不下")
    elif not (VERSION_SLACK_MIN <= slack <= VERSION_SLACK_MAX):
        fails.append(f"{name}: 底栏最右一簇的右边缘在 x={right}，离边框 {slack}px（应在 {VERSION_SLACK_MIN}..{VERSION_SLACK_MAX}，即贴右边距）")
    left = cls[0][0]
    if left > LEFT_PAD + LEFT_TOL:
        fails.append(f"{name}: 底栏左侧那句读数没画——最左的墨在 x={left}，那是靠右对齐的按键提示"
                     f"（读数该从 {LEFT_PAD}±{LEFT_TOL} 起笔）")
    print(f"  {name:11s} 底栏 {len(cls)} 簇  左簇起 x={left}  右簇 x={cls[-1][0]}..{right}  余量 {slack}px")
    return fails


def measure_hint(name, path, want):
    """空态（还没复制过 / 搜不到）：图标 + 文字整组水平居中，顶格那颗得是单个字形。"""
    px, w, h, bg = load(path)
    ls = [s for s in bands(px, w, h, bg, LIST_TOP_MEASURED, h - FOOTER_H, 0, w) if s[1] - s[0] >= 5]
    fails = []
    if len(ls) != want:
        return [f"{name}: 列表区认出 {len(ls)} 条带，这一档该是图标 + {want - 1} 行提示"], None
    mid = (w - 1) / 2
    for a, b, x0, x1 in ls:
        c = (x0 + x1) / 2
        if abs(c - mid) > CENTER_TOL:
            fails.append(f"{name}: y={a}..{b} 那条内容中心在 x={c}，离面板中线 {mid} 有 {abs(c - mid):.1f}px（应 ≤{CENTER_TOL}）——空态要居中")
    a, b, x0, x1 = ls[0]
    wide, tall = x1 - x0 + 1, b - a + 1
    if wide > 30 or tall > 26:
        fails.append(f"{name}: 第一条带 {wide}x{tall}px 不像单个图标（应 ≤30x26），空态顶格该是一颗 🗂/🔍 而不是整行字")
    print(f"  {name:11s} 提示 {len(ls)} 条带  图标 {wide}x{tall} @ x={(x0 + x1) // 2} y={a}..{b}  "
          f"居中偏差 {max(abs((s[2] + s[3]) / 2 - mid) for s in ls):.1f}px")
    return fails, ls[0]


def compare_icons(path_a, band_a, path_b, band_b):
    """两张空态屏的图标必须是两颗不同的字形。

    0.1.12 之前两档共用一颗 🗂：搜索无结果那里画一个空文件柜，说的是「你还没复制过
    东西」，可下面那行字已经换了主语（「换个词试试」）。界面上同一句反话不能有两个意思。
    """
    def crop(path, band):
        a, b, x0, x1 = band
        im = Image.open(path).convert("L")
        cx, cy = (x0 + x1) // 2, (a + b) // 2
        return list(im.crop((cx - 16, cy - 16, cx + 16, cy + 16)).getdata())

    da, db = crop(path_a, band_a), crop(path_b, band_b)
    diff = sum(1 for x, y in zip(da, db) if abs(x - y) > 40)
    if diff < 100:
        return [f"empty_hist / no_match: 两档的图标 32x32 盒里只有 {diff}/{len(da)} 个像素不同——"
                "「还没内容」和「搜不到」共用一颗字形，等于在说两件不同的事"], None
    print(f"  {'icons':11s} 两颗图标 {diff}/{len(da)} 像素不同（🗂 vs 🔍）")
    return [], diff


def measure_stripe(name, path, index=None, row_h=26, top=LIST_TOP_MEASURED):
    """光标行左侧那道 2px 强调色竖条：在不在、在不在「列表起点 + 下标 × 行高」上。

    滚动定位算的就是这个乘积，竖条画错一格 = 点第 5 行选中第 6 行的那种错。
    """
    rgb = Image.open(path).convert("RGB")
    w, h = rgb.size
    px = rgb.load()
    y1 = h - FOOTER_H
    ys = [y for y in range(top, y1)
          if any(px[x, y][2] > 180 and px[x, y][1] > 150 and px[x, y][0] < 180 for x in range(0, 2))]
    runs = []
    for y in ys:
        if runs and y - runs[-1][1] <= 1:
            runs[-1][1] = y
        else:
            runs.append([y, y])
    runs = [(a, b) for a, b in runs]
    if index is None:
        if runs:
            return [f"{name}: 没有光标行，列表区却画了强调色竖条 {runs}——光标状态漏进了这一档"]
        print(f"  {name:11s} 无光标 → 无竖条")
        return []
    want = (top + index * row_h, top + (index + 1) * row_h - 1)
    if runs != [want]:
        return [f"{name}: 第 {index} 行的竖条量出来 {runs}，应是 [{want}]（= 列表起点 {top} + 下标 × 行高 {row_h}）"]
    print(f"  {name:11s} 光标行 {index} 竖条 y={want[0]}..{want[1]}（{top}+{index}×{row_h}）")
    return []


def measure_chips(path):
    """chips 行：选中那颗的 2px 下划线贴在左边距上，一行一条，两条之间隔一个 chip 行高。"""
    rgb = Image.open(path).convert("RGB")
    w, h = rgb.size
    px = rgb.load()

    def acc(y):
        return [x for x in range(w)
                if px[x, y][2] > 180 and px[x, y][1] > 150 and px[x, y][0] < 180]

    runs = []
    for y in range(LIST_TOP_MEASURED, NAV_LINE_Y + 2 * CHIP_ROW_H):
        xs = acc(y)
        if not xs:
            continue
        if runs and y - runs[-1][0] == runs[-1][3] and xs[0] == runs[-1][1] and xs[-1] == runs[-1][2]:
            runs[-1] = (runs[-1][0], xs[0], xs[-1], runs[-1][3] + 1)
        else:
            runs.append((y, xs[0], xs[-1], 1))
    fails = []
    if len(runs) != 2:
        return [f"chips_on: 选中 chips 的下划线量到 {len(runs)} 条 {runs}，两行 chips 各该点亮一颗"]
    for i, (y, x0, x1, tall) in enumerate(runs):
        if x0 != LEFT_PAD:
            fails.append(f"chips_on: 第 {i + 1} 条下划线从 x={x0} 起，没贴在左边距 {LEFT_PAD} 上")
        if tall != 2:
            fails.append(f"chips_on: 第 {i + 1} 条下划线 {tall}px 高，应是 2px")
    if runs[1][0] - runs[0][0] != CHIP_ROW_H:
        fails.append(f"chips_on: 两条下划线相隔 {runs[1][0] - runs[0][0]}px，Rust 的 CHIP_ROW_H 里 {CHIP_ROW_H}")
    print("  chips_on    下划线 " + " / ".join(f"y={y}..{y + t - 1} x={x0}..{x1}" for y, x0, x1, t in runs))
    return fails


def measure_chip_active(name, path, want):
    """类型 chips 行里点亮的是哪一颗：按字形最亮度取，不按下划线。

    下划线那条 Rectangle 写着 `animate background { duration: 120ms }`，而无头出图
    不跑事件循环——快照永远是动画的起始帧，改完属性立刻拍，下划线还停在上一颗上
    （text_only.png 实拍：模型侧 filter=1、列表 7 行，下划线仍在 x=12..41）。
    文字颜色那一条没套 animate，所以「哪颗被点亮」只能量它。
    """
    px, w, h, bg = load(path)
    lums = []
    for i in range(CHIP_N):
        x0 = LEFT_PAD + i * (CHIP_W + CHIP_GAP)
        lums.append(max(px[x, y] for y in range(56, 68) for x in range(x0, x0 + CHIP_W)))
    got = max(range(CHIP_N), key=lambda i: lums[i])
    fails = []
    if got != want:
        fails.append(f"{name}: chips 行点亮的是第 {got} 颗（最亮 {[round(v) for v in lums]}），"
                     f"这一档该点第 {want} 颗——筛选改了数据却没改界面")
    if lums[got] < CHIP_LIT_MIN:
        fails.append(f"{name}: 点亮那颗最亮只有 {lums[got]}，低于 {CHIP_LIT_MIN}——它没被画成 Theme.text")
    rest = [v for i, v in enumerate(lums) if i != got]
    if max(rest) > CHIP_DIM_MAX:
        fails.append(f"{name}: 没点亮的那几颗里有 {max(rest)} 亮度的，高于 {CHIP_DIM_MAX}——点亮和没点亮分不开")
    print(f"  {name:11s} chips 点亮第 {got} 颗  最亮 {lums[got]}（其余 ≤{max(rest)}）")
    return fails


def measure_selection(name, path, index, row_h=26, top=LIST_TOP_MEASURED):
    """选中行的底色必须铺满整行、且只铺光标那一格。

    只铺到文字末端是这种版式最常见的错（行看起来像被截短）；铺满但串到上下格，
    说明槽位算式和 `measure_stripe` 量的那道竖条不一致。
    """
    rgb = Image.open(path).convert("RGB")
    w, h = rgb.size
    px = rgb.load()
    y1 = h - FOOTER_H

    def hit(x, y):
        c = px[x, y]
        return all(abs(c[i] - SELECTION_RGB[i]) < SELECTION_TOL for i in range(3))

    ys = [y for y in range(top, y1) if any(hit(x, y) for x in range(2, w))]
    runs = []
    for y in ys:
        if runs and y - runs[-1][1] <= 1:
            runs[-1][1] = y
        else:
            runs.append([y, y])
    xs = [x for y in range(top, y1) for x in range(2, w) if hit(x, y)]
    box = (min(xs), max(xs)) if xs else None
    if index is None:
        if runs:
            return [f"{name}: 没有光标行，列表区却画了选中底色 {[(a, b) for a, b in runs]}——底色漏进了这一档"]
        print(f"  {name:11s} 无光标 → 无选中底色")
        return []
    want = (top + index * row_h, top + (index + 1) * row_h - 1)
    fails = []
    if [(a, b) for a, b in runs] != [want]:
        fails.append(f"{name}: 选中底色量到 {[(a, b) for a, b in runs]}，应是 [{want}]（第 {index} 格）")
    elif box[0] > LEFT_PAD or box[1] < w - 2:
        fails.append(f"{name}: 选中底色只铺到 x={box[0]}..{box[1]}（面板宽 {w}，左边距 {LEFT_PAD}）——"
                     "没铺满整行，这一行看起来像被截短了")
    else:
        print(f"  {name:11s} 选中底色 y={want[0]}..{want[1]} 整行铺满 x={box[0]}..{box[1]}（面板宽 {w}）")
    return fails


def compare_readout(pa, pb):
    """两张屏的底栏左侧读数：数变了那句得跟着变（筛选态不许只改数据）。"""
    fails = []
    reads = {}
    for tag, p in [("chips_on", pa), ("text_only", pb)]:
        px, w, h, bg = load(p)
        cls = [c for c in xclusters(px, w, h - FOOTER_H + 1, h - 1, bg) if c[0] < FOOTER_LEFT_ZONE_END]
        if not cls:
            fails.append(f"{tag}: 底栏左侧没有读数（那句「N 条」没画出来）")
            continue
        if cls[0][0] > LEFT_PAD + LEFT_TOL:
            fails.append(f"{tag}: 底栏读数从 x={cls[0][0]} 起，没贴左边距 {LEFT_PAD}±{LEFT_TOL}")
        reads[tag] = (px, w, h, bg, cls[0][0], cls[-1][1])
    if len(reads) != 2:
        return fails
    _, wa, ha, _, a0, a1 = reads["chips_on"]
    _, _, _, _, b0, b1 = reads["text_only"]
    if b1 - a1 < 30:
        fails.append(f"筛选后那句读数只从 x={a1} 长到 x={b1}（{b1 - a1}px），"
                     "看不出「剩几条 / 共几条 · 筛选：哪一类」被写进了底栏")
    px_a, w_a, h_a, bg_a, _, _ = reads["chips_on"]
    px_b, _, _, _, _, _ = reads["text_only"]
    diff = sum(1 for y in range(h_a - FOOTER_H + 1, h_a - 1)
               for x in range(0, FOOTER_LEFT_ZONE_END) if px_a[x, y] != px_b[x, y])
    if diff < 40:
        fails.append(f"两张屏底栏左侧只有 {diff} 个像素不同——筛选态的读数根本没换字")
    print(f"  底栏读数    全量 x={a0}..{a1} → 筛选后 x={b0}..{b1}  左侧像素差 {diff}")
    return fails


def measure_search(name, path, want):
    """搜索态：列表只剩命中的那一行，但行不能换位置、左边距不能变。"""
    px, w, h, bg = load(path)
    ls = [s for s in bands(px, w, h, bg, LIST_TOP_MEASURED, h - FOOTER_H, 0, w) if s[1] - s[0] >= 6]
    if len(ls) != want:
        return [f"{name}: 搜索态列表里有 {len(ls)} 行，夹具里那个词只该命中 {want} 行"]
    a, b, x0, x1 = ls[0]
    fails = []
    if abs(x0 - LEFT_PAD) > LEFT_TOL:
        fails.append(f"{name}: 命中行从 x={x0} 才开始（左边距应是 {LEFT_PAD}±{LEFT_TOL}）")
    if (a - LIST_TOP_MEASURED) // 26 != 0:
        fails.append(f"{name}: 命中行画在 y={a}，比列表起点低了 {(a - LIST_TOP_MEASURED) // 26} 个槽位——搜索后没回到顶部")
    print(f"  {name:11s} 命中 {len(ls)} 行  首行 y={a}..{b} x={x0}..{x1}")
    return fails


# --- 行尾那几面小旗子（📌 置顶 / ➕ 进序列 / ✔ 已粘贴），marks_* 那三档 ---
# 480 实拍：三面 423..465、两面 439..464、一面 456..465。这里一律写成「离面板右边缘
# 的偏移」而不是绝对 x：316 那档（marks_narrow）实拍 x=259..301 = 316−57..316−15，
# 和 480 一颗像素都不差。绝对写法只会让窄面板那一档假红，偏移写法才量得出
# 「旗子被布局挤掉一格」和「正文把旗子顶出窗口」这两类窄面板缺陷。
FLAG_ROWS = {0: (3, 57, 15), 3: (2, 41, 16), 6: (1, 24, 15)}
FLAG_TOL = 3
# 一颗旗子字形的墨点数下限。➕ 换回 U+271A 那种「零宽空白」是 0 点，
# 被 HorizontalLayout 挤掉半截也上不了 20。
FLAG_INK_MIN = 20
# 字形落墨那颗像素对**所在行底色**的 WCAG 对比。量的是画出来的墨，不是 Theme.dim 的
# 声明值——10px 的字形没有一颗像素是纯的，声明 3.48 的暖沙 dim 画出来最浓只有 2.69
# （marks_light 实拍，人眼看就是「这一行没有旗子」）。
# 取「最浓那颗」而不是「中位数」：📌 在这套字体回退里是**空心轮廓**（放大图看得见），
# 整颗字形全是抗锯齿混合，中位数会把「画得出来的细线」误判成「看不见」；
# 最浓那颗才是字形真正的落墨色，也是 WCAG 公式里那个「文字颜色」。
FLAG_CONTRAST_MIN = 3.0
# 拆字形的缝宽：旗子与旗子之间实测空 6~8px，同一颗字内部最多空 2px。
GLYPH_GAP = 4
# 这几行一面旗都没有（row4 是按容量填满的那行，不参与反例）：右边那一截必须空着。
NO_FLAG_ROWS = (1, 2, 5, 7, 8)
NO_FLAG_RIGHT_OFF = 40
TEXT_VS_FLAG_GAP = 8
# 进序列那一行整行的底色（Theme.seq 实拍）。它和 chips 的下划线一样都套着 animate，
# 但这一条在无头快照里是**画出来的**——所以「动画属性量不到」不能凭传说，得一条一条量。
# 按主题取：本机深色那套（苔黑）是 (58,51,23)，暖沙是 (215,229,187)。
SEQ_RGB = {"dark": (58, 51, 23), "warm": (215, 229, 187)}
SEQ_TOL = 10
# 底色只能在**保证是底**的地方采：正文密排的长 URL 行，x=200 那颗像素是字的抗锯齿边
# （实拍 (136,132,115)）。所以采两处：行左边距里 x=4（整行底色铺到 x=2 以外，
# row_sel 那一档量过），和「正文末字 → 第一面旗」这段空档的正中。
SEQ_PAD_X, SEQ_GAP_MIN = 4, 20
# 按容量填满的那几行，墨迹右边缘按**内容列宽的比例**要求：
# 按 16px 估字宽时只画到 282 / 327（占列宽 62% / 69%），按量出来的 1em=12px 之后是
# 365 / 429（80% / 94%）。ASCII 一律按 0.55em 估、URL 实测 5.5px，所以纯 ASCII 行
# 天生比中文行留得多一截；下限取 78% 是「宁可早半个字打省略号，也不许空一大截」那条
# 取舍的底线，再低就说明字宽估算漂回 16px 那一侧了。
# 每行自带「这一行挂几面旗」：内容列 = 面板宽 − 24 − marks_w(旗数)，窄面板那一档
# 咬掉 54px 之后还要填满，才是「旗子的预留量没跟着窗口走」的反例。
ROW_FILL = {
    "default": {3: (0.78, 0), 4: (0.90, 0)},
    "marks_narrow": {0: (0.78, 3), 3: (0.78, 2)},
    # 200 宽那档：三面旗咬掉 54 之后内容列只剩 122px，还没到 60 的下限，
    # 所以这一档照样该填满——填不满就是字宽估算在窄面板上另起了一套。
    "marks_skinny": {0: (0.78, 3), 3: (0.78, 2)},
}
ROW_X_PAD, MARKS_W = 24, (0.0, 24.0, 39.0, 54.0)  # MARKS_W = Rust 的 marks_w(n)
# 哪一档把光标停在第几行：那一格的底是选中色，量左边距/行距时它是那一格自己的参照，
# 拿面板底当参照会把整格底色当成墨（marks_sel 实拍：左边距量到 x=4，红的是门）。
SEL_ROWS = {"row_sel": 3, "marks_sel": 0}


def lum(p):
    return 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]


def wcag(a, b):
    """两个颜色的 WCAG 对比度（1..21）。用现成公式，不自己发明阈值口径。"""
    def lin(v):
        v /= 255.0
        return v / 12.92 if v <= 0.03928 else ((v + 0.055) / 1.055) ** 2.4

    la = 0.2126 * lin(a[0]) + 0.7152 * lin(a[1]) + 0.0722 * lin(a[2])
    lb = 0.2126 * lin(b[0]) + 0.7152 * lin(b[1]) + 0.0722 * lin(b[2])
    return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)


def row_segments(rgb, i, row_h=26, top=LIST_TOP_MEASURED, x1_off=11):
    """第 i 行的墨迹段（每段 [左, 右]）：底色按行取，序列行的整行底色不参与。"""
    px, w = rgb.load(), rgb.size[0]
    y0, y1 = top + i * row_h, top + (i + 1) * row_h
    fill = lum(px[5, y0 + row_h // 2])
    cols = sorted({x for x in range(LEFT_PAD, w - x1_off) for y in range(y0, y1)
                   if abs(lum(px[x, y]) - fill) > 40})
    segs = []
    for x in cols:
        if segs and x - segs[-1][1] <= 10:
            segs[-1][1] = x
        else:
            segs.append([x, x])
    return segs


def row_fill(rgb, i, row_h=26, top=LIST_TOP_MEASURED):
    """第 i 行的底色：取左边距里 x=4 那颗——整行底色铺到 x=2 以外（row_sel 量过）。"""
    px = rgb.load()
    return px[SEQ_PAD_X, top + i * row_h + row_h // 2]


def flag_glyphs(rgb, i, row_h=26, top=LIST_TOP_MEASURED):
    """把第 i 行末尾的旗子盒拆成一颗颗字形：[(左, 右, 最浓墨色, 中位墨色, 墨点数)]。"""
    px, w = rgb.load(), rgb.size[0]
    _, lo_off, hi_off = FLAG_ROWS[i]
    y0, y1 = top + i * row_h, top + (i + 1) * row_h
    fl = lum(row_fill(rgb, i))
    cols = {}
    # 扫到 w−1 而不是 w−hi_off：旗子被顶到右边距外（M7 实拍：200 宽上 ✔ 跑到 x=184..193）
    # 正是这一条断言要抓的缺陷，窗口按「期望位置 + 容差」收死就等于看不见它，
    # 只会让墨点数那条先红——红在别处 = control 打偏。
    for x in range(w - lo_off - FLAG_TOL, w - 1):
        hits = [px[x, y] for y in range(y0, y1) if abs(lum(px[x, y]) - fl) > 40]
        if hits:
            cols[x] = hits
    segs, cur = [], []
    for x in sorted(cols):
        if cur and x - cur[-1] > GLYPH_GAP:
            segs.append((cur[0], cur[-1]))
            cur = []
        cur.append(x)
    if cur:
        segs.append((cur[0], cur[-1]))
    out = []
    for a, b in segs:
        vals = sorted((c for x in range(a, b + 1) if x in cols for c in cols[x]),
                      key=lambda c: -abs(lum(c) - fl))
        out.append((a, b, vals[0], vals[len(vals) // 2], len(vals)))
    return out


def row_ink_cols(rgb, i, x1_off=11, row_h=26, top=LIST_TOP_MEASURED):
    """第 i 行有墨的列（整行底色不参与）。"""
    px, w = rgb.load(), rgb.size[0]
    y0, y1 = top + i * row_h, top + (i + 1) * row_h
    fl = lum(row_fill(rgb, i))
    return sorted({x for x in range(LEFT_PAD, w - x1_off) for y in range(y0, y1)
                   if abs(lum(px[x, y]) - fl) > 40})


def measure_flags(name, path, theme="dark", seq_rows=(0, 3), no_flag_rows=NO_FLAG_ROWS):
    """行尾旗子：该挂几面挂几面、每面都画得出来、和行底分得开，正文不许压上来。

    旗子组的位置按**拆出来的字形**取（第一颗的左边缘、最后一颗的右边缘），
    不按 `row_segments` 的合并段取：那条按 10px 缝合并，正文一旦挤进旗子那一截
    （就是「压上了」这个缺陷本身）会和旗子粘成一段，位置断言先红、间隔断言永远轮不到。

    `seq_rows` 是「这几行进了解列，整行该是 Theme.seq 底色」：光标停在哪一行，那一格
    就被选中底盖掉（marks_sel 那一档），再拿 SEQ_RGB 去比就是门的错不是画面的错。
    `no_flag_rows` 是反例行；面板窄到正文自己就要顶到 x=w−24 时（200 那一档）这条
    下限失去意义，留空。
    """
    rgb = Image.open(path).convert("RGB")
    w, px = rgb.size[0], rgb.load()
    fails = []
    checks = 0
    for i, (n, lo_off, hi_off) in FLAG_ROWS.items():
        cols = row_ink_cols(rgb, i)
        glyphs = flag_glyphs(rgb, i)
        if not cols:
            fails.append(f"{name}: 第 {i} 行一个字都没有，{n} 面旗无从谈起")
            continue
        checks += 1
        if not glyphs:
            fails.append(f"{name}: 第 {i} 行该挂 {n} 面旗，"
                         f"x≥{w - lo_off - FLAG_TOL} 里一颗字形都没有")
            continue
        got = (glyphs[0][0], glyphs[-1][1])
        want = (w - lo_off, w - hi_off)
        body = [x for x in cols if x < got[0]]
        if not body:
            fails.append(f"{name}: 第 {i} 行第一面旗（x={got[0]}）左边没有正文，"
                         "这一行该有正文")
            continue
        text_end, gap = max(body), got[0] - max(body)
        checks += 1
        if abs(got[0] - want[0]) > FLAG_TOL or abs(got[1] - want[1]) > FLAG_TOL:
            fails.append(f"{name}: 第 {i} 行挂 {n} 面旗，旗子组应在 x={want[0]}..{want[1]}±{FLAG_TOL}"
                         f"（面板宽 {w}，离右边缘 {lo_off}..{hi_off}），实拍 {got[0]}..{got[1]}"
                         "——靠左就是正文挤上来了或旗子没贴右边缘，靠右就是旗子被顶到窗口外")
        if gap < TEXT_VS_FLAG_GAP:
            fails.append(f"{name}: 第 {i} 行正文末字（x={text_end}）离第一面旗只有 {gap}px"
                         f"（≥{TEXT_VS_FLAG_GAP}）——压上了")
        print(f"  {name:13s} 第 {i} 行 {n} 面旗 x={got[0]}..{got[1]}（离右 {w - got[0]}..{w - got[1]}）"
              f"  正文让到 x={text_end}  间隔 {gap}px")
        checks += 1
        if len(glyphs) != n:
            fails.append(f"{name}: 第 {i} 行该拆出 {n} 面旗，盒子里只有 {len(glyphs)} 颗 "
                         f"{[(a, b) for a, b, _, _, _ in glyphs]}——旗子被布局挤掉一颗，"
                         "或者某个字形在这套字体回退里画不出来")
        for (a, b, deep, mid, dots) in glyphs:
            fill = row_fill(rgb, i)
            c = wcag(fill, deep)
            checks += 1
            if dots < FLAG_INK_MIN:
                fails.append(f"{name}: 第 {i} 行 x={a}..{b} 那颗旗子只有 {dots} 个墨点"
                             f"（≥{FLAG_INK_MIN}）——字形画虚了或被切掉一半")
            if c < FLAG_CONTRAST_MIN:
                fails.append(f"{name}: 第 {i} 行 x={a}..{b} 那颗旗子的落墨 {deep} 对行底 {fill} "
                             f"只有 {c:.2f}，低于 {FLAG_CONTRAST_MIN}——这一档的旗子等于没画"
                             "（浅色主题沿用 Theme.dim 就是这个下场，暖沙实拍 2.69）")
            print(f"      旗 x={a}..{b} 墨点 {dots}  落墨 {deep} 对行底 {fill} 对比 {c:.2f}"
                  f"（下限 {FLAG_CONTRAST_MIN}，中位墨色 {mid} {wcag(fill, mid):.2f} 只打印不判）")
        if i in seq_rows:  # 这几行进了解列，整行该是 Theme.seq 底色
            want_rgb = SEQ_RGB[theme]
            y = LIST_TOP_MEASURED + i * 26 + 13
            pts = [SEQ_PAD_X]
            if gap >= SEQ_GAP_MIN:
                pts.append((text_end + got[0]) // 2)
            for x in pts:
                cc = px[x, y]
                checks += 1
                if not all(abs(cc[k] - want_rgb[k]) < SEQ_TOL for k in range(3)):
                    fails.append(f"{name}: 第 {i} 行进了解列，x={x} 那颗底色却是 {cc}，"
                                 f"{theme} 主题应是 {want_rgb}")
    for i in no_flag_rows:
        segs = row_segments(rgb, i)
        checks += 1
        limit = w - NO_FLAG_RIGHT_OFF
        if segs and segs[-1][1] >= limit:
            fails.append(f"{name}: 第 {i} 行没挂旗，墨迹却画到 x={segs[-1][1]}（≥{limit} = 离右边缘 "
                         f"{NO_FLAG_RIGHT_OFF}）——多画了旗子")
    return fails, checks


def measure_row_fill(name, path, marks_by_row):
    """按容量填满的那几行：省略号得真的贴近行尾，不许右边空一大截。

    量的是**正文**那一截，不是行尾的旗子：旗子本来就钉在右边缘，拿它当「填满」
    等于给自己打满分（marks_narrow 第一版就这么假绿过一次——121% 才露馅）。
    """
    rgb = Image.open(path).convert("RGB")
    w = rgb.size[0]
    fails = []
    checks = 0
    for i, (ratio, marks) in sorted(marks_by_row.items()):
        segs = row_segments(rgb, i)
        checks += 1
        if not segs:
            fails.append(f"{name}: 第 {i} 行没有墨迹")
            continue
        # 旗子组的左边缘（按 FLAG_ROWS 的偏移反推）：正文段必须整颗落在这条线左边。
        cut = w - {0: 0, 1: 24, 2: 41, 3: 57}[marks] - FLAG_TOL if marks else w
        body = [b for a, b in segs if b < cut]
        if not body:
            fails.append(f"{name}: 第 {i} 行在 x<{cut} 里没有正文墨迹，只有旗子？段 = {segs}")
            continue
        got = max(body)
        box = w - ROW_X_PAD - MARKS_W[marks]
        want = round(ratio * box)
        if got - LEFT_PAD < want:
            fails.append(f"{name}: 第 {i} 行的正文只画到 x={got}（宽 {got - LEFT_PAD}px），"
                         f"该到 ≥{want}px（{marks} 面旗下的内容列 {box}px 的 {ratio:.0%}）——"
                         "字宽又按 16px 估了（实测 1em=12px），右边白空一截")
        print(f"  {name:13s} 第 {i} 行正文到 x={got}（宽 {got - LEFT_PAD}px = "
              f"{marks} 面旗列宽 {box}px 的 {(got - LEFT_PAD) / box:.0%}，下限 {ratio:.0%}）")
    return fails, checks



def main():
    d = sys.argv[1]
    # (档名, 文件, 有行尾列, 有缩略图, 列表下边界, 核不核行距, 扫描起点, 期望左边距, 主题, 列表起点)
    # multi_on 的列表下边界收到 296：再往下就是那条动作栏，混进来会被当成一行。
    # chips_on 的扫描起点取 100 = 导航线 99 + 1：两行 chips 的文字（x=26/32 起、
    # 间距 24/28）混进来会被当成列表行，行距和左边距两条断言都会跟着假红。
    # row_sel 从 x=4 起扫：光标行整格是选中底色，x=0..1 那道竖条会把最左墨列钉在 0。
    # 该行同时被 skip_solid 当成实心行跳过（底色与面板底差 73，比字还均匀），行距断言
    # 因此会量出一个 52px 的空槽——这一档的槽位算术交给 measure_stripe 精确核。
    shots = [
        ("default", "default.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", LIST_TOP),
        ("rail_on", "rail_on.png", True, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", LIST_TOP),
        ("img_on", "img_on.png", False, True, LIST_BOTTOM, True, LABEL_X0, LEFT_PAD, "dark", LIST_TOP),
        ("preview_on", "preview_on.png", False, False, LIST_BOTTOM_PREVIEW, True, 0, LEFT_PAD, "dark", LIST_TOP),
        ("lines3", "lines3.png", False, False, LIST_BOTTOM, False, 0, LEFT_PAD, "dark", LIST_TOP),
        ("multi_on", "multi_on.png", False, False, LIST_BOTTOM_MULTI, True, MULTI_SCAN_X0, MULTI_TEXT_X, "dark", LIST_TOP),
        ("narrow", "narrow.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", LIST_TOP),
        ("skinny", "skinny.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", LIST_TOP),
        ("light", "light.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "warm", LIST_TOP),
        # 0.1.12 补的四档：以前只有「列表满员」的屏有像素证据，光标/筛选/空态全靠脑补。
        ("chips_on", "chips_on.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", 100),
        # 真按下一颗筛选 chip：列表从 9 掉到 7，点亮的 chip 换一颗，底栏那句读数跟着换字。
        ("text_only", "text_only.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", 100),
        ("row_sel", "row_sel.png", False, False, LIST_BOTTOM, False, 4, LEFT_PAD, "dark", LIST_TOP),
        # 行尾那几面小旗子：置顶是数据驱动的（每档都画着 📌），另外两面要靠开关，
        # 所以 marks_on 是 ➕ / ✔ 第一次进画面——它同时是「旗子占多宽」的唯一实测来源。
        ("marks_on", "marks_on.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", LIST_TOP),
        # 旗子的预留宽度在 480 上量出来是「离右边缘 57/41/24」，窄面板那一档必须复量：
        # 316 的内容列咬掉 54px 只剩 238，旗子会不会被布局挤掉、正文会不会硬切，只有像素知道。
        ("marks_narrow", "marks_narrow.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", LIST_TOP),
        # 同一组旗子换到米底：Theme.dim 在深底上量得过，在浅底上加序列行的米绿底色就糊成一团。
        ("marks_light", "marks_light.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "warm", LIST_TOP),
        # 光标压在三面旗那一行：旗子换成 selection-foreground，行底换成选中蓝，两边都没量过。
        # 和 row_sel 一样整格是实心底色 → 不核行距、扫描从 x=4 起（那道竖条会钉住 x=0）。
        ("marks_sel", "marks_sel.png", False, False, LIST_BOTTOM, False, 4, LEFT_PAD, "dark", LIST_TOP),
        # 200 宽 + 三面旗：旗子那 42px 不随窗口缩，占掉面板 21%。
        ("marks_skinny", "marks_skinny.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD, "dark", LIST_TOP),
    ]
    # 这 4 张不进上面那张表：它们各自只被专门的那条断言量（空态/搜索/浮条）。
    extras = ["empty_hist.png", "no_match.png", "search_on.png", "undo_bar.png"]
    all_fails, checked = [], 0
    for name, fn, rail, thumb, bottom, pitch, x0, pad, theme, top in shots:
        p = os.path.join(d, fn)
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        for part in (measure(name, p, rail, thumb, bottom, pitch, x0, pad, top,
                             SEL_ROWS.get(name)),
                     measure_dividers(name, p, theme),
                     measure_footer(name, p)):
            all_fails += part
            checked += 1
    # 光标行那道竖条 + 那一格的选中底色：一个正例（第 3 行 → y=52+3×26），四个反例。
    # marks_sel 是第二个正例，而且光标压在三面旗上——竖条、选中底、右边缘那 42px 旗子位
    # 三样同时成立才算这一格没被挤坏。
    for name, index in [("row_sel", 3), ("marks_sel", 0), ("default", None),
                        ("chips_on", None), ("text_only", None), ("rail_on", None)]:
        p = os.path.join(d, name + ".png")
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        all_fails += measure_stripe(name, p, index)
        all_fails += measure_selection(name, p, index)
        checked += 2
    # 行尾旗子（该挂几面挂几面、每面都画得出来、和行底分得开），
    # 和「填满的那几行不许空一大截」——两样都在三档 × 主题 / 宽度 的组合上跑。
    themes = {s[0]: s[8] for s in shots}
    # 每档各自交代「哪几行该有解列底色」「哪几行一面旗都不许有」：光标那一格被选中底
    # 盖掉（marks_sel），200 宽那档正文自己就要顶到 x=w−24（marks_skinny），
    # 照抄 480 的配置只会量出两条门的假红。
    flag_shots = {
        "marks_on": {},
        "marks_narrow": {},
        "marks_light": {},
        "marks_sel": {"seq_rows": (3,)},
        "marks_skinny": {"no_flag_rows": ()},
    }
    for name, kw in flag_shots.items():
        p = os.path.join(d, name + ".png")
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        fails, checks = measure_flags(name, p, themes[name], **kw)
        all_fails += fails
        checked += checks
    for name, marks_by_row in sorted(ROW_FILL.items()):
        p = os.path.join(d, name + ".png")
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        fails, checks = measure_row_fill(name, p, marks_by_row)
        all_fails += fails
        checked += checks
    # 空态两档 + 「两档图标不许共用一颗」
    bands_by = {}
    for name, want in [("empty_hist", 3), ("no_match", 2)]:
        p = os.path.join(d, name + ".png")
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        fails, band = measure_hint(name, p, want)
        all_fails += fails
        all_fails += measure_footer(name, p)
        checked += 2
        if band:
            bands_by[name] = (p, band)
    if len(bands_by) == 2:
        fails, _ = compare_icons(*bands_by["empty_hist"], *bands_by["no_match"])
        all_fails += fails
        checked += 1
    for name, want in [("search_on", 1)]:
        p = os.path.join(d, name + ".png")
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        all_fails += measure_search(name, p, want)
        all_fails += measure_dividers(name, p, "dark")
        checked += 2
    p = os.path.join(d, "chips_on.png")
    if os.path.exists(p):
        all_fails += measure_chips(p)
        checked += 1
    # 点亮的是哪一颗 chip（按下划线量不了，理由见 measure_chip_active 的 docstring），
    # 以及按下之后底栏那句读数有没有跟着换字。
    for name, want in [("chips_on", 0), ("text_only", 1)]:
        p = os.path.join(d, name + ".png")
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        all_fails += measure_chip_active(name, p, want)
        checked += 1
    pair = [os.path.join(d, f) for f in ("chips_on.png", "text_only.png")]
    if all(os.path.exists(p) for p in pair):
        all_fails += compare_readout(*pair)
        checked += 1
    # 两条浮条：撤销条额外核那道 2px 竖条
    for name, fn, accent in [("multi_on", "multi_on.png", False), ("undo_bar", "undo_bar.png", True)]:
        p = os.path.join(d, fn)
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        all_fails += measure_bar(name, p, accent)
        if name == "undo_bar":
            all_fails += measure_dividers(name, p, "dark")
        checked += 2
    # 门自己不许空跑：档数少了 = 出图通道或这里的表漂移了。
    want_pngs = {s[1] for s in shots} | set(extras)
    stray = sorted(f for f in os.listdir(d)
                   if f.endswith(".png") and f not in want_pngs)
    if stray:
        all_fails.append(f"{d} 里有 {len(stray)} 张图没进这张表：{'、'.join(stray)}——"
                         "出图通道加了档却没加断言，报出来的图数会骗人")
    if checked < 160:
        all_fails.append(f"像素门只跑了 {checked} 组断言，低于下限 160——出图档或这张表被删了")
    print(f"\n核了 {len(want_pngs)} 张图 / {checked} 组断言")
    if all_fails:
        print("GATE=FAIL")
        for f in all_fails:
            print("  - " + f)
        return 1
    print("GATE=PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
