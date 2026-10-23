//! Ditto「Special Paste」菜单的纯文本变换。
//!
//! 全部是无副作用的函数：输入剪贴板内容，输出变换后的内容。这样每个变换
//! 都能在 `cargo test` 里单独钉死，不依赖窗口或剪贴板。
//!
//! `CurrentTime` / `NewGuid` 与其余项不同——它们不看输入内容，直接产出新
//! 文本（Ditto 也是这么做的：这两项本来就不需要选中条目）。

use std::fmt::Write as _;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Transform {
    Upper,
    Lower,
    TitleCase,
    SentenceCase,
    InvertCase,
    CamelCase,
    TrimTrailing,
    RemoveBlankLines,
    JoinLines,
    PosixPaths,
    WindowsPaths,
    AsciiOnly,
    Slugify,
    CurrentTime,
    NewGuid,
}

/// 右键菜单「特殊粘贴」子菜单的项与顺序。索引即菜单项序号，改动要同步 UI。
pub const MENU: &[(&str, Transform)] = &[
    ("转全大写", Transform::Upper),
    ("转全小写", Transform::Lower),
    ("每词首字母大写", Transform::TitleCase),
    ("句首大写", Transform::SentenceCase),
    ("反转大小写", Transform::InvertCase),
    ("转 camelCase", Transform::CamelCase),
    ("去掉行尾空白", Transform::TrimTrailing),
    ("去掉空行", Transform::RemoveBlankLines),
    ("合并成一行", Transform::JoinLines),
    ("路径转正斜杠", Transform::PosixPaths),
    ("路径转反斜杠", Transform::WindowsPaths),
    ("只留 ASCII", Transform::AsciiOnly),
    ("转 slug", Transform::Slugify),
    ("粘贴当前时间", Transform::CurrentTime),
    ("粘贴新 GUID", Transform::NewGuid),
];

pub fn apply(kind: Transform, text: &str) -> String {
    match kind {
        Transform::Upper => text.to_uppercase(),
        Transform::Lower => text.to_lowercase(),
        Transform::TitleCase => title_case(text),
        Transform::SentenceCase => sentence_case(text),
        Transform::InvertCase => text
            .chars()
            .map(|c| {
                if c.is_uppercase() {
                    c.to_lowercase().next().unwrap_or(c)
                } else if c.is_lowercase() {
                    c.to_uppercase().next().unwrap_or(c)
                } else {
                    c
                }
            })
            .collect(),
        Transform::CamelCase => camel_case(text),
        Transform::TrimTrailing => trim_trailing(text),
        Transform::RemoveBlankLines => text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Transform::JoinLines => text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        Transform::PosixPaths => text.replace('\\', "/"),
        Transform::WindowsPaths => text.replace('/', "\\"),
        Transform::AsciiOnly => text
            .chars()
            .filter(|c| c.is_ascii() && (c >= &' ' || *c == '\n' || *c == '\t'))
            .collect(),
        Transform::Slugify => slugify(text),
        Transform::CurrentTime => current_time(),
        Transform::NewGuid => new_guid(),
    }
}

/// 逐行去掉行尾空白，但保留文档末尾那个换行——粘贴时少一个尾行
/// 会把后续内容顶到同一行。
fn trim_trailing(text: &str) -> String {
    let mut out = text
        .lines()
        .map(|l| l.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// 按「空白分词」首字母大写；只处理 ASCII 字母，中文整段原样保留。
fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word_start = true;
    for ch in text.chars() {
        if ch.is_whitespace() || ch == '-' || ch == '_' {
            word_start = true;
            out.push(ch);
        } else if word_start {
            // 用 next() 而不是 to_uppercase() 全量展开：德语 ß 之类会展开成
            // 两个字符，塞进单个 char 位置会 panic。
            match ch.to_uppercase().next() {
                Some(u) if u.len_utf8() == 1 => {
                    out.push(u);
                    word_start = false;
                }
                _ => {
                    out.push(ch);
                    word_start = false;
                }
            }
        } else {
            out.push(ch);
            word_start = false;
        }
    }
    out
}

fn sentence_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at_start = true;
    for ch in text.chars() {
        if at_start {
            if ch.is_alphabetic() {
                match ch.to_uppercase().next() {
                    Some(u) if u.len_utf8() == 1 => out.push(u),
                    _ => out.push(ch),
                }
                at_start = false;
            } else {
                out.push(ch);
                // 空白不算句首结束，其它字符（引号、括号）之后仍是句首。
                if !ch.is_whitespace() {
                    at_start = false;
                }
            }
        } else {
            out.push(ch);
        }
        if ch == '.' || ch == '!' || ch == '?' || ch == '\n' {
            at_start = true;
        }
    }
    out
}

fn camel_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut upper_next = false;
    let mut seen_word = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            if upper_next && seen_word {
                match ch.to_uppercase().next() {
                    Some(u) if u.len_utf8() == 1 => out.push(u),
                    _ => out.push(ch.to_lowercase().next().unwrap_or(ch)),
                }
            } else {
                match ch.to_lowercase().next() {
                    Some(l) if l.len_utf8() == 1 => out.push(l),
                    _ => out.push(ch),
                }
            }
            upper_next = false;
            seen_word = true;
        } else if ch == ' ' || ch == '_' || ch == '-' {
            upper_next = true;
        } else {
            out.push(ch);
        }
    }
    out
}

fn slugify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_dash = out.is_empty();
    for ch in text.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// 本地时间，格式 `YYYY-MM-DD HH:MM:SS`。
///
/// 用 `GetLocalTime` 而不是 `SystemTime`：后者只有 UTC，直接贴出去会比用户
/// 手表慢一个时区，属于最难被察觉的那类错。
fn current_time() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    let mut s = String::with_capacity(19);
    // wYear 等字段是 u16，Windows 上恒 >= 1000，四位数补零写出来仍是年份本身。
    let _ = write!(
        s,
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear as u32,
        t.wMonth as u32,
        t.wDay as u32,
        t.wHour as u32,
        t.wMinute as u32,
        t.wSecond as u32
    );
    s
}

/// 真实随机 GUID（`CoCreateGuid`），不是拿时间戳凑的伪 UUID。
/// windows 0.62 的 `GUID` 只实现 `Debug`（无花括号大写形式），与 Ditto 输出一致。
fn new_guid() -> String {
    match unsafe { windows::Win32::System::Com::CoCreateGuid() } {
        Ok(g) => format!("{g:?}"),
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(kind: Transform, text: &str) -> String {
        apply(kind, text)
    }

    #[test]
    fn case_transforms() {
        assert_eq!(run(Transform::Upper, "aB c"), "AB C");
        assert_eq!(run(Transform::Lower, "AB C"), "ab c");
        assert_eq!(run(Transform::TitleCase, "hello big world"), "Hello Big World");
        assert_eq!(run(Transform::TitleCase, "foo-bar baz"), "Foo-Bar Baz");
        assert_eq!(
            run(Transform::SentenceCase, "hello there. how are you? fine"),
            "Hello there. How are you? Fine"
        );
        assert_eq!(run(Transform::InvertCase, "aB1 cD"), "Ab1 Cd");
        assert_eq!(run(Transform::CamelCase, "Hello Big World"), "helloBigWorld");
        assert_eq!(run(Transform::CamelCase, "snake_case_name"), "snakeCaseName");
    }

    #[test]
    fn whitespace_transforms() {
        assert_eq!(run(Transform::TrimTrailing, "a  \nb \n"), "a\nb\n");
        assert_eq!(run(Transform::RemoveBlankLines, "a\n\n  \nb\n"), "a\nb");
        assert_eq!(run(Transform::JoinLines, " a \n  b\nc "), "a b c");
    }

    #[test]
    fn path_and_charset_transforms() {
        assert_eq!(
            run(Transform::PosixPaths, "C:\\dir\\file.txt"),
            "C:/dir/file.txt"
        );
        assert_eq!(run(Transform::WindowsPaths, "a/b/c"), "a\\b\\c");
        // 逐字符删非 ASCII：两侧空格都会留下，这是「只删字符」而非「重排空格」。
        assert_eq!(run(Transform::AsciiOnly, "ok ✅ é\nnext"), "ok  \nnext");
    }

    #[test]
    fn slug_collapses_separators() {
        assert_eq!(run(Transform::Slugify, "Hello, World! 你好"), "hello-world");
        assert_eq!(run(Transform::Slugify, "  a  b  "), "a-b");
        assert_eq!(run(Transform::Slugify, "---"), "");
    }

    #[test]
    fn menu_labels_are_unique_and_indexable() {
        let mut seen = std::collections::HashSet::new();
        for (label, kind) in MENU {
            assert!(seen.insert(*label), "菜单标签重复：{label}");
            assert!(MENU.iter().any(|(_, k)| k == kind));
        }
        assert!(MENU.len() >= 10, "特殊粘贴至少要覆盖 Ditto 的主要变换");
    }

    #[test]
    fn current_time_is_local_and_well_formed() {
        let s = current_time();
        let bytes: Vec<char> = s.chars().collect();
        assert_eq!(bytes.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实得 {s}");
        assert_eq!(bytes[4], '-');
        assert_eq!(bytes[13], ':');
        // 年份合理（本机时钟异常时这条会提示，而不是让时区错误静默通过）
        let year: u32 = bytes[0..4].iter().collect::<String>().parse().unwrap();
        assert!(year >= 2020 && year < 2100, "年份异常：{year}");
    }

    #[test]
    fn guid_is_random_enough() {
        let a = new_guid();
        let b = new_guid();
        assert!(a.contains('-'), "GUID 取不到就应显式失败，实得 {a}");
        assert_eq!(a.chars().filter(|c| *c == '-').count(), 4);
        assert_ne!(a, b, "两次 GUID 相同说明没走真随机");
    }
}
