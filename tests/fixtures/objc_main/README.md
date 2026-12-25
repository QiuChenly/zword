# AppKit startup（`main`）自建静态样本

这个目录包含两个自建的 AppKit 启动样本，只作为静态分析输入，**从不执行**。目的是在仓库内复现编译器生成的 AppKit 启动 `main` 形态，作为 Objective-C/Swift 入口源代码级伪代码验收的受控样本；不包含任何真实应用名称、路径或地址。

| 文件 | 内容 |
|---|---|
| `main.swift` | Swift 顶层代码样本，模块名 `FixtureApp`，精确对应带类型 Swift 全局变量的 AppKit 启动形态 |
| `delegate.swift` | Swift 命名方法样本（`AppDelegate` 的代理回调、`@objc` 动作、`makeView`，二者 `NSApp`/`NSWindow`/`NSView` 消息、属性和 alloc/init，以及需要保留为独立函数的 `launchApp` 启动序列） |
| `main.m` | Objective-C 直接类引用样本，`@autoreleasepool`、`objc_alloc_init` 和 ARC 释放调用包围同样流程 |
| `build.sh` | 用本机 Xcode 构建 `FixtureApp`、`FixtureDelegate`、`FixtureObjC` 的 x86_64、arm64 薄切片及 Universal 可执行文件；不运行产物 |
| `check.py` | 调用本地 zword CLI 检查两架构的 `main`、`delegate.swift` 命名方法与普通函数负例 |

Swift 样本的顶层代码：

```swift
let app = NSApplication.shared
let delegate = FixtureDelegate()
app.delegate = delegate
app.run()
```

它在 `-O` 下编译为与典型 AppKit 应用相同的调用序列：`NSApplication` 类引用槽的 `objc_opt_self` → `sharedApplication` → `objc_retainAutoreleasedReturnValue` → 存入 Swift 全局 `FixtureApp.app`；`FixtureDelegate` 元数据访问器 → `objc_allocWithZone` → `init` → 存入 Swift 全局 `FixtureApp.delegate`；随后 `setDelegate:` 和 `run`，返回 0。`FixtureDelegate` 实现 `NSApplicationDelegate`，其 `applicationDidFinishLaunching:` 保留在实例方法列表中。每个样本另有一个普通整数加法函数（`plainAdd` / `fixture_plain_add`）作为负例，必须仍走通用伪代码路径。

`delegate.swift` 是第二个 Swift 可执行文件（模块名同为 `FixtureApp`，own 方法类为 `AppDelegate`），覆盖真实 AppKit 方法常见的通用路径：

- `applicationDidFinishLaunching(_:)`：`NSApplication.shared`、`setActivationPolicy(.regular)`、`activate(ignoringOtherApps:)`、`NSWindow(contentRect:styleMask:backing:defer:)`、`window.title`、`window.center()`、`window.makeKeyAndOrderFront(nil)` 与 Swift 属性 `panel` 的访问；
- `@objc showPanel()` / `@objc hidePanel()`：`window.setFrameOrigin(...)`、`window.alphaValue`、`window.orderFrontRegardless()`、`panel?.orderOut(nil)` 以及读取 Swift 属性 `settings` 的字段；
- `makeView()`：`NSView(frame:)`、`NSTextField(labelWithString:)`、`label.frame`、`view.addSubview(label)`、`view.wantsLayer`；
- `@inline(never) func launchApp()`：与 `main.swift` 相同、但位于普通过程中的 `NSApplication.shared` → 代理创建 → `setDelegate:` → `run` 序列（`main` 只调用它并返回 0）。

`check.py` 对这些命名方法及其 Objective-C thunk 检查通用质量项：可读的函数/调用名、命名的方法出现，无 `receiver class unknown`、`arguments inferred`、运行时降级调用、`objc_msgSend$` 辅助函数、`type_metadata_accessor_for_`/`direct_field_offset_for_`/`___C_`/文件私有哈希、合成 `g_<地址>` 全局、函数体内 `extern` 和原始拼接 Swift 函数名；并在消息式输出中核对 `[NSApplication sharedApplication]`、`setActivationPolicy`/`activate`、`setFrameOrigin:`、`alphaValue`/`setAlphaValue:`、`orderFrontRegardless`、`orderOut`、`addSubview`、`wantsLayer` 的可读形式。

Objective-C 样本使用直接类引用槽（不经过 `objc_opt_self`）、`objc_alloc_init`、autorelease pool 和 `objc_release`，没有 Swift 全局变量或元数据访问器。

## 构建与检查

```sh
out=$(mktemp -d)/objc-main
sh tests/fixtures/objc_main/build.sh "$out"
python3 -I -B tests/fixtures/objc_main/check.py \
  --engine target/release/zword --output "$out/check" --show
```

`build.sh` 要求输出目录不存在，生成 `FixtureApp-<arch>`、`FixtureDelegate-<arch>`、`FixtureObjC-<arch>` 各自的 Universal 版本，并用 `lipo -archs` 打印 Universal 架构顺序。`check.py` 也接受 `$ZWORD_ENGINE`，未提供 `--output` 时把构建和 store 放在临时目录。薄切片（`FixtureApp-x86_64` 等）直接以路径反编译、不带 `--image`；只有 Universal 文件才用 `--image 0`（x86_64）/`--image 1`（arm64）选择切片（对薄文件传 `--image` 会被 CLI 当作 dyld 共享缓存映像选择，不是切片选择器）。检查项目：

- 所有函数检查都先用花括号配对定位 `main`/命名方法的完整定义（支持单行 `int main(void) { ... }`），只在该函数正文内核对调用顺序和语句，函数定义之外除类型声明与允许的 `extern` 外不得有代码；注释先被剥离，写在注释里的名称不能通过调用检查。
- Swift 样本的 x86_64、arm64 薄切片与 Universal `--image` 两切片：`extern` 全局声明在 `main` 定义之前、函数体内没有 `extern`，文件作用域仅声明 `NSApplication *app` 与 `FixtureDelegate *delegate` 两个单指针全局（拒绝 `**`、`***` 等多重指针）；`main` 正文内存在 `[NSApplication sharedApplication]`、`[[FixtureApp.FixtureDelegate alloc] init]`、`delegate` 属性或 `setDelegate:` 赋值、`[app run]` 和 `return 0;`，没有分支/循环等额外控制流；没有 `receiver class unknown`、`arguments inferred`、`type_metadata_accessor_for_`、`___C_`、`g_<地址>` 或运行时降级调用。
- Objective-C 样本两薄切片：成功反编译，`main` 正文内没有 `extern`、没有 `g_<地址>` 合成全局、没有 `receiver class unknown` 或 `type_metadata_accessor_for_`；启动调用必须真实出现在正文中——要么是源代码级消息（`[NSApplication sharedApplication]`、`[[FixtureDelegate alloc] init]`、`setDelegate:` 或属性、`[app run]`），要么是通用回退中带 `"sharedApplication"`、`"setDelegate:"`、`"run"` 选择子字符串字面量的 `objc_msgSend` 调用与 `FixtureDelegate` 分配调用，并保留 `return 0;`。仅 `return 0;` 加注释名称不再通过；回退形态会明确记录未消除的运行时降级。
- 命名方法及 `@objc` thunk：要求找到完整函数定义、方法名出现在函数头签名中、函数体外的残余代码仅为类型声明；其余质量项与消息/属性形式检查仅针对该函数正文与定义范围。
- 两样本的普通函数负例：找到对应函数定义（允许 `c_identifier` 给函数名加前后缀），正文内保留加法返回，不出现 Objective-C 运行时调用、AppKit 类型或 `extern` 全局，函数定义外没有代码。

检查失败时逐条列出并打印产生的伪代码。退出码默认只由**启动入口门禁**（`main` 与 Objective-C `main` 的检查）决定：`main` 未达到源代码级要求时返回 1。`delegate.swift` 的命名方法与 `@objc` thunk 属于**通用方法质量目标**，以 `[target-met]` / `[quality-gap]` 单独列出并汇总为未达成项数量（例如 `General-method quality targets ... N open items out of M checks`），默认不计入退出码；加 `--strict-methods` 时才与门禁一起决定退出状态。引擎尚未更新时门禁与质量目标都会明确失败，这是预期行为。

## Swift 语言伪代码目标（`Swift-style targets`）

`check.py` 对 `delegate.swift` 中由 Swift 定义的函数（无后缀的 `$s...F` 符号：`applicationDidFinishLaunching`、`showPanel`、`hidePanel`、`makeView`、`launchApp`，不含 `@objc` thunk `...FTo` 与正例 `plainAdd`）另列一组 **Swift 语言伪代码目标**：每架构 4 个带存储属性访问的方法与 `launchApp` 各 12 项检查，两架构共 8 个函数用例、96 项检查（`launchApp` 没有存储属性，其 `self.` 一行改为检查没有字段 offset 符号和 C 结构体指针参数头）：

| 目标 | 检查内容 |
|---|---|
| `Swift \`func\` header names <method> without a C return type` | 签名行以 `func ` 开头、方法名在函数名中，且不是 `uint64_t ...`/`struct ...` 等 C 返回类型 |
| 无 C 整数类型 | 正文中不出现 `uint64_t`/`int32_t`/`uint128_t`/`size_t` 等 |
| 无合成 `struct s_<地址>_<n>` | 不打印匿名结构体类型 |
| 无 C 指针强转 | 不出现 `*(uint64_t*)`、`(struct s_...)` 等 |
| 无 `__result_<reg>()` | 不出现 `__result_rdx()` 这类返回寄存器占位 |
| 无 Swift 运行时降级 | 不出现 `swift_bridgeObjectRetain/Release`、`swift_retain/release(_n)`、`swift_beginAccess/endAccess`、`swift_isUniquelyReferenced*`、`swift_allocObject`、`swift_unknownObjectWeakInit/Assign`、`swift_initStaticObject`、`swift_once`、`__trap(` |
| 无 `direct_field_offset_for_` | 字段 offset 符号不直接出现在表达式里 |
| 无原始 stdlib 链接名 | 不出现 `_sS...`/`_ss...` 原样名字（`_s8...` 是应用自身符号） |
| 无 `arguments inferred` | 注解不再出现 |
| 无 `^?`/`_?`/`N?` 可选哨兵 | 不出现可选值的内部哨兵常量名 |
| `self.<存储属性>` | `showPanel`/`hidePanel` 使用 `self.panel` 和 `self.visible`；`makeView` 读取 `self.settings`；`applicationDidFinishLaunching` 经 `self.panel` 写入；`launchApp` 行改为检查没有字段 offset 符号和 `struct ... *rdi`/`*x0` 头 |

`let `/`var ` 局部声明由行首指标 `let/var=` 单独计数（暂无纯文本检查项，渲染层落地后 12 项检查需增加这一项）。每项以 `[swift-style]`（全部满足）或 `[swift-gap]`（未满足，列出具体检查）打印，行首附指标：`func_header`、`let/var`、`c_types`、`c_casts`、`runtime`、`self_fields`、`field_offset`、`raw_stdlib`、`long_ids`（超过 27 字符的对象式调用名）。汇总行是 `Swift-style targets (informational unless --strict-swift): N cases, U open items out of T checks`。默认只报告，不影响退出码；加 `--strict-swift` 时未达成项与门禁一起决定退出状态。2026-12-25 调试 CLI 验证：主门禁 10 例 0 失败，Swift-style 96/96（0 项未达成）。同日后续验证（截至 `56ce7e4` 的调试 CLI）：同一门禁与 Swift-style 96/96 保持通过。截至 `d4d63bc` 的调试 CLI 复测同样为主门禁 10 例 0 失败、Swift-style 96/96。截至 `34ea7a8`（HEAD，Release GUI 重建进行中）的调试 CLI 复测同样为主门禁 10 例 0 失败、Swift-style 96/96。截至 `16e4377` 的调试 CLI 复测同样为主门禁 10 例 0 失败、Swift-style 96/96。源层 emitter 现把返回寄存器占位写作 `result_<reg>`，Swift 渲染保留该名字；上表 `__result_` 检查只拒绝旧的 `__result_<reg>()` 调用形态。

渲染层落地时的参考形态（来自 `delegate.swift` 源码，仅作人工对照，不参与检查）：

```swift
func hidePanel() {
    self.panel?.orderOut(nil)
    self.visible = false
}
```

仓库外样本的同一组指标由 `scripts/check-objc-main.py` 与 `scripts/report-swift-style.py` 输出，见下节。

## 本机持续复审脚本

`scripts/check-objc-main.py` 用于对本机 Universal 样本反复做质量复审，目标路径全部通过参数传入，不写入仓库，不复制或执行目标：

```sh
python3 -I -B scripts/check-objc-main.py --engine target/release/zword \
  --app /path/to/Local.app --samples 24 \
  --pattern applicationDidFinishLaunching --pattern showPanel --pattern 'AppDelegateCfD' \
  --builtin-accessor posix_spawn --builtin-accessor deinit --builtin-accessor release \
  --json /tmp/report.json
```

脚本先检查两切片 `main` 的源代码级输出（Universal 用 `--image 0/1` 并核对所选切片架构，薄二进制不带 `--image`；这是默认唯一决定退出码的门禁），再从目标自身符号表按类型均衡抽样非 `main` 方法（`@objc` thunk、Swift 方法、文件私有 Swift 方法、普通 Objective-C 方法），并额外纳入 `--pattern` 命中的代表方法（启动回调、面板动作、`__deallocating_deinit`）。逐方法按类别统计出现次数和行数并给出行号证据：`headname`（原始拼接/带哈希/元数据名）、`receiver`（未知接收者）、`inferred`（每行参数推断标注）、`lowering`（运行时降级调用）、`extern`（函数体内全局声明）、`globals`（`g_<地址>` 合成全局）、`opaque`（未实现指令语义）、`ir-labels`（直接出现在值/调用位置的内部长符号）。最后比较两切片同名方法的状态和签名行差异，并把完整逐方法结果写到 `--json`，便于比较后续迭代。逐方法发现默认只作质量目标报告，不影响退出码；加 `--strict-methods` 才计入退出状态。`--exports` 加入导出函数，`--all` 检查全部方法；`--builtin-accessor` 从随机样本中排除 libSystem 的 `objc_msgSend$`/`objc_opt_` 辅助函数，`--pattern` 指定的方法不受此排除影响。

### Swift 风格指标与聚焦函数

`scripts/check-objc-main.py` 对抽样中由 Swift 定义的每个方法（原始符号以 `_$s`/`_$S` 开头且不是 `...FTo` 这类 `@objc` thunk，或 demangle 名含 `type metadata constructor`）计算 Swift 风格指标，与原有问题类别分开汇报，JSON 中每行多出 `swift: true` 与 `style`，每个切片多出 `swift_style` 汇总；`main` 的指标放在 `main.entry_style`，不计入 Swift 方法汇总与分母：

| 指标 | 含义 |
|---|---|
| `swift_header` / `header` | 签名行是否 `func <Swift 名>(`，并记录签名行 |
| `let_var` | `let x =` / `var x =` 局部声明次数 |
| `c_types`、`struct_s`、`c_casts` | `uint64_t` 等 C 整数类型、`struct s_<地址>_<n>` 合成结构、`*(uint64_t*)`/`(struct s_...)` 强转 |
| `result_register` | `__result_rdx()` 等返回寄存器占位 |
| `swift_runtime` | 隐式 Swift 运行时的出现次数：`swift_bridgeObjectRetain/Release`、`swift_retain(_n)/release(_n)`、`swift_beginAccess/endAccess`、`swift_isUniquelyReferenced*`、`swift_allocObject`、`swift_unknownObjectWeakInit/Assign`、`swift_initStaticObject`、`swift_once`、`__trap(`（不会误配 `semantic`） |
| `self_fields` | 不同的 `self.<名>` 成员访问个数 |
| `field_offset`、`metadata` | `direct_field_offset_for_...`、`type_metadata_accessor_for_`/`type_metadata_for_` 出现次数 |
| `raw_stdlib` | `_sS...`/`_ss...` 原始 stdlib 链接名（`_s8...` 是应用符号，不计） |
| `opaque`、`inferred` | `__opaque(`/未实现指令语义、`arguments inferred` 注解 |
| `raw_strings` | `0x` 后 12 位以上十六进制常量（隐藏的 Swift 字符串/数据立即数） |
| `long_ids` | 超过 40 字符的标识符，排除 Swift 运行时调用（已计入 `swift_runtime`） |

汇总给出每个切片 Swift 方法的 13 项风格属性达成数 `met/max` 与百分比（`func_header`、`let_or_var_locals`、无各类 C/运行时/字段偏移/元数据/stdlib/注解/大常量、`self_fields_used`、`short_ids`），并列出各指标总计与单方法最大值。

`--focus <地址>`（可重复，按切片内地址；也接受省略 0x100000000 基址的写法如 `0x10000aed0`）与 `--symbol <子串>`（可重复，取地址顺序第一个名字或 demangle 名包含该子串的符号）在每切片额外反编译这些函数并打印 `style` 指标与签名行；它们不改变抽样和退出码，已出现在抽样中的函数不重复。`scripts/report-swift-style.py` 是对 `scripts/check-objc-main.py` 及其 `--json` 输出的精简包装，按切片打印 `main` 条目指标、Swift 方法计数、属性达成和聚焦函数表，例如：

```sh
python3 -I -B scripts/report-swift-style.py --engine target/release/zword \
  --binary /path/to/App/Contents/MacOS/App --samples 40 \
  --focus 0x10000aed0 --symbol dissolveFolder --detail \
  --json /tmp/swift-style.json
```
