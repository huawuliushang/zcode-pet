//! 字体槽位（2026-12-25）：宠物窗与设置页字体分开设置。
//!
//! 为什么这么分：宠物窗（气泡/速度角标/右键菜单）与设置窗共用同一个 egui Context，但
//! `FontDefinitions` 支持自定义 `FontFamily::Name`——宠物走 "pet" 家族，设置窗继续用默认
//! `Proportional`/`Monospace`，两套各自一条回退链（选中字体 → 内置软糖体 → egui 默认西文
//! → 图标/emoji），互不影响。
//!
//! 取值：`builtin` / `system-default` / `system:<显示名>`（语法校验在 core::config）。
//! 系统字体文件用 Win32 `CreateFileMappingW` + `MapViewOfFile` 只读映射后经
//! `FontData::from_blob` 交给 egui：页是文件映射共享页，不进私有提交（默认内置软糖体静态
//! 嵌 exe 只读段同样≈0 私有内存）；只有选中系统字体那套才映射对应文件。找不到字体/映射
//! 失败/缺字一律回落内置软糖体，不会把中文变方块。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use zcode_pet_core::config::FontsConfig;

pub const BUILTIN: &str = "builtin";
pub const SYSTEM_DEFAULT: &str = "system-default";
pub const SYSTEM_PREFIX: &str = "system:";
pub const PET_FAMILY: &str = "pet";
const BUILTIN_KEY: &str = "ruantang";

const RUANTANG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../assets/上首软糖体.ttf"
));

/// 系统字体条目（注册表枚举结果；TTC 统一用 face_index=0）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemFont {
    pub name: String,
    pub path: PathBuf,
    pub face_index: u32,
}

/// 字体选择值解析（非法值按内置处理，与 core 校验兜底一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontChoice {
    Builtin,
    SystemDefault,
    SystemName(String),
}

pub fn parse_choice(choice: &str) -> FontChoice {
    let s = choice.trim();
    if s == SYSTEM_DEFAULT {
        FontChoice::SystemDefault
    } else if let Some(name) = s.strip_prefix(SYSTEM_PREFIX) {
        let name = name.trim();
        if name.is_empty() {
            FontChoice::Builtin
        } else {
            FontChoice::SystemName(name.to_string())
        }
    } else {
        FontChoice::Builtin
    }
}

/// 设置页下拉/提示用的展示文案。
pub fn choice_label(choice: &str) -> String {
    match parse_choice(choice) {
        FontChoice::Builtin => "内置上首软糖体".into(),
        FontChoice::SystemDefault => "系统默认（Windows 界面字体）".into(),
        FontChoice::SystemName(name) => name,
    }
}

pub fn is_builtin(choice: &str) -> bool {
    matches!(parse_choice(choice), FontChoice::Builtin)
}

/// 宠物窗文字用家族（气泡/速度角标/右键菜单）。设置窗继续用 egui 默认 `Proportional`。
pub fn pet_font_family() -> egui::FontFamily {
    egui::FontFamily::Name(PET_FAMILY.into())
}

pub fn pet_font_id(size: f32) -> egui::FontId {
    egui::FontId::new(size, pet_font_family())
}

/// 把 Ui 子树里所有文字样式（按钮/标签/文本框）切到宠物字体（右键菜单用）。
pub fn apply_pet_family_to_ui(ui: &mut egui::Ui) {
    let family = pet_font_family();
    for font_id in ui.style_mut().text_styles.values_mut() {
        font_id.family = family.clone();
    }
}

/// 选中的 `system:<名>` 是否不在当前已装字体列表中（设置页提示用）。
pub fn missing_font_name(choice: &str, installed: &[SystemFont]) -> Option<String> {
    let FontChoice::SystemName(name) = parse_choice(choice) else {
        return None;
    };
    if installed.iter().any(|f| f.name.eq_ignore_ascii_case(&name)) {
        None
    } else {
        Some(name)
    }
}

/// 按配置重建字体表并应用到 egui Context（启动/保存/恢复默认/重载配置时调用）。
pub fn apply_fonts(ctx: &egui::Context, cfg: &FontsConfig) {
    let need_system = !is_builtin(&cfg.pet) || !is_builtin(&cfg.settings);
    let installed = if need_system { list_system_fonts() } else { Vec::new() };
    let mut defs = egui::FontDefinitions::default();
    defs.font_data.insert(
        BUILTIN_KEY.to_string(),
        Arc::new(egui::FontData::from_static(RUANTANG)),
    );
    let mut cache: HashMap<(PathBuf, u32), String> = HashMap::new();
    let mut log_warn = |msg: &str| {
        eprintln!("[zcode-pet] {msg}");
        crate::services::log::warn(msg);
    };
    let pet_keys = family_keys(&cfg.pet, &installed, &mut defs, &mut cache, &mut log_warn);
    let settings_keys = family_keys(&cfg.settings, &installed, &mut defs, &mut cache, &mut log_warn);

    let available: std::collections::BTreeSet<String> = defs.font_data.keys().cloned().collect();
    let fallback_icons = ["egui-icons", "NotoEmoji-Regular", "emoji-icon-font"];
    let build = |primary: &[String], defaults: &[&str]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |key: &str| {
            if available.contains(key) && !out.iter().any(|k| k == key) {
                out.push(key.to_string());
            }
        };
        for key in primary {
            push(key);
        }
        for key in defaults {
            push(key);
        }
        for key in fallback_icons {
            push(key);
        }
        out
    };
    let proportional = build(&settings_keys, &["Ubuntu-Light"]);
    let monospace = build(&settings_keys, &["Hack", "Ubuntu-Light"]);
    let pet_family = build(&pet_keys, &["Ubuntu-Light"]);
    defs.families.insert(egui::FontFamily::Proportional, proportional);
    defs.families.insert(egui::FontFamily::Monospace, monospace);
    defs.families.insert(pet_font_family(), pet_family);
    ctx.set_fonts(defs);
}

/// 解析一个槽位的字体键列表（不含 egui 默认西文/图标尾；内置软糖体永远追加作兜底）。
fn family_keys(
    choice: &str,
    installed: &[SystemFont],
    defs: &mut egui::FontDefinitions,
    cache: &mut HashMap<(PathBuf, u32), String>,
    warn: &mut impl FnMut(&str),
) -> Vec<String> {
    let mut keys = Vec::new();
    match parse_choice(choice) {
        FontChoice::Builtin => {}
        FontChoice::SystemDefault => {
            let mut used: Vec<PathBuf> = Vec::new();
            let face = system_default_face_name();
            if let Some(entry) = face.as_deref().and_then(|f| find_system_default(installed, f))
                && let Some(key) = add_system_font(entry, defs, cache)
            {
                keys.push(key);
                used.push(entry.path.clone());
            }
            // 中文兜底：系统默认西文字体（Segoe UI 等）不含 CJK，补系统微软雅黑（仍是系统字体；
            // 缺失再落下面的内置软糖体）。
            if let Some(yahei) = installed.iter().find(|f| is_yahei_file(f))
                && !used.contains(&yahei.path)
                && let Some(key) = add_system_font(yahei, defs, cache)
            {
                keys.push(key);
            }
            if keys.is_empty() {
                warn("系统默认字体不可用，已回落内置上首软糖体");
            }
        }
        FontChoice::SystemName(name) => {
            let found = installed
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(&name))
                .or_else(|| installed.iter().find(|f| f.name.eq_ignore_ascii_case(name.trim())));
            match found {
                Some(entry) => match add_system_font(entry, defs, cache) {
                    Some(key) => keys.push(key),
                    None => warn(&format!("系统字体「{name}」加载失败，已回落内置上首软糖体")),
                },
                None => warn(&format!("系统字体「{name}」不存在，已回落内置上首软糖体")),
            }
        }
    }
    if !keys.iter().any(|k| k == BUILTIN_KEY) {
        keys.push(BUILTIN_KEY.to_string());
    }
    keys
}

fn add_system_font(
    entry: &SystemFont,
    defs: &mut egui::FontDefinitions,
    cache: &mut HashMap<(PathBuf, u32), String>,
) -> Option<String> {
    let cache_key = (entry.path.clone(), entry.face_index);
    if let Some(key) = cache.get(&cache_key) {
        return Some(key.clone());
    }
    let data = load_system_font(entry)?;
    let key = format!("sys:{}#{}", entry.path.display(), entry.face_index);
    defs.font_data.insert(key.clone(), Arc::new(data));
    cache.insert(cache_key, key.clone());
    Some(key)
}

/// 加载系统字体为 egui FontData（文件走 mmap 映射；非 Windows 退回 fs::read）。
fn load_system_font(entry: &SystemFont) -> Option<egui::FontData> {
    let blob = map_font_file(&entry.path)?;
    let bytes: &[u8] = AsRef::<[u8]>::as_ref(&*blob);
    if !looks_like_font(bytes) {
        return None;
    }
    Some(egui::FontData::from_blob(blob, entry.face_index))
}

/// SFNT / TrueType Collection 魔数校验（解析失败的字体会在 egui 里静默变豆腐块，提前拦下回落）。
fn looks_like_font(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    matches!(&bytes[..4], [0, 1, 0, 0] | b"OTTO" | b"true" | b"typ1" | b"ttcf")
}

fn clean_font_name(raw: &str) -> String {
    let s = raw.trim();
    let s = if s.ends_with(')') {
        match s.rfind('(') {
            Some(i) => s[..i].trim_end(),
            None => s,
        }
    } else {
        s
    };
    s.to_string()
}

fn is_yahei_file(f: &SystemFont) -> bool {
    f.path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("msyh.ttc"))
}

fn find_system_default<'a>(installed: &'a [SystemFont], face: &str) -> Option<&'a SystemFont> {
    let face = face.trim();
    if face.is_empty() {
        return None;
    }
    let face_l = face.to_lowercase();
    installed
        .iter()
        .find(|f| {
            f.name
                .split(['&', ','])
                .any(|part| part.trim().eq_ignore_ascii_case(face))
        })
        .or_else(|| {
            installed.iter().find(|f| {
                let n = f.name.to_lowercase();
                n.starts_with(&face_l) || face_l.starts_with(&n)
            })
        })
}

// ---------- 系统字体枚举（Windows 注册表） ----------

/// 枚举系统已装字体（HKLM 机器级 + HKCU 用户级；显示名去 "(TrueType)" 后缀）。
pub fn list_system_fonts() -> Vec<SystemFont> {
    #[cfg(windows)]
    {
        win::list_system_fonts()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(not(windows))]
fn system_default_face_name() -> Option<String> {
    None
}

#[cfg(not(windows))]
fn map_font_file(path: &Path) -> Option<Arc<dyn AsRef<[u8]> + Send + Sync>> {
    let bytes = std::fs::read(path).ok()?;
    Some(Arc::new(bytes))
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY,
        UnmapViewOfFile,
    };
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey,
        RegEnumValueW, RegOpenKeyExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SystemParametersInfoW,
    };

    /// 只读 mmap 字体文件（共享文件页，不进私有提交）；Drop 时解除映射。
    pub struct MmapBlob {
        _file: std::fs::File,
        mapping: HANDLE,
        view: *mut c_void,
        len: usize,
    }

    // SAFETY: 只读共享映射，视图在 MmapBlob 存活期间有效；Drop 在最后一个 Arc 释放时解映射。
    unsafe impl Send for MmapBlob {}
    unsafe impl Sync for MmapBlob {}

    impl MmapBlob {
        pub fn open(path: &Path) -> Option<Self> {
            let file = std::fs::File::open(path).ok()?;
            let len = file.metadata().ok()?.len();
            if len == 0 || len > usize::MAX as u64 {
                return None;
            }
            let hfile = HANDLE(file.as_raw_handle());
            let mapping =
                unsafe { CreateFileMappingW(hfile, None, PAGE_READONLY, 0, 0, PCWSTR::null()) }.ok()?;
            let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
            if view.Value.is_null() {
                unsafe {
                    let _ = CloseHandle(mapping);
                }
                return None;
            }
            Some(Self {
                _file: file,
                mapping,
                view: view.Value,
                len: len as usize,
            })
        }
    }

    impl AsRef<[u8]> for MmapBlob {
        fn as_ref(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.view.cast::<u8>(), self.len) }
        }
    }

    impl Drop for MmapBlob {
        fn drop(&mut self) {
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view });
                let _ = CloseHandle(self.mapping);
            }
        }
    }

    pub fn map_font_file(path: &Path) -> Option<Arc<dyn AsRef<[u8]> + Send + Sync>> {
        let blob = MmapBlob::open(path)?;
        Some(Arc::new(blob))
    }

    pub fn system_default_face_name() -> Option<String> {
        let mut ncm = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        unsafe {
            SystemParametersInfoW(
                SPI_GETNONCLIENTMETRICS,
                ncm.cbSize,
                Some(&mut ncm as *mut _ as *mut c_void),
                Default::default(),
            )
            .ok()?;
        }
        let face: String = ncm
            .lfMessageFont
            .lfFaceName
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| char::from_u32(c as u32).unwrap_or('\0'))
            .collect();
        let face = face.trim().to_string();
        (!face.is_empty()).then_some(face)
    }

    fn registry_fonts(root: HKEY, sys_dir: &Path, user_dir: Option<&Path>) -> Vec<(String, String)> {
        const SUBKEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
        let wide: Vec<u16> = SUBKEY.encode_utf16().chain(std::iter::once(0)).collect();
        let mut key = HKEY::default();
        let err = unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut key) };
        if err != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut name = [0u16; 512];
            let mut name_len = name.len() as u32;
            let mut data = [0u8; 4096];
            let mut data_len = data.len() as u32;
            let mut ty = 0u32;
            let err = unsafe {
                RegEnumValueW(
                    key,
                    idx,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut ty),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if err != ERROR_SUCCESS {
                break;
            }
            idx += 1;
            if ty != REG_SZ.0 && ty != REG_EXPAND_SZ.0 {
                continue;
            }
            let raw_name = String::from_utf16_lossy(&name[..name_len as usize]);
            let u16s: Vec<u16> = data[..data_len as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let raw_value = String::from_utf16_lossy(&u16s);
            let raw_value = raw_value.trim_end_matches('\0').trim();
            if raw_value.is_empty() {
                continue;
            }
            let resolved = resolve_font_path(raw_value, sys_dir, user_dir);
            if let Some(path) = resolved {
                out.push((clean_font_name(&raw_name), path.to_string_lossy().into_owned()));
            }
        }
        unsafe {
            let _ = RegCloseKey(key);
        }
        out
    }

    fn resolve_font_path(raw: &str, sys_dir: &Path, user_dir: Option<&Path>) -> Option<PathBuf> {
        let raw = expand_env(raw);
        let p = PathBuf::from(&raw);
        if p.is_absolute() && p.is_file() {
            return Some(p);
        }
        if let Some(ud) = user_dir {
            let candidate = ud.join(&raw);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let candidate = sys_dir.join(&raw);
        if candidate.is_file() {
            return Some(candidate);
        }
        None
    }

    /// 仅展开 `%VAR%`（用户字体注册表偶见完整路径形式）。
    fn expand_env(raw: &str) -> String {
        let mut out = String::new();
        let mut rest = raw;
        while let Some(i) = rest.find('%') {
            out.push_str(&rest[..i]);
            let after = &rest[i + 1..];
            let Some(j) = after.find('%') else {
                out.push_str(&rest[i..]);
                rest = "";
                break;
            };
            let var = &after[..j];
            match std::env::var(var) {
                Ok(v) => out.push_str(&v),
                Err(_) => out.push_str(&rest[i..i + 1 + j + 1]),
            }
            rest = &after[j + 1..];
        }
        out.push_str(rest);
        out
    }

    pub fn list_system_fonts() -> Vec<SystemFont> {
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let sys_dir = windir.join("Fonts");
        let user_dir = std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Fonts"));
        let mut map: std::collections::BTreeMap<String, SystemFont> = std::collections::BTreeMap::new();
        for (root, user) in [(HKEY_LOCAL_MACHINE, false), (HKEY_CURRENT_USER, true)] {
            for (name, path_str) in registry_fonts(root, &sys_dir, if user { user_dir.as_deref() } else { None }) {
                if name.is_empty() {
                    continue;
                }
                let path = PathBuf::from(path_str);
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc") {
                    continue;
                }
                map.entry(name.clone()).or_insert(SystemFont {
                    name,
                    path,
                    face_index: 0,
                });
            }
        }
        map.into_values().collect()
    }
}

#[cfg(windows)]
use win::map_font_file;
#[cfg(windows)]
use win::system_default_face_name;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str, path: &str) -> SystemFont {
        SystemFont {
            name: name.into(),
            path: PathBuf::from(path),
            face_index: 0,
        }
    }

    #[test]
    fn 字体取值解析与展示文案() {
        assert_eq!(parse_choice("builtin"), FontChoice::Builtin);
        assert_eq!(parse_choice("system-default"), FontChoice::SystemDefault);
        assert_eq!(
            parse_choice("system:Microsoft YaHei & Microsoft YaHei UI"),
            FontChoice::SystemName("Microsoft YaHei & Microsoft YaHei UI".into())
        );
        assert_eq!(parse_choice("system:"), FontChoice::Builtin);
        assert_eq!(parse_choice("garbage"), FontChoice::Builtin);
        assert_eq!(choice_label("builtin"), "内置上首软糖体");
        assert_eq!(choice_label("system:Arial"), "Arial");
    }

    #[test]
    fn 注册表显示名去后缀() {
        assert_eq!(clean_font_name("Arial (TrueType)"), "Arial");
        assert_eq!(
            clean_font_name("Microsoft YaHei & Microsoft YaHei UI (TrueType)"),
            "Microsoft YaHei & Microsoft YaHei UI"
        );
        assert_eq!(clean_font_name("Some Font (OpenType) "), "Some Font");
    }

    #[test]
    fn 系统默认字体按别名匹配() {
        let installed = vec![
            sample("Arial", r"C:\Windows\Fonts\arial.ttf"),
            sample(
                "Microsoft YaHei & Microsoft YaHei UI",
                r"C:\Windows\Fonts\msyh.ttc",
            ),
        ];
        assert_eq!(
            find_system_default(&installed, "Microsoft YaHei UI").map(|f| f.name.as_str()),
            Some("Microsoft YaHei & Microsoft YaHei UI")
        );
        assert_eq!(
            find_system_default(&installed, "Segoe UI").map(|f| f.name.as_str()),
            None
        );
    }

    #[test]
    fn 缺字体提示_只在_system_名不在列表时() {
        let installed = vec![sample("Arial", r"C:\Windows\Fonts\arial.ttf")];
        assert_eq!(missing_font_name("builtin", &installed), None);
        assert_eq!(missing_font_name("system-default", &installed), None);
        assert_eq!(missing_font_name("system:arial", &installed), None);
        assert_eq!(
            missing_font_name("system:No Such Font", &installed),
            Some("No Such Font".into())
        );
    }

    #[test]
    fn 字体文件魔数校验() {
        assert!(looks_like_font(b"\x00\x01\x00\x00xxxxxxxx"));
        assert!(looks_like_font(b"OTTOxxxxxxxx"));
        assert!(looks_like_font(b"ttcfxxxxxxxx"));
        assert!(!looks_like_font(b"not a font file"));
        assert!(!looks_like_font(b"abc"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_枚举系统字体与默认界面字体可用() {
        let fonts = list_system_fonts();
        assert!(!fonts.is_empty(), "Windows 至少应枚举到系统字体");
        assert!(fonts.iter().all(|f| f.path.is_file()), "枚举结果必须是存在的文件");
        let face = system_default_face_name().expect("SPI_GETNONCLIENTMETRICS 应返回消息字体名");
        assert!(!face.trim().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn mmap_加载仓库内置软糖体_字节一致且能构造_fontdata() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("上首软糖体.ttf");
        let expected = std::fs::read(&path).expect("读软糖体失败");
        let entry = SystemFont {
            name: "ruantang".into(),
            path: path.clone(),
            face_index: 0,
        };
        let data = load_system_font(&entry).expect("mmap 加载应成功");
        assert_eq!(data.bytes().len(), expected.len());
        assert_eq!(data.bytes(), expected.as_slice());
        // 映射共享页，不再持有一份等长额外堆拷贝（此处只验证释放路径不崩）
        drop(data);
    }
}
