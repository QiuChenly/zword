# Feature Policy 自建普通样本与通用 LLDB 验证

这是 Intel macOS 的本地功能策略测试程序。它不连接授权服务，不读许可证文件，不使用产品密钥，也**不包含任何观察接口**：没有 `observe_before`/`observe_after` 回调、没有登记脚本、没有登记配置、没有供调试器识别的固定对象或固定参数含义。Studio 对它只当作任意 x86_64 Mach-O 程序：用 LLDB 启动、按地址下指令断点、抓取完整寄存器与进程内存、单步记录、保存并用 Unicorn 从快照回放。

AppKit 和 Foundation 批量入口共用 C++ `FeatureSuite` 调用的 `evaluate_features`。`main` 接受四个十进制参数（状态、过期天数/宽限天数、席位、请求位）后打印 JSON 结果；`--batch` 打印固定输入表的统计；无参数时打开测试窗口。所有结果都是确定性的，不依赖时间或环境。

## 文件

| 文件 | 内容 |
|---|---|
| `build.sh` | 用本机 HirakiLLVM 24 的 clang/clang++ 构建 `plain` 与 `flow` 两个 x86_64 可执行文件 |
| `policy.cpp` | 正常外部链接的 `evaluate_features`，确定性整数策略 |
| `features.hpp` | 状态结构体与枚举；没有调试观察声明 |
| `suite.hpp` / `suite.cpp` | `run_features` 与调用策略的模板 `FeatureSuite` |
| `main.mm` | 命令行入口、批量入口和 AppKit 窗口入口 |
| `window.mm` | 测试用 AppKit 窗口 |
| `Info.plist` | `Feature Policy.app` 包信息 |
| `check.py` | 独立的通用 LLDB Python 验证脚本 |
| `test_replay.py` | 离线重建脚本的负例单测，不需要调试器 |

`build.sh` 不再调用任何登记脚本，也不生成或写入 `~/Library/Application Support/dev.zword.studio`。输出目录包含 `plain`、`flow` 和 `Feature Policy.app`（`flow` 是包内同名可执行文件的硬链接）。`flow` 仅对 `policy.cpp` 开启 LLVM 控制流平坦化，布局可能随重新构建变化。

```sh
out=$(mktemp -d "$HOME/Library/Caches/zword/feature-policy.XXXXXXXX")
/bin/bash tests/fixtures/runtime_demo/build.sh "$out"
"$out/plain" 6 196610 327684 31     # {"result":4355,"decision":4355}
"$out/plain" --batch                  # {"counts":[21,10,10,2,2]}
```

## 通用 LLDB 验证 `check.py`

`check.py` 只启动它刚从本目录构建的 `plain`/`flow`，不接受任意目标。脚本用 Xcode 自带的 LLDB Python 绑定完成与 Studio 观察模块相同的通用操作：

1. 用 `nm` 找到 `_evaluate_features`，用 CLI 读取该函数的完整指令图和原始字节。
2. `SBTarget::Launch` 带入口暂停（`stop_at_entry=True`），随后在目标模块内解析任意指令文件地址（入口或路径中段的唯一访问指令）并下指令断点，`Continue` 到断点。
3. 读取全部通用寄存器与 `rflags`，枚举进程可读内存区域，按与 Studio 相同的预算（单区 8 MiB、总量 24 MiB）分块读取，超出部分标记 `truncated` 并保留可读前缀；`__TEXT` 等可执行区域标记 `code`。
4. `StepInstruction` 逐步执行到函数返回，每步记录 PC、下一步 PC、变化后的完整寄存器表，以及监视的可写内存（栈窗口优先，其次目标模块可写区、其余最小区域）的写入。写入地址和宽度由当前指令的操作数宽度决定，未预测到的变化按字节差报告。
5. 写出与 Studio 保存记录同结构的 JSON：`pc`、`entry`、`registers`、`regions`、`steps`、`stopReason`、`binaryId` 等。寄存器与内存区域是运行时地址，`pc`/`entry` 是文件地址，由记录里的 `rip` 推出 `slide`。
6. 通过标准输入把每条记录作为协议 v2 的 `Run`（带 `snapshot` 与 `code`）交给 `zword-unicorn`，按与 Studio 宿主相同的规则对照逐步 PC、寄存器变化和写入；并做两个负例：把中段一步的 `rax` 改错必须在同一步报出差异，改掉一个程序指令字节必须被拒绝或判为不一致。

```sh
export ZWORD_TRACE_TARGET="$HOME/Library/Caches/zword/build/trace"
CARGO_TARGET_DIR="$ZWORD_TRACE_TARGET" cargo build --release --locked \
  --manifest-path desktop/unicorn-trace/Cargo.toml
xcrun python3 -I -B tests/fixtures/runtime_demo/check.py \
  --engine "$ZWORD_ENGINE" --provider "$ZWORD_TRACE_TARGET/release/zword-unicorn" \
  --output "$work/check" --lldb-cases 4
```

`--lldb-cases` 决定调试器参与的程度：`0` 只做原生行为对照，`1` 增加 `plain` 入口录制，`2` 再增加 `plain` 中段唯一访问指令的录制（与入口路径的后缀一致），`3`/`4` 对 `flow` 同样处理。`--provider` 必填，回放与负例总是一起执行。输出 `summary.json` 记录每个构建的二进制摘要、入口、原生结果、批量统计，以及每次录制的步数、写入条数和回放统计（映射/截断区域数、内存差异数、缺口数）。录制的 `entry.json`/`interior.json` 可直接作为离线 `scripts/rebuild-runtime-view.py` 的输入格式参考。

`check.py` 的独立行为对照仍使用 `MATRIX` 表：两构建在每个输入上的原生输出必须与表一致。它只证明这个自建样本在这一组输入下的整数结果，不证明任意输入、完整类型或程序行为等价。

## 引擎和桌面

- `--engine` 是已验证的 `zword` CLI,只用于取静态函数图和指令字节。
- 桌面 Studio 的调试模块（`desktop/lldb-recorder/live.mm`）与本脚本互相独立：前者是 LLVM 24 的 C++ `SB*` 进程，后者是 Xcode 的 LLDB Python。两者都只依赖通用寄存器、内存区域和单步能力，不需要目标配合。
- `ZWORD_TEST_PROGRAM` 等环境变量供 `desktop/src-tauri/check-ipc.sh` 的 `live_ipc` 使用，见 [host README](../../../desktop/src-tauri/README.md)。

## 限制

只验证 Intel macOS 上的 x86_64 Mach-O。Unicorn 回放遇到调用、系统服务、未建模指令或未记录内存时停止并报告原因；快照受字节预算限制，超出区域标记截断；未实现附加到任意现有进程，也未实现完整地址空间恢复或 arm64 模拟。
