"""control：把行尾旗子该拦的缺陷一颗颗塞回图里，像素门必须红，而且要红在该说的那句话上。

改的是 PNG 不是代码：这一组断言量的是画布，出图通道不动也应该能红——
不然它只是在复述 Rust 里那份预留量。（浅色主题沿用 Theme.dim 那条不用假图：
`target/snapmarks_pre/` 是修复前用同一套夹具出的真图，直接跑门就红。）

用法：uv run python tools/mutate_flag_shots.py [基准出图目录]
每条变异复制一份目录、只动一处像素、跑一遍 measure_shots，核对
①GATE=FAIL ②失败信息里出现这一条该说的话。
"""

import os
import shutil
import subprocess
import sys
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
GATE = ROOT / "tools" / "measure_shots.py"
TOP, ROW_H, PAD_X = 52, 26, 4


def band(row):
    return range(TOP + row * ROW_H, TOP + (row + 1) * ROW_H)


def row_bg(im, row):
    return im.load()[PAD_X, TOP + row * ROW_H + ROW_H // 2]


def clear(im, row, x0, x1):
    """把第 row 行的 x0..x1 涂成这一行**自己的**底色（序列行是绿的，不能涂成面板底）。"""
    px, bg = im.load(), row_bg(im, row)
    for y in band(row):
        for x in range(x0, x1 + 1):
            px[x, y] = bg


def copy_span(im, src_row, x0, x1, dst_row, to):
    """把一段墨搬到另一处（可以跨行）：先整颗取下来，再按目标行的 y 落回去。

    第一版把 y 也照抄了源行的，结果「往第 1 行画一面旗」实际是在第 6 行原地
    复制了一份 —— 门红是红了，说的却是另一条断言（control 打在错的地方=空跑）。
    """
    px = im.load()
    strip = {(x - x0, y - (TOP + src_row * ROW_H)): px[x, y]
             for y in band(src_row) for x in range(x0, x1 + 1)}
    clear(im, dst_row, to, to + (x1 - x0))
    for (dx, dy), c in strip.items():
        px[to + dx, TOP + dst_row * ROW_H + dy] = c


def move_span(im, row, x0, x1, to):
    """同一行内搬走：把源和目标并起来先涂净，再落墨，不留残影。"""
    px = im.load()
    strip = {(x - x0, y - (TOP + row * ROW_H)): px[x, y]
             for y in band(row) for x in range(x0, x1 + 1)}
    clear(im, row, min(x0, to), max(x1, to))
    for (dx, dy), c in strip.items():
        px[to + dx, TOP + row * ROW_H + dy] = c


def fade(im, row, x0, x1, k=0.6):
    """把这一段墨朝行底方向压 k：字形还在，对比塌掉——「淡到看不见」那种缺陷。"""
    px, bg = im.load(), row_bg(im, row)
    for y in band(row):
        for x in range(x0, x1 + 1):
            c = px[x, y]
            px[x, y] = tuple(round(c[i] + (bg[i] - c[i]) * k) for i in range(3))


# (图, 说明, 改图函数, 这条门该说的话)
ARMS = [
    ("marks_narrow.png", "把 ➕ 抹平：旗子被布局挤掉一颗（54px 预留不够的那种）",
     lambda im: clear(im, 0, 275, 284), "该拆出 3 面旗"),
    ("marks_narrow.png", "把 ✔ 往右挪 8px：旗子组没贴右边缘，被顶到窗口外那一截",
     lambda im: move_span(im, 6, 292, 301, 300), "旗子组应在 x=292..301"),
    ("marks_narrow.png", "正文末段往右推 18px：正文压上旗子（Rust 少扣了旗子宽度）",
     lambda im: move_span(im, 0, 220, 238, 238), "压上了"),
    ("marks_light.png", "把 ✔ 的墨朝行底压 60%：淡到看不见（浅色主题沿用 Theme.dim 就是这种）",
     lambda im: fade(im, 0, 456, 465), "低于 3.0"),
    ("marks_on.png", "在一行没旗的行上补画一面 ✔：旗子多画",
     lambda im: copy_span(im, 6, 456, 465, 1, 452), "没挂旗"),
    # 下面三条量的是这一轮新开的两档：光标格上的旗子对比、200 宽上的旗子位、
    # 以及「选中那一格的正文左边距到底量没量到」——没有这三条，新档的断言
    # 完全可以是一句空话（marks_sel 第一版就是：整格底色被当成墨，红在左边距上）。
    ("marks_sel.png", "把光标行那颗 ✔ 朝选中底压 60%：selection-foreground 换色换错了",
     lambda im: fade(im, 0, 456, 465), "低于 3.0"),
    ("marks_skinny.png", "把 ✔ 往右挪 8px：200 宽上面板边把旗子切掉半颗",
     lambda im: move_span(im, 0, 176, 185, 184), "旗子组应在 x=143..185"),
    ("marks_sel.png", "光标行的正文整体右移 20px：那一格的左边距没人量（门瞎了的那种）",
     lambda im: move_span(im, 0, 12, 60, 32), "那行的文字从 x=32 才开始"),
]


def run_gate(d):
    r = subprocess.run([sys.executable, str(GATE), str(d)], capture_output=True, text=True,
                       encoding="utf-8", errors="replace",
                       env={**os.environ, "PYTHONIOENCODING": "utf-8"})
    return r.stdout + r.stderr


def main():
    base = Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / "target" / "snapshots")
    if not (base / "marks_narrow.png").exists():
        print(f"CONTROLS=FAIL\n  - 基准目录 {base} 里没有 marks_narrow.png：先 just shots")
        return 1
    out = run_gate(base)
    if "GATE=PASS" not in out:
        print("CONTROLS=FAIL\n  - 基准目录本身就是红的，变异测不出新东西：\n" + out)
        return 1
    bad = []
    for i, (fn, what, mutate, want) in enumerate(ARMS, 1):
        d = ROOT / "target" / f"mut_flags_m{i}"
        if d.exists():
            shutil.rmtree(d)
        shutil.copytree(base, d)
        im = Image.open(d / fn).convert("RGB")
        mutate(im)
        im.save(d / fn)
        got = run_gate(d)
        red = "GATE=FAIL" in got
        said = want in got
        print(f"  M{i} {fn}  {what}\n      → {'FAIL' if red else 'PASS'}"
              f"  {'说对了' if said else '没说这条'}「{want}」")
        if not red:
            bad.append(f"M{i}（{what}）门没红——这条断言是空跑的")
        elif not said:
            fails = [l for l in got.splitlines() if l.lstrip().startswith("- ")]
            bad.append(f"M{i}（{what}）红了，但失败信息里没有「{want}」：\n"
                       + "\n".join("      " + l for l in fails))
        shutil.rmtree(d)
    if bad:
        print("CONTROLS=FAIL")
        for b in bad:
            print("  - " + b)
        return 1
    print(f"CONTROLS=PASS（{len(ARMS)} 条变异各自把门打红一次）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
