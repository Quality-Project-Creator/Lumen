//! 属性测试：归档解析与解压的不变量。
//!
//! 恶意/畸形压缩包不是「几个特例」，而是任意条目名、任意层级的组合。
//! 这里用 proptest 生成 ZIP 条目名集合，钉住解析与落盘两侧的口径：
//!
//! 1. 打开永 not panic：要么成功，要么是带错误码的 `LumenError`；
//! 2. 条目名已归一化（无 `\`、无 `./` 前缀、无结尾 `/`、无 NUL），且按路径有序；
//! 3. 摘要与条目一致（entry/file/dir 计数、总解压大小）；
//! 4. 隐式目录补齐：每个安全条目的每一级祖先都以目录条目存在（面包屑与图标视图依赖它）；
//! 5. **解压永不越界**：目标目录之外不会出现任何新条目，
//!    不安全条目只以 `ExtractPathUnsafe` 失败项的形式出现；
//! 6. 全安全输入：解压零失败，落盘文件集合与条目集合一一对应。
//!
//! 规模：默认每属性 128 个 case（每个 case 都要建 ZIP + 解压，属 I/O 型，故低于纯逻辑的 256）。

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use lumen_archive::{extract_archive, Archive, CancelToken, ExtractOptions, NullProgress};
use lumen_core::ErrorCode;
use proptest::prelude::*;

const CASES: u32 = 128;

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: CASES,
        max_shrink_iters: 1024,
        ..ProptestConfig::default()
    }
}

/// 条目名片段：正常名字、点号段、盘符、UNC、CJK/emoji、保留名、空白、控制字符。
fn token() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("a"),
        Just("b.txt"),
        Just("dir"),
        Just("照片"),
        Just("城市"),
        Just("🦀"),
        Just(".."),
        Just("."),
        Just("C:"),
        Just("a "),
        Just("CON"),
        Just("a\\b"),
        Just("x"),
    ]
}

/// 由 1..5 个片段拼出的包内路径（单分隔符，避免把「连续斜杠」当成另一类问题）。
fn entry_name() -> impl Strategy<Value = String> {
    prop::collection::vec(token(), 1..5).prop_map(|parts| parts.join("/"))
}

/// 一组条目名，可能重名；去重后用于建 ZIP（重名条目不是本文件要测的性质）。
fn entry_names() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(entry_name(), 0..6)
}

/// 只含安全片段的条目名。
fn safe_entry_name() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("a"),
            Just("b.txt"),
            Just("dir"),
            Just("照片"),
            Just("城市"),
            Just("🦀"),
            Just("a b"),
        ],
        1..5,
    )
    .prop_map(|parts| parts.join("/"))
}

fn safe_entry_names() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(safe_entry_name(), 1..6)
}

/// 按产品文档口径规范化样例名（统一分隔符、去掉 `./` 前缀与结尾 `/`）。
///
/// 只用于**构造样本**：ZIP 里 `照片` 与 `./照片` 是同一个条目，
/// 不先归一化就会生成「同一个路径写两遍」的包，测到的就不是解析不变量了。
fn canonical(name: &str) -> String {
    name.replace('\\', "/")
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_string()
}

/// 条目名在落盘语义下的键：安全路径按归一化结果，不安全路径按字面量。
///
/// `CON/.` 这类名字归一化后是 `CON`（`.` 段被跳过），和同名文件条目是同一个落盘目标；
/// 只看字面量会漏掉这种冲突。
fn entry_key(name: &str) -> String {
    let canonical = canonical(name);
    match lumen_core::safety::sanitize(&canonical) {
        Ok(path) => path
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => canonical,
    }
}

/// 结尾是 `.` 段的条目会把「文件」落到它自己隐含的目录上。
///
/// 例：`CON/.` 归一化后是 `CON`（`.` 段被跳过），而 `CON` 同时被补齐成目录条目，
/// 落盘时「文件 CON」和「目录 CON」冲突，产品返回 `AppInternal`。
/// 这是畸形包的边界行为（docs/ci.md「已知边界」），不属于解析不变量；
/// 本文件用 `coherent()` 把它排除掉，`qa_path_safety` 那类定向用例仍会覆盖写盘失败。
fn self_conflicting(name: &str) -> bool {
    canonical(name).rsplit_once('/').map(|(_, last)| last) == Some(".")
}

/// 过滤掉「自相矛盾」的条目组合：
///
/// - 落盘键重复（`照片` / `./照片` / `CON/.` 与 `CON`）；
/// - 同一个键既是文件又是目录（`dir` 与 `dir/a`）。
///
/// 后者是畸形包（7-Zip 自己也不允许创建），产品会给被挡住的那个条目报错而不是静默合并，
/// 属于 docs/ci.md「已知边界」里记录的行为，不在「解析不变量」的覆盖范围内。
/// 不安全的条目名保持原样写入，继续验证「解压只拒绝、不越界」。
fn coherent(names: &[String]) -> Vec<String> {
    let mut pairs: Vec<(String, String)> = names
        .iter()
        .map(|name| (entry_key(name), canonical(name)))
        .filter(|(key, name)| !key.is_empty() && !name.is_empty() && !self_conflicting(name))
        .collect();
    pairs.sort_by(|left, right| left.0.cmp(&right.0));
    pairs.dedup_by(|left, right| left.0 == right.0);
    let keys: Vec<String> = pairs.iter().map(|(key, _)| key.clone()).collect();
    pairs
        .into_iter()
        .filter(|(key, _)| {
            !keys
                .iter()
                .any(|other| other.len() > key.len() && other.starts_with(&format!("{key}/")))
        })
        .map(|(_, name)| name)
        .collect()
}

fn write_zip(path: &Path, names: &[String]) {
    let file = fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for name in coherent(names) {
        writer
            .start_file(name.as_str(), options)
            .expect("start entry");
        writer.write_all(name.as_bytes()).expect("write entry");
    }
    writer.finish().expect("finish zip");
}

/// 递归列出目录下所有条目（相对 `root`），用 `walkdir` 与产品同源。
fn walk(root: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            entry
                .path()
                .strip_prefix(root)
                .expect("prefix")
                .to_path_buf()
        })
        .filter(|path| !path.as_os_str().is_empty())
        .collect()
}

/// 解压失败项的错误码是否属于「应有的拒绝」。
fn is_expected_rejection(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::ExtractPathUnsafe
            | ErrorCode::ExtractSizeLimit
            | ErrorCode::ExtractEntryCorrupted
            | ErrorCode::ExtractPathTooLong
            | ErrorCode::ExtractPermissionDenied
            | ErrorCode::ExtractDiskFull
    )
}

proptest! {
    #![proptest_config(config())]

    /// 打开永不 panic；成功时条目已归一化、有序，摘要自洽，隐式目录齐全。
    #[test]
    fn open_yields_normalized_sorted_entries(names in entry_names()) {
        let temp = tempfile::tempdir().expect("tempdir");
        let zip_path = temp.path().join("prop.zip");
        write_zip(&zip_path, &names);

        let archive = match Archive::open(&zip_path) {
            Ok(archive) => archive,
            Err(error) => {
                prop_assert!(
                    matches!(
                        error.code(),
                        ErrorCode::OpenCorrupted
                            | ErrorCode::OpenUnsupportedFormat
                            | ErrorCode::OpenTooComplex
                    ),
                    "打开失败的错误码不在预期内：{:?}",
                    error.code()
                );
                return Ok(());
            }
        };

        let entries = archive.entries();
        for entry in entries {
            prop_assert!(!entry.path.is_empty(), "空条目名");
            prop_assert!(!entry.path.contains('\\'), "未归一化反斜杠：{}", entry.path);
            prop_assert!(!entry.path.ends_with('/'), "未去掉结尾斜杠：{}", entry.path);
            prop_assert!(!entry.path.starts_with("./"), "未去掉 ./ 前缀：{}", entry.path);
            prop_assert!(!entry.path.contains('\0'), "条目名含 NUL");
            prop_assert!(!entry.path.contains("//"), "条目名含连续斜杠：{}", entry.path);
        }
        // 条目路径唯一：ZIP 重名在写样本时已去重，补齐的隐式目录也必须是新名字，
        // 否则界面会把同一个条目画两行、计数也会跟着翻倍。
        let unique: HashSet<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
        prop_assert_eq!(unique.len(), entries.len(), "出现重复条目路径");

        let summary = &archive.info().summary;
        let dirs = entries.iter().filter(|entry| entry.is_dir()).count();
        prop_assert_eq!(summary.entry_count, entries.len());
        prop_assert_eq!(summary.dir_count, dirs);
        prop_assert_eq!(summary.file_count, entries.len() - dirs);
        prop_assert_eq!(
            summary.total_uncompressed,
            entries.iter().map(|entry| entry.size).sum::<u64>()
        );

        // 隐式目录：安全条目的每一级祖先都必须以目录条目存在。
        let dirs: HashSet<&str> = entries
            .iter()
            .filter(|entry| entry.is_dir())
            .map(|entry| entry.path.as_str())
            .collect();
        for entry in entries {
            if lumen_core::safety::sanitize(&entry.path).is_err() {
                continue;
            }
            let mut parent = entry.parent();
            while let Some(dir) = parent {
                if dir.is_empty() {
                    break;
                }
                // 带点号段的路径（`a/./b`）在归一化后仍可能出现；
                // 它们的祖先同样是「含点号段的字面量」，只要求字面量存在。
                prop_assert!(
                    dirs.contains(dir),
                    "缺少隐式目录 {}（条目 {}）",
                    dir,
                    entry.path
                );
                parent = dir.rsplit_once('/').map(|(rest, _)| rest);
            }
        }
    }

    /// 解压永不越界：目标目录之外不出现任何新条目。
    #[test]
    fn extraction_never_escapes_destination(names in entry_names()) {
        let temp = tempfile::tempdir().expect("tempdir");
        let zip_path = temp.path().join("prop.zip");
        write_zip(&zip_path, &names);
        let out = temp.path().join("out");
        fs::create_dir_all(&out).expect("mkdir out");
        let out_real = fs::canonicalize(&out).expect("canonicalize out");

        let Ok(mut archive) = Archive::open(&zip_path) else {
            return Ok(());
        };
        let outcome = extract_archive(
            &mut archive,
            &ExtractOptions::new(&out),
            &NullProgress,
            &CancelToken::new(),
        )
        .expect("解压本身不应整体失败");

        // 目标目录的上一级只能有「压缩包」与「out」两项。
        let mut siblings: Vec<String> = fs::read_dir(temp.path())
            .expect("read temp")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != "prop.zip" && name != "out")
            .collect();
        siblings.sort();
        prop_assert!(siblings.is_empty(), "目标目录外出现：{siblings:?}");

        // 所有落盘路径的真实路径都必须在目标目录内（连目标目录里预置的符号链接也算）。
        for relative in walk(&out_real) {
            let absolute = out_real.join(&relative);
            let real = fs::canonicalize(&absolute).expect("canonicalize 落盘路径");
            prop_assert!(
                real.starts_with(&out_real),
                "落盘路径越界：{} -> {}",
                absolute.display(),
                real.display()
            );
        }

        // 失败项只能是安全拒绝，不能是「写了一半」之类的内部错误。
        for failure in &outcome.failed {
            prop_assert!(
                is_expected_rejection(failure.error.code()),
                "非预期失败 {}：{:?}",
                failure.path,
                failure.error.code()
            );
            prop_assert!(
                lumen_core::safety::sanitize(&failure.path).is_err()
                    || failure.error.code() != ErrorCode::ExtractPathUnsafe,
                "安全路径被判成路径不安全：{}",
                failure.path
            );
        }
    }

    /// 全安全输入：零失败，落盘文件与条目一一对应。
    #[test]
    fn safe_entries_extract_completely(names in safe_entry_names()) {
        let temp = tempfile::tempdir().expect("tempdir");
        let zip_path = temp.path().join("prop.zip");
        write_zip(&zip_path, &names);
        let out = temp.path().join("out");
        fs::create_dir_all(&out).expect("mkdir out");

        let mut archive = Archive::open(&zip_path).expect("open archive");
        let expected_files = archive.entries().iter().filter(|entry| !entry.is_dir()).count();
        let expected: HashSet<String> = archive
            .entries()
            .iter()
            .filter(|entry| !entry.is_dir())
            .map(|entry| entry.path.clone())
            .collect();

        let outcome = extract_archive(
            &mut archive,
            &ExtractOptions::new(&out),
            &NullProgress,
            &CancelToken::new(),
        )
        .expect("extract");

        prop_assert!(outcome.failed.is_empty(), "安全条目出现失败：{:?}", outcome.failed);
        prop_assert_eq!(outcome.written, expected_files);

        let out_real = fs::canonicalize(&out).expect("canonicalize out");
        let files: HashSet<String> = walk(&out_real)
            .into_iter()
            .filter(|relative| out_real.join(relative).is_file())
            .map(|relative| {
                relative
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .collect();
        prop_assert_eq!(files, expected);
    }
}
