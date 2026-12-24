//! hook 载荷处理：从 stdin JSON **顶层**提取 `hook_event_name`，并拼出转发给桥的请求体。
//!
//! 为什么不引 serde_json：Phase 0 按风险表「零外部依赖也能跑」，而桥真正需要的只有
//! 两件事——
//!   1. 顶层 `hook_event_name` 的字符串值（与 notify.mjs 的 `payload?.hook_event_name`
//!      同语义：嵌套对象里的同名键、字符串值里出现的同名文本都不算）；
//!   2. payload 原样透传。notify.mjs 的 `JSON.stringify({ event, payload })` 在这里
//!      等价于字符串拼接 `{"event":<原文键值>,"payload":<stdin 原文>}`——桥自己做
//!      JSON.parse，透传的原文只要还是合法 JSON 就等价（ZCode 发出的载荷恒为合法 JSON）。
//!
//! 刻意不做的两个「完备性」：不解转义序列（事件名是 ZCode 生成的固定 ASCII 标识符，
//! 永远不含转义；转发时原样回嵌，桥解析后仍得到同一个值）；不校验整份 JSON
//! （提取失败即当作没有事件名，静默退出，与 notify.mjs 的 parse 失败同路）。

const KEY: &str = "hook_event_name";

/// 顶层必须是对象；返回 None 表示「没有事件名可推」。
/// 返回的是 JSON 字符串的**原文切片**（含转义时的原文），比较与回嵌都用它。
pub fn extract_event_name(raw: &str) -> Option<&str> {
    let b = raw.as_bytes();
    let mut i = 0;
    // 容错吃掉 UTF-8 BOM（3 字节）——某些宿主管线会在开头带 BOM。
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        i = 3;
    }
    i = skip_ws(b, i);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        match b.get(i)? {
            b'}' => return None, // 对象扫完没见到目标键
            b',' => {
                i += 1;
                continue;
            }
            b'"' => {}
            _ => return None, // 键必须是字符串
        }
        // 读 key（原文切片即可比较，目标键是纯 ASCII）
        let key_end = skip_string(b, i)?;
        let key = &raw[i + 1..key_end - 1];
        i = skip_ws(b, key_end);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(b, i + 1);
        if key == KEY {
            return if b.get(i) == Some(&b'"') {
                let end = skip_string(b, i)?;
                Some(&raw[i + 1..end - 1])
            } else {
                // 键存在但值不是字符串：与 notify.mjs 的 `typeof === 'string'` 同判为无
                None
            };
        }
        i = skip_value(b, i, 0)?;
    }
}

/// 拼 `/event` 请求体。event 用原文切片回嵌（提取自合法 JSON 字符串字面量内部，
/// 回嵌仍是合法字符串）；payload 透传 stdin 原文（调用方已 trim）。
pub fn build_body(event: &str, payload: &str) -> String {
    format!("{{\"event\":\"{event}\",\"payload\":{payload}}}")
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while matches!(b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        i += 1;
    }
    i
}

/// `i` 指向开引号，返回结束引号之后的位置。转义感知：反斜杠吃掉下一个字符
/// （`\uXXXX` 的 hex 是普通字符，无需特判）。
fn skip_string(b: &[u8], mut i: usize) -> Option<usize> {
    if b.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while let Some(&c) = b.get(i) {
        match c {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// 跳过任意一个 JSON 值（字符串 / 对象 / 数组 / 数字 / 字面量），返回值之后的位置。
/// 括号配平对**本值的起始括号类型**计数即可；字符串感知保证 `"}"` 这类文本不误判。
/// `depth` 防深嵌套栈溢出（ZCode 载荷很浅，64 层远够）。
fn skip_value(b: &[u8], i: usize, depth: u32) -> Option<usize> {
    if depth > 64 {
        return None;
    }
    match *b.get(i)? {
        b'"' => skip_string(b, i),
        open @ (b'{' | b'[') => {
            let close = if open == b'{' { b'}' } else { b']' };
            let mut level = 1u32;
            let mut j = i + 1;
            while level > 0 {
                j = match b.get(j)? {
                    b'"' => skip_string(b, j)?,
                    &c if c == open => {
                        level += 1;
                        j + 1
                    }
                    &c if c == close => {
                        level -= 1;
                        j + 1
                    }
                    _ => j + 1,
                };
            }
            Some(j)
        }
        _ => {
            // 数字 / true / false / null：吃到分隔符为止
            let mut j = i;
            while let Some(&c) = b.get(j) {
                if matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r') {
                    break;
                }
                j += 1;
            }
            if j == i {
                return None;
            }
            Some(j)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 顶层扁平对象() {
        assert_eq!(
            extract_event_name(r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#),
            Some("PreToolUse")
        );
    }

    #[test]
    fn 键在末尾与换行空白() {
        assert_eq!(
            extract_event_name("{\n  \"session_id\": \"abc\",\n  \"hook_event_name\" : \"Stop\"\n}\n"),
            Some("Stop")
        );
    }

    #[test]
    fn 嵌套同名键不遮蔽顶层() {
        let raw = r#"{"tool_input":{"hook_event_name":"PreToolUse"},"hook_event_name":"Stop"}"#;
        assert_eq!(extract_event_name(raw), Some("Stop"));
        // 只有嵌套份：等价没有
        let raw2 = r#"{"tool_input":{"hook_event_name":"PreToolUse"}}"#;
        assert_eq!(extract_event_name(raw2), None);
    }

    #[test]
    fn 字符串值里的同名文本不算() {
        let raw = r#"{"note":"\"hook_event_name\":\"Stop\"","x":1}"#;
        assert_eq!(extract_event_name(raw), None);
    }

    #[test]
    fn 字符串里的括号与转义不干扰配平() {
        let raw = r#"{"a":"}","cmd":"echo \"}]}\"","hook_event_name":"SessionStart"}"#;
        assert_eq!(extract_event_name(raw), Some("SessionStart"));
        // 转义引号紧邻目标键
        let raw2 = r#"{"a":"x\"y","hook_event_name":"Stop"}"#;
        assert_eq!(extract_event_name(raw2), Some("Stop"));
    }

    #[test]
    fn 非字符串值等价没有() {
        assert_eq!(extract_event_name(r#"{"hook_event_name":null}"#), None);
        assert_eq!(extract_event_name(r#"{"hook_event_name":42}"#), None);
        assert_eq!(extract_event_name(r#"{"hook_event_name":{"a":1}}"#), None);
    }

    #[test]
    fn 非对象顶层与截断输入() {
        assert_eq!(extract_event_name(r#""hook_event_name":"Stop""#), None);
        assert_eq!(extract_event_name("[]"), None);
        assert_eq!(extract_event_name(""), None);
        assert_eq!(extract_event_name("  \n\t"), None);
        assert_eq!(extract_event_name(r#"{"hook_event_name""#), None);
        assert_eq!(extract_event_name(r#"{"hook_event_name":"Trunc"#), None);
        assert_eq!(extract_event_name("{,"), None);
    }

    #[test]
    fn 数组与字面量值跳过() {
        let raw = r#"{"tags":[1,2,{"deep":"}"}],"ok":true,"off":false,"n":null,"hook_event_name":"UserPromptSubmit"}"#;
        assert_eq!(extract_event_name(raw), Some("UserPromptSubmit"));
    }

    #[test]
    fn bom_前缀被吃掉() {
        let raw = "\u{FEFF}{\"hook_event_name\":\"Stop\"}";
        assert_eq!(extract_event_name(raw), Some("Stop"));
    }

    #[test]
    fn 请求体透传原文() {
        let body = build_body(
            "PreToolUse",
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}"#,
        );
        assert_eq!(
            body,
            r#"{"event":"PreToolUse","payload":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}}"#
        );
    }

    #[test]
    fn 请求体对去转义值仍合法() {
        // 事件名原文含转义时（现实中不会发生）回嵌仍是合法 JSON 字符串
        let body = build_body(r#"S\u0054art"#, "{}");
        assert_eq!(body, r#"{"event":"S\u0054art","payload":{}}"#);
    }
}
