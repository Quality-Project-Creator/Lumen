#!/usr/bin/env python3
"""生成 E2E 用的压缩包样本与期望清单（独立于应用代码）。

设计约束：
- 只用标准库 + 系统 `7z`（生成 7Z 与加密样本）；不调用 Lumen CLI。
- 每个样本都写入 `manifest.json`：条目名、大小、SHA256、空目录，
  E2E 用它对解压产物做逐条目比对（报告要求“校验所有内容”）。
- 文件名覆盖中文、空格、emoji、空文件、空目录、深层路径。

用法：python tests/e2e/make_data.py <输出目录> [--7z PATH]
"""

from __future__ import annotations

import bz2
import gzip
import hashlib
import json
import lzma
import os
import random
import shutil
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

# 1×1 透明 PNG（图片预览用例）。
PNG_BYTES = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4"
    "890000000d49444154789c6360000002000154a24f5f0000000049454e44ae42"
    "6082"
)

SRC_FILES = {
    "readme.txt": "Lumen 测试包 / hello world\n第二行：中文、空格 与 emoji 📦\n".encode(),
    "a.txt": b"plain text\n",
    "empty.txt": b"",
    "中文 空格.txt": "中文文件名内容\n".encode(),
    "emoji-📦.txt": "emoji name\n".encode(),
    "sub/b.txt": b"nested file\n",
    "sub/更深/层级.txt": "深路径\n".encode(),
    "image.png": PNG_BYTES,
}

EXTRA_MANY_DIRS = 30
FILES_PER_MANY_DIR = 50


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def find_7z(explicit: str | None) -> str | None:
    if explicit:
        return explicit if Path(explicit).exists() else None
    for name in ("7z", "7zz", "7za", "7z.exe"):
        found = shutil.which(name)
        if found:
            return found
    return None


def write_sources(root: Path) -> None:
    src = root / "src"
    for name, data in SRC_FILES.items():
        path = src / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    (src / "空目录").mkdir(parents=True, exist_ok=True)


def write_cancel_source(root: Path, size: int = 96 * 1024 * 1024) -> None:
    """取消用例的输入：不可压缩的伪随机数据（LZMA2/deflate 都要花时间）。"""
    src = root / "src-cancel"
    src.mkdir(parents=True, exist_ok=True)
    rng = random.Random(20261220)
    with (src / "big.bin").open("wb") as handle:
        remaining = size
        while remaining > 0:
            chunk = bytes(rng.getrandbits(8) for _ in range(min(1 << 20, remaining)))
            handle.write(chunk)
            remaining -= len(chunk)


def write_crc_corrupt(path: Path) -> None:
    """合法 ZIP 目录 + 被改坏的数据区：打开正常，读取时 CRC 不匹配。"""
    marker = b"LUMEN-CRC-PROBE"
    payload = marker + b"A" * 4096
    with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as zf:
        info = zipfile.ZipInfo("probe.txt")
        info.compress_type = zipfile.ZIP_STORED
        info.external_attr = 0o644 << 16
        zf.writestr(info, payload)
    data = path.read_bytes()
    start = data.index(marker) + len(marker)
    # 只改数据区，不动本地头/中央目录：读目录仍成功，读条目才报 CRC 错误。
    corrupted = bytearray(data)
    for offset in range(start, start + 64):
        corrupted[offset] ^= 0xFF
    path.write_bytes(bytes(corrupted))


def add_zip_file(zf: zipfile.ZipFile, name: str, data: bytes) -> None:
    info = zipfile.ZipInfo(name)
    info.compress_type = zipfile.ZIP_DEFLATED
    info.external_attr = 0o644 << 16
    zf.writestr(info, data)


def build_zip(path: Path, files: dict[str, bytes], dirs: list[str] | None = None) -> None:
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as zf:
        for name in dirs or []:
            zf.writestr(zipfile.ZipInfo(name.rstrip("/") + "/"), b"")
        for name, data in files.items():
            add_zip_file(zf, name, data)


def build_tar(path: Path, mode: str, files: dict[str, bytes], dirs: list[str]) -> None:
    with tarfile.open(path, mode) as tf:
        for name in dirs:
            info = tarfile.TarInfo(name)
            info.type = tarfile.DIRTYPE
            info.mode = 0o755
            info.mtime = 1_700_000_000
            tf.addfile(info)
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o644
            info.mtime = 1_700_000_000
            import io

            tf.addfile(info, io.BytesIO(data))


def run_7z(sevenzip: str, args: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess:
    result = subprocess.run(
        [sevenzip, *args],
        cwd=str(cwd) if cwd else None,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"7z 失败: {' '.join(args)}\n{result.stdout}")
    return result


def entry_list(files: dict[str, bytes], dirs: list[str]) -> list[dict]:
    entries = []
    for name in dirs:
        entries.append({"path": name.rstrip("/") + "/", "size": 0, "sha256": None, "dir": True})
    for name, data in sorted(files.items()):
        entries.append(
            {"path": name, "size": len(data), "sha256": sha256(data), "dir": False}
        )
    return entries


def main() -> int:
    out = Path(sys.argv[1] if len(sys.argv) > 1 else "e2e-data").resolve()
    sevenzip = find_7z(sys.argv[2] if len(sys.argv) > 2 else None)
    out.mkdir(parents=True, exist_ok=True)
    archives = out / "archives"
    archives.mkdir(exist_ok=True)
    write_sources(out)
    src = out / "src"
    write_cancel_source(out)

    dirs = ["空目录/"]
    basic_files = dict(SRC_FILES)
    manifest: dict = {
        "sources": {"src": str(src), "src-cancel": str(out / "src-cancel")},
        "archives": {},
        "sevenzip": sevenzip,
    }

    # ZIP 家族
    build_zip(archives / "basic.zip", basic_files, dirs)
    build_tar(archives / "basic.tar", "w", basic_files, dirs)
    build_tar(archives / "basic.tar.gz", "w:gz", basic_files, dirs)
    build_tar(archives / "basic.tar.bz2", "w:bz2", basic_files, dirs)
    build_tar(archives / "basic.tar.xz", "w:xz", basic_files, dirs)

    manifest["archives"]["basic.zip"] = entry_list(basic_files, dirs)
    for name in ("basic.tar", "basic.tar.gz", "basic.tar.bz2", "basic.tar.xz"):
        manifest["archives"][name] = entry_list(basic_files, dirs)

    # 7Z（有 7z 才生成）
    if sevenzip:
        for name in ("basic.7z", "encrypted-header.7z", "encrypted.zip"):
            target = archives / name
            if target.exists():
                target.unlink()
        run_7z(sevenzip, ["a", "-t7z", "-bd", "-y", str(archives / "basic.7z"), "."], cwd=src)
        manifest["archives"]["basic.7z"] = entry_list(basic_files, dirs)

        # 加密 ZIP（7z 默认 ZipCrypto）：正确密码可以打开并解压。
        run_7z(
            sevenzip,
            [
                "a",
                "-tzip",
                "-bd",
                "-y",
                "-psecret123",
                str(archives / "encrypted.zip"),
                ".",
            ],
            cwd=src,
        )
        manifest["archives"]["encrypted.zip"] = {
            "entries": entry_list(basic_files, dirs),
            "password": "secret123",
        }

        # 头部加密 7Z（-mhe=on）：没有密码连目录都读不出来。
        run_7z(
            sevenzip,
            [
                "a",
                "-t7z",
                "-bd",
                "-y",
                "-psecret123",
                "-mhe=on",
                str(archives / "encrypted-header.7z"),
                ".",
            ],
            cwd=src,
        )
        manifest["archives"]["encrypted-header.7z"] = {
            "entries": entry_list(basic_files, dirs),
            "password": "secret123",
            "header_encrypted": True,
        }

    # 单文件压缩流
    single = SRC_FILES["readme.txt"]
    (archives / "single.txt").write_bytes(single)
    (archives / "single.txt.gz").write_bytes(gzip.compress(single, mtime=1_700_000_000))
    (archives / "single.txt.bz2").write_bytes(bz2.compress(single))
    (archives / "single.txt.xz").write_bytes(lzma.compress(single))
    for name in ("single.txt.gz", "single.txt.bz2", "single.txt.xz"):
        manifest["archives"][name] = [
            {"path": "single.txt", "size": len(single), "sha256": sha256(single), "dir": False}
        ]

    # 空包 / 只有空目录
    build_zip(archives / "empty.zip", {}, [])
    manifest["archives"]["empty.zip"] = []
    build_zip(archives / "dirs-only.zip", {}, ["folder/", "folder/sub/"])
    manifest["archives"]["dirs-only.zip"] = entry_list({}, ["folder/", "folder/sub/"])

    # CRC 损坏但目录可读：手动校验用例（VF-01）
    write_crc_corrupt(archives / "crc-corrupt.zip")
    manifest["archives"]["crc-corrupt.zip"] = {"corrupt_entry": True}

    # 损坏包 / 不支持格式
    (archives / "corrupt.zip").write_bytes(b"PK\x03\x04" + bytes(random.Random(7).randrange(256) for _ in range(180)))
    manifest["archives"]["corrupt.zip"] = {"corrupt": True}
    (archives / "unsupported.rar").write_bytes(b"Rar!\x1a\x07\x00" + b"\x00" * 64)
    manifest["archives"]["unsupported.rar"] = {"unsupported": True}

    # zip-slip：4 个越界条目 + 1 个安全条目
    with zipfile.ZipFile(archives / "zipslip.zip", "w") as zf:
        for name in ("../evil.txt", "..\\evil2.txt", "C:\\temp\\evil3.txt", "/abs/evil4.txt"):
            add_zip_file(zf, name, b"escape attempt\n")
        add_zip_file(zf, "safe.txt", b"safe\n")
    manifest["archives"]["zipslip.zip"] = entry_list({"safe.txt": b"safe\n"}, [])

    # 1500 项（30 个目录 × 50 个文件）
    many: dict[str, bytes] = {}
    for dir_index in range(1, EXTRA_MANY_DIRS + 1):
        for file_index in range(1, FILES_PER_MANY_DIR + 1):
            name = f"dir{dir_index:02d}/file{file_index:03d}.txt"
            many[name] = f"content {dir_index}-{file_index}\n".encode()
    build_zip(archives / "many1500.zip", many, [])
    manifest["archives"]["many1500.zip"] = entry_list(many, [])

    # 嵌套压缩包：outer.zip 里放 inner.zip
    inner_path = out / "inner.zip"
    build_zip(inner_path, {"deep.txt": b"inner deep\n"}, [])
    outer_files = {"inner.zip": inner_path.read_bytes(), "外层说明.txt": "外层\n".encode()}
    build_zip(archives / "outer-with-inner.zip", outer_files, [])
    manifest["archives"]["outer-with-inner.zip"] = entry_list(outer_files, [])
    manifest["archives"]["outer-with-inner.zip#inner"] = [
        {"path": "deep.txt", "size": 11, "sha256": sha256(b"inner deep\n"), "dir": False}
    ]
    inner_path.unlink()

    # 目录浏览用例
    build_zip(archives / "nested-dir.zip", {"folder/sub/file.txt": b"deep file\n"}, ["folder/", "folder/sub/"])
    manifest["archives"]["nested-dir.zip"] = entry_list(
        {"folder/sub/file.txt": b"deep file\n"}, ["folder/", "folder/sub/"]
    )

    (out / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    print(f"样本已生成：{archives}（7z: {sevenzip or '未找到，7Z/加密用例会标 SKIP'}）")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
