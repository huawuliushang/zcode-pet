//! 编译期 Windows 资源：exe 图标（assets/icon.ico，由 logo-glm.png 生成）+ 版本信息。
//!
//! 为什么不再用 Electron 时代的 rcedit：Rust 产物由 cargo 直接生成 PE，资源在编译期
//! 通过 RC 脚本嵌入（winresource 调 Windows SDK 的 rc.exe）。找不到 rc.exe / 资源脚本
//! 失败时只发 warning，不让构建失败（无 SDK 的构建环境仍应能构建出可运行的 exe）。

fn main() {
    println!("cargo:rerun-if-changed=../../../assets/icon.ico");
    #[cfg(windows)]
    {
        // 进程内 VP9 解码的静态库（libvpx 1.16.0，BSD-3，来源与重建配方见
        // lib/THIRD_PARTY.md 与 assets/ffmpeg/README.md §1）。MSVC x64 构建。
        // vpx.lib 全量编译（含编码器），链接器按对象粒度只拉解码用到的对象。
        println!("cargo:rerun-if-changed=lib/vpx.lib");
        let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-search=native={manifest}/lib");
        println!("cargo:rustc-link-lib=static=vpx");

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
