# 安全策略

## 报告漏洞

请不要在公开 issue 里贴出可利用细节。请通过 GitHub 的私密渠道报告：

1. 打开本仓库的 **Security** 标签页；
2. 点击 **Report a vulnerability**（GitHub Security Advisories），填写复现步骤与影响范围。

维护者会尽快确认并回复；修复发布前请暂缓公开披露。

## 范围说明

- 项目是 Windows 本地桌宠：主程序在 `127.0.0.1:7411` 提供本地事件桥（只绑回环，仅本机可访问）；
- 插件通过 ZCode hooks 调用 `zcode-pet-hook.exe`，不联网、不收集遥测；
- 只读取 ZCode 的用量 SQLite（只读轮询），写入仅限 `%APPDATA%/zcode-pet/` 与桌面快捷方式。

如果你发现权限提升、任意文件写入、本地服务被外部访问等问题，欢迎私密报告。
