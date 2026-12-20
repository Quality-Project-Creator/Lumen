//! QA 回归：UI 状态到领域参数之间的「转接层」（规格 6.6 / 6.7 / 8.8）。
//!
//! UI 层最容易出的问题是「面板上看到的设置」和「真正执行的参数」不一致。
//! 这些用例不启动 GPUI，只验证 `CreateForm` / `ExtractForm` → Options 的映射。

use std::fs;
use std::path::Path;

use lumen_archive::{create_archive, Archive, CancelToken, CreateOptions, NullProgress};
use lumen_core::{CompressionLevel, OverwritePolicy, PurposePreset};
use lumen_ui::state::{smart_subfolder_default, AppState};

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, contents).expect("write");
}

fn zip_with_single_root(temp: &Path) -> std::path::PathBuf {
    let source = temp.join("单一根");
    write_file(&source.join("a.txt"), b"a");
    let zip_path = temp.join("single.zip");
    create_archive(
        &CreateOptions::new(zip_path.clone(), vec![source]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create");
    zip_path
}

#[test]
fn create_options_keep_level_and_destination() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("素材");
    write_file(&source.join("a.txt"), b"a");

    let mut state = AppState::new();
    state.begin_create(vec![source.clone()], temp.path().to_path_buf());

    let form = state.create_form_mut().expect("form");
    form.level = CompressionLevel::Fast;
    form.apply_name_fix();
    assert_eq!(form.name, "素材");

    let options = state.confirm_create().expect("options");
    assert_eq!(options.level, CompressionLevel::Fast);
    assert_eq!(options.destination, temp.path().join("素材.zip"));
    assert_eq!(options.sources, vec![source]);
    assert!(
        !options.clean_macos_metadata,
        "清理系统隐藏文件默认关闭（报告 §5.4：不再默认勾选 macOS 专属清理）"
    );
}

#[test]
fn create_form_applies_windows_name_fix_before_options() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("资料");
    write_file(&source.join("a.txt"), b"a");

    let mut state = AppState::new();
    state.begin_create(vec![source], temp.path().to_path_buf());
    state.create_form_mut().expect("form").name = "报告:2026".to_string();

    let options = state.confirm_create().expect("options");
    assert_eq!(
        options.destination.file_name().unwrap().to_string_lossy(),
        "报告_2026.zip",
        "非法字符应在确认时被替换"
    );
}

#[test]
fn create_conflict_keeps_form_until_user_decides() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("资料");
    write_file(&source.join("a.txt"), b"a");
    write_file(&temp.path().join("资料.zip"), b"sentinel");

    let mut state = AppState::new();
    state.begin_create(vec![source], temp.path().to_path_buf());
    assert!(state.confirm_create().is_none(), "冲突时不应直接创建");
    assert!(state.is_creating());
    assert!(state.create_form_mut().expect("form").conflict);

    let options = state
        .resolve_create_conflict(OverwritePolicy::Replace)
        .expect("options");
    assert_eq!(options.overwrite, OverwritePolicy::Replace);
    assert!(!state.is_creating(), "选择后应关闭面板");
}

#[test]
fn extract_options_carry_selection_policy_and_subfolder() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = zip_with_single_root(temp.path());

    let mut state = AppState::load(&zip_path).expect("load");
    state.enter_dir("单一根");
    state.select_only("单一根/a.txt");

    state.begin_extract();
    let form = state.extract_form_mut().expect("extract form");
    form.overwrite = OverwritePolicy::KeepBoth;
    form.create_subfolder = true;
    form.open_when_done = true;

    let (options, password) = state.confirm_extract().expect("options");
    assert!(password.is_empty());
    assert_eq!(options.only, Some(vec!["单一根/a.txt".to_string()]));
    assert_eq!(options.overwrite, OverwritePolicy::KeepBoth);
    assert!(options.create_subfolder);
}

#[test]
fn smart_subfolder_default_follows_root_shape() {
    let temp = tempfile::tempdir().expect("tempdir");

    let single = zip_with_single_root(temp.path());
    let archive = Archive::open(&single).expect("open single");
    assert!(
        !smart_subfolder_default(&archive),
        "根目录只有一层文件夹时不应再套文件夹"
    );

    let left = temp.path().join("甲");
    let right = temp.path().join("乙");
    write_file(&left.join("a.txt"), b"a");
    write_file(&right.join("b.txt"), b"b");
    let multi = temp.path().join("multi.zip");
    create_archive(
        &CreateOptions::new(multi.clone(), vec![left, right]),
        &NullProgress,
        &CancelToken::new(),
    )
    .expect("create multi");
    let archive = Archive::open(&multi).expect("open multi");
    assert!(
        smart_subfolder_default(&archive),
        "多个根条目时应默认解压到同名文件夹"
    );
}

#[test]
fn open_failure_fills_error_panel_instead_of_silent_noop() {
    let temp = tempfile::tempdir().expect("tempdir");
    let broken = temp.path().join("坏.zip");
    write_file(&broken, b"not a zip at all");

    let mut state = AppState::new();
    assert!(!state.open_archive(&broken));
    let panel = state.error.as_ref().expect("error panel");
    assert_eq!(panel.code, "OPEN-02");
    assert!(!panel.recovery.is_empty());
    assert!(panel.retry.is_none(), "没有可重试路径时不应伪造");
    assert!(!state.has_archive());
}

#[test]
fn navigation_and_selection_drive_floating_bar_copy() {
    let temp = tempfile::tempdir().expect("tempdir");
    let zip_path = zip_with_single_root(temp.path());
    let mut state = AppState::load(&zip_path).expect("load");

    assert_eq!(state.primary_action_label(), "全部解压");
    state.enter_dir("单一根");
    assert_eq!(state.primary_action_label(), "全部解压");
    state.select_only("单一根/a.txt");
    assert_eq!(state.primary_action_label(), "解压所选");
    assert!(state.status_text().starts_with("已选 1 项"));
    state.clear_selection();
    assert_eq!(state.primary_action_label(), "全部解压");
}

/// 已知缺陷 LUMEN-QA-001：`CreateForm::to_options` 没有把「清理 macOS 辅助文件」
/// 传进 `CreateOptions`，导致高级选项与「尽可能小」预设在真实创建时失效。
/// 修复后请去掉 `#[ignore]`，本用例即成为回归门禁。
#[test]
fn smallest_preset_really_keeps_macos_metadata() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("资料");
    write_file(&source.join(".DS_Store"), b"junk");
    write_file(&source.join("说明.txt"), b"keep");

    let mut state = AppState::new();
    state.begin_create(vec![source], temp.path().to_path_buf());
    state
        .create_form_mut()
        .expect("form")
        .apply_purpose(PurposePreset::Smallest);
    let options = state.confirm_create().expect("options");
    assert!(
        !options.clean_macos_metadata,
        "「尽可能小」预设应关闭辅助文件清理"
    );

    create_archive(&options, &NullProgress, &CancelToken::new()).expect("create");
    let archive = Archive::open(&options.destination).expect("open");
    assert!(
        archive.entry("资料/.DS_Store").is_some(),
        "面板显示不清理时，产物里就应保留 .DS_Store"
    );
}

// ---- v0.2.0：格式切换、加密校验、设置默认值 ----

#[test]
fn switching_format_updates_extension_and_options() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("照片 集");
    write_file(&source.join("a.txt"), b"a");

    let mut state = AppState::new();
    state.begin_create(vec![source.clone()], temp.path().to_path_buf());
    let form = state.create_form_mut().expect("form");
    form.name = "备份 2026".to_string();
    form.set_format(lumen_core::ArchiveFormat::SevenZ);
    assert_eq!(
        form.destination(),
        temp.path().join("备份 2026.7z"),
        "切到 7Z 后扩展名必须跟着变"
    );

    let options = state.confirm_create().expect("options");
    assert_eq!(options.format, lumen_core::ArchiveFormat::SevenZ);
    assert_eq!(options.destination.extension().unwrap(), "7z");
    assert!(options.encryption.is_none());
}

#[test]
fn create_form_rejects_short_or_mismatched_passwords() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("机密");
    write_file(&source.join("a.txt"), b"a");

    let mut state = AppState::new();
    state.begin_create(vec![source], temp.path().to_path_buf());
    {
        let form = state.create_form_mut().expect("form");
        form.encrypt = true;
        form.password = "short".to_string();
        form.password_confirm = "short".to_string();
    }
    assert!(
        state.confirm_create().is_none(),
        "短密码必须被拒绝（CP-04）"
    );
    assert_eq!(
        state.create_form_mut().expect("form").error.as_deref(),
        Some("密码至少需要 8 个字符。")
    );

    {
        let form = state.create_form_mut().expect("form");
        form.password = "correct-horse".to_string();
        form.password_confirm = "correct-horse2".to_string();
    }
    assert!(state.confirm_create().is_none(), "两次密码不一致必须被拒绝");
    assert_eq!(
        state.create_form_mut().expect("form").error.as_deref(),
        Some("两次输入的密码不一致。")
    );
}

#[test]
fn create_form_carries_aes_options_for_both_formats() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("机密");
    write_file(&source.join("a.txt"), b"a");

    for format in [
        lumen_core::ArchiveFormat::Zip,
        lumen_core::ArchiveFormat::SevenZ,
    ] {
        let mut state = AppState::new();
        state.begin_create(vec![source.clone()], temp.path().to_path_buf());
        {
            let form = state.create_form_mut().expect("form");
            form.set_format(format);
            form.encrypt = true;
            form.encrypt_header = true;
            form.password = "correct-horse".to_string();
            form.password_confirm = "correct-horse".to_string();
        }
        let options = state.confirm_create().expect("options");
        assert!(options.encryption.is_some(), "{format:?} 应带加密参数");
        let debug = format!("{options:?}");
        assert!(
            !debug.contains("correct-horse"),
            "Debug 不得泄漏密码：{debug}"
        );
    }
}

#[test]
fn settings_defaults_flow_into_create_form() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("素材");
    write_file(&source.join("a.txt"), b"a");

    let mut settings = lumen_core::Settings::default();
    settings.compress.default_format = lumen_core::ArchiveFormat::SevenZ;
    settings.compress.default_level = CompressionLevel::Smallest;
    settings.compress.verify_after_create = false;
    settings.last_create_dir = Some(temp.path().join("上次 位置"));

    let mut state = AppState::with_settings(settings);
    state.begin_create(vec![source], temp.path().to_path_buf());
    let form = state.create_form_mut().expect("form");
    assert_eq!(form.format, lumen_core::ArchiveFormat::SevenZ);
    assert_eq!(form.level, CompressionLevel::Smallest);
    assert!(!form.verify_after_create);
    assert_eq!(form.directory, temp.path().join("上次 位置"));
    assert_eq!(form.destination().extension().unwrap(), "7z");
}

#[test]
fn confirm_create_persists_choices_into_settings() {
    let temp = tempfile::tempdir().expect("tempdir");
    let source = temp.path().join("素材");
    write_file(&source.join("a.txt"), b"a");

    let mut state = AppState::new();
    state.begin_create(vec![source], temp.path().to_path_buf());
    {
        let form = state.create_form_mut().expect("form");
        form.set_format(lumen_core::ArchiveFormat::SevenZ);
        form.level = CompressionLevel::Fast;
    }
    assert!(state.confirm_create().is_some());
    assert_eq!(
        state.settings().compress.default_format,
        lumen_core::ArchiveFormat::SevenZ
    );
    assert_eq!(
        state.settings().compress.default_level,
        CompressionLevel::Fast
    );
    assert_eq!(
        state.settings().last_create_dir,
        Some(temp.path().to_path_buf())
    );
    assert!(state.take_settings_dirty(), "确认创建设置后应标记为待落盘");
    assert!(!state.take_settings_dirty(), "取过一次后应复位");
}

#[test]
fn view_changes_are_marked_for_persistence() {
    let mut state = AppState::new();
    state.set_view_mode(lumen_core::ViewMode::List);
    assert!(state.take_settings_dirty());
    assert_eq!(
        state.settings().appearance.view_mode,
        lumen_core::ViewMode::List
    );

    state.toggle_inspector();
    assert!(state.take_settings_dirty());
    assert_eq!(
        state.settings().appearance.show_inspector,
        state.inspector_visible
    );
}
