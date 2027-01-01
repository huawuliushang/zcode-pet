//! 配置与运行时状态的落盘侧（原 `src/main/config-store.ts` 的 Rust 移植）。
//!
//! 分两个文件，职责刻意分开：
//!   - `config.jsonc`（用户偏好）：默认 + 用户层合并（规则见 core::config）。
//!     只在设置页保存/恢复默认时写入——频率低，且用户可能在里面手写注释和高级字段
//!     （animations 段），写入走「白名单 + 透传」保护既有内容。
//!   - `state.json`（运行时状态）：上次停留位置与朝向、设置窗上次关闭位置。拖拽/抛掷
//!     **每次停稳**都要记，频率高，绝不能混进 config.jsonc——否则用户手写的注释会被反复
//!     重写掉。
//!
//! 写 state.json：宠物位置/朝向走防抖（1.5s，停稳后往往紧跟漫游/小动作，等真正静止
//! 再落盘；退出时 flush 兜底）；设置窗关闭位置低频且关窗后可能立即进入挂起/退出，
//! 由 [`ConfigStore::set_settings_window_position`] 立即写盘。单进程 Rust 里不做定时器
//! 线程：调用方（egui 事件循环）每帧 [`ConfigStore::tick`]，到点自己写。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use zcode_pet_core::config::{
    assert_complete_config, build_user_config, merge_config, migrate_legacy_work_texts, parse_jsonc_text, PetConfig,
    PetFacing, PetState, Position,
};

/// state.json 写盘防抖：停稳后这么多毫秒内没有新位置才算真停了。
pub const STATE_DEBOUNCE_MS: u64 = 1500;

#[allow(dead_code)] // 设置窗（Phase 4B）与托盘重载接上后这些接口即被使用
pub struct ConfigStore {
    default_file: PathBuf,
    user_file: PathBuf,
    state_file: PathBuf,
    config: PetConfig,
    state: PetState,
    /// 待写状态的首次排队时刻（防抖起点）；None = 没有待写内容
    state_pending_since: Option<Instant>,
}

#[allow(dead_code)] // save/reset/user_config_path 等由设置窗（Phase 4B）消费；reload 由托盘重载消费
impl ConfigStore {
    /// 加载：读内置默认（坏了=安装损坏 → Err）+ 合并用户层（损坏 → 告警 + 默认）。
    pub fn new(root_dir: &Path, user_data_dir: &Path, warn: impl FnMut(&str)) -> Result<Self, String> {
        let default_file = root_dir.join("assets").join("config.default.jsonc");
        let user_file = user_data_dir.join("config.jsonc");
        let state_file = user_data_dir.join("state.json");

        let config = load_config(&default_file, &user_file, warn)?;
        let state = load_state(&state_file);

        Ok(Self {
            default_file,
            user_file,
            state_file,
            config,
            state,
            state_pending_since: None,
        })
    }

    /// 当前生效配置（已合并、已校验、字段填满）。
    pub fn config(&self) -> &PetConfig {
        &self.config
    }

    /// 用户层配置文件路径（设置页「打开配置文件夹」用）。
    pub fn user_config_path(&self) -> &Path {
        &self.user_file
    }

    /// 重新读盘合并；保存/恢复默认/外部手改（托盘「重载配置」）后调用。
    pub fn reload(&mut self, warn: impl FnMut(&str)) -> &PetConfig {
        if let Ok(next) = load_config(&self.default_file, &self.user_file, warn) {
            self.config = next;
        }
        &self.config
    }

    /// 设置页保存：白名单重建 + 未提交字段透传（规则在 core::config::build_user_config）。
    /// 非法提交返回 None（不落盘）；成功返回重载后的新配置。
    pub fn save(&mut self, patch: &Map<String, Value>) -> Option<&PetConfig> {
        let existing = read_user_raw(&self.user_file);
        let next = build_user_config(Some(patch), existing.as_ref())?;
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(next)).ok()?
        );
        if let Some(dir) = self.user_file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&self.user_file, text).ok()?;
        let _ = self.reload(|_| {});
        Some(&self.config)
    }

    /// 恢复默认 = 删除用户层文件（配置刚起步、没有存量包袱，不把默认原文写入用户层——
    /// 那会让默认文件从此变成显式覆盖层，升级改默认不再生效）。
    pub fn reset(&mut self) -> &PetConfig {
        if self.user_file.exists()
            && let Err(e) = std::fs::remove_file(&self.user_file) {
                eprintln!("[zcode-pet] 删除用户配置失败（恢复默认未完全生效）：{e}");
            }
        let _ = self.reload(|_| {});
        &self.config
    }

    // ---------- 运行时状态（state.json） ----------

    pub fn state_snapshot(&self) -> &PetState {
        &self.state
    }

    /// 记录静止位置（舞台停稳上报；persist_position 关闭时忽略）。
    pub fn note_resting_position(&mut self, x: f64, y: f64, now: Instant) {
        if !self.config.pet.persist_position {
            return;
        }
        // JS Math.round 语义（半值向 +∞，负坐标与 Rust round 不同）：(x + 0.5).floor()
        let round_js = |v: f64| (v + 0.5).floor();
        self.state.last_position = Some(Position {
            x: round_js(x),
            y: round_js(y),
        });
        self.queue_state_write(now);
    }

    /// 记录朝向（翻转即记，写盘仍走防抖）。
    pub fn set_facing(&mut self, facing: PetFacing, now: Instant) {
        if self.state.facing == facing {
            return;
        }
        self.state.facing = facing;
        self.queue_state_write(now);
    }

    /// 记录设置窗关闭时的外框左上角（屏幕 DIP）并**立即**写盘：关闭设置窗是低频事件，
    /// 无需防抖；立即写避免桌宠隐藏/挂起或随即退出时丢掉刚关闭的位置。
    pub fn set_settings_window_position(&mut self, x: f64, y: f64) {
        let round_js = |v: f64| (v + 0.5).floor();
        let pos = Position {
            x: round_js(x),
            y: round_js(y),
        };
        if self.state.settings_window_position == Some(pos) {
            return;
        }
        self.state.settings_window_position = Some(pos);
        self.write_state();
    }

    fn queue_state_write(&mut self, now: Instant) {
        self.state_pending_since = Some(now);
    }

    /// 事件循环每帧调用：防抖到点才真正写盘。返回是否写了。
    pub fn tick(&mut self, now: Instant) -> bool {
        if let Some(since) = self.state_pending_since
            && now.duration_since(since) >= Duration::from_millis(STATE_DEBOUNCE_MS) {
                self.state_pending_since = None;
                self.write_state();
                return true;
            }
        false
    }

    /// 立即落盘（退出前兜底；无待写内容则跳过）。
    pub fn flush_state(&mut self) {
        if self.state_pending_since.take().is_some() {
            self.write_state();
        }
    }

    /// 离下次写盘还差多少毫秒（无待写返回 None）——事件循环据此排 repaint。
    pub fn pending_write_in(&self, now: Instant) -> Option<Duration> {
        let since = self.state_pending_since?;
        let due = Duration::from_millis(STATE_DEBOUNCE_MS);
        Some(due.saturating_sub(now.duration_since(since)))
    }

    fn write_state(&self) {
        let Ok(text) = serde_json::to_string(&self.state) else {
            return;
        };
        if let Some(dir) = self.state_file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&self.state_file, text) {
            // 状态写不进不影响本次会话（下次启动回落角落锚定），不值得打断用户
            eprintln!("[zcode-pet] 位置状态写盘失败（重启将回默认位置）：{e}");
        }
    }
}

fn load_config(default_file: &Path, user_file: &Path, mut warn: impl FnMut(&str)) -> Result<PetConfig, String> {
    // 内置默认是唯一默认值来源：坏了就是安装损坏，直接 Err（不让桌宠带病跑起来）
    let default_src = std::fs::read_to_string(default_file).map_err(|e| format!("读内置默认配置失败：{e}"))?;
    let default_raw = parse_jsonc_text(&default_src).map_err(|e| format!("内置默认配置解析失败：{e}"))?;
    let base = assert_complete_config(&default_raw)?;

    if !user_file.exists() {
        return Ok(base);
    }
    let overlay = match std::fs::read_to_string(user_file).map_err(|e| e.to_string()).and_then(|s| {
        parse_jsonc_text(&s)
    }) {
        Ok(v) => v,
        Err(e) => {
            // 用户层损坏不致命：按无用户层处理（全部回落默认），但必须告警点名文件
            warn(&format!(
                "[zcode-pet] 用户配置解析失败，已按默认配置运行：{}（{e}）",
                user_file.display()
            ));
            return Ok(base);
        }
    };
    let overlay = upgrade_legacy_work_texts(overlay, &base, user_file, &mut warn);
    Ok(merge_config(&base, Some(&overlay), |message| {
        warn(&format!("[zcode-pet] {message}"));
    }))
}

/// ≤0.3.7 用户层的台词表升级（规则见 core::config::migrate_legacy_work_texts）。
/// 需要迁移时把迁移后的用户层写回文件；原件先备份成 `config.jsonc.bak`——用户层可能有
/// 手写注释，写回是白名单重建、注释会丢，备份留底。写回失败不影响本次运行（内存里已按
/// 迁移后的合并），下次启动会再试一次。
fn upgrade_legacy_work_texts(
    overlay: Map<String, Value>,
    base: &PetConfig,
    user_file: &Path,
    warn: &mut impl FnMut(&str),
) -> Map<String, Value> {
    let Some(next) = migrate_legacy_work_texts(&overlay, base) else {
        return overlay;
    };
    // 白名单重建（未知的手改字段从原用户层透传）；过不了校验就不迁——宁可不迁，
    // 也不写一份会被拒的配置
    let Some(next) = build_user_config(Some(&next), Some(&overlay)) else {
        return overlay;
    };
    let Ok(text) = serde_json::to_string_pretty(&Value::Object(next.clone())) else {
        return next;
    };
    let backup = user_file.with_extension("jsonc.bak");
    let backed_up = std::fs::copy(user_file, &backup).is_ok();
    if std::fs::write(user_file, format!("{text}\n")).is_ok() {
        if backed_up {
            warn(&format!(
                "[zcode-pet] 已升级旧版台词表（出厂台词换新，旧句没有语音）；原配置备份：{}",
                backup.display()
            ));
        } else {
            warn("[zcode-pet] 已升级旧版台词表（出厂台词换新，旧句没有语音）；原配置备份失败，手写注释已随写回丢失");
        }
    } else {
        warn("[zcode-pet] 旧版台词表本次已按新版生效，但配置写回失败，下次启动会再试");
    }
    next
}

#[allow(dead_code)]
fn read_user_raw(user_file: &Path) -> Option<Map<String, Value>> {
    if !user_file.exists() {
        return None;
    }
    let src = std::fs::read_to_string(user_file).ok()?;
    parse_jsonc_text(&src).ok()
}

/// 读 state.json：宽容解析（损坏按无状态处理，字段级容错与 TS 对齐）。
fn load_state(state_file: &Path) -> PetState {
    let fallback = PetState {
        last_position: None,
        facing: PetFacing::Left,
        settings_window_position: None,
    };
    let Ok(src) = std::fs::read_to_string(state_file) else {
        return fallback;
    };
    let Ok(raw) = serde_json::from_str::<Value>(&src) else {
        return fallback;
    };
    let Some(obj) = raw.as_object() else {
        return fallback;
    };
    let parse_pos = |key: &str| {
        obj.get(key).and_then(|p| p.as_object()).and_then(|p| {
            let x = p.get("x").and_then(|v| v.as_f64()).filter(|v| v.is_finite())?;
            let y = p.get("y").and_then(|v| v.as_f64()).filter(|v| v.is_finite())?;
            Some(Position { x, y })
        })
    };
    let facing = match obj.get("facing").and_then(|f| f.as_str()) {
        Some("right") => PetFacing::Right,
        _ => PetFacing::Left,
    };
    PetState {
        last_position: parse_pos("lastPosition"),
        facing,
        settings_window_position: parse_pos("settingsWindowPosition"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zpet-config-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn root_dir() -> PathBuf {
        // crates/pet → rust → zcode-pet（三级上溯）
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
    }

    fn store(tag: &str) -> (ConfigStore, PathBuf) {
        let user_dir = tmpdir(tag);
        let mut warnings: Vec<String> = Vec::new();
        let s = ConfigStore::new(&root_dir(), &user_dir, |m| warnings.push(m.to_string())).expect("默认配置应可读");
        (s, user_dir)
    }

    #[test]
    fn 无用户层时全取默认() {
        let (s, dir) = store("defaults");
        assert_eq!(s.config().pet.scale, 100.0);
        assert_eq!(s.config().physics.gravity, 1400.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 保存写用户层_jsonc_且能重载合并() {
        let (mut s, dir) = store("save");
        let base = s.config().clone();
        let mut patch = Map::new();
        patch.insert(
            "pet".into(),
            serde_json::json!({"scale": 80, "position": base.pet.position, "persistPosition": true}),
        );
        let saved = s.save(&patch).expect("合法提交应成功");
        assert_eq!(saved.pet.scale, 80.0);
        assert!(s.user_config_path().exists());
        // 写出的用户层只有提交过的键
        let raw = read_user_raw(s.user_config_path()).unwrap();
        assert!(raw.contains_key("pet"));
        assert!(!raw.contains_key("physics"));
        // 新实例重读 → 合并生效
        let mut warnings: Vec<String> = Vec::new();
        let s2 = ConfigStore::new(&root_dir(), &dir, |m| warnings.push(m.to_string())).unwrap();
        assert_eq!(s2.config().pet.scale, 80.0);
        assert_eq!(s2.config().physics.gravity, 1400.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 非法提交拒绝不落盘() {
        let (mut s, dir) = store("badsave");
        let mut patch = Map::new();
        patch.insert("physics".into(), serde_json::json!({"gravity": "很大"}));
        assert!(s.save(&patch).is_none());
        assert!(!s.user_config_path().exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 恢复默认删除用户层() {
        let (mut s, dir) = store("reset");
        let mut patch = Map::new();
        patch.insert("zcodeExe".into(), Value::String("D:/ZCode.exe".into()));
        s.save(&patch).unwrap();
        assert_eq!(s.config().zcode_exe, "D:/ZCode.exe");
        let cfg = s.reset();
        assert_eq!(cfg.zcode_exe, "");
        assert!(!s.user_config_path().exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 用户层损坏_告警并回落默认() {
        let user_dir = tmpdir("corrupt");
        std::fs::write(user_dir.join("config.jsonc"), "{ not jsonc").unwrap();
        let mut warnings: Vec<String> = Vec::new();
        let s = ConfigStore::new(&root_dir(), &user_dir, |m| warnings.push(m.to_string())).unwrap();
        assert_eq!(s.config().pet.scale, 100.0);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("解析失败"));
        let _ = std::fs::remove_dir_all(user_dir);
    }

    #[test]
    fn 状态防抖_到点才写盘_退出_flush_兜底() {
        let (mut s, dir) = store("state");
        let t0 = Instant::now();
        s.note_resting_position(100.4, -50.5, t0);
        // 落地坐标按 JS Math.round：100.4→100、-50.5→-50（半值向 +∞）
        assert_eq!(s.state_snapshot().last_position, Some(Position { x: 100.0, y: -50.0 }));
        // 未到 1.5s 不写
        assert!(!s.tick(t0 + Duration::from_millis(1000)));
        assert!(!dir.join("state.json").exists());
        // 到点写
        assert!(s.tick(t0 + Duration::from_millis(1500)));
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap()).unwrap();
        assert_eq!(saved["lastPosition"]["x"], 100.0);
        assert_eq!(saved["facing"], "left");
        // 再记新位置走防抖，flush 立即落盘
        let t1 = t0 + Duration::from_millis(2000);
        s.set_facing(PetFacing::Right, t1);
        s.flush_state();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap()).unwrap();
        assert_eq!(saved["facing"], "right");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 设置窗位置立即写盘且能读回() {
        let (mut s, dir) = store("settingspos");
        s.set_settings_window_position(640.4, 320.6);
        // 不走防抖：调用后立刻落盘（四舍五入同 JS Math.round）
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap()).unwrap();
        assert_eq!(saved["settingsWindowPosition"]["x"], 640.0);
        assert_eq!(saved["settingsWindowPosition"]["y"], 321.0);
        assert_eq!(
            load_state(&dir.join("state.json")).settings_window_position,
            Some(Position { x: 640.0, y: 321.0 })
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 关闭_persist_position_时不记位置() {
        let (mut s, dir) = store("nopersist");
        let base = s.config().clone();
        let mut patch = Map::new();
        patch.insert(
            "pet".into(),
            serde_json::json!({"scale": 100, "position": base.pet.position, "persistPosition": false}),
        );
        s.save(&patch).unwrap();
        s.note_resting_position(10.0, 20.0, Instant::now());
        assert!(s.state_snapshot().last_position.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 读回_state_json_容错() {
        let (mut _s, dir) = store("loadstate");
        // 坏 JSON → 回落默认
        std::fs::write(dir.join("state.json"), "not json").unwrap();
        let st = load_state(&dir.join("state.json"));
        assert!(st.last_position.is_none());
        assert_eq!(st.facing, PetFacing::Left);
        // 字段级容错
        std::fs::write(dir.join("state.json"), r#"{"lastPosition":{"x":"bad","y":2},"facing":"up"}"#).unwrap();
        let st = load_state(&dir.join("state.json"));
        assert!(st.last_position.is_none());
        assert_eq!(st.facing, PetFacing::Left);
        // 正常读
        std::fs::write(dir.join("state.json"), r#"{"lastPosition":{"x":12,"y":34},"facing":"right"}"#).unwrap();
        let st = load_state(&dir.join("state.json"));
        assert_eq!(st.last_position, Some(Position { x: 12.0, y: 34.0 }));
        assert_eq!(st.facing, PetFacing::Right);
        assert!(st.settings_window_position.is_none());
        // 含设置窗位置
        std::fs::write(
            dir.join("state.json"),
            r#"{"settingsWindowPosition":{"x":500,"y":220}}"#,
        )
        .unwrap();
        let st = load_state(&dir.join("state.json"));
        assert_eq!(
            st.settings_window_position,
            Some(Position { x: 500.0, y: 220.0 })
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 旧版用户层台词表_启动时升级并备份原件_再次启动不再动() {
        let user_dir = tmpdir("migrate");
        // 旧版（≤0.3.7）设置页保存出来的用户层：整份旧出厂台词（done 档还加了自己的一句），
        // 没有语音三个键；文件里带用户手写的注释
        let old = serde_json::json!({
            "pet": {
                "scale": 90,
                "position": {"corner": "bottom-right", "marginX": 12, "marginY": 12},
                "persistPosition": true
            },
            "workStatusTexts": {
                "idle": ["我在这儿蹲着，有事喊我", "今天也要加油鸭", "闲着也是闲着……打个滚"],
                "thinking": ["让我想想……", "正在把你的需求翻译成人话", "捋一捋思路"],
                "working": ["干活ing，别催", "我在忙，马上好", "搬砖中🧱"],
                "result": ["整理一下结果……", "让我看看成果", "这步成了，收个尾"],
                "waiting": ["等你点头呢", "这事儿要你拍板", "喂——需要你批准一下"],
                "error": ["手滑了，再来一次", "出了点小岔子", "没搞砸没搞砸，再试试"],
                "done": ["搞定！", "收工～", "这波不亏", "我自己写的收工台词"]
            }
        });
        let src = format!("// 我的注释\n{}\n", serde_json::to_string_pretty(&old).unwrap());
        std::fs::write(user_dir.join("config.jsonc"), src).unwrap();
        let mut warnings: Vec<String> = Vec::new();
        let s = ConfigStore::new(&root_dir(), &user_dir, |m| warnings.push(m.to_string())).unwrap();
        // 没改过的档回落新出厂台词；有用户句的档 = 新出厂 + 用户句；旧句一句不留
        let t = &s.config().work_status_texts;
        assert_eq!(t.idle[0], "我在这儿蹲着呢，有事随时喊我");
        assert_eq!(t.done.last().unwrap(), "我自己写的收工台词");
        assert!(!t.done.iter().any(|l| l == "搞定！"));
        assert_eq!(s.config().pet.scale, 90.0, "其它设置不受影响");
        // 两版共有的句子（「正在把你的需求翻译成人话」）照常在
        assert!(t.thinking.iter().any(|l| l == "正在把你的需求翻译成人话"));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("已升级旧版台词表"), "{warnings:?}");
        // 原件备份在 config.jsonc.bak（连注释一起原样保留）；写回的是新口径
        let backup = std::fs::read_to_string(user_dir.join("config.jsonc.bak")).unwrap();
        assert!(backup.contains("// 我的注释") && backup.contains("搞定！"));
        let written = std::fs::read_to_string(user_dir.join("config.jsonc")).unwrap();
        assert!(!written.contains("搞定！"), "旧句不该再写回用户层");
        assert!(written.contains("我自己写的收工台词"));
        // 再启动一次：不再迁移、不再告警、内容不变
        let mut warnings2: Vec<String> = Vec::new();
        let s2 = ConfigStore::new(&root_dir(), &user_dir, |m| warnings2.push(m.to_string())).unwrap();
        assert!(warnings2.is_empty(), "{warnings2:?}");
        assert_eq!(
            std::fs::read_to_string(user_dir.join("config.jsonc")).unwrap(),
            written,
            "第二次启动不该再改写文件"
        );
        assert_eq!(s2.config().work_status_texts, s.config().work_status_texts);
        let _ = std::fs::remove_dir_all(&user_dir);
    }

    #[test]
    fn 新版用户层台词表_启动时不迁移() {
        let user_dir = tmpdir("no-migrate");
        let old = serde_json::json!({
            "workStatusTexts": {"done": ["搞定！"]},
            "disabledDefaults": {}
        });
        std::fs::write(user_dir.join("config.jsonc"), old.to_string()).unwrap();
        let mut warnings: Vec<String> = Vec::new();
        let s = ConfigStore::new(&root_dir(), &user_dir, |m| warnings.push(m.to_string())).unwrap();
        // 台词段 7 档不齐 → 正常合并告警 + 取默认，但不触发迁移、文件不动
        assert!(warnings.iter().all(|w| !w.contains("升级")), "{warnings:?}");
        assert!(!user_dir.join("config.jsonc.bak").exists());
        assert_eq!(
            std::fs::read_to_string(user_dir.join("config.jsonc")).unwrap(),
            old.to_string()
        );
        assert_eq!(s.config().work_status_texts.done[0], "搞定啦，主人快来看看成果");
        let _ = std::fs::remove_dir_all(&user_dir);
    }
}
