//! 系统服务层：桥 / 配置存储 / 素材 / 用量 / 日志 / 插件缓存清扫 / 语音播报 / 自检截图。
//! 每个模块只做自己的事，不碰窗口与渲染（由 app/stage 消费其产物）。

pub mod bridge;
pub mod config_store;
pub mod log;
pub mod plugin_cache;
pub mod shortcut;
pub mod usage;
pub mod user_assets;
pub mod voice;
