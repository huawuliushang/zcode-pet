//! zcode-pet 纯逻辑层 —— 原 `src/shared` 的 Rust 移植（RUST-REWRITE.md Phase 3）。
//!
//! 边界与 TS 版一致：**只放纯函数/类型/常量**，不含任何平台依赖（窗口/Win32/文件系统
//! 都不在这里）；两端（桌宠主逻辑与桥/服务线程）共用同一份。
//!
//! 移植纪律：
//!   - 9 个 `*.test.ts`（1075 行）逐条转译为本 crate 的 `#[cfg(test)]`，契约数字一个不改
//!     ——physics 的抛掷初速锚点、zcode-state 的滞回契约、token-speed 的格式化是防走样的根；
//!   - 已知瑕疵**原样移植**并用测试钉住（见 [`physics::throw_step_region`] 的 `cy` 注释），
//!     修手感是另开改动，不混进移植；
//!   - `Date.now()` → 显式 `now_ms` 参数注入；`Math.random()` → [`rng::Rng`] 注入
//!     （测试喂定值序列，运行时喂系统熵），保证同一条测试两种语言跑出同一个数。

pub mod actions;
pub mod config;
pub mod constants;
pub mod displays;
pub mod lifecycle;
pub mod motion;
pub mod physics;
pub mod pickers;
pub mod plugin_cache;
pub mod rng;
pub mod token_speed;
pub mod types;
pub mod user_assets;
pub mod zcode_state;
