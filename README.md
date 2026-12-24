<p align="center">
  <img src="docs/assets/zword-banner.png" alt="Zword" width="560">
</p>

<p align="center">
  <strong>为 AI 代理打造的逆向工程引擎。</strong><br>
  数秒内反编译整个二进制，每个答案都有原始字节佐证。
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache 2.0" src="https://img.shields.io/badge/license-Apache%202.0-blue"></a>
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-orange">
  <img alt="MCP server" src="https://img.shields.io/badge/MCP-native-black">
  <img alt="Platforms" src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey">
</p>

<p align="center">
  <a href="#基于上游的功能增强相对上游-main-的改动">上游对比</a> ·
  <a href="#快速上手">快速上手</a> ·
  <a href="#桌面预览">桌面预览</a> ·
  <a href="#在代理中使用">代理</a> ·
  <a href="#在终端中使用">终端</a> ·
  <a href="#支持读取的内容">格式</a> ·
  <a href="#基准测试">基准测试</a> ·
  <a href="#文档">文档</a>
</p>

---

Zword 可以读取可执行文件、动态库、固件和应用包，发现其中的函数、跟踪所有引用，并把机器码反编译成干净、带类型的 C 伪代码。把代理指向一个二进制文件，问它做了什么，一次调用就能拿到函数、调用者、伪代码以及每个答案背后的证据。

引擎提供两个程序：供终端和脚本使用的 `zword`，以及可被多个代理同时共享的 MCP 服务 `zword-mcp`。可选的[桌面预览](#桌面预览)使用同一个服务。

## 基于上游的功能增强（相对上游 main 的改动）

本仓库 fork 自 [sai2fast/zword](https://github.com/sai2fast/zword)，在 0.2.4 之上做了以下功能增强：

**新增：Zword Studio 桌面工作台**
- 原生拖放与选择文件、应用包、架构切换，多栏工作台：类、字段、方法、调用、引用、指令、IR、字节、伪代码联动；搜索、分页、书签、历史、复制、亮暗主题、语法着色、文档提示、工程导出。
- 伪代码页「ASM 对照」按函数图分页，显示虚拟地址、逐字节十六进制与指令；可读视图支持行级来源双向定位。
- 离线资料包：Apple SDK / Qt 头文件与文档复制为独立资料包，按版本、模块、架构筛选做离线类型与语法提示。
- 切片隔离、取消/超时/过期响应处理、大文件性能、任务进度反馈。

**新增：通用调试录制与快照回放**
- 通用 LLDB 调试：任意本机 Mach-O 可启动、下任意指令断点、抓取寄存器与预算内内存快照、单步记录内存写入；录制按项目和二进制隔离保存。
- Unicorn x86_64 快照回放：从录制恢复寄存器与内存，给出变化寄存器、访存与缺口，遇未建模或未记录即停并说明原因。
- 桌面端内置调试栏与快照回放面板。

**新增：Swift / Objective-C 源码级伪代码渲染**
- 结合内置 SDK 声明表，把应用入口还原成 Objective-C / Swift 启动代码，文件作用域 `extern` 提到全局。
- 可读 Swift 名称：Swift 全局、函数、方法、闭包、thunk、字段偏移与运行时类名转成可读标识符与签名。
- Swift 语言伪代码：`func` 签名与参数标签、`let`/`var`、`self.field`、Swift 表达式与调用、隐式运行时与 ARC 降噪、空集合字面量、标准库调用名与标签推断。
- 新增的 Swift 语义证据进入分析记录与回放，旧版本输出保持不变。

**新增：Swift 工程树与类型恢复**
- Swift 声明与字段：按模块、上下文、类、头文件、方法分层，保留 README 与 JSON 索引；区分 Swift 类型、运行时名、Objective-C 别名、桥接入口、值大小、stride、对齐与字段偏移。
- 字段与布局：从 Swift 反射补全桥接字段、父类、协议、隔离闭包、动态与嵌套泛型类型；用读写宽度、ABI 与布局证据恢复 `\x09` 类型访问器（`^?`、空编码、匿名结构体）。
- 访问器与常量：恢复属性 getter/setter、可选闭包访问器、常量存储、类型树与部署目标回退。
- 行为对照：用宿主编译的 Swift 源码对整数、字符串、弱引用、桥接结果做逐输入行为比对。

**新增：Qt 工程与 C++ 恢复增强**
- Qt 元对象读取：类、属性、信号槽、重载、枚举、moc 数据、分发分支与共享分发器；去符号独立入口恢复。
- C++：RTTI、基类、虚表、次级分派、虚继承/多继承固定子对象、容器与向量存储、多架构虚槽核对。

**增强：反编译与交叉引用**
- 语义表达式层：Objective-C 属性与 ivar、多字段整数运算、条件选择、菱形合流、Swift 初始化桥接、整数限幅、字符串桥接、弱引用/可选闭包、常量写入、Qt 分支。
- 方法级证据链：逐行证据、调用槽位与常量、`**outputSlot` 等间接写入推断；`--emit-c` C 导出。
- 新增回归样本与门禁，覆盖 Swift/Objective-C 入口、LLDB 录制回放、Qt 工程、Swift 工程树、可读视图与 C++ 恢复。

## 为什么选择 Zword

**⚡ 全二进制速度。** Zword 在 8 秒内反编译含有 13,000 个函数的二进制。在五个真实二进制上，它在 23 秒内把 34,063 个函数转成了伪代码，没有一个失败。

**🧠 从第一天就为代理而建。** MCP 是原生能力，而不是后加的补丁。代理拥有查找、反编译、调用者、字符串和差分等一步到位的工具。答案是紧凑的、按页返回的，即使超大的函数也能塞进模型上下文。多个代理可以共享一个服务，被中断的全量扫描能从断点继续。

**🔍 值得信任的答案。** 每个答案都说明哪些内容直接从文件读出、哪些是推断的。每个函数都带有明确的 `complete` 或 `partial` 状态，伪代码引用原始指令。每次门禁运行都会重新编译 300 多个反编译函数并与原始二进制对照执行。

**📖 人能读的伪代码。** 与 Ghidra 12.2 逐函数比较，Zword 的输出以 **66 比 17** 获胜，另有 21 个平局。它的 `goto` 少 15%，未知值少 83%，没有 `DAT_` 占位名。它能命名导入、字符串和全局变量，打印恢复出的结构体定义，并推断 `void` 返回值。

**📦 深入代码所在的载体。** Zword 可以处理 IPSW、kernelcache、dyld shared cache、APK、IPA、磁盘镜像和游戏机包格式。它保留每个片段的原始坐标，所以每个答案都能指回确切的字节。

**🦀 自包含的 Rust 实现。** 不需要 JVM、Python 或工程配置。可在 Linux、macOS 或 Windows 上运行，可在笔记本、CI 或容器中运行。

## 基准测试

### 准确度：传统反编译器中 DecBench Union 得分最高

<p align="center">
  <img src="docs/assets/zword-decbench.png" alt="DecBench Union scores with Zword 0.2.4 scored from C alone. Sample set — Zword 38.4%, Kuna 35.2%, angr 32.0%, IDA Pro 30.8%, Binary Ninja 28.0%, Ghidra 26.4%. Unoptimized — Zword 60.0%, Kuna 51.4%, IDA Pro 49.1%, angr 47.5%, Binary Ninja 37.9%, Ghidra 37.5%. Optimized — Zword 41.1%, Kuna 37.3%, IDA Pro 37.0%, angr 36.9%, Ghidra 31.5%, Binary Ninja 30.7%." width="900">
</p>

[DecBench](https://decbench.com) 把反编译出的函数与已知源码比较，检查控制流、与调试信息对照的变量类型，以及 C 能否重新编译成相同的字节；只要任一检查完全匹配就计入 **Union** 得分。

Zword 0.2.4 在六款传统反编译器中的三组数据上 Union 得分均为最高，领先 IDA Pro、Binary Ninja、Ghidra、angr 和 Kuna。未优化代码上 Zword 得到 **60.0%**，IDA Pro 为 49.1%，Ghidra 为 37.5%。与 0.2.3 相比，Union 得分在样本集、未优化函数和优化函数上分别从 38.0%→**38.4%**、58.8%→**60.0%**、40.7%→**41.1%**。这是本地运行而非官方排行榜条目，评分器版本与其他工具的已发布结果一致；完整表格与方法见[完整表格和方法](benchmarks/results/decbench-0.2.4/README.md)。

*2026 年 12 月 14 日更正：此前首次公布的 0.2.2 得分偏高最多 3.6 分。其他工具的已发布得分使用 DecBench 2026 年 9–10 月的评分规则，Zword 之前用了更新规则（把 `while (true)` 算作 `for (;;)`，并把内联被调函数的变量排除在类型检查外）。现在所有工具在相同规则下比较，排名没有变化。*

### 速度：反编译每个函数

<p align="center">
  <img src="docs/assets/zword-vs-ghidra.png" alt="Zword 0.2.2 vs Kuna 1.1017, Borer 0.3 and Ghidra 12.2, decompiling every function in eight binaries: Zword is 42 times faster than Ghidra and 5.3 times faster than Borer, with 41 times less CPU time and 44 times less memory than Ghidra and 4.7 times less memory than Borer; 1,203 of 1,600 of Zword's decompiled functions run correctly, against 988 for Ghidra, 922 for Borer and 779 for Kuna" width="900">
</p>

在八个真实二进制上，Zword 0.2.2 用 **56 秒**反编译完每一个函数。Ghidra 12.2 最快无界面配置用了 **39 分钟**，Kuna 1.1017 用了 **62 分钟**，Borer 0.3 用了 **4.9 分钟**。Zword 比 Ghidra 快 **42 倍**，CPU 时间少 41 倍，内存少 44 倍；Zword 内存从未超过 69 MiB，而 Ghidra 峰值达到 5.0 GiB。所有工具在同一台机器上运行、处于沙箱中并固定到单核。

把反编译函数重新编译并与原始机器码对照执行时，Zword 的 1,600 个函数中有 **1,203 个**在所有输入上一致，Ghidra 为 988，Borer 为 922，Kuna 为 779。0.2.4 比 0.2.3 少用 6.8% 的实际时间、7.5% 的 CPU 时间，峰值内存总和少 4.1%（[0.2.4 结果](benchmarks/results/whole-binary-0.2.4/README.md)）。细节与各工具对比见 [benchmarks/results](benchmarks/results/whole-binary-0.2.2/README.md)。

### 这对真实工作意味着什么

- **喝杯咖啡的功夫就能梳理完整个目标。** shell32.dll 有 34,000 个函数，Zword 19 秒反编译完，Ghidra 需要 11 分钟。
- **边想边有答案。** 全新的二进制上回答第一个问题只需约十分之一秒，不用建工程、不用等自动分析。
- **随处运行，大量并行。** 每个二进制约 60 MB，一台笔记本可并行几十个分析，普通 CI 机器就能检查每次构建。
- **每个版本都能做差分。** 重新反编译新版本只需几秒，补丁差分和回归排查可覆盖每次构建。
- **大规模使用成本更低。** CPU 时间少 41 倍，云端扫描数千样本时机器工时少 41 倍。

**与 Ghidra 12.2 的伪代码可读性对比。** 测试集为来自五个真实二进制的 105 个函数（GNU tar、Python 3.12、notepad.exe、ntdll.dll 和一个 Apple arm64 Mach-O），按行数、`goto`、强转、无类型声明、原始地址和未知值评分。

| | Zword | Ghidra 12.2 |
| --- | ---: | ---: |
| **获胜函数** | **66** | 17 |
| 平局 | 21 | 21 |
| `goto` 语句 | **121** | 142 |
| 标签 | **42** | 100 |
| 未知值 | **17** | 102 |
| `DAT_` 占位名 | **0** | 248 |
| 总嵌套深度 | **171** | 244 |
| 函数长度中位数（行） | **15** | 21.5 |

**全二进制反编译。** 每个函数、一条命令，端到端计时：

| 二进制 | 函数数 | 时间 | 失败 |
| --- | ---: | ---: | ---: |
| GNU tar (ELF x64) | 1,038 | 0.98 s | 0 |
| notepad.exe (PE x64) | 522 | 0.51 s | 0 |
| ntdll.dll (PE x64) | 6,351 | 4.85 s | 0 |
| Python 3.12 (ELF x64, stripped) | 12,247 | 8.96 s | 0 |
| Apple Mach-O (arm64) | 13,905 | 7.53 s | 0 |

**通过执行验证。** 每次门禁运行都会把 tar 和 notepad 的反编译函数重新编译并与原始二进制对照运行：339 个函数全部通过。

这些数字来自 0.2.4 发布构建（提交 `1ba4e3e21`，带 profile 引导；zword-mcp SHA-256 `44d6b277a9761d25`），于 2026 年 12 月 21 日在 32 核 Linux 上测量，每个二进制都在全新 store 上扫描。方法、指标定义和复现命令见 [benchmarks/scorecard](benchmarks/scorecard/README.md)，已发布对比的证据与语料政策见 [Benchmarks](benchmarks/README.md)。

## 快速上手

**下载预构建的引擎包。** Linux、Windows 和 macOS 各有 x86-64 和 ARM64 的压缩包，内含 `zword`、`zword-mcp` 和指南。[选择并验证你的压缩包](docs/install.md#prebuilt-binaries)，解压后把目录加到 `PATH` 里。

```sh
zword-mcp setup          # adds Zword to Claude Code, Claude Desktop, Cursor, Pi, OpenCode and Antigravity
```

**或者在 Windows 上用 Scoop 安装**（由社区维护，可能落后于最新版本，[Scoop 包](docs/install.md#scoop-on-windows)）：

```powershell
scoop install zword
zword-mcp setup
```

**或者从源码构建。** 需要 Rust 1.98 或更新版本；Windows 上需要 Visual Studio C++ Build Tools 或 MinGW-w64。所有平台说明见 [docs/install.md](docs/install.md)。

```sh
cargo install --locked --path . --bin zword --bin zword-mcp
zword-mcp setup
```

然后问你的代理：*"app.exe 里调用 `CreateFileW` 的那个函数做了什么？"*

**更新。** `zword --version` 显示当前版本。预构建包直接替换目录；Scoop 用 `scoop update zword`；源码构建 `git pull` 后再跑同样的 `cargo install`。保留你的 store 和已导入文件；要配合 0.2.4 使用 0.2.3 或更早版本准备的扫描，必须[重新准备扫描](docs/release-0.2.4.md#upgrading-a-store)。

## 桌面预览

`zword-gui` 是 `zword-mcp` 0.2.4 的可选桌面客户端。[打开一个二进制](docs/quickstart.md#desktop-preview)，选择函数，点击伪代码中的某一行就能看到它背后对应的指令和字节。

**Windows。** 从 0.2.4 发布页下载桌面预览包和配套引擎包，把 `zword-gui.exe` 放在 `zword-mcp.exe` 旁边。预览版未签名，SmartScreen 会警告；确认信任后选择 **More info** → **Run anyway**。

**macOS 和 Linux。** 安装[构建依赖](docs/install.md#desktop-preview)，然后在源码根目录构建两个可执行文件。

```sh
cargo build --locked --release --bin zword-mcp --target-dir gui/target
cargo build --locked --release --manifest-path gui/Cargo.toml --target-dir gui/target
./gui/target/release/zword-gui
```

**与代理配合使用。** 桌面端和代理可以共享同一个实时会话。

| 对代理说的话 | 会发生什么 |
| --- | --- |
| *"在 Zword 桌面里打开 app.exe 的 `main`。"* | 代理调用 `show_in_gui`，桌面端已连接则跳到该函数；没有运行中的桌面端时，Zword 把 `zword-gui --attach <session>` 交给代理，代理会先征求你同意。 |
| *"看一下我在 Zword 桌面里选中的函数并解释它。"* | 代理用 `session_info` 读取你的选择，然后反编译那个函数。 |
| *"在桌面里带我逐个查看 `CreateFileW` 的调用者。"* | 代理依次把桌面端移到每个调用者，并附上简短说明。 |
| *"把我正在看的这个东西重命名为 `parse_header`。"* | 新名称出现在桌面端，并标记为代理编辑。 |

你也可以自己启动桌面端：把文件拖到窗口上，选择 **File → Attach to Agent Session**（或在开始界面选择会话）。**Ask Agent** 把当前位置对应的提示复制到剪贴板，本身不发送任何东西。引擎压缩包不包含桌面端；在 macOS 和 Linux 上桌面端只能从源码构建获得。[共享会话](docs/agent-workflow.md#attaching-to-a-local-session)

## 在代理中使用

`zword-mcp setup` 会找到已安装的 MCP 客户端（Claude Code、Claude Desktop、Cursor、Pi、OpenCode 和 Antigravity），创建 store（`~/zword/store`）和样本目录（`~/zword/samples`），然后把 Zword 注册到每个客户端。没有 `--force` 时绝不覆盖已有条目，改动任何文件前都会备份，从不访问网络；`--print` 只预览不改动。

手动注册到 Claude Code：

```sh
claude mcp add zword -- /abs/path/zword-mcp --store /abs/path/zword-store --import-root /abs/path/samples
```

**代理可以问什么**

| 问题 | 工具调用 |
| --- | --- |
| 函数在哪里，是否导出？ | `find_function {"path":"app.exe","name":"CreateFileW"}` |
| 这个地址属于哪个函数？ | `function_at {"path":"app.exe","address":"0x14000ca5c"}` |
| 反编译它 | `decompile {"path":"app.exe","name":"main"}` |
| 谁调用它，每个调用者做什么？ | `callers {"path":"app.exe","name":"CreateFileW","decompile_rows":2}` |
| 每个调用者传入了什么？ | `caller_args {"path":"app.exe","name":"CreateFileW","arg":1}` |
| 哪段代码使用了这个字符串？ | `find_string {"path":"app.exe","text":"usage:","decompile_rows":1}` |
| Objective-C 或 Swift 类 | `metadata {"path":"App","kind":"classes"}` |
| C++ 类、虚表和虚函数调用 | `list_classes {"path":"app.exe"}`，然后 `read_class {"path":"app.exe","class":"CShellView"}` |
| IPSW、kernelcache 或 dyld cache 里的函数 | `decompile {"path":"iPhone.ipsw","image":"kernelcache.release.v53!com.apple.kernel","name":"_read"}` |
| 两个版本之间改了什么？ | `diff_binaries {"old_path":"app-1.0.exe","new_path":"app-1.1.exe","view":"changed"}` |
| 搜索字节、指令或常量 | `search_bytes`、`search_instructions {"pattern":"call ->CreateFileW"}`、`search_constants {"name":"crc32"}` |
| 在这些字节上运行解码器 | `emulate_function {"path":"app.exe","name":"decode","args":["hex:1f2e3d","3","buf:64"]}` |
| 使用我的 PDB、DWARF 或结构体定义（首次反编译时加载内嵌 DWARF 和匹配的 PDB；`debug_info: false` 关闭） | `load_debug_info`、`define_types`、`apply_type` |
| 为去符号静态二进制里的库函数命名 | `apply_signatures {"path":"server"}`，然后 `signature_matches` |
| 重命名并保存名称 | `annotate {"path":"app.exe","edits":[{"kind":"function_name","address":"0x140001000","value":"parse_header"}]}` |
| 在运行中的程序里对函数下断点 | `debug_open`、`debug_breakpoint {"function":"parse"}`、`debug_run` |

答案默认简短：结论、`status` 以及哪些内容是 `inferred`。每个名称都说明来源：导出表、符号表、Go 运行时表、库签名或你自己的标注。加上 `"detail":"full"` 可获得完整出处（证据、产物 ID、范围和每个调用点）。大答案保持在 MCP 客户端可接受的大小内，并带有 `next_call` 获取下一页。

**多代理共享一个服务**（回环地址上的 HTTP）：

```sh
zword-mcp --listen 127.0.0.1:8765 --store /abs/path/zword-store --import-root /abs/path/samples
claude mcp add --transport http zword http://127.0.0.1:8765/mcp
```

基于浏览器的代理可通过 `--cors-origin` 指定来源（[浏览器客户端](docs/cli-reference.md#browser-clients-cors)）。setup 命令暴露精简的核心工具目录，可用 `--tools all` 或 `--tools core,apple` 等分组。

**代理技能。** [`skills/zword`](skills/zword/SKILL.md) 告诉代理每个问题该用哪个工具、如何处理各种状态以及如何引用原始字节。把 `skills/zword` 复制到客户端技能目录：Claude Code 用 `~/.claude/skills/`（所有项目）或 `.claude/skills/`（单个项目）。更多见 [Agent 快速上手](docs/quickstart-agents.md) 与 [Agent 工作流指南](docs/agent-workflow.md)。

## 在终端中使用

Zword 把分析结果保存在 `./.zword`（或 `--store DIR`）中，后续命令会复用。

```sh
zword find-function ./app parse_header        # where is it?
zword callers ./app parse_header              # who calls it?
zword decompile ./app parse_header --text     # what does it do?
zword decompile ./app parse_header --emit-c   # the same as a C file
zword find-string ./app 'usage:'              # who uses this string?
zword sweep-export ./app --output app.tsv     # decompile everything
```

**带上你已有的 Ghidra 和 IDA 成果。** `zword interop-import` 读取 Ghidra XML 导出、IDA `.idc`/`.map`、`nm` 输出或 CSV 中的名称、注释和原型；`zword interop-export` 把它们导出为 IDAPython 或 Ghidra 脚本（[从 Ghidra 或 IDA 迁移](docs/coming-from-ghidra.md)）。

**为去符号的库代码命名。** `zword libsig-build --system` 从本机静态库构建签名集，`zword libsig-apply` 为匹配函数命名（[库签名](docs/library-signatures.md)）。`zword --help` 列出所有命令，[命令参考](docs/cli-reference.md)解释每个命令。

## 支持读取的内容

| 类别 | 支持范围 |
| --- | --- |
| **可执行文件与库** | ELF 和 `.so`；PE/PE32+ `.exe`、`.dll`、`.sys`、`.efi` 等；16 位 NE（Windows 3.x 和 OS/2 1.x）；Mach-O thin、universal 和 fileset |
| **指令集** | x86-64、i386、16 位 x86、AArch64（含 arm64e）、ARM32 和 Thumb、RISC-V、PowerPC、MIPS32/64、R5900、Cell PPU 和 SPU、SPARC、AVR、Xtensa、Motorola 68000（[首个里程碑](docs/m68k.md)） |
| **Apple** | IPSW、kernelcache、带 subcache 的 dyld shared cache、chained fixups、Objective-C 和 Swift 元数据、IMG4/IM4P、iBoot、SEP、RTKit、DeviceTree、APFS、OTA 和 cryptex 归档 |
| **托管代码与字节码** | .NET CIL、Android DEX、Java class、JAR 和 JMOD、WebAssembly |
| **容器** | ZIP、IPA、APK、UDIF 磁盘镜像、HFS+、APFS、静态库（`.a`、`.lib`）和目标文件 |
| **游戏机** | PS1、PS2 和 PS3 可执行文件、初代 Xbox XBE，以及 PlayStation 1–5 光盘与包格式 |
| **分析能力** | 全二进制函数发现；带恢复结构体、数组、switch 和循环的带类型 C 伪代码；交叉引用；调用者与被调用者；字符串及其使用者；导入与导出；C++ 类与虚表；Go 运行时表；MSVC、Itanium、Rust 和 Swift 反修饰 |

[Apple 平台](docs/apple-platform.md) · [Kernelcache](docs/kernelcache.md) · [dyld shared cache](docs/dyld-shared-cache.md) · [Objective-C 与 Swift](docs/objc-swift-metadata.md)

## 文档

[安装](docs/install.md) · [快速上手](docs/quickstart.md) · [Agent 快速上手](docs/quickstart-agents.md) · [Agent 工作流](docs/agent-workflow.md) · [命令参考](docs/cli-reference.md) · [伪代码语义](docs/pseudocode-semantics.md) · [从 Ghidra 或 IDA 迁移](docs/coming-from-ghidra.md) · [Apple 固件](docs/apple-firmware.md) · [16 位 NE](docs/ne-16bit.md) · [更新日志](CHANGELOG.md) · [安全](SECURITY.md)

## 许可

Zword 采用 [Apache License, Version 2.0](LICENSE) 许可。第三方组件保留各自的许可与声明。发布压缩包中包含 `THIRD-PARTY-NOTICES.txt`。
