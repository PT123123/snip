#!/usr/bin/env python
"""生成 snip 的应用图标（多尺寸 ICO + 托盘 PNG）。

现有图标是「蓝底白纸剪贴板」，在任务栏/托盘的 16-24px 小尺寸下辨识度很低——
白纸和蓝底对比虽强但形状太规整，跟一堆图标混在一起分不出来。

这个版本的取舍：
  - **暖橙底 + 深色剪贴板 + 白色纸页**：橙色在Win11 任务栏的冷灰/蓝调图标群里
    是少数派，扫一眼就能定位。
  - **剪贴板顶部加夹子**：多一条轮廓线，小尺寸下剪贴板和「文件/文档」类图标
    不再混淆。
  -纸页用略微偏左的短横线示意文字行：16px 下画不出三行线，但一条粗横线
    能保住「这是张纸」的语义。
  - 全程4x 超采样绘制再缩小，避免小尺寸下的锯齿和糊边。

不依赖 PIL 之外的任何东西；输出目录由调用方给。
"""

import sys
from pathlib import Path

from PIL import Image, ImageDraw

# 4x 超采样因子
SS = 4

# 主色板。橙色做底是因为它在任务栏冷色群里跳得最狠。
BG_TOP = (255, 150, 50)
BG_BOTTOM = (240, 106, 24)      # 竖向渐变底
BOARD = (58, 42, 38)            # 剪贴板主体：深棕黑，比纯黑柔和
BOARD_SHADE = (38, 27, 24)      # 剪贴板右侧暗部，做出厚度
CLIP = (94, 68, 60)             # 顶部夹子
PAPER = (255, 252, 245)         # 纸页：带一点暖白，避免纯白刺眼
LINE = (176, 164, 158)          # 纸上的文字行
RING = (255, 255, 255, 0)       # 占位，不用

# 托盘与标题栏用的最小边长。ICO 里放齐16/20/24/32/40/48/64/128/256，
# Windows 会按需挑最接近的，缩放由系统做。
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def draw_icon(px: int) -> Image.Image:
    """在 px*px 的画布上画出图标（内部按 SS 倍超采样）。"""
    n = px * SS
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    # --- 圆角底板 ---
    r = int(n * 0.22)
    for y in range(n):
        t = y / max(1, n - 1)
        c = (
            round(BG_TOP[0] + (BG_BOTTOM[0] - BG_TOP[0]) * t),
            round(BG_TOP[1] + (BG_BOTTOM[1] - BG_TOP[1]) * t),
            round(BG_TOP[2] + (BG_BOTTOM[2] - BG_TOP[2]) * t),
            255,
        )
        d.line([(0, y), (n, y)], fill=c)
    # 把圆角外的像素抠掉
    mask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, n - 1, n - 1], radius=r, fill=255)
    img.putalpha(mask)

    # --- 剪贴板主体 ---
    bx0, bx1 = int(n * 0.20), int(n * 0.80)
    by0, by1 = int(n * 0.25), int(n * 0.84)
    br = int(n * 0.055)
    d.rounded_rectangle([bx0, by0, bx1, by1], radius=br, fill=BOARD)
    # 右侧 2px 暗部，给一点厚度
    d.rounded_rectangle(
        [bx1 - int(n * 0.035), by0, bx1, by1], radius=br, fill=BOARD_SHADE
    )

    # --- 纸页 ---
    px0, px1 = bx0 + int(n * 0.09), bx1 - int(n * 0.13)
    py0, py1 = by0 + int(n * 0.14), by1 - int(n * 0.09)
    d.rounded_rectangle(
        [px0, py0, px1, py1], radius=int(n * 0.02), fill=PAPER
    )

    # --- 纸上的文字行 ---
    # 只画两条：16px 缩放后三行会糊成一坨，两条还能看出「有行距」。
    lh = max(1, int(n * 0.035))
    lx0, lx1 = px0 + int(n * 0.045), px1 - int(n * 0.045)
    for i, frac in enumerate((0.34, 0.58)):
        y = py0 + round((py1 - py0) * frac)
        d.rectangle([lx0, y, lx1, y + lh], fill=LINE)
        # 第二行短一点，像真实的文本段落
        if i == 1:
            d.rectangle([lx1 - round((lx1 - lx0) * 0.34), y, lx1, y + lh], fill=PAPER)

    # --- 顶部夹子 ---
    cx0, cx1 = n * 0.38, n * 0.62
    cy0, cy1 = by0 - int(n * 0.045), by0 + int(n * 0.115)
    d.rounded_rectangle(
        [cx0, cy0, cx1, cy1], radius=int(n * 0.035), fill=CLIP
    )
    # 夹子中间的小凹槽
    d.rectangle(
        [
            cx0 + round(n * 0.045),
            round(cy0 + n * 0.045),
            cx1 - round(n * 0.045),
            round(cy0 + n * 0.070),
        ],
        fill=BOARD_SHADE,
    )

    return img.resize((px, px), Image.LANCZOS)


def main() -> None:
    if len(sys.argv) < 2:
        print("usage: make_icon.py <assets-dir> [winres-dir]", file=sys.stderr)
        raise SystemExit(2)

    assets = Path(sys.argv[1])
    assets.mkdir(parents=True, exist_ok=True)

    # 托盘图标：64px 足够托盘在高 DPI 下显示，再大只是白占内存。
    tray = draw_icon(64)
    tray.save(assets / "tray-icon.png")

    # 窗口/标题栏图标
    win = draw_icon(256)
    win.save(assets / "app-icon.png")

    # ICO：多尺寸合一。Windows 资源管理器、任务栏、Alt-Tab 都吃这个。
    ico = assets / "app.ico"
    ico_frames = [draw_icon(s) for s in ICO_SIZES]
    # Pillow 的 append_images 要求所有图同尺寸，所以用最大画布手工拼 ICO。
    # Pillow >= 9 支持 resample 去重，但为稳妥起见走 save 时的 sizes 参数。
    win.save(
        ico,
        format="ICO",
        sizes=[(s, s) for s in ICO_SIZES],
    )

    print(f"tray-icon.png  {tray.size}")
    print(f"app-icon.png   {win.size}")
    print(f"app.ico        sizes={ICO_SIZES}  ({ico.stat().st_size} bytes)")


if __name__ == "__main__":
    main()