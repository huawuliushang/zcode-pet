---
description: 打开桌宠控制台，查看当前桌宠状态并指挥它做动作
---

桌宠由这个插件随会话自动启动，常驻桌面。用这个命令查看它现在的状态，或者让它做点事。

**当前桌宠状态**

运行这条命令读取桌宠状态，并把结果整理成一段话告诉用户：

```bash
curl -s --max-time 3 http://127.0.0.1:7411/state
```

如果连不上（返回空或报错），用 PowerShell 拉起插件目录里的桌宠主程序（设置生命周期绑定环境变量）：

```bash
powershell -NoProfile -Command "$env:ZCODE_PET_BOUND_TO_ZCODE='1'; Start-Process '${ZCODE_PLUGIN_ROOT}\zcode-pet.exe'"
```

`ZCODE_PET_BOUND_TO_ZCODE=1` 表示让桌宠跟随 ZCode 生命周期：ZCode 退出后它会自动退出。

等 1 秒再查一次。仍然连不上，就直接告诉用户：

> 桌宠没能启动，插件文件可能不完整。请重新安装插件，或检查插件目录下的 `zcode-pet.exe` 和 `assets/` 是否存在。

**让它做动作**

`/pet` 后面如果跟了动作名，就把动作名透传给桌宠：

```bash
curl -s --max-time 3 -X POST http://127.0.0.1:7411/act \
  -H "content-type: application/json" \
  -d "{\"action\":\"$ARGUMENTS\"}"
```

可用的动作名：

| 动作          | 效果                                  |
| ------------- | ------------------------------------- |
| `hello`       | 打个招呼，挥挥手                      |
| `dance`       | 跳个舞                                |
| `sleep`       | 打个盹                                |
| `work`        | 摆出干活的姿势                        |
| `wait`        | 举手等待批准                          |
| `celebrate`   | 庆祝收工                              |
| `flip`        | 转身，翻到另一面                      |
| `replay`      | 随机换个动作                          |
| `play <动作>` | 点名播放，如 `play 挥手`、`play wave` |
| `reset`       | 回到初始位置                          |

`play` 能点的动作名以右键菜单「换个动作」选择页为准（挥手、开心雀跃、害羞、生气鼓鼓、
无语、吓一跳、疑惑歪头、严肃脸、蹦一下、东张西望、落地站稳、蓄力一抛、打瞌睡、
睡死过去、睡醒起身、埋头查看、星星眼），中文名和英文动画名都可以。

**不要做的事**：不要为了"检查桌宠是否在运行"反复重试连接。一次问询、一次启动、再查一次就够了。
