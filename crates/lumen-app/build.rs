//! Windows 构建脚本：把品牌图标编译成资源并链进 `lumen.exe`。
//!
//! `embed-resource` 是可执行文件（宿主）上的构建依赖，所以用 `cfg(windows)` 包住：
//! - Linux 上的 `cargo check --target x86_64-pc-windows-msvc` 交叉检查不会调用 `rc.exe`；
//! - 真正的内嵌由 Windows runner 的 release 构建完成，并由发布流程里的
//!   `ExtractAssociatedIcon` 断言验证。

fn main() {
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=../../docs/brand/lumen-app-icon.ico");
    compile_icon();
}

#[cfg(windows)]
fn compile_icon() {
    // 只有「宿主与目标都是 Windows」才执行：交叉编译到别的平台时没有 rc.exe。
    let host = std::env::var("HOST").unwrap_or_default();
    let target = std::env::var("TARGET").unwrap_or_default();
    if !host.contains("windows") || !target.contains("windows") {
        return;
    }

    // 失败必须让构建变红：静默产出没有图标的 exe 会让发布流程的断言失效。
    embed_resource::compile("icon.rc", embed_resource::NONE)
        .manifest_required()
        .expect("编译 Windows 图标资源失败");
}

#[cfg(not(windows))]
fn compile_icon() {}
