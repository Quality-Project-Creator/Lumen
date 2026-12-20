# ADR-0003：压缩库选型与许可证

- 日期：2026-12-17
- 状态：已接受

## 背景

团队原则是「不重复造轮子」：压缩/解压优先复用成熟 crate 或系统能力。同时要满足：

1. 三平台可构建，不要求用户/CI 安装 C 工具链（否则「CI 全绿」成本高）；
2. 许可证必须允许免费分发（含商业使用场景）；
3. v0.1 只需「ZIP 读写 + 常见只读」，不能为了格式数量牺牲正确性；
4. 不能捆绑来源不明的二进制（体积、许可、升级三重风险）。

## 决策

| 能力 | 选择 | 许可证 | 理由 |
| --- | --- | --- | --- |
| ZIP 读写 | `zip 9.9`（`default-features=false`, `deflate-flate2`） | MIT | ZIP64、UTF-8 名、ZipCrypto/AES 读取；纯 Rust |
| 7Z 读写 | `sevenz-rust2 0.28`（`compress` + `aes256`） | Apache-2.0 | 纯 Rust；v0.2.0 起用于 7Z 创建与 AES-256，见 ADR-0008 |
| TAR | `tar 0.4` | MIT/Apache-2.0 | 事实标准 |
| GZ | `flate2 1`（rust_backend） | MIT/Apache-2.0 | miniz_oxide，无 C |
| BZ2 | `bzip2 0.6`（默认 `libbz2-rs-sys`） | MIT/Apache-2.0 | 纯 Rust 解码 |
| XZ | `lzma-rust2 0.26` | MIT/Apache-2.0 | 纯 Rust；`XzReader` 流式解码，块字典内存另设上限 |
| RAR | **v0.1-beta 不支持** | — | 见下 |
| ISO | v0.2 只读 | — | 届时评估系统能力优先 |

### RAR 的处理

RAR 解压的事实标准实现（UnRAR 源码）许可证明确限制「用其实现 RAR 压缩」，且分发方式（静态/动态、各平台差异）需要逐项确认。v0.1-beta 因此：

- 检测到 RAR 返回 `OPEN-03`，文案引导使用系统工具；
- 不引入 `unrar` crate，也不内置 `unrar` 二进制；
- v0.2 评估两个方向：调用系统 `unrar`/`bsdtar`（零许可风险），或引入 crate 并在「关于 → 开源许可」逐条披露（需法务确认）。

### 明确不做

- 内置 7-Zip / unrar 可执行文件：体积、升级、许可三重负担；
- 自研 deflate/LZMA：违背团队原则，且正确性风险极高。

## 后果

- 正面：全链路纯 Rust，三平台构建不需要额外系统依赖（GUI 库另计）；许可证全部为 MIT/Apache-2.0。
- 负面：RAR 用户需要外部工具；`.tar.xz` 需要一次中间落盘；7Z 创建延后到 v0.2.0。
- 已知风险：
  - `zip 9.x` API 与 0.6/2.x 差异较大，升级需读 CHANGELOG；
  - `.tar.xz` 仍要一次中间落盘（系统临时目录），但解码是流式的、输出有上限，
    不再出现「打开即占用与解压后等量内存」（见安全审计 LS-03 复验）；
  - `sevenz-rust2` 的条目加密标记不完整，密码错误依赖读取阶段报错。

## 替代方案

| 方案 | 为什么不选 |
| --- | --- |
| `zip 2.x`/`0.6` | 版本较旧，ZIP64 与 AES 读取能力弱于 9.x |
| `async_zip` | 引入 async 运行时，与 GPUI 执行器重复 |
| `libarchive` 绑定 | C 依赖 + 跨平台构建复杂，许可证虽宽松但编译门槛高 |
| 7-Zip CLI 子进程 | 需要分发二进制，违背「不捆绑」原则 |

## 复审触发条件

- 需要 v0.2 的 RAR 支持；
- `zip` 出现无法绕过的安全公告；
- 需要 7Z 创建（v0.3）时重新评估 `sevenz-rust2` 的写入能力与许可。


## 增补（v0.2.0，2026-12-20）

v0.2.0 需要写 7Z 并使用 AES-256。原表只覆盖读取，这里补上写入侧的决策，细节见
[ADR-0008](0008-creation-7z-encryption.md)：

| 能力 | 选择 | 许可证 | 理由 |
| --- | --- | --- | --- |
| 7Z 写 | `sevenz-rust2 0.28`，显式启用 `compress` + `aes256` + `util` | Apache-2.0 | 纯 Rust、无 C 工具链；与读取共用同一 crate，减少一套依赖 |
| 7Z AES-256 | `AesEncoderOptions` + 可选 `set_encrypt_header` | 同上 | 头部加密可选；密码只在本进程内存中 |
| ZIP AES-256 写 | `zip 9.9` 的 `aes-crypto`（MIT） | MIT | 与读取共用 crate；纯 Rust（aes/hmac/pbkdf2/sha1） |

不做的事：

- 不提供 ZipCrypto 写入（算法不安全，且会误导用户）；
- 不调用系统 `7z` 创建（三平台不保证存在，密码会进入命令行参数）；
- 不引入新的压缩实现 crate（`lzma-rust2` 已由 `sevenz-rust2` 传递引入，版本以锁文件为准）。
