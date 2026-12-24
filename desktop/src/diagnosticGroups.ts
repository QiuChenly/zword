// Keep the impact order stable even when the engine reports index status last.
const impacts = {
  index: '函数搜索和交叉引用可能有遗漏',
  targets: '部分调用或跳转的目标未确定',
  decoding: '部分指令需要核对',
  names: '部分符号名已跳过',
  other: '其他诊断',
}

type Impact = keyof typeof impacts
type Diagnostic = { raw: string; explanation?: string }

// Only exact engine messages have known meanings. Preserve the host's text for comparison.
const messages = new Map<string, [Impact, string]>([
  ['function_index_partial', ['index', '函数索引不完整，依赖它的交叉引用索引也不完整。']],
  ['control flow has unresolved successors', ['targets', '分析器无法确定下一步会执行哪条指令，已停止跟踪这条路径。']],
  ['direct call target is outside Mach-O discovery code ranges or unrepresentable',
    ['targets', '直接调用的目标超出本次扫描的 Mach-O 代码范围，或目标地址无法表示。']],
  ['indirect calls have unresolved targets', ['targets', '静态分析未能确定间接调用指向的函数。']],
  ['control flow enters a previously decoded instruction', ['decoding', '执行路径进入已解码指令的中间，分析器在此停止解码。']],
  ['instruction overlaps a previously decoded instruction', ['decoding', '新指令与已解码的指令重叠，分析器在此停止解码。']],
  ['reachable instruction is invalid or truncated', ['decoding', '分析器遇到无效或不完整的指令，无法继续解码这条路径。']],
  ['undecoded gaps that decode as code were decoded speculatively',
    ['decoding', '分析器将已知路径未覆盖的部分字节暂按指令解码，相关引用仍需核对。']],
  ['invalid Mach-O symbol names skipped', ['names', '已跳过为空、无法读取或含有控制字符的 Mach-O 符号名，按名称搜索可能有遗漏。']],
])

export function diagnosticGroups(warnings: readonly string[]) {
  const byImpact = new Map<Impact, Diagnostic[]>()
  for (const raw of warnings) {
    const [impact, explanation] = messages.get(raw) ?? ['other']
    const items = byImpact.get(impact) ?? []
    items.push({ raw, explanation })
    byImpact.set(impact, items)
  }
  return (Object.keys(impacts) as Impact[]).flatMap(impact => {
    const items = byImpact.get(impact)
    return items ? [{ title: impacts[impact], items }] : []
  })
}
