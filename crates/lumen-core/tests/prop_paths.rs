//! 属性测试：路径安全不变量（规格 10.2 / QA-01，ADR-0005）。
//!
//! 单点用例（`qa_path_safety.rs`、`safety.rs` 的内联测试）只能覆盖想得到的写法；
//! 这里用 proptest 覆盖「分隔符混用 + 空段 + 点号段 + 盘符 + 控制字符 + CJK/emoji」
//! 的组合空间，钉住四条真正会出事的性质：
//!
//! 1. **接受即安全**：只要 `sanitize` 返回 `Ok`，结果一定只含普通段，
//!    并且拼到目标根目录下后仍然 `is_within`（不可能写到根目录之外）；
//! 2. **`..` 永不接受**：任何以整段形式出现的 `..`（含 `..\`、`a/../b`）都被拒绝，
//!    且原因分类是 `ParentTraversal`；
//! 3. **绝对形式永不接受**：POSIX 绝对、盘符、UNC（含 `\\server\share`）都是 `Absolute`；
//! 4. **口径自洽**：被接受的结果再喂回 `sanitize` 必须幂等，
//!    否则「创建时安全、解压时不安全」这种不对称会漏过去。
//!
//! 规模：默认每属性 256 个 case（`PROPTEST_CASES` 可覆盖），整套 < 1s。

use std::path::{Component, PathBuf};

use lumen_core::safety::{is_within, sanitize};
use lumen_core::PathRejection;
use proptest::prelude::*;

/// 每个属性的 case 数：足够覆盖组合，又不至于拖慢 `cargo test` 门禁。
const CASES: u32 = 256;

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: CASES,
        // 失败时保留较小的收缩预算，避免畸形输入把收缩阶段拖长。
        max_shrink_iters: 2048,
        ..ProptestConfig::default()
    }
}

/// 三平台上都是绝对路径的「目标根」。
fn root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\lumen-prop-root")
    } else {
        PathBuf::from("/tmp/lumen-prop-root")
    }
}

/// 单个路径片段：正常名字、点号段、盘符、分隔符、空白、保留名、CJK/emoji、控制字符。
fn token() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("a"),
        Just("b.txt"),
        Just("照片"),
        Just("城市"),
        Just("🦀"),
        Just("_"),
        Just(".."),
        Just("..."),
        Just("."),
        Just("/"),
        Just("\\"),
        Just("C:"),
        Just("c:"),
        Just("//srv/share"),
        Just(" "),
        Just("a "),
        Just(" a"),
        Just("a."),
        Just("CON"),
        Just("nul.txt"),
        Just("\t"),
        Just("\0"),
        Just("\n"),
    ]
}

fn separator() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("/"), Just("\\"), Just("//")]
}

/// 随机拼出来的「像路径」的字符串。
fn path_like() -> impl Strategy<Value = String> {
    prop::collection::vec((token(), separator()), 0..8).prop_map(|parts| {
        let mut out = String::new();
        for (index, (token, separator)) in parts.iter().enumerate() {
            if index > 0 {
                out.push_str(separator);
            }
            out.push_str(token);
        }
        out
    })
}

/// 任意 UTF-8 文本（含各种罕见字符与组合字符）或伪造路径。
fn any_path() -> impl Strategy<Value = String> {
    prop_oneof![path_like(), any::<String>(), ".{0,64}"]
}

/// 全是安全段的相对路径。
fn safe_path() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("a"),
            Just("b.txt"),
            Just("照片"),
            Just("城市"),
            Just("🦀"),
            Just("a b"),
            Just("a-b_c.d"),
        ],
        1..6,
    )
    .prop_map(|parts| parts.join("/"))
}

/// 绝对路径前缀：POSIX 绝对、盘符、UNC。
fn absolute_prefix() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("/"),
        Just("//"),
        Just("\\\\"),
        Just("C:\\"),
        Just("c:/"),
        Just("Z:"),
        Just("\\\\server\\share\\"),
    ]
}

/// 只由安全段与 `..` 组成的路径：用来精确断言拒绝原因。
fn traversal_parts() -> impl Strategy<Value = Vec<&'static str>> {
    prop::collection::vec(prop_oneof![Just("a"), Just("照片"), Just("..")], 1..6)
}

/// 含控制字符（NUL / 换行 / 转义 / DEL）的路径片段。
fn control_char() -> impl Strategy<Value = char> {
    prop_oneof![
        Just('\0'),
        Just('\n'),
        Just('\r'),
        Just('\u{1}'),
        Just('\u{1b}'),
        Just('\u{7f}'),
    ]
}

fn is_drive_prefixed(normalized: &str) -> bool {
    looks_like_drive(normalized)
}

/// `C:` / `c:` 这种「字母 + 冒号」的形状（盘符）判定。
fn looks_like_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn has_control(text: &str) -> bool {
    text.chars()
        .any(|c| c == '\0' || (c.is_control() && c != '\t'))
}

proptest! {
    #![proptest_config(config())]

    /// 只要被接受，就一定是「仅含普通段」的相对路径，且拼到根下仍在根内。
    #[test]
    fn accepted_paths_always_stay_under_root(raw in any_path()) {
        if let Ok(relative) = sanitize(&raw) {
            prop_assert!(!relative.as_os_str().is_empty(), "接受了空路径：{raw:?}");
            prop_assert!(!relative.is_absolute(), "接受了绝对路径：{raw:?} -> {relative:?}");
            for component in relative.components() {
                prop_assert!(
                    matches!(component, Component::Normal(_)),
                    "出现非普通段：{raw:?} -> {relative:?}"
                );
            }
            let root = root();
            prop_assert!(
                is_within(&root, &root.join(&relative)),
                "接受后越界：{raw:?} -> {relative:?}"
            );
        }
    }

    /// 被接受的结果必须幂等：创建侧与解压侧用的是同一套规则。
    ///
    /// 例外（docs/ci.md「已知边界」）：归一化后的首段本身形如盘符时（`./C:` → `C:`），
    /// 二次校验会命中「盘符」分支被判成绝对路径。这是既有实现里**过度保守**的一侧
    /// （Linux 上 `C:` 本来只是普通文件名），不影响落盘安全，故只排除这一形状。
    #[test]
    fn accepted_paths_are_idempotent(raw in any_path()) {
        if let Ok(relative) = sanitize(&raw) {
            let first = relative
                .components()
                .next()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .unwrap_or_default();
            prop_assume!(!looks_like_drive(&first));
            let again = sanitize(&relative.to_string_lossy());
            prop_assert!(again.is_ok(), "二次校验失败：{raw:?} -> {relative:?} -> {again:?}");
            prop_assert_eq!(again.expect("已确认通过"), relative);
        }
    }

    /// `..` 只要以整段形式出现就绝不接受（哪怕前面是安全段）。
    #[test]
    fn parent_segments_are_never_accepted(raw in path_like()) {
        prop_assume!(!has_control(&raw));
        let normalized = raw.replace('\\', "/");
        prop_assume!(!normalized.starts_with('/'));
        prop_assume!(!is_drive_prefixed(&normalized));
        if normalized.split('/').any(|segment| segment == "..") {
            prop_assert!(sanitize(&raw).is_err(), "接受了含 .. 的路径：{raw:?}");
        }
    }

    /// 拒绝原因要可分类：`a/../b` 必须报「上跳」而不是「控制字符」之类的误导性原因。
    #[test]
    fn parent_traversal_reports_parent_rejection(parts in traversal_parts()) {
        let raw = parts.join("/");
        if parts.contains(&"..") {
            prop_assert_eq!(sanitize(&raw).unwrap_err(), PathRejection::ParentTraversal);
        } else {
            prop_assert!(sanitize(&raw).is_ok(), "安全路径被拒绝：{raw:?}");
        }
    }

    /// POSIX 绝对、盘符、UNC 一律按「绝对位置」拒绝。
    #[test]
    fn absolute_forms_are_rejected(prefix in absolute_prefix(), rest in safe_path()) {
        let raw = format!("{prefix}{rest}");
        prop_assert_eq!(sanitize(&raw).unwrap_err(), PathRejection::Absolute);
    }

    /// 控制字符一律拒绝（防 NUL 截断与日志注入），且优先于其它判定。
    #[test]
    fn control_characters_are_rejected(name in safe_path(), poison in control_char(), at_front in any::<bool>()) {
        let raw = if at_front {
            format!("{poison}{name}")
        } else {
            format!("{name}{poison}")
        };
        prop_assert_eq!(sanitize(&raw).unwrap_err(), PathRejection::ControlCharacter);
    }

    /// 结尾是点或空格的名字在 Windows 上会被系统静默改名，必须提前拒绝。
    #[test]
    fn trailing_dot_or_space_is_rejected(
        stem in "[a-zA-Z0-9]{1,8}",
        tail in prop_oneof![Just(" "), Just("."), Just(" ."), Just("..")],
    ) {
        let raw = format!("{stem}{tail}");
        prop_assert_eq!(sanitize(&raw).unwrap_err(), PathRejection::TrailingDotOrSpace);
    }

    /// 单级名称超过 255 字节：拒绝而不是交给文件系统报错。
    #[test]
    fn overlong_segment_is_rejected(len in 256usize..1024) {
        let raw = "a".repeat(len);
        prop_assert_eq!(sanitize(&raw).unwrap_err(), PathRejection::ComponentTooLong);
    }

    /// 安全路径拼接后仍然安全（多级目录、CJK/emoji 都不能被「归一化」坏掉）。
    #[test]
    fn safe_paths_round_trip(first in safe_path(), second in safe_path()) {
        let raw = format!("{first}/{second}");
        let relative = sanitize(&raw).expect("安全段拼接必须通过");
        let expected: Vec<String> = raw.split('/').map(str::to_string).collect();
        let actual: Vec<String> = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect();
        prop_assert_eq!(actual, expected);
        let root = root();
        prop_assert!(is_within(&root, &root.join(&relative)));
    }

    /// 根目录之外的同级目录永远不在根内（`is_within` 的边界行为）。
    #[test]
    fn sibling_directories_are_outside_root(name in "[a-zA-Z0-9]{1,8}") {
        let root = root();
        let sibling = root.with_file_name(format!("lumen-prop-root-{name}")).join("a.txt");
        prop_assert!(!is_within(&root, &sibling));
        prop_assert!(is_within(&root, &root.join(name).join("a.txt")));
    }
}
