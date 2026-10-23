//! 用 Windows SDK 自带的 `rc.exe` 把图标与版本资源编进 exe。
//!
//! 为什么要这一步：exe 里没有 RT_GROUP_ICON 资源时，任务管理器、资源管理器、
//! Alt-Tab 一律显示「通用程序」的默认图标。托盘的图标是 Slint 自己画的，
//! 跟 PE 资源是两套东西，不能互相替代——所以两处都得配。
//!
//! 为什么不引 winres / embed-resource：
//!   - winres 只支持单尺寸 ico，且多一个构建期依赖；
//!   - 本机 registry 里缓存的 embed-resource 3.0.x 没有 ResourceType API，
//!     它面向「.rc 编译时注入宏参数」的用法，不适合塞二进制 ico。
//! 直接调 rc.exe 是 MSVC 工具链的标准做法，产物一致且零额外依赖。
//!
//! 版本号从 Cargo.toml 读，改版本时不必回来动这个文件。

use std::path::PathBuf;
use std::process::Command;

/// 在 Windows 上找 rc.exe。优先用当前正在用的 MSVC 那份，找不到再退到
/// Windows SDK 的独立 bin。
fn find_rc() -> Option<PathBuf> {
    let roots = [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ];
    let mut best: Option<PathBuf> = None;
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        // 版本目录是 10.0.xxxxx，按字符串倒序取最大的那个 = 最新的 SDK。
        let mut vers: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.file_name().unwrap_or_default().to_string_lossy().starts_with("10.0"))
            .collect();
        vers.sort();
        for v in vers.into_iter().rev() {
            for arch in ["x64", "arm64"] {
                let cand = v.join(arch).join("rc.exe");
                if cand.is_file() {
                    // 同版本下 x64 优先
                    if arch == "x64" {
                        return Some(cand);
                    }
                    best.get_or_insert(cand);
                }
            }
        }
    }
    best
}

/// 收集已安装 Windows SDK 的 include 目录（ucrt / um / shared / winrt）。
/// snip.rc 需要其中的 winver.h。
fn sdk_include_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let roots = [
        r"C:\Program Files (x86)\Windows Kits\10\Include",
        r"C:\Program Files\Windows Kits\10\Include",
    ];
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut vers: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.file_name().unwrap_or_default().to_string_lossy().starts_with("10.0"))
            .collect();
        vers.sort();
        // 只取最新那个 SDK 就够了，倒序找第一个凑齐三个子目录的。
        for v in vers.into_iter().rev() {
            let ucrt = v.join("ucrt");
            let um = v.join("um");
            let shared = v.join("shared");
            if ucrt.is_dir() && um.is_dir() {
                dirs.push(ucrt);
                dirs.push(um);
                if shared.is_dir() {
                    dirs.push(shared);
                }
                break;
            }
        }
    }
    dirs
}

/// 从 Cargo.toml 里抠出 version 字段。只认 `version = "x.y.z"` 这种裸形式，
/// 够用且不必引 toml 依赖。
fn read_version() -> (u16, u16, u16, u16) {
    let manifest = std::fs::read_to_string("Cargo.toml").unwrap_or_default();
    let raw = manifest
        .lines()
        .find_map(|l| {
            let t = l.trim();
            t.strip_prefix("version")
                .and_then(|r| r.trim_start().strip_prefix('='))
                .map(|r| r.trim().trim_matches('"').to_string())
        })
        .unwrap_or_else(|| "0.0.0".into());

    let mut it = raw.split('.').map(|s| s.trim().parse::<u16>().unwrap_or(0));
    let major = it.next().unwrap_or(0);
    let minor = it.next().unwrap_or(0);
    let patch = it.next().unwrap_or(0);
    // 第 4 段惯例上固定为 0：文件版本号用 a.b.c.0，避免每次都变成新文件。
    (major, minor, patch, 0)
}

fn main() {
    println!("cargo:rerun-if-changed=snip.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=tools/make_icon.py");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set"));

    // 1) 生成 version.h，让 snip.rc 里的版本号与 Cargo.toml 保持单一来源。
    let (ma, mi, pa, pb) = read_version();
    let ver_h = out_dir.join("version.h");
    std::fs::write(
        &ver_h,
        format!(
            "#define VER_MAJOR {ma}\n#define VER_MINOR {mi}\n\
             #define VER_PATCH {pa}\n#define VER_BUILD {pb}\n\
             #define VER_STR \"{ma}.{mi}.{pa}.{pb}\"\n"
        ),
    )
    .expect("failed to write version.h");

    // 2) 调 rc.exe 编译资源，产出 .res 文件，交给 linker 合并进 exe。
    let Some(rc) = find_rc() else {
        // 找不到 rc.exe 就静默跳过：编译仍能通过，只是没有图标。
        // 这让没装 Windows SDK 的机器（CI 等）不会因此构建失败。
        println!("cargo:warning=rc.exe not found; skipping icon/version resource embedding");
        return;
    };

    let res = out_dir.join("snip.res");
    let mut cmd = Command::new(&rc);
    cmd.arg("/nologo")
        // .rc 里的 ICON "assets/app.ico" 是相对 .rc 文件的路径，
        // 加 /I 让 rc 用一个确定的 include 搜索基准。
        .arg("/I")
        .arg(".")
        // version.h 由本脚本生成在 OUT_DIR。
        .arg("/I")
        .arg(&out_dir);
    // snip.rc 引了 <winver.h>，它在 Windows SDK 的 include 目录里。
    // 把已安装 SDK 的 ucrt/um/shared 头文件路径都喂给 rc.exe。
    for inc in sdk_include_dirs() {
        cmd.arg("/I").arg(inc);
    }
    let status = cmd.arg("/fo").arg(&res).arg("snip.rc").status();

    match status {
        Ok(s) if s.success() => {
            // .res 是给 linker 的原始资源输入，不是静态库——用
            // rustc-link-arg 直接把文件路径塞给 link.exe。
            // （误用 rustc-link-lib=static 会得到 LNK1181找不到 snip.lib。）
            println!("cargo:rustc-link-arg={}", res.display());
        }
        Ok(s) => panic!("rc.exe failed with status {s}"),
        Err(e) => {
            println!("cargo:warning=could not run rc.exe ({e}); skipping resource embedding");
        }
    }
}