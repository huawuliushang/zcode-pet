//! 启动方式相关的零依赖文件读取（hook 与桌面启动器共用）。
//!
//! 两件事：
//!   1. 读用户配置 `<userData>/config.jsonc` 里的 `startup.withZcode`，决定 SessionStart
//!      是否自动拉起桌宠。hook 挡在工具调用前、按风险表保持零外部依赖（不引 serde_json），
//!      所以这里只做「去 JSONC 注释 + 定向扫顶层 startup 对象里的 withZcode 布尔值」，
//!      缺文件/解析失败/字段缺失一律回落默认 `true`（与内置默认一致，保持原有行为）。
//!   2. 维护 `launcher-target.txt`：当前版本桌宠 exe 的路径指针，桌面快捷方式指向稳定
//!      的 `zcode-pet-launcher.exe`，启动器靠这份指针找最新版本（ZCode 插件按版本缓存，
//!      路径会随升级变化）。hook 在 SessionStart、桌宠在启动时各自更新，内容没变不写盘。
//!
//! userData 路径与主程序 `app::user_data_dir` 同口径：`ZCODE_PET_USER_DATA` 覆盖 →
//! `%APPDATA%/zcode-pet` → 临时目录/zcode-pet。

use std::path::{Path, PathBuf};

/// 指针文件名：内容是一行 UTF-8 的 `zcode-pet.exe` 绝对路径。
pub const POINTER_FILE: &str = "launcher-target.txt";

/// 与主程序一致的 userData 目录。
pub fn user_data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("ZCODE_PET_USER_DATA")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("zcode-pet")
}

pub fn config_path(user_data: &Path) -> PathBuf {
    user_data.join("config.jsonc")
}

pub fn pointer_path(user_data: &Path) -> PathBuf {
    user_data.join(POINTER_FILE)
}

/// 读 `<userData>/config.jsonc` 的 `startup.withZcode`；任何异常都回落 `true`。
pub fn read_with_zcode(user_data: &Path) -> bool {
    let text = std::fs::read_to_string(config_path(user_data)).ok();
    with_zcode_enabled_from_text(text.as_deref())
}

/// 从配置原文解析 `startup.withZcode`（None / 解析失败 / 缺失 → true）。
pub fn with_zcode_enabled_from_text(src: Option<&str>) -> bool {
    let Some(src) = src else {
        return true;
    };
    let Ok(stripped) = strip_jsonc(src) else {
        return true;
    };
    find_bool_member(&stripped, "startup", "withZcode").unwrap_or(true)
}

/// 读指针文件里记录的桌宠 exe 路径（空文件/读失败 → None）。
pub fn read_pointer(user_data: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(pointer_path(user_data)).ok()?;
    let line = raw.trim();
    if line.is_empty() {
        return None;
    }
    Some(PathBuf::from(line))
}

/// 把当前桌宠 exe 路径写进指针文件；内容已经一致时跳过写盘。
/// 写失败静默返回 false（不影响 hook 与主程序主流程）。
pub fn write_pointer_if_changed(user_data: &Path, exe: &Path) -> bool {
    let path = pointer_path(user_data);
    let text = exe.to_string_lossy();
    if let Ok(existing) = std::fs::read_to_string(&path)
        && existing.trim() == text
    {
        return false;
    }
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        return false;
    }
    std::fs::write(&path, text.as_bytes()).is_ok()
}

// ---------- 零依赖 JSONC 定向解析 ----------

/// 删除字符串之外的 JSONC 注释（与 core::config::strip_jsonc 同语义，为保持 hook
/// 零依赖单独保留一份；两边都要认注释里的引号/斜杠，改一处记得对照另一处）。
fn strip_jsonc(src: &str) -> Result<String, ()> {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if ch == '\\' {
                if let Some(&next) = chars.peek() {
                    out.push(next);
                    chars.next();
                }
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if ch == '/' && chars.peek() == Some(&'/') {
            out.push(' ');
            while let Some(&next) = chars.peek() {
                if next == '\r' || next == '\n' {
                    break;
                }
                chars.next();
            }
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next(); // '*'
            let mut end = false;
            while let Some(c) = chars.next() {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    end = true;
                    break;
                }
            }
            if !end {
                return Err(());
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

/// 在已去注释的 JSON 里找顶层对象 `obj_key` 的子键 `member_key` 的布尔值。
/// 只关心这一条路径，其余值跳过；语法不对/找不到返回 None（调用方回落默认）。
fn find_bool_member(json: &str, obj_key: &str, member_key: &str) -> Option<bool> {
    let mut s = Scan {
        b: json.as_bytes(),
        i: 0,
    };
    if !s.eat(b'{') {
        return None;
    }
    let mut found: Option<Option<bool>> = None;
    loop {
        if s.eat(b'}') {
            break;
        }
        let key = s.string().ok()?;
        if !s.eat(b':') {
            return None;
        }
        if key == obj_key {
            found = Some(s.object_bool(member_key).ok()?);
        } else {
            s.skip_value().ok()?;
        }
        if s.eat(b',') {
            continue;
        }
        if s.eat(b'}') {
            break;
        }
        return None;
    }
    // 顶层对象之后只允许空白：截断/坏配置整体判失败，回落默认值
    s.skip_ws();
    if s.i != s.b.len() {
        return None;
    }
    found.flatten()
}

type ScanResult<T> = Result<T, ()>;

struct Scan<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Scan<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.skip_ws();
        if self.b.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// 读一个 JSON 字符串（返回解码后的内容；用于键名比较，足够处理转义）。
    fn string(&mut self) -> ScanResult<String> {
        self.skip_ws();
        if self.b.get(self.i) != Some(&b'"') {
            return Err(());
        }
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|_| ()),
                b'\\' => {
                    let next = *self.b.get(self.i).ok_or(())?;
                    self.i += 1;
                    match next {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'u' => {
                            if self.i + 4 > self.b.len() {
                                return Err(());
                            }
                            let hex = std::str::from_utf8(&self.b[self.i..self.i + 4]).map_err(|_| ())?;
                            let code = u32::from_str_radix(hex, 16).map_err(|_| ())?;
                            let ch = char::from_u32(code).ok_or(())?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            self.i += 4;
                        }
                        _ => return Err(()),
                    }
                }
                other => out.push(other),
            }
        }
        Err(())
    }

    /// 解析一个对象，找其中 key 的布尔值并消费整个对象；不是对象返回 Err，找不到 OK(None)。
    fn object_bool(&mut self, key: &str) -> ScanResult<Option<bool>> {
        self.skip_ws();
        if self.b.get(self.i) != Some(&b'{') {
            return Err(());
        }
        self.i += 1;
        let mut found = None;
        loop {
            if self.eat(b'}') {
                return Ok(found);
            }
            let k = self.string()?;
            if !self.eat(b':') {
                return Err(());
            }
            if k == key {
                match self.bool_literal() {
                    Some(v) => found = Some(v),
                    None => self.skip_value()?,
                }
            } else {
                self.skip_value()?;
            }
            if self.eat(b',') {
                continue;
            }
            if self.eat(b'}') {
                return Ok(found);
            }
            return Err(());
        }
    }

    fn bool_literal(&mut self) -> Option<bool> {
        self.skip_ws();
        let rest = &self.b[self.i..];
        if rest.starts_with(b"true") {
            self.i += 4;
            Some(true)
        } else if rest.starts_with(b"false") {
            self.i += 5;
            Some(false)
        } else {
            None
        }
    }

    fn skip_value(&mut self) -> ScanResult<()> {
        self.skip_ws();
        match self.b.get(self.i).copied().ok_or(())? {
            b'"' => {
                self.string()?;
                Ok(())
            }
            b'{' => {
                self.i += 1;
                loop {
                    if self.eat(b'}') {
                        return Ok(());
                    }
                    self.string()?;
                    if !self.eat(b':') {
                        return Err(());
                    }
                    self.skip_value()?;
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b'}') {
                        return Ok(());
                    }
                    return Err(());
                }
            }
            b'[' => {
                self.i += 1;
                loop {
                    if self.eat(b']') {
                        return Ok(());
                    }
                    self.skip_value()?;
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        return Ok(());
                    }
                    return Err(());
                }
            }
            _ => {
                // 数字 / true / false / null：吃到分隔符为止
                let start = self.i;
                while self.i < self.b.len() {
                    let c = self.b[self.i];
                    if c.is_ascii_whitespace() || matches!(c, b',' | b'}' | b']') {
                        break;
                    }
                    self.i += 1;
                }
                if self.i == start {
                    return Err(());
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认开启_缺文件或空配置回落_true() {
        assert!(with_zcode_enabled_from_text(None));
        assert!(with_zcode_enabled_from_text(Some("")));
        assert!(with_zcode_enabled_from_text(Some("{}")));
        assert!(with_zcode_enabled_from_text(Some(r#"{"startup": {}}"#)));
    }

    #[test]
    fn 读取_startup_with_zcode_布尔值() {
        assert!(with_zcode_enabled_from_text(Some(r#"{"startup":{"withZcode":true}}"#)));
        assert!(!with_zcode_enabled_from_text(Some(r#"{"startup":{"withZcode":false}}"#)));
        assert!(!with_zcode_enabled_from_text(Some(
            r#"{"pet":{"scale":100},"startup":{"withZcode":false},"fonts":{"pet":"builtin"}}"#
        )));
    }

    #[test]
    fn 容忍_jsonc_注释与字符串里的假键() {
        let src = r#"{
            // "startup": { "withZcode": false } 这是注释
            "zcodeExe": "C:\\path\\\"startup\"",
            "note": "withZcode\": false",
            /* 块注释 "withZcode": false */
            "startup": {
                "withZcode": false /* 关闭 */
            }
        }"#;
        assert!(!with_zcode_enabled_from_text(Some(src)));
    }

    #[test]
    fn 非法类型或坏配置回落_true() {
        assert!(with_zcode_enabled_from_text(Some(r#"{"startup":{"withZcode":"false"}}"#)));
        assert!(with_zcode_enabled_from_text(Some(r#"{"startup":{"withZcode":0}}"#)));
        assert!(with_zcode_enabled_from_text(Some(r#"{"startup": false}"#)));
        assert!(with_zcode_enabled_from_text(Some(r#"{"startup":{"withZcode":false}"#)));
        assert!(with_zcode_enabled_from_text(Some("not json")));
        assert!(with_zcode_enabled_from_text(Some(r#"{"other":{"startup":{"withZcode":false}}}"#)));
    }

    #[test]
    fn 指针读写与内容相同时不重写() {
        let dir = std::env::temp_dir().join(format!("zpet-startup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exe = Path::new(r"D:\fake\zcode-pet.exe");
        assert!(write_pointer_if_changed(&dir, exe));
        assert_eq!(read_pointer(&dir).as_deref(), Some(exe));
        assert!(!write_pointer_if_changed(&dir, exe), "内容未变不应重复写盘");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
