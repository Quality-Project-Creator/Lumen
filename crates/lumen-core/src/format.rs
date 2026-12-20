//! 格式识别与呈现元数据。
//!
//! v0.1-beta 能力边界（见 `docs/architecture.md` 的格式矩阵）：
//! - 读写：ZIP
//! - 只读：7Z、TAR/GZ/BZ2/XZ（含 .tar.gz 等组合）
//! - 仅识别、明确不支持：RAR、ISO、CAB 等（返回 `OPEN-03`，不猜测、不静默失败）

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 压缩包格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArchiveFormat {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    Gzip,
    Bzip2,
    Xz,
    Rar,
    Iso,
    Unknown,
}

impl ArchiveFormat {
    /// 界面上「格式行」的文案。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Zip => "ZIP 压缩包",
            Self::SevenZ => "7Z 压缩包",
            Self::Tar => "TAR 归档",
            Self::TarGz => "TAR.GZ 归档",
            Self::TarBz2 => "TAR.BZ2 归档",
            Self::TarXz => "TAR.XZ 归档",
            Self::Gzip => "GZ 压缩流",
            Self::Bzip2 => "BZ2 压缩流",
            Self::Xz => "XZ 压缩流",
            Self::Rar => "RAR 压缩包",
            Self::Iso => "ISO 映像",
            Self::Unknown => "未知格式",
        }
    }

    /// 主扩展名（用于创建时的默认文件名）。
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZ => "7z",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::TarBz2 => "tar.bz2",
            Self::TarXz => "tar.xz",
            Self::Gzip => "gz",
            Self::Bzip2 => "bz2",
            Self::Xz => "xz",
            Self::Rar => "rar",
            Self::Iso => "iso",
            Self::Unknown => "",
        }
    }

    /// 规格 4.4 的格式主色，用于图标与角标。
    pub const fn color_hex(self) -> u32 {
        match self {
            Self::Zip => 0x7B61D6,
            Self::SevenZ => 0x3E7BD6,
            Self::Rar => 0xC0504D,
            Self::Tar | Self::TarGz | Self::TarBz2 | Self::TarXz => 0xD08A2E,
            Self::Gzip => 0x3E9D6B,
            Self::Xz | Self::Bzip2 => 0x2E8C99,
            Self::Iso => 0x6B7280,
            Self::Unknown => 0x9C9AA6,
        }
    }

    /// 能否创建（v0.2.0：ZIP 与 7Z）。
    pub const fn can_create(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZ)
    }

    /// 创建面板可选的格式（顺序即展示顺序）。
    ///
    /// UI 只遍历这个列表，不再硬编码「ZIP / 7Z 后续版本支持」这类假选项（AC-01）。
    pub const fn creatable() -> &'static [ArchiveFormat] {
        &[Self::Zip, Self::SevenZ]
    }

    /// 该格式支持的加密方式文案；不支持加密的格式返回 `None`。
    pub const fn encryption_label(self) -> Option<&'static str> {
        match self {
            Self::Zip | Self::SevenZ => Some("AES-256"),
            _ => None,
        }
    }

    /// 创建时默认使用的压缩方法文案（检查器/面板展示用）。
    pub const fn create_method_label(self) -> &'static str {
        match self {
            Self::Zip => "Deflate",
            Self::SevenZ => "LZMA2",
            _ => "—",
        }
    }

    /// 能否写入/编辑（v0.1 全部只读）。
    pub const fn is_writable(self) -> bool {
        false
    }

    /// 该格式是否需要先解包一层才能读目录。
    pub const fn is_compound(self) -> bool {
        matches!(self, Self::TarGz | Self::TarBz2 | Self::TarXz)
    }

    /// 是否是「只有一个成员」的压缩流（GZ / BZ2 / XZ）。
    ///
    /// 这类格式的头部不一定声明解压后大小，界面对未知大小显示「—」而不是 0 B。
    pub const fn is_single_stream(self) -> bool {
        matches!(self, Self::Gzip | Self::Bzip2 | Self::Xz)
    }

    /// 简短格式名（错误文案用，避免把所有格式都说成 ZIP）。
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::SevenZ => "7Z",
            Self::Tar => "TAR",
            Self::TarGz => "TAR.GZ",
            Self::TarBz2 => "TAR.BZ2",
            Self::TarXz => "TAR.XZ",
            Self::Gzip => "GZ",
            Self::Bzip2 => "BZ2",
            Self::Xz => "XZ",
            Self::Rar => "RAR",
            Self::Iso => "ISO",
            Self::Unknown => "未知",
        }
    }

    /// 单文件压缩流的内部成员显示名（去掉压缩后缀）。
    pub fn stream_member_name(self, path: &Path) -> String {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match self {
            Self::Gzip => strip_suffixes(&file_name, &[".gz", ".gzip"]),
            Self::Bzip2 => strip_suffixes(&file_name, &[".bz2", ".bzip2"]),
            Self::Xz => strip_suffixes(&file_name, &[".xz", ".lzma"]),
            _ => file_name,
        }
    }

    /// 仅按文件名推断（用于没有 magic 的快捷路径与文件关联）。
    pub fn from_path(path: &Path) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        Self::from_file_name(&name)
    }

    /// 仅按文件名推断；`name` 需已小写（调用方负责）。
    pub fn from_file_name(name: &str) -> Self {
        const PAIRS: [(&str, ArchiveFormat); 20] = [
            (".tar.gz", ArchiveFormat::TarGz),
            (".tgz", ArchiveFormat::TarGz),
            (".tar.bz2", ArchiveFormat::TarBz2),
            (".tbz2", ArchiveFormat::TarBz2),
            (".tbz", ArchiveFormat::TarBz2),
            (".tar.xz", ArchiveFormat::TarXz),
            (".txz", ArchiveFormat::TarXz),
            (".tar", ArchiveFormat::Tar),
            (".zip", ArchiveFormat::Zip),
            (".zipx", ArchiveFormat::Zip),
            (".jar", ArchiveFormat::Zip),
            (".apk", ArchiveFormat::Zip),
            (".7z", ArchiveFormat::SevenZ),
            (".rar", ArchiveFormat::Rar),
            (".cbr", ArchiveFormat::Rar),
            (".iso", ArchiveFormat::Iso),
            (".gz", ArchiveFormat::Gzip),
            (".bz2", ArchiveFormat::Bzip2),
            (".xz", ArchiveFormat::Xz),
            (".lzma", ArchiveFormat::Xz),
        ];
        for (suffix, format) in PAIRS {
            if name.ends_with(suffix) {
                return format;
            }
        }
        Self::Unknown
    }

    /// 综合 magic 与扩展名判断。
    ///
    /// magic 优先，但「GZ/BZ2/XZ 魔法 + .tar.* 扩展名」按组合格式处理，
    /// 因为 GZ 既可能是单文件流，也可能是 tar 的外层。
    pub fn detect(path: &Path, magic: &[u8]) -> Self {
        let by_ext = Self::from_path(path);
        let by_magic = Self::from_magic(magic);
        match (by_magic, by_ext) {
            (Self::Gzip, Self::TarGz) | (Self::Bzip2, Self::TarBz2) | (Self::Xz, Self::TarXz) => {
                by_ext
            }
            (Self::Tar, Self::TarGz) | (Self::Tar, Self::TarBz2) | (Self::Tar, Self::TarXz) => {
                by_ext
            }
            (Self::Unknown, _) => by_ext,
            (format, _) => format,
        }
    }

    /// 仅按 magic 判断。
    pub fn from_magic(magic: &[u8]) -> Self {
        if magic.starts_with(b"PK\x03\x04")
            || magic.starts_with(b"PK\x05\x06")
            || magic.starts_with(b"PK\x07\x08")
        {
            return Self::Zip;
        }
        if magic.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
            return Self::SevenZ;
        }
        if magic.starts_with(b"Rar!\x1A\x07") {
            return Self::Rar;
        }
        if magic.starts_with(&[0x1F, 0x8B]) {
            return Self::Gzip;
        }
        if magic.starts_with(b"BZh") {
            return Self::Bzip2;
        }
        if magic.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
            return Self::Xz;
        }
        if magic.len() > 262 && &magic[257..262] == b"ustar" {
            return Self::Tar;
        }
        if magic.len() > 32774 && &magic[32769..32774] == b"CD001" {
            return Self::Iso;
        }
        Self::Unknown
    }

    /// 可以在「打开」对话框里列出的扩展名（供文件选择器使用）。
    pub const fn openable_extensions() -> &'static [&'static str] {
        &[
            "zip", "zipx", "jar", "apk", "7z", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz",
            "rz", "iso",
        ]
    }
}

fn strip_suffixes(name: &str, suffixes: &[&str]) -> String {
    let lower = name.to_ascii_lowercase();
    for suffix in suffixes {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn detect_prefers_magic() {
        let path = PathBuf::from("a.txt");
        assert_eq!(
            ArchiveFormat::detect(&path, b"PK\x03\x04rest"),
            ArchiveFormat::Zip
        );
        assert_eq!(
            ArchiveFormat::detect(&path, &[0xFD, b'7', b'z', b'X', b'Z', 0]),
            ArchiveFormat::Xz
        );
    }

    #[test]
    fn gzip_magic_with_tar_extension_is_tar_gz() {
        let path = PathBuf::from("photos.tar.gz");
        assert_eq!(
            ArchiveFormat::detect(&path, &[0x1F, 0x8B, 0x08]),
            ArchiveFormat::TarGz
        );
    }

    #[test]
    fn unknown_magic_falls_back_to_extension() {
        let path = PathBuf::from("archive.7z");
        assert_eq!(
            ArchiveFormat::detect(&path, b"nonsense"),
            ArchiveFormat::SevenZ
        );
    }

    #[test]
    fn extensions_cover_compound_names() {
        assert_eq!(
            ArchiveFormat::from_file_name("backup.tar.bz2"),
            ArchiveFormat::TarBz2
        );
        assert_eq!(
            ArchiveFormat::from_file_name("backup.tgz"),
            ArchiveFormat::TarGz
        );
        assert_eq!(
            ArchiveFormat::from_file_name("photo.jpeg"),
            ArchiveFormat::Unknown
        );
    }

    #[test]
    fn stream_member_strips_compression_suffix() {
        let format = ArchiveFormat::Gzip;
        assert_eq!(
            format.stream_member_name(Path::new("/tmp/report.csv.gz")),
            "report.csv"
        );
    }

    #[test]
    fn zip_and_sevenz_are_creatable_others_are_not() {
        assert!(ArchiveFormat::Zip.can_create());
        assert!(ArchiveFormat::SevenZ.can_create());
        for format in [
            ArchiveFormat::Tar,
            ArchiveFormat::TarGz,
            ArchiveFormat::Rar,
            ArchiveFormat::Iso,
            ArchiveFormat::Unknown,
        ] {
            assert!(!format.can_create(), "{format:?} 不应可创建");
        }
        assert_eq!(
            ArchiveFormat::creatable(),
            &[ArchiveFormat::Zip, ArchiveFormat::SevenZ]
        );
    }

    #[test]
    fn created_archive_extensions_follow_format() {
        assert_eq!(ArchiveFormat::Zip.extension(), "zip");
        assert_eq!(ArchiveFormat::SevenZ.extension(), "7z");
        assert_eq!(ArchiveFormat::Zip.create_method_label(), "Deflate");
        assert_eq!(ArchiveFormat::SevenZ.create_method_label(), "LZMA2");
    }

    #[test]
    fn only_zip_and_sevenz_offer_encryption() {
        assert_eq!(ArchiveFormat::Zip.encryption_label(), Some("AES-256"));
        assert_eq!(ArchiveFormat::SevenZ.encryption_label(), Some("AES-256"));
        assert_eq!(ArchiveFormat::Tar.encryption_label(), None);
        assert_eq!(ArchiveFormat::Xz.encryption_label(), None);
    }
}
