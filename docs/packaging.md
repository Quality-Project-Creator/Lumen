# Lumen 三平台打包

本文说明 v0.2.1 起的发布产物怎么构建、命名规则、UPX 取舍，以及本地如何复现 CI 的打包与校验。
发布工作流是 [.github/workflows/release.yml](../.github/workflows/release.yml)，只在 `v*` tag 上触发。

## 1. 产物命名与大小

每个平台两个文件：安装包（推荐）+ 便携版。`SHA256SUMS.txt` 合并后固定 6 行。

| 平台 | 产物 | 说明 | 预计大小 |
| --- | --- | --- | --- |
| Windows x64 | `lumen-windows-x64-setup-v0.2.1.exe` | NSIS 安装程序 | 7–10 MB |
| Windows x64 | `lumen-windows-x64-v0.2.1.zip` | 便携版（UPX 后的 `lumen.exe` + README） | 10–13 MB |
| macOS arm64 | `lumen-macos-v0.2.1.dmg` | 含 `Lumen.app` 与 `/Applications` 链接 | 10–16 MB |
| macOS arm64 | `lumen-macos-v0.2.1.tar.gz` | 未压缩二进制 + `Lumen.app` | 11–16 MB |
| Linux x64 | `lumen-linux-x64-v0.2.1.AppImage` | desktop + hicolor 图标 | 10–12 MB |
| Linux x64 | `lumen-linux-x64-v0.2.1.tar.gz` | 单个可执行文件 + README | 9–11 MB |

> 估算依据：本地 0.2.1 release 二进制 28.6 MiB，UPX 5.3.1 压到 9.8 MiB（34.2%）；
> 用该二进制组装的 AppImage 实测 11 MiB、tar.gz 9.7 MiB；NSIS 用同尺寸输入实测 8.3 MB。
> Windows / macOS 的真实数字以 release 日志为准。

命名规则：

```
lumen-<platform>-<arch>-<kind>-<tag>
  platform: windows | macos | linux
  arch:     x64 | arm64（macOS runner 为 arm64，不再标 universal）
  kind:     setup（NSIS）/ 无（便携版）
  tag:      v0.2.1
```

## 2. 图标接线

| 平台 | 源文件 | 落点 | 发布断言 |
| --- | --- | --- | --- |
| Windows | `docs/brand/lumen-app-icon.ico` | 编译进 `lumen.exe`（资源 ID 1），由 `crates/lumen-app/icon.rc` + `build.rs` 完成 | PowerShell `[System.Drawing.Icon]::ExtractAssociatedIcon` 读回；尺寸 ≥32×32 且非空像素 >0，否则打印实际值并失败 |
| macOS | `docs/brand/lumen-app-icon.icns` | `Lumen.app/Contents/Resources/AppIcon.icns`；`Info.plist` 的 `CFBundleIconFile=AppIcon.icns`、`CFBundleIconName=AppIcon` | `plutil -lint`/`plutil -p` 读键、`file` 必须输出 `Mac OS X icon`、`iconutil -c iconset` 解出 16/32/128/256/512@2x |
| Linux | `docs/brand/png/transparent/lumen-icon-*.png` | AppImage 内 `usr/share/icons/hicolor/<size>x<size>/apps/lumen.png` + `.desktop` | 解包 AppImage 后逐尺寸 `test -f`，并用 `identify` 比对真实像素尺寸 |

Linux 二进制本身不嵌图标：桌面环境通过 `.desktop` 的 `Icon=lumen` 在 hicolor 主题里找图。
`packaging/linux/lumen.desktop` 是关键资产，AppImage 根目录还会放一份 `lumen.png`（256×256），
满足 AppImage 规范对 `<Icon>.png` 的要求。

### Windows 构建脚本

```toml
# crates/lumen-app/Cargo.toml
[target.'cfg(windows)'.build-dependencies]
embed-resource = "3.0.12"
```

```rust
// crates/lumen-app/build.rs（只在 Windows 宿主上执行）
embed_resource::compile("icon.rc", embed_resource::NONE)
    .manifest_required()
    .expect("编译 Windows 图标资源失败");
```

`icon.rc` 只有一行资源：`1 ICON "../../docs/brand/lumen-app-icon.ico"`。
`embed-resource` 是 MIT 许可证，已包含在 `deny.toml` 的白名单内。
Linux 上的 `cargo check --target x86_64-pc-windows-msvc` 不会尝试调用 `rc.exe`（`cfg(windows)` 包住），
所以交叉编译门禁不受影响。

## 3. 本地构建

### 3.1 通用

```bash
cargo build --release -p lumen --locked
# 产物：target/release/lumen（Linux/macOS）或 target\release\lumen.exe（Windows）
```

### 3.2 Linux：AppImage + tar.gz

工具：`imagemagick`（校验尺寸）、`desktop-file-utils`（校验 desktop）、`upx`、appimagetool 1.9.1。

```bash
VERSION=0.2.1
UPX_VERSION=5.3.1

mkdir -p dist build
cp target/release/lumen dist/lumen
curl -fsSL -o build/upx.tar.xz \
  "https://github.com/upx/upx/releases/download/v${UPX_VERSION}/upx-${UPX_VERSION}-amd64_linux.tar.xz"
tar -xJf build/upx.tar.xz -C build
UPX="build/upx-${UPX_VERSION}-amd64_linux/upx"
"$UPX" --best dist/lumen
"$UPX" -t dist/lumen

APPDIR=build/AppDir
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications"
install -m755 dist/lumen "$APPDIR/usr/bin/lumen"
install -m644 packaging/linux/lumen.desktop "$APPDIR/usr/share/applications/lumen.desktop"
cp "$APPDIR/usr/share/applications/lumen.desktop" "$APPDIR/lumen.desktop"
for size in 16 32 48 64 128 256 512 1024; do
  install -Dm644 "docs/brand/png/transparent/lumen-icon-${size}.png" \
    "$APPDIR/usr/share/icons/hicolor/${size}x${size}/apps/lumen.png"
done
install -m644 docs/brand/png/transparent/lumen-icon-256.png "$APPDIR/lumen.png"
cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/lumen" "$@"
EOF
chmod +x "$APPDIR/AppRun"

curl -fsSL -o build/appimagetool \
  "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"
chmod +x build/appimagetool
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 \
  build/appimagetool --no-appstream "$APPDIR" "dist/lumen-linux-x64-v${VERSION}.AppImage"

tar -czf "dist/lumen-linux-x64-v${VERSION}.tar.gz" -C dist lumen README.md
```

校验：

```bash
desktop-file-validate packaging/linux/lumen.desktop
cd dist && ./lumen-linux-x64-v0.2.1.AppImage --appimage-extract
find squashfs-root/usr/share/icons -type f | sort
```

### 3.3 macOS：.app + dmg

工具：Xcode Command Line Tools 自带的 `codesign`、`hdiutil`、`iconutil`、`plutil`。

```bash
VERSION=0.2.1
APP=dist/Lumen.app
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/lumen "$APP/Contents/MacOS/lumen"
cp docs/brand/lumen-app-icon.icns "$APP/Contents/Resources/AppIcon.icns"
# Info.plist 见 release.yml（含 CFBundleIconFile / CFBundleIconName）
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"

mkdir -p dist/dmg
cp -R "$APP" dist/dmg/
ln -s /Applications dist/dmg/Applications
hdiutil create -volname "Lumen" -srcfolder dist/dmg -ov -format UDZO \
  "dist/lumen-macos-v${VERSION}.dmg"
hdiutil verify "dist/lumen-macos-v${VERSION}.dmg"
```

### 3.4 Windows：NSIS

工具：`makensis`（`choco install nsis`）、UPX 5.3.1 win64。

```powershell
$VERSION = "0.2.1"
upx --best dist\lumen.exe
upx -t dist\lumen.exe
makensis -V3 `
  -DVERSION=$VERSION `
  -DEXE="$(Resolve-Path dist\lumen.exe).Path" `
  -DOUTFILE="$(Join-Path (Get-Location) 'dist\lumen-windows-x64-setup-v0.2.1.exe')" `
  -DICON="$(Resolve-Path docs\brand\lumen-app-icon.ico).Path" `
  packaging\windows\lumen.nsi
```

只检查脚本语法（不产出正式安装包）也可以：在 Linux 上安装 `nsis` 后，用任意 PE 文件当 `-DEXE`
跑一遍 `makensis`，本仓库的本地验证就是这么做的。

## 4. UPX 取舍

| 项 | 决定与原因 |
| --- | --- |
| 版本 | 固定 `5.3.1`，从 GitHub Releases 下载，不使用包管理器的「最新版」；避免上游改名/换行为导致发布随机失败 |
| 范围 | 只压 Windows `lumen.exe`、Linux `lumen` 可执行文件 |
| 不压 macOS | UPX 会破坏 Mach-O 代码签名与公证；且 UPX 不支持 arm64 Mach-O。macOS runner 是 arm64，压了也跑不起来 |
| 不压 NSIS | 安装包自带 LZMA 自解压头，二次 UPX 收益很小，且容易被杀软启发式误报 |
| 校验 | 压缩后 `upx -t`；压缩率（压缩后/原始）< 70% 为达标，≥70% 打 `::warning::` 但不让 release 变红 |
| 风险 | Windows 上 UPX 过的程序可能被个别杀软误报；介意时自行从源码构建 |

## 5. 发布流程与校验

1. 合并到 `main`，CI 全绿；
2. 打 annotated tag：`git tag -a v0.2.1 -m "Lumen v0.2.1"` 并推送；
3. `release.yml` 三平台并行构建，各自跑本平台断言，再写 `SHA256SUMS-<os>.txt`；
4. `publish` job 合并成 6 行 `SHA256SUMS.txt`，用 `softprops/action-gh-release` 建 **draft** release；
5. 下载附件核对三平台校验和，然后手动 publish：

```bash
gh release download v0.2.1
sha256sum -c SHA256SUMS.txt
gh api -X PATCH /repos/Quality-Project-Creator/Lumen/releases/<id> -f draft=false
```

工作流中的硬断言（失败即红）：

- Linux：AppImage 存在且可执行；解包后 `AppRun`/`usr/bin/lumen`/desktop 存在；
  `Icon=lumen` 与 `Categories=Utility;Archiving;` 精确匹配；8 个 hicolor 尺寸存在且像素尺寸正确；
  `desktop-file-validate` 原生通过。
- macOS：`Info.plist` 可解析、两个图标键值正确、`AppIcon.icns` 存在且被 `file` 识别为 `Mac OS X icon`、
  `iconutil` 能解出 5 个代表尺寸。
- Windows：`ExtractAssociatedIcon` 读回图标（尺寸与非空像素）、`upx -t`、`makensis` 退出码、
  安装包存在且 >1 MB。

> 规格文本里的 `Archiver` 不是 freedesktop 注册类别，实现采用注册名 `Archiving`。

## 6. 本地验证清单

| 项 | 命令 |
| --- | --- |
| workflow YAML 可解析 | `python3 -c "import yaml; yaml.safe_load(open('.github/workflows/release.yml'))"` |
| NSIS 脚本语法 | `makensis -V3 -DVERSION=0.2.1 -DEXE=<任意exe> -DOUTFILE=/tmp/setup.exe -DICON=docs/brand/lumen-app-icon.ico packaging/windows/lumen.nsi` |
| desktop 文件 | `desktop-file-validate packaging/linux/lumen.desktop`（应无输出） |
| 图标尺寸 | `identify docs/brand/png/transparent/lumen-icon-*.png`、`magick identify docs/brand/lumen-app-icon.ico` |
| 版本一致性 | `Cargo.toml` 与 `Cargo.lock` 的五个内部 crate 均为 0.2.1 |
| 代码门禁 | `fmt` / `clippy -D warnings` / `test` / `build` / `deny` / `doc`，全部 `--locked` |
