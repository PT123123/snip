#!/usr/bin/env python
"""生成 snip 的应用图标（多尺寸 ICO + 托盘 PNG）。

上一版是「橙底圆角方块里再放一个深棕圆角剪贴板」，两个问题：
  - 内外两层同为圆角矩形，形状重复，等于白占一圈面积；
  - 剪贴板主体用的深棕黑（58,42,38）就是图标外缘，在暗色任务栏/托盘上
    跟背景糊成一片，轮廓直接消失。

这一版的取舍：
  - **剪贴板主体就是图标外廓**：主体撑满画布，边缘按它的圆角抠成 alpha，
    外面不再填任何一层。橙色的活从「底板」交给「主体」，任务栏冷色群里的
    辨识度保住，面积还大了近一倍。
  - **外缘一律亮色**：主体是自亮的暖橙渐变，紧贴内缘再描一道浅琥珀高光，
    暗色背景下靠亮边把自己从背景里抠出来；深色只允许出现在图形内部
    （夹子描边、纸上的墨线），不参与外轮廓。
  - **纸页改直角 + 右上折角**：内层不再用圆角，跟主体的圆角外廓拉开形状差，
    消掉「两层同形」；折角在小尺寸下也保住「这是张纸」的语义。
  - **夹子压在主体上沿内侧**：主体已经贴边，夹子不能像旧版那样探出上沿，
    改成浅色金属块压在顶部，配一道深琥珀描边把它从橙底里分出来。
  - 全程 4x 超采样绘制再缩小，避免小尺寸下的锯齿和糊边。

不依赖 PIL 之外的任何东西；输出目录由调用方给。
"""

import sys
from pathlib import Path

from PIL import Image, ImageDraw

# 4x 超采样因子
SS = 4

# 主色板。橙色留给剪贴板主体自己——它现在是唯一的底。
BOARD_TOP = (255, 158, 62)      # 主体上端
BOARD_BOTTOM = (236, 96, 18)    # 主体下端，竖向渐变做出一点体积
BOARD_SHADE = (198, 74, 12)     # 下缘暗带 + 夹子描边：暖色的深档，不是黑
RIM = (255, 208, 148)           # 内缘高光描边：暗色背景下靠它把自己抠出来
CLIP = (250, 238, 220)          # 顶部夹子：浅色金属
CLIP_SHADE = (214, 198, 176)    # 夹子下沿，压出厚度
PAPER = (255, 252, 245)         # 纸页：带一点暖白，避免纯白刺眼
PAPER_FOLD = (226, 216, 202)    # 折角背面
LINE = (186, 112, 52)           # 纸上的文字行：暖褐，白纸上够黑、又不是黑

# 托盘与标题栏用的最小边长。ICO 里放齐 16/20/24/32/40/48/64/128/256，
# Windows 会按需挑最接近的，缩放由系统做。
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def draw_icon(px: int) -> Image.Image:
    """在 px*px 的画布上画出图标（内部按 SS 倍超采样）。"""
    n = px * SS
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    # --- 剪贴板主体：撑满画布，外廓即图标外形 ---
    bx0, by0 = int(n * 0.035), int(n * 0.028)
    bx1, by1 = int(n * 0.965), int(n * 0.972)
    br = int(n * 0.215)
    for y in range(by0, by1 + 1):
        t = (y - by0) / max(1, by1 - by0)
        c = tuple(
            round(BOARD_TOP[i] + (BOARD_BOTTOM[i] - BOARD_TOP[i]) * t) for i in range(3)
        ) + (255,)
        d.line([(bx0, y), (bx1, y)], fill=c)
    # 下缘一条暗带做出厚度；留在轮廓内侧，不碰外缘
    d.rounded_rectangle(
        [bx0, int(n * 0.885), bx1, by1], radius=br, fill=BOARD_SHADE
    )

    # --- 纸页：直角 + 右上折角，跟主体的圆角外廓拉开形状差 ---
    px0, py0 = int(n * 0.185), int(n * 0.30)
    px1, py1 = int(n * 0.815), int(n * 0.885)
    fold = int(n * 0.115)
    d.polygon(
        [(px0, py0), (px1 - fold, py0), (px1, py0 + fold), (px1, py1), (px0, py1)],
        fill=PAPER,
    )
    d.polygon(
        [(px1 - fold, py0), (px1, py0 + fold), (px1 - fold, py0 + fold)],
        fill=PAPER_FOLD,
    )

    # --- 纸上的文字行 ---
    # 只画两条：16px 缩放后三行会糊成一坨，两条还能看出「有行距」。
    lh = max(1, int(n * 0.038))
    lx0 = px0 + int(n * 0.055)
    lx1 = px1 - int(n * 0.055)
    for i, (frac, wfrac) in enumerate(((0.24, 1.0), (0.46, 0.62))):
        y = py0 + round((py1 - py0) * frac)
        d.rectangle([lx0, y, lx0 + round((lx1 - lx0) * wfrac), y + lh], fill=LINE)

    # --- 顶部夹子：压在主体上沿内侧，浅色块 + 暖深描边分离 ---
    cx0, cx1 = int(n * 0.345), int(n * 0.655)
    cy0, cy1 = int(n * 0.075), int(n * 0.30)
    cr = int(n * 0.055)
    d.rounded_rectangle(
        [cx0, cy0, cx1, cy1],
        radius=cr,
        fill=CLIP,
        outline=BOARD_SHADE,
        width=max(1, int(n * 0.018)),
    )
    # 夹子下沿的厚度 + 中间凹槽
    d.rectangle([cx0 + cr, cy1 - int(n * 0.030), cx1 - cr, cy1], fill=CLIP_SHADE)
    d.rounded_rectangle(
        [cx0 + int(n * 0.075), cy0 + int(n * 0.045), cx1 - int(n * 0.075),
         cy0 + int(n * 0.088)],
        radius=int(n * 0.018),
        fill=BOARD_SHADE,
    )

    # --- 内缘高光描边：暗色背景下靠亮边读出轮廓，外缘不留任何深色 ---
    d.rounded_rectangle(
        [bx0, by0, bx1, by1],
        radius=br,
        outline=RIM,
        width=max(1, int(n * 0.028)),
    )

    # 主体圆角之外全部透明：图标外形就是这块剪贴板自己。
    mask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        [bx0, by0, bx1, by1], radius=br, fill=255
    )
    img.putalpha(mask)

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
    # Pillow 的 append_images 要求所有图同尺寸，所以走 save 时的 sizes 参数。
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
