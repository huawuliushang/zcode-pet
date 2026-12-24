//! zcode-pet-hook 可执行体入口。
//!
//! main 只做一件事：把 `run()` 包在「静默 panic hook + catch_unwind」双保险里，
//! 最后无条件 `exit(0)`。hook 的非零退出码会被 ZCode 当成错误、拖累工具调用链，
//! 所以这里是全仓库少数「panic 也必须吞掉」的地方。

fn main() {
    // 连 panic 输出都不要：stderr 虽然不在 stdout 校验范围，但干净比事后解释省事。
    std::panic::set_hook(Box::new(|_| {}));
    let _ = std::panic::catch_unwind(zcode_pet_hook::run);
    std::process::exit(0);
}
