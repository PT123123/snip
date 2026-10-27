"""把 docs/*.md 里的 [src/main.rs:NNNN] 行号锚点重新对准符号。

门（`doc_line_anchors_still_point_at_their_symbols`）只负责判红，不负责改。
改由这个脚本做，规则照抄门那一份：候选词 = 锚点左右两段里反引号包住的、
长度 ≥5 且以字母开头的标识符（`-` 归一成 `_`），新行号取离旧行号最近的那次命中。
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = (ROOT / "src" / "main.rs").read_text(encoding="utf-8")
LINES = [l.replace("-", "_") for l in SRC.splitlines()]
DOCS = ["APPEARANCE.md", "DITTO-PARITY.md", "COPYQ-PARITY.md", "CLIPBOARD-IMAGE.md"]
ANCHOR = re.compile(r"main\.rs:(\d+)")


def words(seg):
    out = []
    for span in seg.split("`")[1::2]:
        for tok in re.split(r"[^0-9A-Za-z_]+", span):
            if len(tok) >= 5 and tok[0].isascii() and tok[0].isalpha():
                out.append(tok.replace("-", "_"))
    return out


def main():
    moved = kept = nocand = 0
    strip_digits = lambda s: re.sub(r"\d", "", s)  # noqa: E731
    for name in DOCS:
        p = ROOT / "docs" / name
        body = p.read_text(encoding="utf-8")
        out_lines = []
        for line in body.splitlines():
            hits = [(m.start(), int(m.group(1)), m.end()) for m in ANCHOR.finditer(line)]
            if not hits:
                out_lines.append(line)
                continue
            pieces, pos = [], 0
            for k, (at, n, end) in enumerate(hits):
                left = line[pos:at]
                nxt = hits[k + 1][0] if k + 1 < len(hits) else None
                span_end = end
                m = re.match(r"\]\(([^)]*)\)", line[end:])
                if m:
                    span_end = end + m.end()
                right = line[span_end:nxt] if nxt is not None else line[span_end:]
                cands = words(left) + words(right)
                new = n
                if cands:
                    # 每个候选词取「离旧行号最近的那一次出现」，不是第一次出现：
                    # 同一个词在文件里往往先出现在注释里，取第一次会把锚点甩到两千行外。
                    best = None
                    for c in dict.fromkeys(cands):
                        pat = re.compile(rf"\b{re.escape(c)}\b")
                        for i, l in enumerate(LINES, start=1):
                            if pat.search(l):
                                d = abs(i - n)
                                if best is None or d < best[0]:
                                    best = (d, i)
                    new = best[1] if best else n
                    if new != n:
                        moved += 1
                    else:
                        kept += 1
                else:
                    nocand += 1
                # 链接的文字和 target 是同一个行号，两处一起改，别留一个假的 #L。
                chunk = line[at:span_end].replace(f":{n}", f":{new}", 1).replace(f"#L{n}", f"#L{new}", 1)
                pieces.append(left)
                pieces.append(chunk)
                pos = span_end
            pieces.append(line[pos:])
            out_lines.append("".join(pieces))
        src_lines = body.splitlines()
        if len(out_lines) != len(src_lines) or any(
            strip_digits(a) != strip_digits(b) for a, b in zip(src_lines, out_lines)
        ):
            bad = next((i + 1 for i, (a, b) in enumerate(zip(src_lines, out_lines)) if strip_digits(a) != strip_digits(b)), None)
            raise SystemExit(f"{name}: 脚本改动了行号以外的字（第 {bad} 行）——这个脚本自己就是那个会写坏文档的东西，先修它")
        tail = "\n" if body.endswith("\n") else ""
        p.write_text("\n".join(out_lines) + tail, encoding="utf-8")
    print(f"moved={moved} kept={kept} no_candidates={nocand} lines={len(LINES)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
