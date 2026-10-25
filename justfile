# snip — justfile
# Recipes run under sh (Git Bash on Windows). `just` 1.58+.
# Usage:
#   just build            # compile release binary
#   just run              # launch target/release/snip.exe (no rebuild)
#   just clean            # remove target/
#   just deploy-workshop  # build + copy exe into /c/workshop/snip-<version>/
#   just shots            # 无头出图：廿一档 PNG 落 target/snapshots/
#   just shots target/x   # 换目录是**位置参数**——写成 DIR=target/x 不报错，只会在项目根
#                         # 静默建出一个名为 "DIR=target" 的文件夹（踩过一次）
#   just pixels           # 量那批 PNG（像素门，GATE=PASS / FAIL）
#   just flag-controls    # 把八颗旗子缺陷塞回 PNG，像素门必须逐条红（control）
#   just layout-controls  # 改一处 .slint 跑一条源码门，逐条红（control）

# Version is read straight from Cargo.toml so the deploy folder stays in sync.
VERSION := `grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/'`
DEPLOY_DIR := "/c/workshop/snip-" + VERSION

# Build the release binary (target/release/snip.exe)
build:
    cargo build --release

# Remove all build artifacts
clean:
    cargo clean

# Run the binary that already exists; build first if you need a fresh one.
run:
    if [ ! -f target/release/snip.exe ]; then echo "no target/release/snip.exe — run 'just build' first"; exit 1; fi
    target/release/snip.exe

# Build, then copy the binary into the versioned deploy folder.
deploy-workshop: build
    mkdir -p {{DEPLOY_DIR}}
    cp target/release/snip.exe {{DEPLOY_DIR}}/
    @echo "Deployed snip {{VERSION}} -> {{DEPLOY_DIR}}"

# 无头出图：程序自己把廿一档画面画进像素缓冲再落 PNG（排在单实例交接之前，不抢常驻）。
shots DIR="target/snapshots":
    SNIP_SNAPSHOT="{{DIR}}" target/release/snip.exe

# 像素门：量上面那批 PNG。改过版式必须重出图再量——不然量的是上一轮的旧图。
pixels DIR="target/snapshots":
    PYTHONIOENCODING=utf-8 uv run --with pillow python tools/measure_shots.py {{DIR}}

# 行尾旗子那组断言的 control：往 PNG 里塞八颗缺陷，门必须逐条红在该说的那句话上。
flag-controls DIR="target/snapshots":
    PYTHONIOENCODING=utf-8 uv run --with pillow python tools/mutate_flag_shots.py {{DIR}}

# 版式源码门的 control：改一处 src/main.rs → 跑对应那条 cargo test → 还原。
layout-controls:
    uv run python tools/mutate_layout_gates.py
