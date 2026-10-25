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
BORDER_RGB = (72, 89, 63)
BORDER_TOL = 12
# 一行的槽位高、底栏高：用来把「像素里的分隔线位置」和 Rust 里的算术对上。
FOOTER_H, NAV_LINE_Y, LIST_TOP_MEASURED = 26, 51, 52
# 带缩略图的那一档，行的文字起点本来就该往后挪一格，左边距断言不适用。
THUMB_X0, THUMB_X1 = 12, 52


def load(path):
    im = Image.open(path).convert("L")
    w, h = im.size
    px = im.load()
    vals = sorted(px[x, y] for y in range(0, h, 3) for x in range(0, w, 3))
    return px, w, h, vals[len(vals) // 2]


def bands(px, w, h, bg, y0, y1, x0, x1, skip_solid=True):
    """[y0,y1)×[x0,x1) 里的文字带：每段是 (起, 止, 最左墨列, 最右墨列)。

    `skip_solid`：整行 90% 以上都是墨的那一行不算文字，是结构线（选中行的通栏
    描边、分隔线）——留着它会把上下两行的带粘成一条，行距就假抖。
    量缩略图那一格时要关掉：图块本身就是一整块实心。
    """
    hit = lambda x, y: abs(px[x, y] - bg) > 40  # noqa: E731  底色与面板底差 22，字差 90+
    span = max(1, x1 - x0)
    out, start = [], None
    for y in range(y0, y1):
        cols = [x for x in range(x0, x1) if hit(x, y)]
        on = bool(cols) and (skip_solid or len(cols) < 0.9 * span)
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


def measure(name, path, rail, thumb, list_bottom, pitch=True, x0=0, pad=LEFT_PAD):
    px, w, h, bg = load(path)
    fails = []
    hdr = bands(px, w, h, bg, HEADER_TOP, HEADER_BOTTOM, 0, w)
    box = max((s[3] - s[2] + 1) for s in hdr) if hdr else 0
    if box < 0.6 * w:
        fails.append(f"{name}: 搜索框只横跨 {box}px（{box / w:.0%} 面板宽），没占满一行")

    # 认「行」：不带缩略图的那几档整行宽度扫（短标签只有几个字，从 x=56 扫会把
    # 它漏掉、只剩行尾列，行距就跟着假抖）；带缩略图/勾选框的那两档反过来必须
    # 只扫标签列，否则 40px 的图块和行首选中竖条会把上下两行的带粘成一条。
    # 右边界收到 w-2：选中行外面那一圈 1px 描边在 x=0 和 x=479 各留一根竖线，
    # 两条选中行相邻时会被它粘成一条 53px 的高带（多选档实拍）。
    ls = [s for s in bands(px, w, h, bg, LIST_TOP, list_bottom, x0, w - 2) if s[1] - s[0] >= 6]
    if len(ls) < 5:
        fails.append(f"{name}: 只认出 {len(ls)} 条文字带，夹具本该有 9 行")
    if not thumb:
        for a, b, left, x1 in ls:
            if abs(left - pad) > LEFT_TOL:
                fails.append(f"{name}: y={a}..{b} 那行的文字从 x={left} 才开始（左边距应是 {pad}±{LEFT_TOL}）")
    else:
        # 这一档只核缩略图真画出来了：图块要顶在左边距上、宽约 40px。
        tb = bands(px, w, h, bg, LIST_TOP, list_bottom, 0, LABEL_X0, skip_solid=False)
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


# 每档期望出现的通栏分隔线（只量 y≥200 那一段，上面的搜索框边框和贴片不算）。
# 334 = 面板 360 − 底栏 26：底栏那根线必须贴在条带**顶上**。
# 修之前它在 y=347（= 334+13，条带的竖直中间），把底栏那行读数从中间划断；
# 多选栏的在 317（条带 300..333 的正中）、预览条的在 282（条带 230..333 的正中）。
DIVIDERS = {
    "default": [334],
    "rail_on": [334],
    "img_on": [334],
    "lines3": [334],
    "narrow": [334],
    "undo_bar": [334],
    "preview_on": [230, 334],
    "multi_on": [300, 334],
}


def measure_dividers(name, path):
    """通栏 1px 分隔线落在哪一行，以及列表视口到底多高。"""
    rgb = Image.open(path).convert("RGB")
    w, h = rgb.size
    px = rgb.load()
    near = lambda c: sum(abs(a - b) for a, b in zip(c, BORDER_RGB)) <= BORDER_TOL  # noqa: E731
    got = [y for y in range(200, h) if sum(1 for x in range(w) if near(px[x, y])) > 0.85 * w]
    fails = []
    if got != DIVIDERS[name]:
        fails.append(f"{name}: 通栏分隔线在 y={got}，应是 {DIVIDERS[name]}——不写 y 的线会掉到条带正中")
    # 视口高：底栏那根线的 y 减去列表起点。Rust 的 LIST_VIEWPORT_H 必须和这个是同一个数，
    # 「一屏几条」两边才算的一件事。
    if got and got[-1] == h - FOOTER_H:
        vp = got[-1] - LIST_TOP_MEASURED
        if vp != 282:
            fails.append(f"{name}: 列表视口量出来 {vp}px，和 Rust 里那套算术的 282 不是同一个数")
        else:
            rows = {k: vp // k for k in (26, 30, 44, 66)}
            print(f"  {name:11s} 分隔线 y={got}  视口 {vp}px  一屏整槽 "
                  f"单行{rows[26]} 开列{rows[30]} 带图{rows[44]} 三行{rows[66]}")
            if rows[26] != 10 or rows[30] != 9 or rows[44] != 6 or rows[66] != 4:
                fails.append(f"{name}: 一屏条数和 docs 里的数不符：{rows}")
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


def main():
    d = sys.argv[1]
    # (档名, 文件, 有行尾列, 有缩略图, 列表下边界, 核不核行距, 扫描起点, 期望左边距)
    # multi_on 的列表下边界收到 296：再往下就是那条动作栏，混进来会被当成一行。
    shots = [
        ("default", "default.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD),
        ("rail_on", "rail_on.png", True, False, LIST_BOTTOM, True, 0, LEFT_PAD),
        ("img_on", "img_on.png", False, True, LIST_BOTTOM, True, LABEL_X0, LEFT_PAD),
        ("preview_on", "preview_on.png", False, False, LIST_BOTTOM_PREVIEW, True, 0, LEFT_PAD),
        ("lines3", "lines3.png", False, False, LIST_BOTTOM, False, 0, LEFT_PAD),
        ("multi_on", "multi_on.png", False, False, LIST_BOTTOM_MULTI, True, MULTI_SCAN_X0, MULTI_TEXT_X),
        ("narrow", "narrow.png", False, False, LIST_BOTTOM, True, 0, LEFT_PAD),
    ]
    all_fails = []
    for name, fn, rail, thumb, bottom, pitch, x0, pad in shots:
        p = os.path.join(d, fn)
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        all_fails += measure(name, p, rail, thumb, bottom, pitch, x0, pad)
        all_fails += measure_dividers(name, p)
    # 两条浮条：撤销条额外核那道 2px 竖条
    for name, fn, accent in [("multi_on", "multi_on.png", False), ("undo_bar", "undo_bar.png", True)]:
        p = os.path.join(d, fn)
        if not os.path.exists(p):
            all_fails.append(f"{name}: 缺图 {p}")
            continue
        all_fails += measure_bar(name, p, accent)
        if name == "undo_bar":
            all_fails += measure_dividers(name, p)
    if all_fails:
        print("\nGATE=FAIL")
        for f in all_fails:
            print("  - " + f)
        return 1
    print("\nGATE=PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
