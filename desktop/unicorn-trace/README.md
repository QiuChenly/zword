# 可选 Unicorn 模块

`zword-unicorn` 是单独的 Rust 程序，链接 `unicorn-engine` 2.1.5 的 x86 后端。Studio 主进程按需启动和复用同目录中的程序。普通静态浏览无需该程序。桌面端仅接受当前已打开切片的函数地址、输入和步数，宿主从已核实的完整函数图提取指令。不会把分析对象的文件路径交给模拟器。独立进程可回收、可超时终止，仍以当前用户权限运行，未提供操作系统级沙箱。

## 构建与测试

在仓库根目录设置私有构建目录。打包脚本已处理模拟程序和应用的本地签名。去掉 `ZWORD_WITH_UNICORN` 重新构建即可得到默认包。直接从已签名的包内增删文件会破坏签名。

```sh
export ZWORD_TRACE_TARGET="$HOME/Library/Caches/zword/build/trace"
CARGO_TARGET_DIR="$ZWORD_TRACE_TARGET" cargo test --release --locked --manifest-path desktop/unicorn-trace/Cargo.toml
ZWORD_WITH_UNICORN=1 ZWORD_STUDIO_PREVIEW=1 sh scripts/build-studio.sh
app="$PWD/target/studio-preview/Zword Studio.app/Contents/MacOS"
ZWORD_TEST_ENGINE="$app/zword" ZWORD_TEST_TRACE="$app/zword-unicorn" sh desktop/src-tauri/check-ipc.sh
```

`ZWORD_TEST_TRACE` 只在 Rust 测试构建可用。IPC 回归用 `tests/trace-fixture.s` 构造临时库，不启动该库。

## 两种模式

**手工模拟（v1，继续支持）。** 只接受 x86_64 Mach-O、SysV 的六个整数槽，私有栈 64 KiB，最多一个 4 KiB 私有缓冲区，初值 1 至 256 字节。每次重建模拟状态。decoded 页只读可执行并放在私有栈、缓冲区、返回跳板之外。参数与缓冲区初值来自请求，`checkpoint`（v1）仍按原约定在到达 `pc` 时恢复私有缓冲区的 32 字节与算术标志。最多 4,096 条静态指令、64 个代码页、每次 1 至 2,048 步，循环有 750 ms 软时限。支持有限的整数、访存和分支指令，遇到调用、系统服务、未支持指令或越界即停。没有 dyld、框架、真实堆、线程或对象运行时。RAX 只表示所选路径上的寄存器值。

**快照回放（v2）。** 对录制器保存的进程快照按录制时的运行地址映射每个区域并恢复已记录的字节，重置 16 个通用寄存器与标志（`rflags | 2`），从快照的 `pc` 在已解码函数内逐条执行。权限按记录的 `rwx` 取并集；函数自身页的字节始终取自文件（`code` 列表）并覆盖录制代码区里的同址字节。术语见下节。

- 快照 `pc`、函数入口与指令地址是模块的**文件地址**；`regions` 与寄存器值是进程的**运行地址**。`slide` 把两者相联：运行地址 = 文件地址 + `slide`，录制 `rip` 按同一偏移核对。每步的 `pc`/`next` 以文件地址报告，寄存器变化值与访问地址保持运行地址，与录制器一致。`Snapshot::from_record` 从录制值派生 `slide`（`rip - pc` 为页对齐的正差时非零）。
- 区域的 `data` 是已录制的十六进制字节；映射只覆盖每个区域的已录制前缀。没有任何已录字节的区域（录制器因预算跳过的整段，如 `truncated: true`、`data: ""`）不预先映射页面，只有真正访问到才按需映射该页。访问按需/未映射的页每次最多 64 页，在 `gaps` 标 `unmapped`（落在截断尾部内标 `truncated`）后重试该指令；外部区域按可读写映射。读取未录制字节会将其计入 `gaps`（`truncated`），模拟器以零字节让指令效果可见，不编造数据。
- 写入会被拒绝并结束回放为 `fault`：写入未录制的尾部字节（`truncated`）、写入函数文件字节（`file-code`）、写入录制为只读区域（`read-only`，权限不含 `w`）。写操作不改变模拟器里的字节，指令被撤销，该步以 `changes` 为空、`next` 等于 `pc` 的步骤留在 `steps` 末尾。不可读的区域、与已保留页冲突的区域（跳板、先前区域）在 `gaps` 标 `unreadable`/`conflict`，不映射，访问即 `fault`。
- 代码区（`code: true`）与文件字节比较，差异在 `snapshot.code_mismatch` 逐段报告；模拟仍用文件字节执行。`code_mismatch` 中 `before` 为录制字节，`after` 为文件字节。
- 回放后 `snapshot.diffs` 给出录制内存中被改写的连续段（前/后十六进制）。`snapshot.regions` 列出每个请求区域的状态与已恢复字节数。访问比一个机器字更宽的指令未被 `memory` 事件表示，仍执行并计入 `snapshot.diffs`。
- `ret` 不真的跳到调用方：在**当前** `rsp` 处读出返回地址（x86_64 `ret` 先弹栈再 `rsp += 8`），然后停止为 `returned`（返回地址在函数外）或 `external`（仍在函数内）。调用与未支持指令在开始前停止，原因同 v1：`returned`、`call`、`unsupported`、`fault`、`external`、`limit`、`timeout`。快照模式没有固定私有栈，`rsp` 为 0 的快照被拒绝。

## IPC v1 / v2

`../trace_protocol.rs` 定义逐行 JSON。标准输入每帧最多 64 MiB，标准输出每帧最多 64 MiB（快照的十六进制数据可达数 MiB）。每次运行一问一答，步进回看由界面完成。首次传切片 ID、入口、代码、参数、缓冲区和步数，重复运行同一函数时省略代码；模块仅缓存最近一次解码的程序，每次重建模拟状态。执行循环有 750 ms 软时限，宿主另为模块通信设置 3 秒期限，取图时间单列。取消、通信失败或超时会释放该次通信的工作进程，后续请求可以重建。并发请求忙时直接返回提示。

版本规则：`VERSION = 2` 是当前协议，`MANUAL_VERSION = 1` 继续接受。v1 请求（手工模拟、可选 `checkpoint`）仍得到 `version: 1` 的回复；v2 请求（手工模拟，或带 `snapshot` 的回放）得到 `version: 2`。`snapshot` 只在 v2 接受，且不可与 `buffer`/`checkpoint` 同时出现。回复字段与 v1 相同，`Trace` 增加可选的 `snapshot`；`path` 在快照回放中继续提供。

请求（v2 快照回放）的 `snapshot` 字段（`snapshot: Option<Snapshot>`，`#[serde(deny_unknown_fields)]`）：

- `pc: u64`：停止位置，模块文件地址，必须落在已解码函数的指令上。
- `slide: u64`（默认 0）：运行地址 = 文件地址 + `slide`；需为页的整数倍（ASLR）。`Snapshot::from_record` 在 `rip - pc` 为正且页对齐时取它，否则为 0。
- `registers: BTreeMap<String, String>`：`"0x.."` 文本；`rax, rbx, rcx, rdx, rsi, rdi, rbp, rsp, r8..r15, rflags` 必填（`rsp` 非零），`rip` 若附带需等于 `pc + slide`。
- `regions: Vec<{start: u64, size: u64, perm: String, name: String, data: String, truncated: bool, code: bool}>`：`start` 与 `data`（偶数长度十六进制，字节数不超过 `size`）为运行地址与已录字节；`truncated`/`code`/`name` 可省略。地址字段（`entry`、`pc`、`slide`、`start`、`size`）同时接受 JSON 整数与 `"0x..."` 十六进制字符串。请求里的区域不会被部分丢弃：没有录到字节的区域仍列在回复 `snapshot.regions`（`status: "partial"`、`restored: 0`）与 `gaps` 中。

全部 17 个寄存器（含 `rflags`）必填，`rip` 可附带，其他名字被拒绝。无法解析的寄存器名、权限串、长度不符的区域、大小为零或越界的区域都会被拒绝；`pc` 必须落在已经解码的函数内。

## 路径伪代码

`src/x86/path.rs` 复用解码指令，按单次执行顺序追踪输入、立即数、缓冲区加载与部分栈暂存。只在计算值与寄存器或实际写入一致时保留表达式。条件移动读取执行前的标志，寄存器值相同也区分数据来源。重叠写入和未建模的寄存器定义会使旧值失效。`return` 只标记返回时观测到的 RAX。字段偏移是这次执行的具体偏移，不能推断任意输入的寻址方式。

手工模式的输入名仍是 `arg1..arg6` 与 `buffer`。快照回放从函数中段开始，输入名使用寄存器原名（`rdi`、`rsi` 等），访问地址写成实际地址：栈（录制 `rsp` 上下范围内）为 `stack + 0x..`，其余为 `memory[0x..]`，不编造字段名或类型；未能由前缀推出的栈读取以 `let readN = load_uN(stack + 0x..)` 记录为观察值（未由前缀推导出的表达式标 `derived: false`，并在语句里附地址）。

响应增加可选 `buffer` 初值、`path` 与（快照回放）`snapshot`。`path.statements[].step` 是从 0 开始的原始步骤索引。每次最多 512 条摘要语句，超限标为 `truncated`，原始步骤仍可回看。原始记录含真实进程内存，保存在本机。多输入合并与 LLDB 验证见 [License Flags](../../tests/fixtures/runtime_demo/README.md)（手工 v1 模式）。

## 许可

此可选包的 Cargo 许可为 `GPL-2.0-only`，依赖 Unicorn 和 Rust 绑定。当前构建面向本机测试。向他人分发前需核实适用的许可证、版权声明、对应源代码和构建材料的提供方式。独立进程以及本机签名均不能代替发行合规审查。
