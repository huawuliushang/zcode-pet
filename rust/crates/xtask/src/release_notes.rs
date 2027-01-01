//! `cargo xtask release-notes <tag> [--out <文件>]`：从仓库根 CHANGELOG.md 里截出该版本
//! 的更新日志，CI 打 v* tag 时拿去当 GitHub Release 说明；本地也能跑，发版前预览
//! Release 页面会长什么样。
//!
//! 为什么不用 git log 直出：提交标题是写给看仓库的人的（「release: bump …」「…
//! [skip ci]」「docs: …」），放到 Release 页面全是噪音。更新日志是写给装插件的人看的，
//! 分「新增」「修复」两类、随仓库提交——发版前在 diff 里就能过目，CI 只负责截取。
//!
//! CHANGELOG.md 约定：`## <tag>` 起一个版本分区（标题词以空白分隔，后面可跟日期），
//! 到下一个 `## ` 为止；分区内只允许 `### 新增` / `### 修复` 两种子标题——verify 里对
//! 全文 lint（[`lint_file`]），写别的标题直接红。

use std::path::Path;

use crate::util;

pub fn run(args: &[String]) -> i32 {
    let mut tag: Option<&str> = None;
    let mut out: Option<&Path> = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--out" => match rest.next() {
                Some(path) => out = Some(Path::new(path)),
                None => {
                    eprintln!("release-notes：--out 后面要跟文件路径");
                    return 2;
                }
            },
            other if tag.is_none() => tag = Some(other),
            other => {
                eprintln!("release-notes：多余的参数 {other}");
                return 2;
            }
        }
    }
    let Some(tag) = tag else {
        eprintln!("用法：cargo xtask release-notes <tag> [--out <文件>]");
        return 2;
    };

    let path = util::root().join("CHANGELOG.md");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("release-notes：读不了 {}：{err}", path.display());
            return 1;
        }
    };
    if let Err(problem) = lint(&text) {
        eprintln!("release-notes：CHANGELOG.md 不合规范：{problem}");
        return 1;
    }
    let Some(section) = section(&text, tag) else {
        eprintln!(
            "release-notes：CHANGELOG.md 里没有「## {tag}」分区——先把这一版的更新日志写进去再打 tag"
        );
        return 1;
    };
    match out {
        Some(path) => match std::fs::write(path, &section) {
            // UTF-8 不带 BOM：gh release --notes-file 原样上页面，带 BOM 标题前会多一个不可见字符
            Ok(()) => {
                println!("[release-notes] 「{tag}」的更新日志 → {}", path.display());
                0
            }
            Err(err) => {
                eprintln!("release-notes：写不了 {}：{err}", path.display());
                1
            }
        },
        None => {
            println!("{section}");
            0
        }
    }
}

/// verify 链的一步：CHANGELOG.md 必须存在且全文只含「### 新增」/「### 修复」子标题。
pub fn lint_file() -> i32 {
    let path = util::root().join("CHANGELOG.md");
    match std::fs::read_to_string(&path) {
        Ok(text) => match lint(&text) {
            Ok(()) => 0,
            Err(problem) => {
                eprintln!("[verify] CHANGELOG.md 不合规范：{problem}");
                1
            }
        },
        Err(err) => {
            eprintln!("[verify] 读不了 {}：{err}", path.display());
            1
        }
    }
}

/// 截出 `## <tag>` 分区正文：标题行之后到下一个二级标题之前，首尾空白裁掉。
/// 找不到该版本、或分区里一个字都没有 → None（发版前得先写）。
fn section(changelog: &str, tag: &str) -> Option<String> {
    let lines: Vec<&str> = changelog.lines().collect();
    let start = lines.iter().position(|line| heading2(line) == Some(tag))? + 1;
    let end = lines[start..]
        .iter()
        .position(|line| heading2(line).is_some())
        .map_or(lines.len(), |offset| start + offset);
    let body = lines[start..end].join("\n");
    let body = body.trim();
    (!body.is_empty()).then(|| body.to_owned())
}

/// 全文规范：三级标题只允许「新增」「修复」，且必须写在某个 `## <版本>` 分区里。
/// 返回第一处问题的描述。
fn lint(changelog: &str) -> Result<(), String> {
    let mut version: Option<&str> = None;
    for line in changelog.lines() {
        if let Some(tag) = heading2(line) {
            version = Some(tag);
        } else if let Some(title) = line.strip_prefix("### ").map(str::trim) {
            if title.is_empty() {
                continue;
            }
            if title != "新增" && title != "修复" {
                return Err(match version {
                    Some(tag) => {
                        format!("「## {tag}」里出现了「### {title}」——只允许「### 新增」和「### 修复」")
                    }
                    None => format!(
                        "版本分区外出现了「### {title}」——子标题只允许「### 新增」和「### 修复」，且要写在某个 ## <版本> 分区里"
                    ),
                });
            }
        }
    }
    Ok(())
}

/// 二级标题的标题词：`## v0.3.8` → Some("v0.3.8")；`## v0.3.8 2027-01-01` 同样只取第一个词。
/// `### …` 不以 `## ` 开头，天然不算二级标题。
fn heading2(line: &str) -> Option<&str> {
    line.strip_prefix("## ")?.split_whitespace().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# 更新日志\n\n说明文字。\n\n## v0.3.9\n\n### 新增\n\n- 甲\n\n### 修复\n\n- 乙\n\
         \n## v0.3.8\n\n### 新增\n\n- 丙\n\n## v0.3.7\n\n### 修复\n\n- 丁\n";

    #[test]
    fn 截取中间版本_到下一个二级标题为止_不含说明文字() {
        assert_eq!(section(SAMPLE, "v0.3.8").as_deref(), Some("### 新增\n\n- 丙"));
    }

    #[test]
    fn 截取最新与最旧版本_首尾边界都对() {
        assert_eq!(
            section(SAMPLE, "v0.3.9").as_deref(),
            Some("### 新增\n\n- 甲\n\n### 修复\n\n- 乙")
        );
        assert_eq!(section(SAMPLE, "v0.3.7").as_deref(), Some("### 修复\n\n- 丁"));
    }

    #[test]
    fn 标题带日期后缀也能匹配_不存在或空的分区返回_none() {
        let text = "## v1.0.0 2027-01-01\n\n### 新增\n\n- x\n\n## v0.9.0\n\n（还没写）\n";
        assert_eq!(section(text, "v1.0.0").as_deref(), Some("### 新增\n\n- x"));
        assert_eq!(section(text, "v0.9.0").as_deref(), Some("（还没写）"));
        assert_eq!(section(SAMPLE, "v0.3.6"), None);
        assert_eq!(section("## v1.0.0\n\n## v0.9.0\n", "v1.0.0"), None);
    }

    #[test]
    fn 三级标题只认新增与修复() {
        assert_eq!(lint(SAMPLE), Ok(()));
        let bad = "## v0.3.9\n\n### 变更\n\n- x\n";
        assert!(lint(bad).unwrap_err().contains("「## v0.3.9」里出现了「### 变更」"));
        let outside = "### 说明\n\n## v0.3.9\n";
        assert!(lint(outside).unwrap_err().contains("版本分区外"));
    }

    #[test]
    fn 仓库里的_更新日志_全文合规范() {
        let text = std::fs::read_to_string(util::root().join("CHANGELOG.md")).unwrap();
        lint(&text).unwrap();
    }
}
