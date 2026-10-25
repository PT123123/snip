"""control：把三条门该拦的缺陷一个个塞回去，门必须红。

用法：uv run python tools/mutate_layout_gates.py
每条变异都只改 src/main.rs 的一处，跑完立刻按备份还原；最后核对文件字节数没变。
"""

import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "src" / "main.rs"
BAK = ROOT / "target" / "main.rs.gate-backup"

MUTANTS = [
    ("撑杆门：把 alignment: center 塞回多选栏", "stretch_rods",
     "                        spacing: 6px;\n                        // 不写 alignment",
     "                        spacing: 6px;\n                        alignment: center;\n                        // 不写 alignment"),
    ("撑杆门：撤销条写回 alignment", "stretch_rods",
     "                        spacing: 8px;\n                        // 不写 alignment",
     "                        spacing: 8px;\n                        alignment: center;\n                        // 不写 alignment"),
    ("幽灵列门：行尾那一格改回无条件声明", "hidden_rail",
     "if root.has-rail : Rectangle {",
     "Rectangle {"),
    ("幽灵列门：AppWindow 的开关不接进 ClipList", "hidden_rail",
     "                    has-rail: root.has-rail;\n", ""),
    ("幽灵列门：Rust 不再灌这个开关", "hidden_rail",
     "    win.set_has_rail(rail_shown(s));\n", ""),
    ("幽灵列门：改灌一个和 label_box 无关的开关", "hidden_rail",
     "win.set_has_rail(rail_shown(s))", "win.set_has_rail(s.multi_select)"),
    ("分隔线门：多选栏那根线不写 y", "band_dividers",
     "一节）。\n                        y: 0px;\n", "一节）。\n"),
    ("分隔线门：预览条那根线不写 y", "band_dividers",
     "第一行）。\n                        y: 0px;\n", "第一行）。\n"),
    ("分隔线门：底栏那根线不写 y", "band_dividers",
     "中间划断。\n                        y: 0px;\n", "中间划断。\n"),
]


def run(test_name):
    r = subprocess.run(
        ["cargo", "test", "--release", "--", test_name, "--nocapture"],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    return r.returncode == 0, r.stdout


def main():
    only = sys.argv[1] if len(sys.argv) > 1 else ""
    shutil.copyfile(SRC, BAK)
    original = SRC.read_bytes()
    bad = []
    try:
        for label, test_name, needle, repl in MUTANTS:
            if only and only not in label:
                continue
            body = BAK.read_text(encoding="utf-8")
            n = body.count(needle)
            if n != 1:
                print(f"[跳过] {label}：锚点命中 {n} 次，不是 1 次，变异本身不可信")
                bad.append(label)
                continue
            SRC.write_text(body.replace(needle, repl, 1), encoding="utf-8")
            ok, out = run(test_name)
            verdict = "门照样绿（control 无效）" if ok else "门红了（符合预期）"
            print(f"[{test_name}] {label} → {verdict}")
            if ok:
                bad.append(label)
            SRC.write_bytes(original)
    finally:
        SRC.write_bytes(original)
    assert SRC.read_bytes() == original, "还原失败！src/main.rs 和备份不一致"
    ran = len(MUTANTS) if not only else sum(1 for m in MUTANTS if only in m[0])
    print(f"\nMUTANTS={ran} SURVIVED={len(bad)}")
    for b in bad:
        print("  - " + b)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
