# Lumen v0.2.1 发布说明：打包与图标

| 项目 | 内容 |
| --- | --- |
| 版本 | `0.2.1`（版本列车第三站，功能与 0.2.0 一致） |
| 主题 | 打包与图标 |
| 平台 | Windows x64 / macOS（Apple Silicon）/ Linux x64 |
| 产物 | 每平台一个安装包 + 一个便携版，共 6 个文件 |

0.2.1 不新增压缩功能，目标是把 0.2.0 的能力做成**能安装、有图标、可校验**的桌面应用：
图标不再只躺在 `docs/brand/`，而是真正进入 exe、.app 和 AppImage；三个平台各有自己的安装形态。

## 下载哪个文件

| 平台 | 安装包（推荐） | 便携版 |
| --- | --- | --- |
| Windows x64 | `lumen-windows-x64-setup-v0.2.1.exe` | `lumen-windows-x64-v0.2.1.zip` |
| macOS（Apple Silicon） | `lumen-macos-v0.2.1.dmg` | `lumen-macos-v0.2.1.tar.gz` |
| Linux x64 | `lumen-linux-x64-v0.2.1.AppImage` | `lumen-linux-x64-v0.2.1.tar.gz` |

- **安装包**会写系统集成：快捷方式、卸载项；Windows 安装时可选把 Lumen 加入
  `.zip/.7z/.tar/.gz/.tgz/.bz2/.xz/.zst` 的「打开方式」（只写 `OpenWithProgids`，**不修改默认程序**）。
- **便携版**不碰系统目录与注册表：Windows 解压即用，Linux `chmod +x` 后运行，macOS 解压得到 `Lumen.app`。

`SHA256SUMS.txt` 共 6 行（3 平台 × 2 个文件）。校验方式：

```bash
sha256sum -c SHA256SUMS.txt           # Linux
shasum -a 256 -c SHA256SUMS.txt       # macOS
Get-FileHash <文件> -Algorithm SHA256  # Windows PowerShell
```

## 图标

| 平台 | 接线方式 | 发布流程中的断言 |
| --- | --- | --- |
| Windows | `crates/lumen-app/icon.rc` + `embed-resource`，资源 ID 1 | PowerShell `[System.Drawing.Icon]::ExtractAssociatedIcon` 读回 exe 图标，检查尺寸 ≥32×32 且非空像素 >0 |
| macOS | `Lumen.app/Contents/Resources/AppIcon.icns`，`Info.plist` 写 `CFBundleIconFile=AppIcon.icns`、`CFBundleIconName=AppIcon` | `plutil -p` 读键值 + `file` 识别为 `Mac OS X icon` + `iconutil` 解出多尺寸 PNG |
| Linux | 二进制不嵌图标；`.desktop` 写 `Icon=lumen`，AppImage 内装 hicolor 16–1024 PNG | 解包 AppImage，逐尺寸 `test -f` + ImageMagick `identify` 校验实际像素尺寸 |

任何一条断言失败都会输出实际值（读到的尺寸、缺少的路径、plist 实际内容）并让 release 变红。

## 安装包细节

### Windows：NSIS

- 安装目录可选，默认 `%ProgramFiles%\Lumen`；
- 开始菜单文件夹 + 桌面快捷方式；
- `uninstall.exe` 与
  `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\Lumen` 卸载项（显示名、版本、发布者、
  图标、安装位置、静默卸载命令、EstimatedSize）；
- 可选文件关联：为每种扩展名注册 `Lumen.<ext>` ProgID，并写入
  `HKLM\Software\Classes\.<ext>\OpenWithProgids`，**不设置** `.zip` 等键的默认值；
- 安装包本身不再用 UPX 压缩（自解压头被杀软误报的收益比很差）。

### Linux：AppImage

- `AppDir/usr/bin/lumen`（UPX 压缩后的二进制）、`AppRun`、`usr/share/applications/lumen.desktop`、
  `usr/share/icons/hicolor/<size>x<size>/apps/lumen.png`；
- 用固定版本 appimagetool 1.9.1 生成，`ARCH=x86_64`；
- 运行时需要 FUSE；无 FUSE 的环境可用 `./lumen-*.AppImage --appimage-extract-and-run`；
- 保留 `tar.gz` 便携版（仅二进制 + README）。

### macOS：dmg

- `Lumen.app` + `/Applications` 软链接，`hdiutil create -format UDZO`，生成后 `hdiutil verify`；
- ad-hoc 签名：`codesign --force --deep --sign -`；不做公证、不使用开发者证书；
- **不使用 UPX**：会破坏签名/公证，且 UPX 不支持 arm64 Mach-O。

## UPX 取舍

| 项目 | 决定 |
| --- | --- |
| 版本 | 固定 `5.3.1`，从 GitHub Releases 下载预编译二进制，不用包管理器的最新版 |
| 范围 | 只压 Windows `lumen.exe` 与 Linux `lumen` 可执行文件 |
| 校验 | 压缩后 `upx -t`；体积需小于原体积的 70%，否则 `::warning::` 告警但不让 release 变红 |
| 不压 | macOS 二进制、NSIS 安装包、AppImage 本身 |
| 风险 | Windows 上可能被杀软启发式误报；Linux 上极老内核/特殊内核可能不兼容。介意时请用未压缩的便携版来源自行构建 |

## 本地构建（不需要 CI）

前置：Rust stable；Linux 另需 GPUI 依赖与 `imagemagick`、`desktop-file-utils`、`nsis`（可选）、`upx`（可选）。
完整命令见 [docs/packaging.md](packaging.md)。最短路径：

```bash
cargo build --release -p lumen --locked

# Linux
upx --best target/release/lumen
# 按 docs/packaging.md 组装 AppDir 后：
ARCH=x86_64 appimagetool AppDir lumen-linux-x64-v0.2.1.AppImage

# macOS
codesign --force --deep --sign - Lumen.app
hdiutil create -volname Lumen -srcfolder dmg -ov -format UDZO lumen-macos-v0.2.1.dmg

# Windows（PowerShell）
upx --best target\release\lumen.exe
makensis /DVERSION=0.2.1 /DEXE=target\release\lumen.exe `
         /DOUTFILE=lumen-windows-x64-setup-v0.2.1.exe `
         /DICON=docs\brand\lumen-app-icon.ico packaging\windows\lumen.nsi
```

## 已知限制

- Windows 安装包未签名：SmartScreen 可能提示「未知发布者」；
- macOS 未公证：首次打开需在「隐私与安全性」中放行；
- Linux 桌面文件使用注册类别 `Categories=Utility;Archiving;`（规格文本里的 `Archiver` 非注册类别）；
- 文件关联是可选项，且只影响「打开方式」，不会成为默认程序；
- AppImage 使用 UPX 压缩后的二进制，个别安全软件可能对 UPX 报启发式告警。

## 验证状态

- 本地已通过：workflow YAML 解析、`makensis` 语法编译（Linux 版 NSIS 3.11）、`desktop-file-validate`
  结构检查、图标尺寸/ICNS/ICO 检查、版本一致性、门禁六件套（fmt/clippy/test/build/deny/doc，均 `--locked`）。
- 只能等 tag 触发后验证：Windows 真机图标读回、NSIS 安装/卸载、macOS `codesign`/`hdiutil`、
  AppImage 解包断言与三平台产物校验和。
