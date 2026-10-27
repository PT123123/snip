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
#   just clip-image       # 图片进出剪贴板的跨进程取证门（会覆写系统剪贴板，跑完恢复原文本）
#   just clip-lock        # 本机剪贴板锁没锁、是不是执行环境的锅（树内+树外各试一次）
#   just resident         # 起常驻 + 从进程表读回（live_smoke 跑完会把常驻挤掉，之后要补一次）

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

# 图片进出剪贴板的跨进程取证门（会覆写系统剪贴板，跑完恢复原文本；证据见 docs/CLIPBOARD-IMAGE.md）。
# 开局有 preflight：本机剪贴板被别的线程抱着时打 GATE=BLOCKED 直接退，不出一堆假红。
# 只想看本机锁没锁：just clip-image ARMS="lock"。
clip-image ARMS="arboard,snip,snip-real,arboard-real,busy-arboard,busy-native,capture-bitmap,capture-png,capture-png-raw,capture-snip,e2e":
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/clip_image_probe.ps1 -ArmsCsv "{{ARMS}}"

# 剪贴板锁的归因：同一句 OpenClipboard 在本进程树里试一次，再交给任务计划程序（不在本会话进程树里、
# 同一次交互登录）试一次。两边读数一样 = 真·全机锁；只有树内红 = 执行环境的锅。
clip-lock:
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/cliplock_check.ps1
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/run_outside_tree.ps1 -Script "{{justfile_directory()}}/tools/cliplock_check.ps1"

# 起常驻 + 进程表回读（路径、FileVersion、计数、WER）。
# live_smoke 那一道走的是单实例交接，finally 又杀掉自己——跑完这台机器就没有 snip 在跑了，
# 所以装机/跑门之后要用这条把常驻补回来。
resident:
    powershell -NoProfile -ExecutionPolicy Bypass -File tools/start_resident.ps1 -Dir "$(cygpath -w {{DEPLOY_DIR}})"
