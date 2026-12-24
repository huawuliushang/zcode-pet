//! 编译期 Windows 资源：exe 图标（assets/icon.ico，由 logo-glm.png 生成）+ 版本信息。
//!
//! 为什么不再用 Electron 时代的 rcedit：Rust 产物由 cargo 直接生成 PE，资源在编译期
//! 通过 RC 脚本嵌入（winresource 调 Windows SDK 的 rc.exe）。找不到 rc.exe / 资源脚本
//! 失败时只发 warning，不让构建失败（无 SDK 的构建环境仍应能构建出可运行的 exe）。

fn main() {
    println!("cargo:rerun-if-changed=../../../assets/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../../assets/icon.ico");
        res.set("FileDescription", "ZCode Pet");
        res.set("ProductName", "zcode-pet");
        res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
        res.set("FileVersion", env!("CARGO_PKG_VERSION"));
        res.set("LegalCopyright", "MIT License");
        if let Err(e) = res.compile() {
            eprintln!("cargo:warning=嵌入 Windows 资源失败（图标/版本信息跳过）：{e}");
        }
    }
}
