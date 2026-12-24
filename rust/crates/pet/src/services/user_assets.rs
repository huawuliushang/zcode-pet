//! 用户素材层的落盘侧（原 `src/main/user-assets.ts` 的移植）。
//!
//! 两个用户目录（约定见 core::user_assets）：
//!   <userData>/animations/              散装动作，永远生效
//!   <userData>/pets/<套件名>-animation/  整套素材，配置 assetPack 选用其一
//!
//! 服务与扫描是两条独立链路，刻意不共享缓存：
//!   - **服务**（[`UserAssets::resolve_anim_path`]）：每请求即时查盘——用户往目录丢
//!     新文件立刻能播，不需要任何重扫/监听；
//!   - **扫描**（[`UserAssets::rescan`]）：只为「换个动作」目录与设置页服务，读的是
//!     "有哪些名字"，在启动与每次配置推送时跑一遍就够。
//!
//! 设置页的导入/删除也走这里（文件拷贝与删除），成功后由调用方推配置刷新两侧。
//! 删除套件用后序逐层删 + 重试 + exists 复核（中文路径安全删除；本仓库踩过 Node
//! rmSync 对中文用户名路径静默假成功的坑，Rust std::fs 无此 bug 但语义保留）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use zcode_pet_core::user_assets::{
    build_asset_items, is_asset_anim_name, pack_dir_name, pack_name_from_dir, webm_stems, AssetItem,
    AssetPackInfo, AssetsInventory,
};

/// 单个导入结果（导入动画/导入套件共用的口径）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[allow(dead_code)] // 设置窗素材管理（Phase 4B）消费
pub struct ImportResult {
    pub imported: usize,
    /// 覆盖了已有同名文件的数量（重复导入同一素材 = 更新，不算失败）。
    pub replaced: usize,
    /// 跳过（非 webm / 名字不可用）的数量。
    pub skipped: usize,
}

pub struct UserAssets {
    loose_dir: PathBuf,
    pets_dir: PathBuf,
    builtin_dir: PathBuf,
    /// 最近一次扫描出的可点播用户动画名（散装 ∪ 当前套件）
    anims: Vec<String>,
    /// 告警去重：套件目录缺失只点名一次（RefCell 因 active_pack_dir 走 &self）
    warned_packs: std::cell::RefCell<std::collections::HashSet<String>>,
}

#[allow(dead_code)] // 导入/删除/清单由设置窗（Phase 4B）消费
impl UserAssets {
    pub fn new(user_data_dir: &Path, builtin_dir: &Path) -> Self {
        Self {
            loose_dir: user_data_dir.join("animations"),
            pets_dir: user_data_dir.join("pets"),
            builtin_dir: builtin_dir.to_path_buf(),
            anims: Vec::new(),
            warned_packs: Default::default(),
        }
    }

    /// 最近一次扫描的可点播用户动画名（右键/托盘「换个动作」数据源之一）。
    pub fn user_anims(&self) -> &[String] {
        &self.anims
    }

    /// 重扫：可点播动画名（散装 ∪ 当前套件）。启动与每次配置推送时调用。
    pub fn rescan(&mut self, asset_pack: &str) {
        let mut names: Vec<String> = self.scan_webm_dir(&self.loose_dir);
        if let Some(dir) = self.active_pack_dir(asset_pack, false) {
            for n in self.scan_webm_dir(&dir) {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
        names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
        self.anims = names;
    }

    /// 现扫套件名列表（设置页下拉用）。
    pub fn list_asset_packs(&self) -> Vec<String> {
        self.pack_dirs().into_iter().map(|(name, _)| name).collect()
    }

    /// 设置页「动画与形象」的完整数据：三层来源并成展示清单。
    /// `builtin_names` 由调用方给（当前配置引用 ∪ 点播目录），不扫 assets/webm 全目录。
    pub fn inventory(&self, asset_pack: &str, labels: &HashMap<String, String>, builtin_names: &[String]) -> AssetsInventory {
        let active_dir = self.active_pack_dir(asset_pack, false);
        let packs: Vec<AssetPackInfo> = self
            .pack_dirs()
            .into_iter()
            .map(|(name, dir)| AssetPackInfo {
                name,
                count: self.scan_webm_dir(&dir).len(),
            })
            .collect();
        let items: Vec<AssetItem> = build_asset_items(
            builtin_names,
            &self.scan_webm_dir(&self.loose_dir),
            &active_dir.map(|d| self.scan_webm_dir(&d)).unwrap_or_default(),
            labels,
        );
        AssetsInventory {
            active_pack: asset_pack.trim().to_string(),
            packs,
            items,
        }
    }

    /// 解析一个动画名到实际文件（散装 → 当前套件 → 内置）；哪层都没有返回 None。
    pub fn resolve_anim_path(&self, anim: &str, asset_pack: &str) -> Option<PathBuf> {
        if !is_asset_anim_name(anim) {
            return None;
        }
        let name = format!("{anim}.webm");
        let loose = self.loose_dir.join(&name);
        if loose.exists() {
            return Some(loose);
        }
        if let Some(dir) = self.active_pack_dir(asset_pack, true) {
            let p = dir.join(&name);
            if p.exists() {
                return Some(p);
            }
        }
        let builtin = self.builtin_dir.join(&name);
        if builtin.exists() {
            return Some(builtin);
        }
        None
    }

    /// 动画名当前实际来源（设置页「预览」的门卫）。
    pub fn anim_source(&self, anim: &str, asset_pack: &str) -> Option<&'static str> {
        if !is_asset_anim_name(anim) {
            return None;
        }
        let name = format!("{anim}.webm");
        if self.loose_dir.join(&name).exists() {
            return Some("loose");
        }
        if let Some(dir) = self.active_pack_dir(asset_pack, false)
            && dir.join(&name).exists() {
                return Some("pack");
            }
        if self.builtin_dir.join(&name).exists() {
            return Some("builtin");
        }
        None
    }

    fn ensure_loose_dir(&self) -> &Path {
        let _ = std::fs::create_dir_all(&self.loose_dir);
        &self.loose_dir
    }

    /// 导入散装动画：拷进 animations/，扩展名归一为小写 .webm，同名覆盖。
    pub fn import_loose(&self, files: &[PathBuf]) -> ImportResult {
        let dir = self.ensure_loose_dir().to_path_buf();
        self.copy_webm_into(&dir, files)
    }

    /// 导入形象套件：目录名即套件名，webm 平铺拷入 pets/<套件名>-animation/。
    /// 名字非法/没有 webm 返回 Err（文案直接给设置页展示）。
    pub fn import_pack(&self, dir: &Path) -> Result<(String, ImportResult), String> {
        let name = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(dir_name) = pack_dir_name(&name) else {
            return Err(format!(
                "套件名「{name}」不可用：不能以点开头、不能包含 / \\ : 等字符，改一下文件夹名再导入"
            ));
        };
        let target = self.pets_dir.join(&dir_name);
        std::fs::create_dir_all(&target).map_err(|e| format!("创建套件目录失败：{e}"))?;
        let files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| format!("读套件目录失败：{e}"))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        let result = self.copy_webm_into(&target, &files);
        if result.imported == 0 && result.replaced == 0 {
            return Err(format!(
                "目录「{name}」里没有 webm 素材（套件目录下平铺放 .webm，不支持子目录）"
            ));
        }
        Ok((name, result))
    }

    /// 删除一个散装动画；false = 没这个文件或删了还在（文件被占用）。
    pub fn delete_loose_anim(&self, anim: &str) -> bool {
        if !is_asset_anim_name(anim) {
            return false;
        }
        delete_checked(&self.loose_dir.join(format!("{anim}.webm")))
    }

    /// 删除套件里的单个动画（只对当前启用套件开放）。
    pub fn delete_pack_anim(&self, pack: &str, anim: &str) -> bool {
        if !is_asset_anim_name(anim) {
            return false;
        }
        let Some(dir) = self.pack_dir_of(pack) else {
            return false;
        };
        delete_checked(&dir.join(format!("{anim}.webm")))
    }

    /// 删除整套套件（后序删除 + 重试 + exists 复核）。
    pub fn delete_pack(&self, pack: &str) -> bool {
        let Some(dir) = self.pack_dir_of(pack) else {
            return false;
        };
        if !dir.exists() {
            return false;
        }
        remove_tree(&dir);
        if dir.exists() {
            eprintln!("[zcode-pet] 套件删除未生效（下次启动重试）：{}", dir.display());
            return false;
        }
        true
    }

    fn pack_dir_of(&self, pack: &str) -> Option<PathBuf> {
        pack_dir_name(pack).map(|dir_name| self.pets_dir.join(dir_name))
    }

    fn pack_dirs(&self) -> Vec<(String, PathBuf)> {
        let Ok(rd) = std::fs::read_dir(&self.pets_dir) else {
            return Vec::new();
        };
        let mut pairs: Vec<(String, PathBuf)> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = pack_name_from_dir(&e.file_name().to_string_lossy())?;
                Some((name, e.path()))
            })
            .collect();
        pairs.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()).then_with(|| a.0.cmp(&b.0)));
        pairs.dedup_by(|a, b| a.0 == b.0);
        pairs
    }

    fn active_pack_dir(&self, asset_pack: &str, warn: bool) -> Option<PathBuf> {
        let dir = self.pack_dir_of(asset_pack)?;
        if dir.exists() {
            return Some(dir);
        }
        if warn {
            let name = dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if self.warned_packs.borrow_mut().insert(name) {
                eprintln!(
                    "[zcode-pet] 配置的素材套件目录不存在，按「仅散装+内置」处理：{}",
                    dir.display()
                );
            }
        }
        None
    }

    fn scan_webm_dir(&self, dir: &Path) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let files: Vec<String> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let refs: Vec<&str> = files.iter().map(|s| s.as_str()).collect();
        webm_stems(&refs)
    }

    fn copy_webm_into(&self, target_dir: &Path, files: &[PathBuf]) -> ImportResult {
        let mut result = ImportResult::default();
        for src in files {
            let name = src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if !name.to_lowercase().ends_with(".webm") {
                result.skipped += 1;
                continue;
            }
            let stem = &name[..name.len() - 5];
            if !is_asset_anim_name(stem) {
                result.skipped += 1;
                continue;
            }
            let dest = target_dir.join(format!("{stem}.webm"));
            if dest.exists() {
                result.replaced += 1;
            }
            match std::fs::copy(src, &dest) {
                Ok(_) => result.imported += 1,
                Err(e) => {
                    result.skipped += 1;
                    eprintln!("[zcode-pet] 导入素材失败：{}（{e}）", src.display());
                }
            }
        }
        result
    }
}

/// 删单文件并复核（文件被占用时删除失败，返回 false 让调用方给「稍后再删」提示）。
#[allow(dead_code)]
fn delete_checked(file: &Path) -> bool {
    if !file.exists() {
        return false;
    }
    if std::fs::remove_file(file).is_err() {
        return false;
    }
    !file.exists()
}

/// 后序整树删除（子项删完删目录；重试 + exists 复核）。
#[allow(dead_code)]
fn remove_tree(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_dir() {
                remove_tree(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    for _ in 0..20 {
        if std::fs::remove_dir(dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tag: &str) -> (UserAssets, PathBuf) {
        let base = std::env::temp_dir().join(format!("zpet-ua-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let user_dir = base.join("user");
        let builtin = base.join("builtin");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&builtin).unwrap();
        (UserAssets::new(&user_dir, &builtin), base)
    }

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    #[test]
    fn 解析顺序_散装_套件_内置() {
        let (ua, base) = setup("resolve");
        let builtin = base.join("builtin");
        touch(&builtin.join("wave.webm"));
        touch(&builtin.join("idle.webm"));
        // 套件 claude 里有 idle.webm（顶掉内置）
        touch(&base.join("user/pets/maid-animation/idle.webm"));
        // 散装也有 idle.webm（顶掉套件）
        touch(&base.join("user/animations/idle.webm"));
        touch(&base.join("user/animations/my-action.webm"));

        let p = ua.resolve_anim_path("idle", "maid").unwrap();
        assert!(p.ends_with("animations/idle.webm"), "散装优先：{}", p.display());
        let p = ua.resolve_anim_path("wave", "maid").unwrap();
        assert!(p.ends_with("builtin/wave.webm"));
        // 套件独有
        touch(&base.join("user/pets/maid-animation/extra.webm"));
        let p = ua.resolve_anim_path("extra", "maid").unwrap();
        assert!(p.ends_with("maid-animation/extra.webm"));
        // 没有的
        assert!(ua.resolve_anim_path("nope", "maid").is_none());
        // 穿越名拒绝
        assert!(ua.resolve_anim_path("../evil", "maid").is_none());
        let src = ua.anim_source("idle", "maid").unwrap();
        assert_eq!(src, "loose");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn 导入散装与套件_计数与覆盖() {
        let (ua, base) = setup("import");
        let src_dir = base.join("src");
        touch(&src_dir.join("a.webm"));
        touch(&src_dir.join("b.WEBM"));
        touch(&src_dir.join("c.txt"));
        touch(&src_dir.join(".hidden.webm"));
        let files: Vec<PathBuf> = std::fs::read_dir(&src_dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        let r = ua.import_loose(&files);
        assert_eq!(r.imported, 2, "{r:?}");
        assert_eq!(r.skipped, 2, "{r:?}");
        assert_eq!(r.replaced, 0);
        // 重复导入 = 更新（replaced 计数）
        let r2 = ua.import_loose(&files);
        assert_eq!(r2.imported, 2);
        assert_eq!(r2.replaced, 2);
        // 套件导入：目录名即套件名
        let pack_src = base.join("my-pack");
        touch(&pack_src.join("x.webm"));
        let (name, r3) = ua.import_pack(&pack_src).unwrap();
        assert_eq!(name, "my-pack");
        assert_eq!(r3.imported, 1);
        assert!(base.join("user/pets/my-pack-animation/x.webm").exists());
        // 非法的套件名
        let bad = base.join("..evil");
        std::fs::create_dir_all(&bad).unwrap();
        assert!(ua.import_pack(&bad).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn 清单与删除_重扫() {
        let (mut ua, base) = setup("inv");
        let builtin = base.join("builtin");
        touch(&builtin.join("idle.webm"));
        touch(&builtin.join("wave.webm"));
        touch(&base.join("user/animations/wave.webm")); // 顶掉内置
        touch(&base.join("user/animations/打滚.webm"));
        touch(&base.join("user/pets/demo-animation/p1.webm"));
        ua.rescan("demo");
        assert_eq!(ua.user_anims(), &["p1", "wave", "打滚"]);
        let inv = ua.inventory("demo", &HashMap::new(), &["idle".into(), "wave".into()]);
        assert_eq!(inv.active_pack, "demo");
        assert_eq!(inv.packs.len(), 1);
        assert_eq!(inv.packs[0].name, "demo");
        assert_eq!(inv.packs[0].count, 1);
        let waves: Vec<_> = inv.items.iter().filter(|i| i.anim == "wave").collect();
        assert_eq!(waves.len(), 1);
        assert!(waves[0].r#override);
        // 删除散装
        assert!(ua.delete_loose_anim("打滚"));
        assert!(!ua.delete_loose_anim("打滚"));
        // 删除套件
        assert!(ua.delete_pack("demo"));
        assert!(!base.join("user/pets/demo-animation").exists());
        assert!(!ua.delete_pack("demo"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
