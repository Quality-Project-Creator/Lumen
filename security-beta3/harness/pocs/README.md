# PoC 样本说明

这些样本由 `audit-harness/examples/make_pocs.rs` 生成（`tar-xz-bomb.tar.xz` /
`tar-gz-bomb.tar.gz` / `tar-xz-block-600m.tar.xz` 由系统 `xz` / `gzip` 生成），
仅用于本地安全验证。**不要在不受控环境中解压。**

| 样本 | 用途 | 首轮结果 | 第二轮（修复后）结果 |
| --- | --- | --- | --- |
| `dotdot/...zip` | LS-01：文件名 stem 为 `..`，触发 `create_subfolder` 越级 | 解压到选择目录的上一级 | **已修复**：回退为不建子文件夹，所有内容留在所选目录内 |
| `slip.zip` | ZIP 路径穿越变体 | 全部 `EX-03`，无文件逃逸 | 保持拦截 |
| `slip.7z` | 7Z 路径穿越 | 3 个 `EX-03`，`ok.txt` 正常 | 保持拦截 |
| `symlink-parent.zip` | 符号链接目录 + 文件 | 链接不落盘，文件在目标根内 | 保持拦截 |
| `tar-links.tar` | TAR 符号链接/硬链接/绝对路径 | 全部拦截 | 保持拦截 |
| `zip-bomb-64m.zip` | 64 MiB 零、约 65 KB | 无比例/总量提示 | 在预算内（预算约 200 MiB），仍受总量/单条/比例上限约束 |
| `deep-path-8192.zip` | 8192 层路径、约 32 KB | 打开约 9 秒 / 136 MB | **已修复**：11.8 ms 内以 `OPEN-06` 拒绝，常量内存 |
| `tar-xz-bomb.tar.xz` | 9,968 B → 67 MB | 打开即写 67 MB 临时文件、134 MB RSS | 第二轮：磁盘有界但 RSS 135 MB；**第三轮：0.6–0.8 s 拒绝，RSS 37 MB** |
| `tar-xz-block-600m.tar.xz` | 91,648 B → 600 MB 单块 | — | 第二轮：RSS 1.23 GB / 11.4 s；**第三轮：0.43 s 拒绝，RSS 4.6 MB，无残留** |
| `tar-gz-bomb.tar.gz` | 65 KB → 67 MB | 打开阶段扫描 89 ms | GZ 为流式扫描，无整块物化 |
| `duplicate-entries.zip` | 两个同名 `a.txt` | 只列出 1 条，读取后一份 | 行为不变（LS-11，低） |

`...zip` 是合法 Linux 文件名（三个点 + zip），在 Windows 资源管理器中无法直接创建，
但可以通过下载/解压/脚本生成；攻击者投递的文件不受此限制。

SHA-256 见 `../evidence/pocs-sha256.txt`。
