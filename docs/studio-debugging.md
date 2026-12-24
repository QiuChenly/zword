# Studio 通用调试、录制与回放

Studio 把本机任意 x86_64 Mach-O 程序当成普通调试目标：用 LLDB 启动、按地址下指令断点、抓取完整寄存器与进程内存、单步记录、保存录制，再用 Unicorn 从快照回放。目标程序不需要提供任何观察回调、登记脚本、配置或固定布局；Studio 里也没有场景、输入表或功能开关之类的专用界面。本文说明已实现的通用设计、协议和在 Intel Mac 上的验证范围与限制。

## 组成

| 组件 | 位置 | 作用 |
|---|---|---|
| 观察进程 `Observer` | `desktop/lldb-recorder/live.mm` | 链接 LLVM 24 原生 C++ `SB*` 接口的独立进程，stdin/stdout 逐行 JSON |
| 宿主调试适配 | `desktop/src-tauri/src/live.rs` | 会话生命周期、参数与响应校验、录制保存/读取/回放、取消与超时 |
| 录制存储 | `desktop/src-tauri/src/recordings.rs` | 按项目和二进制 ID 分目录，一条录制一个 JSON 文件 |
| 模拟模块 | `desktop/unicorn-trace/` | 协议 v2：手工整数模式与通用快照回放 |
| 协议定义 | `desktop/trace_protocol.rs` | 宿主与模拟模块之间的版本化 JSON 结构 |
| 工作台界面 | `desktop/src/LiveControls.tsx` 等 | 通用调试栏、寄存器/内存查看、步骤回看、录制列表 |

独立验证脚本 `tests/fixtures/runtime_demo/check.py` 使用 Xcode 的 LLDB Python 绑定与同一协议 v2 模拟模块，不复用 C++ 观察进程。

## 观察进程协议

逐行 JSON，一问一答。目标路径、断点地址、步数和预算都由宿主给出；观察进程不含样本路径、函数名、地址或程序语义。

| 请求 | 说明 |
|---|---|
| `{"action":"launch","path":"/abs/exe","args":[...],"env":["K=V"],"entry":"0x..","binaryId":".."}` | 带入口暂停启动目标（`SBProcess::Launch(..., stop_at_entry=true)`），回复 `state:"ready"`、`pid`、`pc`（目标模块内为文件地址）、`registers`（17 个通用寄存器、`rip`、`rflags`）、`threads`、`module`、`path` |
| `{"action":"breakpoint","address":"0x.."}` | 把模块文件地址解析为 `SBAddress` 并下指令断点，回复 `state:"set"`、`address`、`locations`（最多 64） |
| `{"action":"continue","address":"0x.."?}` | 可选先下断点再恢复运行；停在断点时回复 `state:"stopped"`、`pc`、`registers`、`reason`；进程退出时 `state:"exited"` |
| `{"action":"snapshot","maxTotal":..,"maxRegion":..}` | 捕获寄存器与所有可读内存区域；每个区域含 `start`、`size`、`perm`、`name`、`read`、`data`（十六进制可读前缀）、`truncated`；总量与单区有预算 |
| `{"action":"record","steps":N,"maxTotal":..,"maxRegion":..,"watchBytes":..}` | 从当前停止点单步至多 N 步，每步含 `pc`、`next`、`registers`（走完该步后的完整寄存器表）、`changes`（`op:"write"`、`address`、`size`、`value`）；回复以起始快照为底，含 `steps`、`stopReason` |
| `{"action":"stop"}` | 结束目标进程，回复 `state:"exited"` |

观察进程与宿主都做固定上限校验：每帧最多 256 MiB（宿主请求 24 MiB 总预算、单区 8 MiB）、最多 4,096 个区域、单条录制最多 2,048 步、每步最多 1,024 条变化。超出限制或格式不符时拒绝该请求，不猜测。

### 寄存器与地址

- `registers` 固定为 `rax`…`r15`（16 个通用寄存器）、`rip`、`rflags`，值为小写 `0x` 前缀十六进制。
- 停止位置 `pc` 与每步 `pc`/`next` 是目标模块的文件地址；寄存器和内存区域是运行时地址。地址空间偏移 `slide = rip - pc`，由记录中的 `rip` 推出。要求 `slide` 页对齐（4096）；按 0 处理表示快照本身在模块地址空间。
- 模拟模块用文件地址索引并报告指令，用运行时地址映射区域与寄存器；回放返回的 `pc` 仍是文件地址。

### 单步录制的写入

观察进程只读地跟踪可写内存：优先栈窗口（各线程 `rsp` 附近）、目标模块可写区，然后是其余最小的可写区域，总量受 `watchBytes` 限制。每步重新读取被监视范围并比较前一内容，变了才继续解析当前指令的操作数宽度，按指令宽度和地址报告写入（`size` 为 1–8），未预测到的变化按字节差拆分报告。它不请求调试器写回目标；也不声称捕获所有写入，只报告其监视预算内的写入。步骤在离开当前函数时结束，`stopReason` 为 `returned`（`ret` 返回调用方）、`call`（原指令是调用）、`exit`、`fault` 或 `limit`。

## 回放协议 v2

`desktop/trace_protocol.rs` 同时承载手工模式（v1/v2）和快照回放（v2）：

```json
{"version":2,"binary_id":"<64 hex>","entry":4504988720,
 "code":[[4504988720,"55"],["..."],"..."],
 "args":[0,0,0,0,0,0],"buffer":null,"steps":93,
 "snapshot":{"pc":4504988720,"slide":241991680,
   "registers":{"rax":"0x0","rsp":"0x7ff7...","rip":"0x..."},
   "regions":[{"start":"0x...","size":4096,"perm":"r-x","name":"","data":"<hex>","truncated":false,"code":true}]}}
```

- `pc` 必须在已解码函数内；`registers` 必须含 16 个通用寄存器与 `rflags`，`rip` 可选，其他名字被拒绝；`rip` 与 `pc + slide` 必须一致。
- 区域只在其已记录字节范围内预先映射；记录为空（被预算跳过）的区域不预先映射，访问时按需映射或报告缺口。写未记录区域尾部或改写函数文件字节会被拒绝并报告。可执行区域标记 `code` 时，记录字节与函数文件字节比较，不一致列入 `code_mismatch`。返回目标在已解码函数外时只报告返回地址，不继续执行。
- 响应 `Trace.snapshot` 报告：各区域的映射状态与恢复字节数、缺口（`gaps`）、代码差异（`code_mismatch`）、回放后相较快照变化的字节（`diffs`）、被跳过的宽访存事件数。遇到调用、未建模指令、未记录/未映射内存或超时（750 ms 软时限）停止并给出原因。模拟结果不写回真实进程。

宿主 `live.rs` 的对照规则：逐步比较 `pc`、录制相对前一步观察到的寄存器变化、以及每步记录的写入是否在回放该步的访存事件中出现。记录 `stopReason` 与回放 `stop` 需要一致（`returned` 对 `returned`）。首处分歧给出步骤序号；结果与仍在匹配步数内的路径伪代码一并返回。`matched`、`total`、`actual`、`equal`、`detail`、`steps`（含 `matched` 与回放的内存事件）、`path`、`final`、`snapshot`。

## 录制存储与界面

- 录制按「项目（打开路径的稳定散列）+ 二进制 ID」存入宿主私有工作目录的 `recordings/<project>/<id>.json`。名称是显示数据；同名、同断点多次录制是两个文件。只允许以明确指定的编号替换一条录制；查询成功、写出并原子替换前已有记录不变。另一个项目读不到这些文件。
- 兼容性由二进制 ID 决定：同一构建的录制可读取并回放；重新构建后旧录制可见但标记为不兼容，不能直接套用到新代码。显式重录成功后才替换。
- 界面（`LiveControls.tsx`）对任何满足 `trace::supports` 的 x86_64 Mach-O 切片显示调试栏：启动目标、在 ASM 行上选择任意指令地址断点、继续到断点、开始录制、结束调试；本地录制列表可选中、回放；「重新录制」先启动目标，录制成功后只替换所选编号，没有单独删除动作。显示寄存器表、内存区域十六进制视图、逐步回看和「下一处变化」。不再有场景、输入表或功能开关。

## 已验证范围与限制

在 Intel Mac 上，用自建普通程序 `tests/fixtures/runtime_demo`（`Feature Policy.app`/`plain`，以及控制流平坦化的 `flow`，均无观察接口）验证：

- `check.py` 用 Xcode LLDB Python 在 `evaluate_features` 入口与路径中段唯一访问指令下断点，抓到完整寄存器与区域（24 MiB 预算内 85–97 个可读区域，其余标截断），录制普通版 93 步/3 条写入、内段 47 步/1 条，平坦化版 198 步/25 条、内段 92 步/7 条；协议 v2 快照回放逐步一致并返回 `0x1103`，修改中段寄存器在第 46 步报分歧，改动程序字节被拒绝/判为不一致。
- `scripts/rebuild-runtime-view.py` 与 `test_replay.py` 的离线合并、负例不受影响。

以下仍成立或未完成：

- 仅支持本机 Intel x86_64 Mach-O。arm64 切片在 Intel 宿主上不能调试或回放（宿主明确拒绝），未接入 arm64 模拟。没有附加（attach）到已运行进程，只从启动开始调试。
- Unicorn 只模拟已建模的 x86_64 整数指令子集；遇到调用、系统服务、未建模指令或未记录内存即停止，不执行调用、动态库或 syscall。不模拟线程调度或异步信号。
- 快照受字节预算与区域上限约束；被截断或跳过的区域不在模拟器内存中，访问它们会报告缺口，不能保证所有输入都走到已记录区域。未实现完整地址空间恢复，未实现硬件观察点，写入只在监视预算内报告。
- 录制只证明同一二进制在该次观测路径上的行为；对未见输入、未访问分支、跨调用或任意真实应用没有正确性主张。运行时路径伪代码（`Trace.path`）只是该路径上的观测/推导摘要，遇到无法建模的寄存器定义或访存即保留原始轨迹，不证明所有输入等价。
- `live_ipc` 及相关 UI 回归在本轮改动后需在最新构建上重测（见 `docs/product-goals.md` 待办）；先前 2026-12-23 的记录对应旧登记接口，不代表当前通用实现。
