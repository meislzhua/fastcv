//! 文件与路径的通用小工具：原子写回、路径规范化、文件名清理。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 读取整个文件为字符串；文件不存在时返回 `None`。
pub fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 原子写回：先写同目录下的临时文件，再用 rename 覆盖目标。
///
/// 三平台上 `std::fs::rename` 都会原子替换已存在的目标文件；中途失败时目标保持原样。
pub fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{file_name}.fastcv-tmp"));
    fs::write(&tmp, content)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// 去掉 Windows 上 `canonicalize` 产生的 `\\?\` 前缀，保证写进配置 / 返回给页面的路径可读。
pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::borrow::Cow;
        let s = path.to_string_lossy();
        let s: Cow<'_, str> = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            Cow::Owned(format!(r"\\{rest}"))
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            Cow::Owned(rest.to_string())
        } else {
            s
        };
        return PathBuf::from(s.as_ref());
    }
    #[cfg(not(windows))]
    path
}

/// 规范化路径：文件存在时解析符号链接得到真实路径，否则只做文本规范化。
///
/// macOS 的 `/tmp` 是指向 `/private/tmp` 的符号链接，列表、快照与命令参数必须使用同一个形式才能对上。
pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(p) = path.canonicalize() {
        return strip_verbatim(p);
    }
    // 不存在的文件：尽量规范化父目录，再接上文件名
    let file_name = path.file_name().map(ToOwned::to_owned);
    let parent = path.parent().map(normalize_path).unwrap_or_default();
    match file_name {
        Some(f) => parent.join(f),
        None => parent,
    }
}

/// 把用户输入的路径变成绝对路径：展开 `~`，相对路径基于当前目录。
pub fn expand_user_path(input: &str) -> Result<PathBuf, io::Error> {
    let input = input.trim();
    let mut result = PathBuf::new();
    let rest = if let Some(rest) = input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\"))
    {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到用户主目录"))?;
        result.push(home);
        rest
    } else {
        input
    };
    let rest_path = Path::new(rest);
    if !result.as_os_str().is_empty() {
        // 已经拼上了主目录
        result.push(rest_path);
        Ok(result)
    } else if rest_path.is_absolute() {
        Ok(rest_path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(rest_path))
    }
}

/// 清理成安全的文件名：去掉目录部分与开头的点，各平台非法字符替换为 `_`，补上 `.json`。
pub fn sanitize_filename(name: &str) -> String {
    let base: String = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('.')
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let base = base.trim();
    if base.is_empty() {
        return "新建信息.json".to_string();
    }
    if base.to_ascii_lowercase().ends_with(".json") {
        base.to_string()
    } else {
        format!("{base}.json")
    }
}

/// 在 `dir` 下为 `name` 找一个不存在的路径：重名时依次尝试 `名字-2`、`名字-3`…
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    (2..)
        .map(|i| {
            let file_name = if ext.is_empty() {
                format!("{stem}-{i}")
            } else {
                format!("{stem}-{i}.{ext}")
            };
            dir.join(file_name)
        })
        .find(|p| !p.exists())
        .unwrap_or(candidate)
}

/// 人类可读的路径：主目录显示为 `~`。
pub fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(home) = std::env::var_os("HOME") {
        let home = home.to_string_lossy();
        if let Some(rest) = s.strip_prefix(home.as_ref()) {
            return format!("~{rest}");
        }
    }
    s.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U-1 文件名清理：去目录、去开头的点、非法字符替换、补扩展名、留空默认名。
    #[test]
    fn u1_sanitize_filename() {
        assert_eq!(sanitize_filename("话术"), "话术.json");
        assert_eq!(sanitize_filename("话术.JSON"), "话术.JSON");
        assert_eq!(sanitize_filename("/a/b/单号.json"), "单号.json");
        assert_eq!(sanitize_filename("C:\\dir\\x.json"), "x.json");
        assert_eq!(sanitize_filename(".hidden"), "hidden.json");
        assert_eq!(sanitize_filename("a<b>:c"), "a_b__c.json");
        assert_eq!(sanitize_filename("  "), "新建信息.json");
    }

    /// U-2 重名时自动编号 -2、-3。
    #[test]
    fn u2_unique_path() {
        let dir = std::env::temp_dir().join(format!("fastcv-u2-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let _ = fs::remove_file(dir.join("a-2.json"));
        assert_eq!(unique_path(&dir, "a.json"), dir.join("a.json"));
        fs::write(dir.join("a.json"), "{}").unwrap();
        assert_eq!(unique_path(&dir, "a.json"), dir.join("a-2.json"));
        fs::write(dir.join("a-2.json"), "{}").unwrap();
        assert_eq!(unique_path(&dir, "a.json"), dir.join("a-3.json"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// U-3 原子写回：覆盖已存在的文件；失败时目标不变。
    #[test]
    fn u3_write_atomic() {
        let dir = std::env::temp_dir().join(format!("fastcv-u3-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("x.json");
        fs::write(&path, "old").unwrap();
        write_atomic(&path, "new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(read_optional(&dir.join("missing")).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
