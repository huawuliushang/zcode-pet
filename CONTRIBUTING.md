# 贡献指南

感谢愿意帮忙！提 issue 前请先搜一下已有条目，避免重复。

## 开发环境

- Windows 10/11 x64
- Rust 工具链（stable，MSVC 目标；edition 2024）
- 不需要 Node；素材转码才需要 ffmpeg

```bash
cd rust
cargo xtask verify   # 素材校验 + 单测 + clippy -D warnings
cargo xtask start    # 构建 release 并直接运行（独立常驻）
```

提交前请确保 `cargo xtask verify` 通过。

## 提交 PR

- 一个 PR 尽量聚焦一件事，说明动机与验证方式；
- 涉及界面、动画或交互的改动请附截图/录屏；
- `dist/zcode-pet` 是 CI 在打 tag 时生成并提交的安装载荷，**不要手改**；
- 发版由维护者在同一个提交里同步 bump `rust/Cargo.toml`、`plugin/.zcode-plugin/plugin.json`、
  `marketplace.json` 的 version，再打 `v*` tag，CI 会自动组装 dist 并发 Release。

## 行为准则

请保持友善、就事论事；对事不对人，不发布人身攻击或与项目无关的内容。
