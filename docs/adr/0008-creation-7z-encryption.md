# ADR-0008：7Z 创建与 AES-256 加密的落点

- 日期：2026-12-20
- 状态：已接受（v0.2.0）
- 关联：ADR-0003（压缩库选型）、`docs/plan/v0.2.0-scope.md`

## 背景

v0.1 只能创建普通 ZIP。v0.2.0 的主题是「可信创建」，需要在同一条事务语义下新增：

1. 7Z 创建（LZMA2、三档强度、有界内存、空目录/0 B/中文/emoji/时间戳）；
2. ZIP AES-256 与 7Z AES-256（头部加密可选）；
3. 创建后自检与手动校验；
4. 设置持久化。

约束：不重复造轮子、不引入 C 工具链、三平台可构建、`cargo deny` 全绿、内存有界。

## 决策

### 1. 7Z 写入复用 `sevenz-rust2 0.28`（Apache-2.0）

- 显式启用 `compress` + `aes256` + `util` 特性，避免默认特性变动悄悄改变能力；
- 只用公开 API：`ArchiveWriter` / `ArchiveEntry` / `NtTime` / `SourceReader` / `AesEncoderOptions`；
- **固实块**按未压缩字节分组（64 MiB/块）：`push_archive_entries` 处理块内条目，
  `push_archive_entry` 处理目录。分组让我们能给出内存上界，代价是压缩率略低于无限固实块
  （已在发布说明的已知限制中披露）；
- **来源文件惰性打开**（`LazyFile`）：读到才 `open`、EOF 立即关闭。1500 个小文件同处一块时
  不会同时占用 1500 个 fd（macOS GUI 进程软上限 256），块内并发 fd 恒为 1；
- **AES-256 的 KDF 迭代次数显式设为 `2^19`**（与 7-Zip 默认一致，库上限 24）。
  `AesEncoderOptions::new` 的默认值是 `2^8`（仅 256 轮 SHA-256），对离线爆破几乎没有阻力，
  不能沿用默认值；
- 不引入 7-Zip 可执行文件，也不自研 LZMA2。

### 2. ZIP 加密使用 `zip 9.9` 的 `aes-crypto`

- `FullFileOptions::with_aes_encryption(AesMode::Aes256, password)`；
- 目录条目不加密（与 7-Zip/WinRAR 行为一致）；
- **不提供 ZipCrypto 写入**：算法本身不安全，且会让用户误以为「有密码就安全」；
- 兼容性差异（Windows 资源管理器不能直接打开 AES ZIP）由界面文案披露，不通过降级算法解决。

### 3. 创建门面只有一个

`create_archive(&CreateOptions, progress, cancel)` 取代原 `create_zip`。旧调用点（测试、UI）
统一改名，不保留兼容包装：两个入口会让「自检开关」「加密参数」「格式」在两条路径上漂移。

### 4. 自检作为事务的一部分

自检在读回临时文件时执行，失败即丢弃临时文件并返回 `CP-05`。不把「写入成功」当作「产物可用」，
这是本版「可信创建」的核心语义。

### 5. 密码的持有方式

归档层新增 `SecretPassword`：不实现 `Clone`、`Debug` 输出 `***`、`Drop` 清零；
`EncryptionOptions` 与 `CreateOptions` 手写 `Debug`。UI 侧 `CreateForm` 同样手写 `Debug`，
并在 Drop 时清零两份副本。

## 备选方案与放弃原因

| 方案 | 放弃原因 |
| --- | --- |
| 调用系统 `7z` 创建 7Z | 三平台不保证存在；CI 与用户环境都要额外安装；进程参数会泄漏密码 |
| 自研 LZMA2 写入 | 违背「不重复造轮子」，正确性风险高 |
| 继续提供 ZipCrypto 作为「兼容选项」 | 安全性与「可信创建」主题冲突；需要额外维护两套加密路径 |
| 7Z 无限固实块（一次性写完） | 内存随输入线性增长，违反 PC-01 |

## 后果

- 正面：ZIP/7Z 两条创建路径共用条目规划、覆盖策略、进度与取消；密码不出归档层；
  7Z 产物经 `7z t` / `7z l -slt` 验证，ZIP AES 产物经 `7z` 验证可由第三方正确解密。
- 负面 / 已知风险：
  - `sevenz-rust2` 的写入 API 与解码顺序耦合（编码链顺序 = 解码顺序），升级需重新验证；
  - 7Z 固实块有上限，压缩率略低于 7-Zip 默认；
  - 7Z 校验是**单次打开、按固实块顺序单遍解码**（O(N)）；库的遍历顺序是「块顺序 + 末尾零长度条目」，
    与目录表顺序不同，但校验只关心「每条都读到并校验」，不依赖顺序。重复名在 7Z 规范中不允许；
  - 7Z 的 KDF 迭代次数提高后，第三方工具解密单个包会多花几十毫秒（7-Zip 默认同档）；
  - 512 MiB 随机数据在 Balanced 档约 4 分钟（单线程 LZMA2），perf-smoke job 已按此设置超时。

## 验证

- `crates/lumen-archive/tests/create_formats.rs`：16 条（7Z 往返、三档、ZIP AES、7Z AES±头部、
  取消零残留、校验通过/损坏/缺密码/取消、1500 条目 7Z、目标=来源拒绝、7Z 损坏识别）。
- `crates/lumen-archive/tests/perf_smoke.rs`：512 MiB 7Z，峰值 RSS ≤ 384 MiB（实测 ≈187 MiB）。
- E2E：`create_7z`、`create_7z_encrypted`、`create_zip_aes`，用系统 `7z` 作为 oracle。
