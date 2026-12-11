//! 模板解析：把 `${item.<键>}` 替换为条目里对应的值。
//!
//! 手写扫描（不引入正则）：键名只识别字母、数字、下划线；其余形式一律按普通文本原样保留。

/// 解析模板。`lookup` 返回 `None` 表示键不存在或不是标量，此时占位符替换为空串。
pub fn resolve(template: &str, mut lookup: impl FnMut(&str) -> Option<String>) -> String {
    const PREFIX: &[u8] = b"${item.";
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && bytes[i..].starts_with(PREFIX) {
            let start = i + PREFIX.len();
            let mut j = start;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j > start && j < bytes.len() && bytes[j] == b'}' {
                let key = &template[start..j];
                if let Some(value) = lookup(key) {
                    out.push_str(&value);
                }
                i = j + 1;
                continue;
            }
        }
        // 原样复制一个 UTF-8 字符
        let len = utf8_len(bytes[i]);
        out.push_str(&template[i..i + len]);
        i += len;
    }
    out
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(values: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = values
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    /// T-1 `${item.a}` / `${item.b}` / 其他键替换。
    #[test]
    fn t1_basic_substitution() {
        let f = item(&[("a", "JT1"), ("b", "备注"), ("phone", "138")]);
        assert_eq!(resolve("${item.a}", &f), "JT1");
        assert_eq!(resolve("${item.b}", &f), "备注");
        assert_eq!(resolve("${item.phone}", &f), "138");
    }

    /// T-2 未知键替换为空串；非模板文本原样。
    #[test]
    fn t2_unknown_and_plain_text() {
        let f = item(&[("a", "x")]);
        assert_eq!(resolve("前${item.nope}后", &f), "前后");
        assert_eq!(
            resolve("${foo} $10 ${item.} ${item.a", &f),
            "${foo} $10 ${item.} ${item.a"
        );
        assert_eq!(resolve("", &f), "");
    }

    /// T-3 多占位符与普通文本混排；下划线、数字键名。
    #[test]
    fn t3_mixed() {
        let f = item(&[("a", "1"), ("tel_2", "2")]);
        assert_eq!(resolve("${item.a}，电话 ${item.tel_2}", &f), "1，电话 2");
    }

    /// T-4 带连字符 / 中文的键名不当作占位符，原样保留。
    #[test]
    fn t4_invalid_key_names_kept() {
        let f = item(&[("tel-2", "2"), ("姓名", "张三")]);
        assert_eq!(resolve("${item.tel-2}", &f), "${item.tel-2}");
        assert_eq!(resolve("${item.姓名}", &f), "${item.姓名}");
    }

    /// T-5 多行内容原样保留；非标量（lookup 返回 None）替换为空串。
    #[test]
    fn t5_multiline_and_non_scalar() {
        let f = item(&[("a", "中")]);
        assert_eq!(
            resolve("第一行\n${item.a}\n第三行", &f),
            "第一行\n中\n第三行"
        );
        assert_eq!(resolve("${item.list}", &f), "");
    }
}
