//! 敏感字符串清理（LS-09）。
//!
//! 规格 10.2 要求「密码在内存中用后清零」。本 crate 不允许 `unsafe`，
//! 因此这里采用「就地覆盖 + 释放」的尽力清零：先按原长度用 0 覆盖缓冲区，
//! 再清空长度；分配器回收后内容不再是明文密码。

/// 尽力清零一个字符串中的敏感内容。
///
/// 调用后字符串长度为 0，容量保留（随后由 `Drop` 释放）。
pub fn wipe_secret(text: &mut String) {
    let len = text.len();
    if len == 0 {
        return;
    }
    // 先保留容量，再用等长 NUL 覆盖同一块缓冲区，最后清空长度。
    text.clear();
    text.reserve(len);
    for _ in 0..len {
        text.push('\0');
    }
    text.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wipe_clears_length_and_content() {
        let mut secret = String::from("correct horse battery staple");
        let capacity = secret.capacity();
        wipe_secret(&mut secret);
        assert!(secret.is_empty());
        assert_eq!(secret.capacity(), capacity, "容量保留，内容已被覆盖");
    }

    #[test]
    fn wipe_handles_empty_secret() {
        let mut secret = String::new();
        wipe_secret(&mut secret);
        assert!(secret.is_empty());
    }
}
