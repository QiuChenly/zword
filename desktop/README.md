# Zword Studio

Zword Studio 使用 Tauri 2、Rust、React 和 TypeScript。macOS 宿主将选定的 Mach-O 文件或 `.app` 主程序作为数据交给随包的 Zword CLI。旧的 `gui/`、独立 CLI 和 MCP 可以继续使用。

## 本机运行

在仓库根目录执行。需要 macOS 13 或更新版本、Xcode、仓库指定的 Rust 工具链、Node 22.12+ 和 npm。首次安装依赖需要访问软件源。

```sh
sh scripts/build-studio.sh
open 'target/release/Zword Studio.app'
```

脚本分别使用 `~/Library/Caches/zword/build/engine` 和 `~/Library/Caches/zword/build/desktop`，可通过 `CARGO_TARGET_DIR` 和 `ZWORD_DESKTOP_TARGET` 指定已有的不同目录。打包脚本只安装桌面应用，检查内置 CLI 版本并做本机 ad-hoc 签名。替换时暂存旧包用于失败回滚，成功后移除这份临时副本。设置 `ZWORD_STUDIO_PREVIEW=1` 可把预览版单独安装到 `target/studio-preview/Zword Studio.app`，保留当前正式安装。分发给其他用户还需要 Developer ID 和公证。已有可信的同架构 CLI 时可执行 `ZWORD_ENGINE="$PWD/target/release/zword" sh scripts/build-studio.sh --package-only`。

可选设置 `ZWORD_VERIFY_REPORT` 为下文综合回归生成的 `summary.json` 绝对路径。打包前核对 CLI 版本和可执行文件 SHA-256、全部 14 组测试及其目标架构，并检查报告中已有的基线比较。缺组、缺架构、部分通过、丢失表达式或文件不一致时停止。旧报告缺少文件摘要、`cpp-vector`、复合类型或 `constant-stores` 时，需要用待打包的 CLI 重新验证。不设置此变量时仍可直接本机构建。

开发模式在仓库根目录启动，前端监听本地 1420 端口。使用浏览器打开 Vite 地址只能看到界面，原生命令依赖 Tauri 宿主。

```sh
cargo build --release --locked --bin zword
export ZWORD_ENGINE="${CARGO_TARGET_DIR:-$PWD/target}/release/zword"
export CARGO_TARGET_DIR="$HOME/Library/Caches/zword/build/desktop"
npm --prefix desktop ci
(cd desktop && npm exec -- tauri dev)
```

## 从一个方法开始

1. 将文件拖入窗口或通过系统对话框打开。Universal 文件先选切片。准备阶段显示当前步骤和已用时间。取消后可以重试。
2. 在 Objective-C 或 Swift 页选择类型。检查器中点字段名查找文本，点字段下的访问器跳转方法。显式属性存储来自声明，读写链接来自已分析的方法。后者按当前切片逐步积累，最多缓存 8,192 个方法，首次打开类时不会扫描全部实现。已核实的 Swift 复合类型可从字段下的「类型访问器」和「元数据辅助函数」跳到汇编。只有存储证据的 Objective-C 字段会标出仍未知的类型信息，悬停查看匿名结构体成员偏移，点已核实的读写方法查看实现。
3. 在方法里切换近源码和原生伪代码。检查器可以跳到字段读写、运行时调用、比较指令和条件分支的两个入口。两条路径共用返回块时，点击「分支合流」查看公共计算的第一条指令。Swift 限幅方法可分别跳到比较与选择指令。字符串桥接方法可查看偏移槽的读取位置、运行时调用的提供库，并返回 Swift 类型和 Objective-C 声明。Swift 整数常量写入可以点击字段跳回声明，未核实的签名保持未知。Qt 的多个方法可能共用一个分发器，选择重载后可沿「Qt 方法分支」查看对应入口。对于「按参数转发推断的入口」，可分别跳到「Qt 共享分发器」「Qt 参数 1」「Qt 参数 2」及有证据的「Qt 返回值写回」。分支调用目标仍可能是共享函数或导入跳板。
4. 用 `⌘K` 查找函数或地址，`⇧⌘F` 聚焦列表搜索，`⌘F` 搜当前代码，`⌘J` 并排查看指令，`⌘D` 切换书签。`⌘[` 和 `⌘]` 沿历史导航。选中类型按 `F1` 或 `⇧⌘K` 查询文档。悬停只显示有内容的条目。文档窗口的「资料来源」可限定到具体 SDK 或库版本。指定来源后，未找到的词条保持空结果，不会套用其他版本或内置声明。
5. 导出时选择 Swift / Objective-C 或 Qt 工程和保存位置。打开生成的 `README.md` 导航，`index.json` 中保留原始符号、地址、方法状态和推断证据。项目仅供阅读，无法保证重编译。

## 伪代码与 ASM 对照

在函数伪代码页点击「ASM 对照」或按 `⌘J`。宽窗口左右排列，窄窗口上下排列。每条指令按虚拟地址、原始字节、汇编文本显示。地址保留 64 位精度，机器码按文件字节序排列。

```text
0x2e0  48 8B 07  mov rax,[rdi]
0x2e3  48 01 F0  add rax,rsi
0x2e6  48 89 07  mov [rdi],rax
0x2e9  C3        ret
```

点击带标记的行或在面板中按上下键，可双向定位。一次比较和它的分支可能同时高亮。一条机器指令也可能对应多行伪代码。没有来源的行不补猜地址。仅重命名的可读视图保留原生行号，重排过的 Swift、Objective-C 方法可点击「原生行定位」。检查器中的「参数用途推断」列出寄存器、访问位宽、偏移、比较和调用证据。

函数 ASM 只显示该函数图的已解码指令。图不完整时显示提示。单独的「指令」页保留从任意地址顺序读取 64 条指令的方式，可能越过当前函数。没有函数图时，并排窗口也会标为「顺序指令 · 可跨函数」。映像概览的「分析提示」按影响折叠，展开后可查看原始诊断。条数只统计提示。

## 可选模拟模块

在本机预览包中加入 Unicorn 需要 CMake 和 C/C++ 构建工具。在仓库根目录执行以下命令。

```sh
ZWORD_WITH_UNICORN=1 ZWORD_STUDIO_PREVIEW=1 sh scripts/build-studio.sh
```

默认构建不带模块。包含模块的版本仅在 x86_64 Mach-O 代码条目上显示「模拟执行」。输入整数或一个私有缓冲区，点击「运行模拟」，再逐步回看寄存器变化和内存读写。结果依赖合成输入。调用、未支持指令及未映射内存会终止模拟。详见[模拟模块边界、协议与许可](unicorn-trace/README.md)。

## 运行时伪代码与多次记录

用 `ZWORD_WITH_LLDB=1 ZWORD_WITH_UNICORN=1 ZWORD_STUDIO_PREVIEW=1 sh scripts/build-studio.sh` 构建 `target/studio-dev`。录制模块 `Contents/Resources/Recording/Observer` 是链接 LLVM 24 `liblldb` 的独立进程。它调试本机任意 x86_64 Mach-O 程序，不需要目标提供任何观察接口、登记文件或固定布局。

1. 在任意 x86_64 Mach-O 切片、任意函数页打开调试栏。点击「启动 LLDB」通过入口暂停启动当前程序（`.app` 取包内可执行文件，fragment 取所选切片路径），可填写命令行参数与环境变量。
2. 在 ASM 行点选任意指令地址作为断点；「继续到断点」运行并停在命中处。未命中、进程退出或信号会如实显示。
3. 点击「开始录制」从当前停点单步到函数返回（最多 2,048 步），捕获完整通用寄存器、`rflags`、进程可读内存区域（单区 8 MiB、总量 24 MiB，超出标记截断）以及每步的寄存器变化和监视内存内的写入。每步由宿主的 `live.rs` 对照同一构建的身份与格式。
4. 每次录制新建一个独立编号（同名也可），存到本机私有项目目录 `recordings/<项目>/<id>.json`；显式「重新录制」成功后才原子替换所选编号。录制按二进制 ID 兼容，重编译后的旧录制可见但不能直接用于新构建；不同项目的录制互不可见。
5. 「从快照模拟」把保存的寄存器与内存区域作为协议 v2 的快照交给 `zword-unicorn`，从断点 PC 起逐步回放并与 LLDB 记录对照指令位置、寄存器变化和写入。结果给出匹配步数、首处分歧、内存差异与缺口，以及匹配路径上的伪代码摘要。模拟结果不写回真实进程。

「路径伪代码」只描述这次观测路径：可读表达式由已执行的整数指令推导，未能推断的寄存器定义或访存保留为观测，不证明所有输入、未走到的分支或程序行为等价。导出/下载的原始记录是本地 JSON，不含被分析应用路径。

离线可用 `scripts/rebuild-runtime-view.py` 合并同一切片、同一入口的多份完整记录；在伪代码页开启「ASM 对照」，待函数图出现后点击「导入路径」选择生成的 `evidence.json`，正文按外部数据只读展示，来源地址必须属于当前函数图。详见 [通用调试说明](../docs/studio-debugging.md) 与 [自建普通样本及独立验证](../tests/fixtures/runtime_demo/README.md)。

## 可选资料包

无资料包时使用 `types/minimal.h` 和 `types/builtin.tsv` 中标有来源的编译器基本类型与语法说明。需要官方资料时可按需运行以下命令。

```sh
python3 -I scripts/studio-assets.py
python3 -I scripts/studio-assets.py --qt "$QT_SDK" --measure
python3 -I scripts/studio-assets.py --no-sdk --fetch-qt qtbase,qtdeclarative
python3 -I scripts/studio-assets.py --rebuild --measure
```

第一次复制当前 Apple SDK 接口。`--qt` 接受有 `modules/*.json` 的 Qt 安装前缀。`--fetch-qt` 读取 Qt 6.8.1 macOS 仓库，校验归档后仅提取接口相关文件，`all` 表示尝试仓库中所有受支持的模块，实际覆盖以清单为准。`--rebuild` 从已有副本离线重建。`--measure` 另需本机 Xcode、当前 SDK 副本和可信的库头文件，读取编译器生成的布局常量。

默认数据目录为 `~/Library/Application Support/dev.zword.studio/`。原始接口分别在 `Assets/SDKs/Apple/<版本>.sdk/` 和 `Assets/Libraries/Qt/<版本>/macos/`，下载内容在 `Downloads/`，生成的查询分片在 `TypePacks/`。读取 `TypePacks/current` 指定目录的 `manifest.json` 可查看文件、模块与测量数量。解析器提取支持的声明和注释，尚未处理所有宏及条件编译。具体实例的测量结果只适用于该资料包和架构。缺少目标版本和 ABI 证据时只展示候选。

## 验证

```sh
npm --prefix desktop run build
CHROME_PATH='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' npm --prefix desktop test
ZWORD_TEST_ENGINE="$ZWORD_ENGINE" sh desktop/src-tauri/check-ipc.sh
python3 -I -B tests/fixtures/readable_view/check.py "$ZWORD_ENGINE"
python3 -I -B -m unittest discover -s tests/fixtures/studio_assets
mkdir -p "$HOME/Library/Caches/zword"
run_dir="$HOME/Library/Caches/zword/verify-$(date +%s)"
python3 -I scripts/verify-studio-fixtures.py --engine "$ZWORD_ENGINE" --qt "$QT_SDK" \
  --rounds 2 --output "$run_dir"
python3 -I scripts/check-studio-methods.py --engine "$ZWORD_ENGINE" \
  --fixtures "$run_dir" --prepared --output "$run_dir/methods"
python3 -I -B tests/fixtures/swift_project/check_swift_behavior.py \
  --fixtures "$run_dir" --output "$run_dir/swift-behavior"
```

浏览器测试使用模拟 IPC。`check-ipc.sh` 使用 Tauri 模拟窗口、实际命令处理器和真实 CLI，另可设置 `ZWORD_TEST_ASSETS=1` 检查 Apple 和 QtCore 实测资料，或设置 `ZWORD_TEST_CPP` 和 `ZWORD_TEST_QT` 指定自建薄切片。使用完整的 Panel 样本时加 `ZWORD_TEST_QT_CASES=1` 检查每条本地分支与汇编链接。综合回归完成后，可用 `ZWORD_TEST_STORAGE="$run_dir/storage" ZWORD_TEST_ENGINE="$ZWORD_ENGINE" sh desktop/src-tauri/check-ipc.sh` 检查复合类型的汇编链接、错误提供库回退和匿名成员与向量访问器。详见[宿主测试说明](src-tauri/README.md)。原生文件对话框和 Finder 拖入需独立走查。macOS 14+ 可在已解锁、已获辅助功能与屏幕录制权限的本地会话运行 `xcrun swift desktop/tests/native-smoke.swift --resize --picker`。脚本单独启动打包版，向该进程发送快捷键，通过本机视觉框架检查欢迎页和快捷键窗口。`--resize` 缩放并恢复测试窗口，在两个尺寸下核对欢迎页。`--picker` 用辅助功能接口检查新面板的打开和取消按钮，再点取消。支持中英文按钮，不读取文件列表，也不截取选择框。机器锁定、休眠、缺少权限或系统未公开该窗口时无法验证。

`check-studio-methods.py` 在私有目录用独立存储重放完整回归生成的受控样本。每个有近源码文件的方法都对照单方法导出，支持直接查询的入口另核对首次 `--text`、详细 JSON 与原生 `.c` 正文，并检查 `--evidence` 下的逐行正文、函数图标识和方法视图与普通查询一致。加 `--prepared` 时，每份输入另建独立索引，确认二进制 ID 一致，再对照建索引后的方法证据。`methods.json` 分别保存验收时及逐方法审计时的 CLI 文件摘要。`check_swift_behavior.py` 单独编译自建 Swift 原始源码，在宿主对照限幅、整数常量写入及字符串操作的结果。验证签名后的应用时，将 `check-studio-methods.py` 命令的引擎改为 `"$PWD/target/release/Zword Studio.app/Contents/MacOS/zword"`，指定新的输出目录。脚本检查版本和逐方法结果，签名前的二进制摘要由打包脚本单独核对。

综合回归只为仓库内受控样本构建行为对照。结果在新目录的 `summary.json`。需要逐方法检查历史回退时，在上述命令中加 `--baseline-engine "$OLD_ZWORD_ENGINE"`，指定可信旧版 CLI。它会把同一批输入用旧版另存到 `baseline/`，逐一对照两架构的纯 Swift、混合、Accessors、Plan 及两种部署目标的 Storage 工程。丢失表达式或输入不可比会使验证失败。发生变化的正文见 `baseline/*.json`，仍需逐项核对语义。省略 `--qt` 时标记为部分验证。字段一致、方法片段、可读表达式和宿主重编行为分开计数，范围见[验收清单](../docs/product-goals.md)和[语义分析说明](../docs/semantic-reconstruction.md)。
