//! 版本号比较（自动更新检查用）。
//! 只认「主.次.修订」的数字三段（可带 v/V 前缀，忽略 `-beta` 等后缀）；
//! 任一方解析失败按「不更新」处理，保证网络返回异常 tag 时不误弹提示。

/// `candidate` 是否严格新于 `current`。
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse(candidate), parse(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

/// "v1.2.3-beta" -> Some([1, 2, 3])；不足三段补 0；含非数字段返回 None。
fn parse(v: &str) -> Option<[u64; 3]> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split(['-', '+']).next().unwrap_or("");
    if v.is_empty() {
        return None;
    }
    let mut out = [0u64; 3];
    for (i, seg) in v.split('.').enumerate() {
        if i >= 3 {
            break;
        }
        out[i] = seg.parse().ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn newer_versions_detected() {
        assert!(is_newer("v0.5.14", "0.2.0"));
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(is_newer("v0.10.0", "0.9.9")); // 数值比较，非字典序
        assert!(is_newer("1.0.0-beta", "0.9.0")); // 预发布后缀忽略
        assert!(is_newer("0.3", "0.2.9")); // 不足三段补 0
    }

    #[test]
    fn same_or_older_not_newer() {
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
    }

    #[test]
    fn garbage_never_prompts() {
        assert!(!is_newer("latest", "0.2.0"));
        assert!(!is_newer("", "0.2.0"));
        assert!(!is_newer("1.0.0", "unknown"));
    }
}
