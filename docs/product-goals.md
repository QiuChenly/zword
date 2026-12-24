# Zword Studio 产品需求与验收

维护这份文档用于跨会话交接。开始开发前先阅读它和当前分支的代码，核对工作区与测试产物。以下是本轮产品目标，未勾选的项仍需交付。后续用户指示优先。更新进度时写下复现入口和限制，不把规划写成已实现功能。

## 产品目标

做一款可以把优化、裁剪、去符号的原生二进制变成可搜索、可导航伪代码工程的桌面工具。交互、可读性和易用性以 Hopper、IDA 等成熟工具为参照，目标是看到接近原始代码的结构和表达方式。允许独立设计清晰的 Rust 架构，避免按样本名称、路径、固定地址或答案拼凑特例。保留原 CLI、MCP、已有 `gui/` 和旧项目的可用性。

## 验收标准

- 以接近 99% 的恢复为目标。分开度量声明与字段、布局、方法发现、可读代码覆盖、行为一致率和交互体验。所有数字带分母、架构和测试范围。不能把有输出、完整文本、指令匹配、元数据一致、单一方法通过等同于整体逻辑正确。保留不能恢复的项和不一致项，不能靠改分母或猜测达标。
- 双架构覆盖 x86_64、arm64，区分本机运行、交叉编译、静态分析和宿主重编行为验证。对 Release、多文件、死代码剔除、去符号、复杂泛型和混合项目做重复回归，正向与负向都要测。只在受控自建样本上执行代码对照。
- 类型与实现必须双向关联。用对象身份、字段偏移、读写宽度、ABI、调用证据和适配版本的类型资料约束推断。在伪代码里看到成员名、属性访问、容器和可读表达式。能从字段追方法，也能从方法回声明、原始汇编和判定依据。输出应标出观察、推断、冲突及未知，不可编造源码、模板参数、原型或路径。
- 测试程序和源码放在仓库中。真实应用仅在本机做授权的离线静态验证。真实应用二进制、提取内容、第三方生成工程、SDK 原件、密钥和缓存不入库。性能测试保留冷、热条件与解析完整性，禁止把冷热差异当算法提速。

## 引擎和工程树

- [x] Intel Mac 原生构建、双架构样本、Universal 切片、静态元数据和局部反编译。已在集成分支选择性移植有价值的上游修改，保留归属，避免整批合并。
- [x] Swift + Objective-C 工程树。按模块、上下文、类、头文件、方法分层，保留 README 和 JSON 索引。按选择子、虚表槽或地址找到独立实现。准确区分 Swift 类型、原始运行时名、显式 Objective-C 别名、桥接入口、值大小、stride、对齐、字段偏移与实例大小。
- [x] 现有回归入口为 `tests/fixtures/swift_project/check.py`、`check_ivar_types.py`、`scripts/check-macho-ivars.py`。覆盖从 Swift 反射补全桥接字段、父类和原始名注释、协议、隔离闭包、动态和嵌套泛型类型。独立 ABI 对照无法证明源代码相等。
- [ ] 继续处理 Swift `\x09` 类型访问器的不同工具链和部署目标形态。对 `^?`、空编码、匿名结构体用读写及布局证据分别恢复可证明的部分，缺失的完整原型保持可见。`tests/fixtures/swift_project/check_storage.py` 在 x86_64 与 arm64 各验证存储证据 3/3。单独的 `STORAGE_ACCESS` 构建在每架构核对了 `notify` 属性绑定 2/2 和匿名成员 `header.retain` 的读写入口 2/2，回调原型保持未知。Swift 6.3.2 的 macOS 15、13 部署目标各自恢复 Mutex 类型 3/3。目标 13 替换构造器提供库后每架构 3/3 回退为 `swift_partial`。独立的 `CompositeStorage.swift` 检查空元组、具名元组、可选的类与协议组合、元组数组。x86_64 和 arm64 的 macOS 13 与 15 目标在旧引擎各为 0/4，改用类型树并核对空元组元数据偏移后各为 4/4，更换提供库后各有 4/4 项退回 `swift_partial`。仅检查声明，不增加方法分母。目前只接受已验证的辅助函数指令形态，未覆盖任意用户泛型的约束或所有工具链。
- 本机授权 Universal 样本在两个切片分别执行 `swift-project --method-limit 0` 和 `scripts/check-macho-ivars.py`，无方法尝试或警告。每架构相同输入上 `\x09` 从 22/25 到 25/25，12,290 个字段中只有 3 个新增类型，独立 ABI 一致数从 12,277 到 12,280。仍有 2 个无独立参考、8 个完整类型未知。后者含 4 个 8 字节不透明指针、2 个有 getter 的 16 字节向量、2 个各含 5 个成员的 40 字节匿名结构体。没有证明原型、向量元素类型或匿名结构的源码名称。该比率只描述这一份样本的字段 ABI。
- [x] 自建 C++ 样本的 RTTI、基类、虚表、数组和虚方法行为。`tests/fixtures/cpp_recovery/` 已在 x86_64 与 arm64 切片分别核对 4/4 类、3/3 基类、12/12 虚槽、8/8 直接字段、4/4 索引字和 12/12 方法。宿主行为对照为每架构 21,984/21,984 向量，范围是自建受控样本。
- [ ] 扩展到更多 C++ 核心库、容器、复杂继承、调用和优化形态。`tests/fixtures/cpp_recovery/check_vector.py` 在 x86_64、arm64 分别核对自建多继承类的 2/2 基类、3/3 虚槽、3/3 存储字。带符号分派点 2/2 识别正确的主表或次级表，去符号缺少静态类型的 2/2 仍未解析。每切片 3 个 C 导出在 Intel 宿主匹配 6,192/6,192 次调用。该测试验证固定偏移、长度和容量计算，未证明自动推断容器模板实参。虚继承、局部闭包捕获布局及类型擦除包装器仍需更多证据。
- [x] 自建 Qt/C++ 样本的类、属性、信号槽、重载、枚举、分发及单方法伪代码。`tests/fixtures/qt_project/` 使用 Qt 6.8.1 moc 核对每架构 2 个类、10 个方法、3 个属性、1 个枚举。每架构带符号样本通过符号独立定位 6/10 个方法。带符号和去符号两种构建各有 4/10 个方法做了 Intel 宿主行为对照，每种各匹配 17,060/17,060 次。更复杂 Qt 形态仍需扩展。
- [ ] 对去符号 Qt 项目进一步恢复独立函数、共享分发分支与复杂逻辑。自建 Panel 的 x86_64 相对跳转表与 arm64 比较树各有 10/10 个局部入口与独立参考一致。每架构 5/10 条直接调用、5/10 条尾跳，其中 3 条信号共用导入跳板。通过参数转发、结果写回或尾跳、栈保护与函数起始表，每架构去符号独立入口从 0/10 到 7/10，7/7 与 `nm` 独立对照一致。3/3 条信号保留共享分发器。入口唯一性和函数体完整性分开统计，未在 Arm 设备执行。
- [ ] 将已核验的类型、读写、控制流关联接入更多伪代码表达式，保留可对照的原始结果。已接入 Objective-C 属性、显式 `V` backing ivar、多字段整数运算、条件选择、入口比较后两路独立返回、四块菱形合流、Swift 初始化桥接以及整数、字符串、弱引用和可选原生闭包访问器。闭包只验证 getter 和 setter 的判空与引用计数路径，未恢复捕获内容、闭包体或 `modify` 协程。`tests/fixtures/swift_project/check_accessors.py` 和 `check_branches.py` 在两个架构分别检查直线计算和条件逻辑。通用 CFG 合流、循环、复杂调用和方法级覆盖仍未完成。Swift 限幅和字符串桥接已移除对 C 正文的匹配。`swift_integer_cfg` 保留入口条件、比较与选择指令，`swift_string_bridge_ir` 记录字段偏移槽、两字传送、所有权调用和提供库。
- 本轮（`4f3a325..1549441`，提交 2026-12-25）Swift 源码渲染进展（与上一条并列，针对同一条未勾选项）：`swift_raw_name` 对 import stub 与 import slot 也回答原始符号，Swift 渲染据此把未由列拼出的调用名（如 Clang 类扩展 `OS_dispatch_queue.global(qos:)`）从原始修饰名读出；栈槽溢出别名（`src/decompile/swift_spills.rs`）按同深度最近一次无条件存储与结构化块内的支配关系改写重读，多写槽只允许直线路径，保持逐 token 归属；类型元数据访问器（含 `merged_`）与惰性缓存读作 `<Type>.self`，`g_<hex>` 存储属性偏移由 `data_swift_field` 解析为 `self.field` 或 `offset_field`，协议一致性描述符与见证表读写为 `<Type>.<Protocol>.conformance` / 表路径；`Swift_Array_Swift_String` 等定长标准库泛型从打印列重建为 `Array<String>`，泛型 `where` 一致性描述符跳过签名列；解修饰器支持具体类型在前、一致性包装在后的特化一致性符号；ARC 保留包装仅在覆盖整个表达式或赋值右侧时去掉，Void 函数简单 `return <值>` 写为 `return`，零参数 Swift 符号打印 `func name()`。Objective-C 消息层在 `OBJC_SOURCE` 层内按 SDK 声明的返回类型传播接收者类（`+[NSColor labelColor]`、`-contentView`、类对象上的 `-class`），返回类型未命名类的声明（如 `-objectAtIndex:` 的 `ObjectType`）保持未知；冻结的旧 profile 字节不变，有测试证明。验证（Intel Mac 调试 CLI，未重新打包 GUI 或 Release）：`cargo test --lib -- swift_source swift_runtime swift_expr swift_spills swift_names demangle_swift objc_messages` 162 项通过；`tests/fixtures/objc_main/check.py` 主门禁 10 例 0 失败，Swift-style 目标 96/96；`scripts/check-objc-main.py --samples 32` 对两份授权切片各抽查 32 个方法：x86_64 headname 0、lowering 0、ir-labels 0、globals 41 处/8 个方法，Swift-style 254/273（93.0%）；arm64 headname 0、lowering 2/2 个方法、ir-labels 0、globals 42 处/7 个方法，Swift-style 258/273（94.5%）。剩余限制：arm64 `objc_msgSend` 桩参数与 lowering（2/2 个方法）、`g_` 闭包上下文元数据、其余栈槽溢出、选择子绑定、头文件抛错与参数、泛型 Gd/GMR 元数据。这些数字只描述该自建样本与两份授权切片的抽查，未证明整体逻辑等价。

- [ ] 通用参数与结构体用途推断。`python3 -I -B tests/fixtures/readable_view/check.py "$ZWORD_ENGINE"` 对自建 C 薄切片分别静态检查，x86_64、arm64 各 6/6 个方法的原生正文、逐行证据和可读视图一致，5/5 次字段读取具有对应偏移和宽度，1/1 处直接调用记录调用方槽位和常量。各 2/2 次间接写入保留，混合宽度和暴露原始字的 2/2 个反例不提升类型。`assembly_ipc` 每架构另有 1/1 个 64 位读取、32 位间接写入的例子显示 `uint32_t **outputSlot`。自建去符号 Qt 由 `nm` 对照每架构 2/2 个 `qt_metacall` 显示 `**outputSlot = 0`，原始正文和逐行结果一致。推断名不等于源参数名，未覆盖任意跨过程别名、全部结构体或行为等价。

## 桌面体验

- [x] 自定义录制隔离（通用实现）。`ZWORD_WITH_LLDB=1` 和 `ZWORD_WITH_UNICORN=1` 的开发版不含测试程序副本；观察进程只按宿主给出的路径、地址、步数与预算操作，没有 `observe_before`/`observe_after`、登记脚本、`RecordingProfiles`、固定 32 字节对象或功能场景。录制按「项目散列 + 二进制 ID」存入私有目录 `recordings/<project>/<id>.json`，同名/同入口可多条，只有显式指定编号重录成功后才原子替换，每条只保留最后一次成功快照与原始步骤。`recordings` 单测覆盖同名、越项目读取拒绝、不同构建的兼容判断。2026-12-23 重新打包的 `target/studio-dev/Zword Studio.app`（包内 `Observer` 与 `zword-unicorn`）上，`live_ipc` 对无观察接口的 `plain` 自建样本通过：入口 93 步、内部断点 48 与 90 步从保存快照回放一致；另以 `plain` 与 `flow` 两个不同构建作为 A/B 项目通过跨项目隔离（B 保留自己的录制，A 仍有 4 条记录）。
- [x] 单独 [desktop/](../desktop/README.md)，Tauri 2 Rust 宿主和 React + TypeScript 前端。原生拖放与选择文件、应用包、架构切换和分析反馈。禁止运行被分析对象。
- [x] 伪代码页「ASM 对照」或 `⌘J` 按函数图分页，显示虚拟地址、逐字节十六进制和指令。`desktop/tests/assembly-fixture.S` 与 `assembly_ipc` 在 Intel 宿主通过真实 CLI 和 Tauri 模拟窗口验证，短分支与长函数的原始字节逐行一致，x86_64 为 5/5、522/522，arm64 为 4/4、521/521。两架构长函数均为 261 个基本块，未带入填充或相邻函数。仅对原生、行结构一致的可读视图开放显式来源双向定位，缺少来源时留空。单独的「指令」页仍为顺序窗口。图上限 32,768 条指令、8,192 个基本块、64 页。
- [x] 映像概览按影响分组，九种已知提示附中文解释，保留原文和其他未知诊断。`desktop/tests/summary-diagnostics.spec.ts` 在无头 Chrome 模拟 IPC 下通过 3/3。合计浏览器测试 27/27（工作台 24 + 诊断 3），含通用 LLDB 调试栏的启动、ASM 任意指令断点、命中、录制、快照回放与同名新建、显式重录替换、取消、1,001 行 ASM、超过 JS 精确范围的地址、窄屏历史恢复、过期响应、模拟入口、资料悬停、路径切换与导出、跨切片和图外引用拒绝；不含原生窗口实测。
- [ ] 扩展可选模拟与调试能力。`desktop/unicorn-trace` 对 x86_64 Mach-O 提供手工整数模式（v1/v2）与通用快照回放（v2）：从记录恢复寄存器与已记录内存区域，逐步给出变化寄存器、访存、内存差异与缺口，遇到调用、系统服务、未建模指令、未记录内存或超时（750 ms 软时限）即停并说明原因；未接入 arm64 模拟。Release 单测 25/25（含快照重建、slide、内部断点、未记录内存拒绝、代码字节校验、`ret` 返回槽与页首边界、大区域仅映射已记录前缀、连续同权限页合并映射）；打包版 `trace_ipc` 通过，首次 157.8 ms，20 次复用 25.5 ms/次；打包版快照回放 `check.py --lldb-cases 4` 与 `test_replay.py` 3/3 通过。LLDB 24 观察进程 `desktop/lldb-recorder/live.mm` 与本目录自建样本独立构建；它只依赖通用 SB* 寄存器、内存区域映射、指令反汇编与单步。见 [通用调试、录制与回放](studio-debugging.md)。
- [ ] 运行时路径伪代码。`tests/fixtures/runtime_demo/` 现为无目标配合的普通自建样本（`Feature Policy.app`/`plain` 与平坦化 `flow`，`evaluate_features` 为普通外部链接函数），`check.py` 用 Xcode LLDB Python 在入口与路径中段唯一访问指令下断点，抓取完整 GPR/`rflags` 与 24 MiB 预算内的进程内存区域（单区 8 MiB，其余标截断），单步到返回并按指令写宽记录写入，写出通用录制 JSON，再经协议 v2 快照回放对照 PC、寄存器变化与写入，并做寄存器篡改与代码字节篡改负例。Intel Mac 上 `--lldb-cases 4` 已通过：plain 入口 93 步/3 写入、内段 47 步/1 写入，flow 入口 194 步/25 写入、内段 92 步/7 写入均回放到 `returned` 且 `rax=0x1103`（每次重新构建的平坦化步数会略有变化，记录只适用于同一二进制）；每次捕获读出 24 MiB 预算内 88–97 个可读区域（20–23 个完整映射，其余因预算截断），回放缺口 68–74 条；寄存器篡改与代码字节篡改负例通过。原生行为表 16/16 两组构建一致。`scripts/rebuild-runtime-view.py` 与 `test_replay.py` 3/3 不受影响。快照只覆盖预算内区域；控制流布局随构建改变，记录只适用于同一二进制；未证明所有输入路径等价、全程序还原或任意真实应用泛化。
- [x] Intel 本机通用调试集成。2026-12-23 以 `ZWORD_WITH_LLDB=1 ZWORD_WITH_UNICORN=1 ZWORD_STUDIO_PREVIEW=1` 重新打包 `target/studio-dev/Zword Studio.app`（包内 `Observer`、`zword-unicorn`，签名与安装校验通过）。在打包版上：`desktop/src-tauri/check-ipc.sh` 33 项通过、0 失败、2 项资料包测试按未设 `ZWORD_TEST_ASSETS` 跳过；`live_ipc` 对无观察接口的 `plain`（93 步入口、48/90 步内段）与 `flow` 第二项目通过；`trace_ipc` 通过；`tests/fixtures/runtime_demo/check.py --lldb-cases 4` 对 `plain`/`flow` 入口和内段回放通过，`test_replay.py` 3/3；浏览器测试 27/27；宿主单元测试 30 通过、5 忽略。未实现附加现有进程（attach）、预算外区域的完整地址空间恢复、arm64 模拟或新原生窗口的鼠标操作；快照按 24 MiB 总预算与 8 MiB 单区上限读取并标截断。
- [ ] 多栏工作台，搜索、分页、键盘快捷键、历史、书签、复制、亮暗主题、代码着色、文档提示、布局调整。类、字段、方法、调用、引用、指令、IR、字节和伪代码联动。导出工程可用，提供取消、超时、错误恢复、无结果、长任务反馈。逐项核对与引擎功能的差距。
- [ ] 用实际交互、真实 IPC 和自建二进制检验。走查窗口缩放、键盘焦点、异步过期结果、切片隔离、大文件性能、取消重试和导航返回。修复不合理交互后重测。区分浏览器模拟界面、宿主 IPC 和原生应用实测。交付可本地运行的应用和构建说明。

## 可选官方资料包

- [x] 无资源包支持内置基础头文件和语法说明。`type_library` 的无资料回退及限定名负例已测。语法帮助、官方声明、实测布局分开标注。
- [x] 提供快速复制、提取和重建脚本 `scripts/studio-assets.py`。先按官方目录复制原始文件，再从副本解析声明和文档。`Assets/SDKs/Apple/<SDK>.sdk/` 保留系统框架、Objective-C 头文件、Swift 接口及 SDK 自带 libc++ 的相对路径。`Assets/Libraries/Qt/<版本>/<平台>/` 另放 Qt 官方库头文件，其他库各自分层。解析缓存、版本清单和原件分离，不互相覆盖。可接受数 GB 可选资源，不要求默认包内包含完整 SDK。
- [ ] 标出库和 SDK 版本、平台、架构、声明来源与行号。类型提示与语法文档能离线查询。只有获得二进制与 ABI 支持的确切信息才影响推断，跨版本、模板实例、同名冲突保留候选。标明实际覆盖模块，不能把 qtbase 标成全 Qt。

## 已验证的入口与范围

- 基于 `872715bceb8b` 的本地工作树 Release CLI，签名前 SHA-256 `8779df69eee3c3721345c7fef970a8e408015ecf6152465ed5e04ce2bf81262b`。Intel Mac 上 `scripts/verify-studio-fixtures.py --rounds 2` 含 Qt、复合字段与独立常量写入，14/14 组通过，对照已安装 `2424ef225eb9` 同输入工程 12/12 无表达式丢失。x86_64、arm64 分别为 53/97 条近源码，`scripts/check-studio-methods.py --prepared` 每架构 53/53 条普通查询、ASM 逐行证据、准备后查询与单方法一致。Swift 行为仍覆盖每切片 15/97 条，宿主重编各匹配 9,174/9,174 个向量。新常量样本单独统计，x86_64 7/11、arm64 11/11，副作用负例各 3/3 回退。Intel 上 4 条宽立即数可能改变返回寄存器，保留原文。签名预览中 Tauri 模拟窗口和真实 CLI、Unicorn 使用 x86_64 Qt/C++ 与两个 Swift 切片通过 32/32。`rust-objcopy` 未能加载 `libLLVM.dylib`，调试信息剥离未确认。

- `da0e7208a8bc` 的 Intel Mac Release 已通过当时的 13/13 组回归，与 `2424ef225eb9` 相比，12/12 份同输入工程无丢失。`swift_constant_store_ir` 交叉核对 Swift 类偏移向量、ivar 槽、可变性与整字写入，保留未知签名。x86_64 和 arm64 的两个 Storage 部署目标各从 8/17 到 9/17，整体近源码 53/97，首次查询、详细证据、单方法导出与建索引后查询各 53/53 一致。每架构在 Intel 宿主对照 15/97 条方法行，含两个部署目标的常量写入各 1,145 次，合计 9,174/9,174 次结果匹配。这份旧报告未包含独立复合类型样本，不能用于新打包门禁。
- 此前 Intel Mac 安装的 CLI、MCP 和本地 ad-hoc 签名的 `Zword Studio.app` 均为 `2424ef225eb9`。Release 与本轮调试版均通过 `scripts/verify-studio-fixtures.py` 的 13/13 组自建回归，分项及基线统计相同。签名前校验报告与 CLI 摘要，签名后通过 `codesign --verify --strict --deep` 并用包内 CLI 重做逐方法审计。与 `c96fa6b2c6ae` 对照，12/12 份同输入工程无丢失。每架构 4 条限幅和 3 条追加保留原表达式并支持地址查询，另新增 6 条字符串读写。`scripts/check-studio-methods.py` 在 x86_64 和 arm64 上各得到 51/97 条近源码实现，51/51 条首次查询、详细证据、原生正文及单方法导出一致。加 `--prepared` 后每份输入单独核实索引就绪和二进制身份，已建索引的 51/51 条查询也与完整工程一致。每架构更换自建 Mixed 副本中的 Foundation 路径后，3/3 条桥接退回原生正文，8/8 条 Swift 访问器仍在。
- `tests/fixtures/swift_project/check_swift_behavior.py` 用 Intel 宿主编译仓库中的 Swift 源码作为参考。`2424ef225eb9` 阶段每架构覆盖 13/97 条导出实现，4 条限幅各 1,145 个整数输入，9 条桥接各 256 组字符串。合计每架构 6,884/6,884 次结果匹配。重复构建单列，未对 Arm 做原生执行，未验证 ARC 生命周期或其他方法的行为。
- 上一轮 Intel Mac 应用、CLI 和 MCP 使用 `c96fa6b2c6ae`。该 Release 引擎、前一轮 `8e23ab218072` 和包含同一批引擎修改的调试版通过 13/13 组自建回归，逐项统计一致。`--baseline-engine` 以 `6a5bb788e739` 为基线，12/12 份工程没有丢失表达式。`ZWORD_VERIFY_REPORT` 在打包前及签名前检查引擎版本、可执行文件 SHA-256、样本组和架构。故意更改摘要、移除架构、移除 `cpp-vector` 或标记基线丢失的 4/4 份报告被拒绝。
- 上一轮 `scripts/check-studio-methods.py` 用本地 ad-hoc 签名的包内 CLI 检查纯 Swift、混合工程、Accessors、Plan 及两个部署目标的 Storage。x86_64 和 arm64 各有 45/97 条实现提供近源码文件，45/45 条单方法导出与完整工程一致，支持按地址查询的 38/38 条首次文本与详细证据一致。另有 7 条只在工程内生成，包括 4 条整数限幅和 3 条桥接字符串追加。样本含相同逻辑的不同构建，分母按导出行计数，不能据此推断整体逻辑正确率。
- Intel Mac 上 `cargo test --lib` 常规组通过 4,505 项、忽略 30 项，另将 `function_index::tests::twenty_thousand_costly_names_are_indexed_within_a_fixed_bound_on_work` 单独运行，在原 60 秒限制下用时 53.94 秒，通过 1/1。定向语义、Qt 和字段测试 57/57（含本地双架构 TrailBook，与库测试有重叠）。并发集成测试时一次 C++ 首查 2,268 ms 超过 2,000 ms 预算，保留默认上限串行重测 8 组共 106/106 通过。验收脚本单测 11/11。桌面构建仍有 `rust-objcopy` 加载 `libLLVM.dylib` 失败的警告，去除调试信息的步骤未确认成功。
- 从[桌面说明](../desktop/README.md)执行 `scripts/verify-studio-fixtures.py`。x86_64、arm64 各自的 TrailBook 纯 Swift 声明和字段为 67/68、混合项目为 70/71。以导出方法列表为分母，纯 Swift 可读表达式 9/15，混合 13/25（12 条 Swift、1 条 Objective-C）。Storage 两个部署目标各 8/17。每个版本各有 8 条 Swift 访问器来自 IR。原生分析完整行仍分别为 0/15、1/25。未把独立列出的 override 描述符当作已恢复的实现。FieldBook 源码字段 121/121、独立 ABI 122/122。
- `scripts/compare-studio-views.py` 用相同二进制逐方法对照。相对 `6a5bb788e739`，两种架构各自的纯 Swift、混合、Accessors、Plan 分别新增 2、2、0、1 个表达式，没有丢失。原始 Accessors 5/13 行、加入 Ledger 后 10/19 行可读。Plan 旧样本仍为 2/3，加入 `settle:limit:` 后为 3/4。新增方法通过空的寄存器约束保留共用加法，宿主对照使用普通 Objective-C。5/5 与 1/1 个反例保留原始逻辑。每个切片的 Ledger 5/6 个方法在 Intel Mac 宿主匹配 11,600/11,600 次，Plan 3/4 个方法匹配 6,960/6,960 次。仅解释自建样本的受限表达式，与单独编译的原始 Objective-C 实现比较。未执行 Arm 目标库。
- Intel Mac 上 `desktop/tests/workbench.spec.ts` 模拟 IPC 交互 13/13，通过本机 Chrome 复测。已验证推断的整数限幅和常量保持普通文本，字段及原生调用链接仍可用。`desktop/src-tauri/check-ipc.sh` 启用本机资料包和 `ZWORD_TEST_QT_CASES=1` 后，分别指定 x86_64、arm64 的 Qt 和 C++ 薄切片，两轮均以 Tauri 模拟窗口配签名包内的真实 CLI 通过 15/15 项。新增任务编号与切片隔离、延迟取消、过期进度、原生 C++ 方法跳转、失效书签及 Qt 共享地址重载选择回归。包含双架构字段与汇编跳转、公共返回块、闭包判空和 ARC 路径、9,000 个函数和 28,000 个字符串的末页、取消与重试。双架构 Swift 属性读写可回到字段、Swift 声明、偏移指令及提供库。Qt 每个架构的 10/10 个分支入口能从方法跳转到对应汇编。`xcrun swift desktop/tests/native-smoke.swift --resize --picker` 在本机打包版实测欢迎页、快捷键窗口开关、缩放恢复、系统选择框打开及取消。仍需单独走查 Finder 拖入和从系统选择框实际打开文件。
- 可选资料提取回归 `tests/fixtures/studio_assets/` 13/13。Xcode 的版本化软链接通过 `SDKSettings` 识别。Apple SDK 26.5 与 Qt 6.8.1 本机副本重建后分片一致，22,762 份文件中有 369,544 条去重声明候选，另有 x86_64、arm64 各 25 个编译器布局记录。`F1` 支持按资料版本筛选、简单限定名及单层标识符泛型实参。先按资料包筛选再截取候选，限定来源的查询不会从其他版本或内置资料回退。实测布局不会套到其他模板或架构。尚未把文档候选自动转成方法类型推断。

## 工作方式

按当前用户授权，多人分工并行、逐轮审查、修复、验证、分批提交到用户 fork 的集成分支。优先实际修复，避免只给问题清单。保持工作区和已建缓存，不运行 `cargo clean`，不清理分析缓存。提交前检查 diff、测试和归属，避免包含无关变更。常规问题自行处理，具体限制和仍未验证的部分如实说明。用中文简明反馈。

若本机存在 `target/zword-session.md`，其中有仅限本地的工作路径、性能范围与测试入口。该文件不应提交。仓库文档不授予未来会话任何新权限。
