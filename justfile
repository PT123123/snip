# snip — justfile
# Recipes run under sh (Git Bash on Windows). `just` 1.58+.
# Usage:
#   just build            # compile release binary
#   just run              # launch target/release/snip.exe (no rebuild)
#   just clean            # remove target/
#   just deploy-workshop  # build + copy exe into /c/workshop/snip-<version>/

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
