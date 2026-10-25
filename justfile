# snip — justfile
# Recipes run under sh (Git Bash on Windows). `just` 1.58+.
# Usage:
#   just build            # compile release binary
#   just run              # launch target/release/snip.exe (no rebuild)
#   just clean            # remove target/
#   just deploy-workshop  # build + copy exe into /c/workshop/snip-<version>/
#   just shots            # 无头出图：九档 PNG 落 target/snapshots/
#   just pixels           # 量那批 PNG（像素门，GATE=PASS / FAIL）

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

# 无头出图：程序自己把九档画面画进像素缓冲再落 PNG（排在单实例交接之前，不抢常驻）。
shots DIR="target/snapshots":
    SNIP_SNAPSHOT="{{DIR}}" target/release/snip.exe

# 像素门：量上面那批 PNG。改过版式必须重出图再量——不然量的是上一轮的旧图。
pixels DIR="target/snapshots":
    PYTHONIOENCODING=utf-8 uv run --with pillow python tools/measure_shots.py {{DIR}}
