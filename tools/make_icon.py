#!/usr/bin/env python
"""生成 snip 的应用图标：蓝色剪刀，姿势与 CopyQ 错开。

参照物是从本机 `C:\\Program Files\\CopyQ\\copyq.exe` 的 PE 资源段里抠出来的
RT_ICON（16/20/24/32/40/48/64/96/128/256 十帧），颜色与几何都是逐行扫描量出来的，
不是照着眼睛估的：

    绿      (127, 202, 155)   两个圆环把手，占图形 38.7%
    描边    (0, 0, 0)         占 32.4%——CopyQ 的轮廓比想象中粗得多
    刀刃    (230, 230, 230)   占 19.5%，圆环的指孔也是这个色

量出来的关键几何（以 256 画布为单位）：
  - 两圆环外沿半径 58.5、圆心 (77.5, 73.5) 与 (178.5, 73.5)，圆心距 101 = 2×绿半径
    50.5 ⇒ **两圆恰好相切**。指孔黑圈半径 21.5、内芯灰圆半径 13.5。
  - 描边宽 8px（画布的 3.1%），且**只画在外沿外侧**：绿→黑是硬边，黑以外全透明。
  - 两圆相切处（x=128, y=64）实测是**绿的**，说明外轮廓走的是「两圆的并集」而不是
    各描各的边——所以绘制顺序必须是先把两块黑盘并掉、再并两块绿盘。
  - 刀刃是两条叶形（尖端收零、顶端留 7px 钝头藏在圆环后面），从圆环之间的枢轴出发
    向右下/左下张开，右刃尖在 (159,234) 附近；右下那条压在左下那条**上面**（左刃在
    y=140 只露出 5px 一条边），所以绘制顺序先左后右，不能对称地一起画。
  - 整幅图的有效包围盒是 (19,15)-(236,246)，四周各留 6%~8% 透明边，任务栏里
    才不会显得比别的图标大一圈。这点边也正好是倾 22° 的余量：最远点离画布心 132.8，
    倾完落在画布内，不会裁掉圆环。

为什么照搬形而不是「把原来的橙色剪贴板改成蓝色」：
  - CopyQ 的辨识度全在那圈黑描边和两个圆环上，换成剪贴板形就只剩一个色号相同，
    模仿不到点上；
  - snip 这名字本来就是「剪」，剪刀形比剪贴板更贴题。

小尺寸下的处理（16px 时描边只剩 0.5px，直接画会糊）：
  - 全程按 SS=4 超采样绘制，**旋转也做在超采样图上**，再 LANCZOS 缩小；先缩后转会把
    22° 折成阶梯；
  - 描边宽度、圆半径全部按画布比例走，不写死像素，保证 16 与 256 是同一个形状。

不依赖 PIL 之外的任何东西；输出目录由调用方给。
"""

import math
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

SS = 4  # 超采样因子
TILT = 22  # 逆时针倾角（度）：和 CopyQ 的竖直姿势错开，别读成同一个程序
FIT = 0.86  # 倾完外接框变大 ~1.13 倍，整体缩这一档把留白还回去（成品 256 包围盒 (35,19,221,237)）

# —— 形抄 CopyQ 的实测几何，颜色自己定：把手换蓝，本机还装着 CopyQ，
#    两把一模一样的绿剪刀在任务栏里会撞车。描边与刀刃沿用实测值。——
BLUE = (72, 140, 214, 255)
OUTLINE = (0, 0, 0, 255)
BLADE = (230, 230, 230, 255)

# ICO 里放齐 CopyQ 用的那十档，Windows 按 DPI 自己挑，缩放交给系统。
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]

# —— 归一化几何（×画布边长即为像素）——
STROKE = 8 / 256          # 黑描边宽
RING_C = (0.3027, 0.2871)  # 左圆环圆心；右圆环按 x 镜像
RING_R = 50.5 / 256        # 绿盘半径
HOLE_BLACK = 21.5 / 256    # 指孔黑圈半径
HOLE_GREY = 13.5 / 256     # 指孔内芯半径
BLADE_HALF_MAX = 23.49 / 256
# 刀刃中心线 = 三次贝塞尔。控制点不是手调的：用随机爬山把整张图和 CopyQ 原件做
# 「逐像素蒙版 XOR」（灰肉蒙版 + 0.6×黑边蒙版）寻优，代价 4203→4025。
# 约束条件：**枢轴 A 的 x 锁死在画布中线**（两圆相切点正下方）——上一轮不加这条时
# A 被拉到 x=118，两刃的根之间留出 126..129 一条 2px 透明缝，64px 下读成「刀刃和
# 把手断开」。锁死后每一行灰区仍对到 ±3px 内：
#   y=140 ref 112..161 → 115..162    y=176 ref 133..177 → 129..177
#   y=200 ref 147..175 → 148..177    y=224 ref 160..165 → 159..168
BLADE_A = (0.5, 113.2 / 256)          # 起点：两圆环相切点正下方
BLADE_C1 = (122.1 / 256, 142.3 / 256)
BLADE_C2 = (182.0 / 256, 182.7 / 256)
BLADE_B = (160.1 / 256, 234.0 / 256)  # 刀尖
# 半宽曲线 hw(t) = BLADE_HALF_MAX · sin(π(b + (1−b)t))，b 与上面一起寻优得到：
# b≈0.08 ⇒ 顶端留 6px 钝头（藏在圆环描边后面），尖端收零。
BLADE_HW_B = 0.084


def _bez(p0, p1, p2, p3, t):
    u = 1 - t
    return tuple(
        u**3 * p0[i] + 3 * u**2 * t * p1[i] + 3 * u * t**2 * p2[i] + t**3 * p3[i]
        for i in range(2)
    )


def _blade_poly(n: int, mirror: bool, grow: float, cap: float):
    """叶形刀刃：沿贝塞尔中心线两侧按半宽展开。

    grow 是撑在肉外面的描边像素（描边版传 s，灰肉版传 0）。cap>0 时把刀尖沿切向再
    接出去一截并收口——CopyQ 的黑边是「包住灰尖再往下探约 15px 才收成一个尖」，
    直接拿 t>1 外推会画成鱼尾状的小钩子，所以这里显式补一个锥形帽。
    """
    pts = []  # (中心线点, 法向, 半宽)
    steps = 128
    for k in range(steps + 1):
        t = k / steps
        x, y = _bez(BLADE_A, BLADE_C1, BLADE_C2, BLADE_B, t)
        e = 1e-3
        xa, ya = _bez(BLADE_A, BLADE_C1, BLADE_C2, BLADE_B, max(0.0, t - e))
        xb, yb = _bez(BLADE_A, BLADE_C1, BLADE_C2, BLADE_B, min(1.0, t + e))
        dx, dy = xb - xa, yb - ya
        ln = math.hypot(dx, dy) or 1.0
        hw = BLADE_HALF_MAX * math.sin(math.pi * (BLADE_HW_B + (1 - BLADE_HW_B) * t))
        pts.append(((x, y), (-dy / ln, dx / ln), max(0.0, hw) * n + grow))
    if cap > 0:
        # 两端各接一个锥形帽：刀尖那顶让黑边包住灰尖再往下探（CopyQ 的黑边到 246
        # 才收口，灰肉只到 230）；枢轴那顶补掉「圆环相切点正下方 104~108 那条 5px
        # 透明缝」——64px 下它会读成刀刃和把手断开的一条白线。
        def tangent(i, j):
            (xa, ya), _, _ = pts[i]
            (xb, yb), _, _ = pts[j]
            dx, dy = xb - xa, yb - ya
            dl = math.hypot(dx, dy) or 1.0
            return dx / dl, dy / dl
        (x, y), (nx, ny), _ = pts[-1]
        tx, ty = tangent(-2, -1)
        for u in (0.3, 0.6, 1.0):
            pts.append(((x + tx * cap * u / n, y + ty * cap * u / n), (nx, ny), grow * (1 - u)))
        (x, y), (nx, ny), _ = pts[0]
        tx, ty = tangent(1, 0)
        head = [((x + tx * cap * u / n, y + ty * cap * u / n), (nx, ny), grow * (1 - u))
                for u in (1.0, 0.6, 0.3)]
        pts = head + pts
    left, right = [], []
    for (x, y), (nx, ny), h in pts:
        if mirror:
            x, nx = 1 - x, -nx
        left.append((x * n + nx * h, y * n + ny * h))
        right.append((x * n - nx * h, y * n - ny * h))
    return left + right[::-1]


def _disc(cx, cy, r):
    """圆的外接框；cx/cy/r 都已是像素。"""
    return [cx - r, cy - r, cx + r, cy + r]


def draw_icon(px: int) -> Image.Image:
    """在 px×px 画布里画一把倾了 TILT° 的剪刀。

    倾斜做在**几何**上（所有坐标绕画布心转），不做在位图上：`Image.rotate` 会先把
    内容甩出画布再重采样——实测倾完的包围盒是 (0,0,216,250)，左上两边都贴到了 0，
    圆环被裁掉一块。几何变换没有重采样，16px 那档也仍然是 SS=4 超采样一次成图。
    转完外接框比原来大 ~1.13 倍，所以整体缩 FIT 一圈，把留白还回去。
    """
    n = px * SS
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    u = n * FIT  # 形状自己的画布（缩过一圈），画布心与 n 画布心重合
    s = STROKE * u
    a = math.radians(TILT)
    ca, sa = math.cos(a), math.sin(a)
    c = n / 2.0

    def P(x, y):
        """u 画布坐标 → 绕画布心逆时针倾 TILT° 后的 n 画布坐标。"""
        dx, dy = x - u / 2.0, y - u / 2.0
        return (c + ca * dx - sa * dy, c + sa * dx + ca * dy)

    rings = [P(RING_C[0] * u, RING_C[1] * u), P((1 - RING_C[0]) * u, RING_C[1] * u)]

    # 1) 刀刃：先描边版（半宽 +s、两端沿贝塞尔外延）再灰肉，右下那条压在左下那条
    #    上面——实测左刃在 y=140 只露出 5px 一条边，说明 CopyQ 也是右压左。
    for mirror in (True, False):
        d.polygon([P(*p) for p in _blade_poly(u, mirror, s, s * 1.6)], fill=OUTLINE)
        d.polygon([P(*p) for p in _blade_poly(u, mirror, 0.0, 0.0)], fill=BLADE)

    # 2) 圆环：两圆的黑盘先并、再并蓝盘——这样相切处中间是蓝而不是两道描边
    #    （实测 CopyQ 在 y=64 处 x=128 是绿的，说明外轮廓走的是并集）
    for cx, cy in rings:
        d.ellipse(_disc(cx, cy, RING_R * u + s), fill=OUTLINE)
    for cx, cy in rings:
        d.ellipse(_disc(cx, cy, RING_R * u), fill=BLUE)
    for cx, cy in rings:
        d.ellipse(_disc(cx, cy, HOLE_BLACK * u), fill=OUTLINE)
    for cx, cy in rings:
        d.ellipse(_disc(cx, cy, HOLE_GREY * u), fill=BLADE)

    return _centered(img).resize((px, px), Image.LANCZOS)


def _centered(img: Image.Image) -> Image.Image:
    """把内容挪到画布正中。

    倾完的形状质量偏在一侧（实测包围盒 (57,23,231,226)：左边留 57、右边只留 25），
    任务栏/托盘是按整框居中的，图元不居中就看着歪。整数超采样像素平移，不重采样。
    """
    b = img.getbbox()
    if not b:
        return img
    n = img.width
    return ImageChops.offset(img, int(round((n - (b[0] + b[2])) / 2.0)),
                             int(round((n - (b[1] + b[3])) / 2.0)))


def main() -> None:
    if len(sys.argv) < 2:
        print("usage: make_icon.py <assets-dir>", file=sys.stderr)
        raise SystemExit(2)

    assets = Path(sys.argv[1])
    assets.mkdir(parents=True, exist_ok=True)

    # 托盘：64px 足够高 DPI 下显示，再大只是白占内存。
    tray = draw_icon(64)
    tray.save(assets / "tray-icon.png")

    # 窗口/标题栏图标（Slint 侧 @image-url 编进二进制）
    win = draw_icon(256)
    win.save(assets / "app-icon.png")

    # ICO：资源管理器、任务栏、任务管理器都吃这个。
    ico = assets / "app.ico"
    win.save(ico, format="ICO", sizes=[(s, s) for s in ICO_SIZES])

    print(f"tray-icon.png  {tray.size}")
    print(f"app-icon.png   {win.size}")
    print(f"app.ico        sizes={ICO_SIZES}  ({ico.stat().st_size} bytes)")
    # 倾 22° 会不会把圆环甩出画布：任一边贴到 0 或 255 就是被裁了，要缩形。
    print(f"bbox(256)      {win.getbbox()}")


if __name__ == "__main__":
    main()
