import { useRef, useState } from 'react'
import type { Content } from './contract'

// Offline observations are data. Never turn an imported name into an action,
// or assign a PC to the current listing just because its line number exists.
export function runtimeView(raw: unknown, binaryId: string, assembly: Content): Content {
  const invalid = () => new Error('路径证据格式无效，请选择重建生成的 evidence.json。')
  if (!raw || typeof raw !== 'object') throw invalid()
  const v = raw as Record<string, unknown>
  const graph = assembly.graph
  if (!graph || !assembly.sites || v.binary_id !== binaryId || v.entry !== graph.entry) {
    throw new Error('这份记录与当前切片或函数入口不匹配。')
  }
  if (typeof v.text !== 'string' || !v.text.trim() || v.text.length > 512 * 1024 || /[\0\r‪-‮⁦-⁩]/.test(v.text)
      || !Array.isArray(v.origins) || !v.origins.length || typeof v.records !== 'number' || !Number.isInteger(v.records)
      || v.records < 1 || v.records > 128 || typeof v.live_records !== 'number' || !Number.isInteger(v.live_records)
      || v.live_records < 0 || v.live_records > v.records) throw invalid()
  const rows = v.text.replace(/\n$/, '').split('\n')
  if (rows.length > 8192 || rows.some(s => s.length > 4096)) throw invalid()
  const sites = rows.map(() => [] as string[])
  const known = new Set(assembly.sites.map(([pc]) => pc))
  for (const origin of v.origins) {
    const index = origin?.line
    if (!Number.isInteger(index) || index < 1 || index > rows.length || sites[index - 1].length || !Array.isArray(origin.records)
        || !origin.records.length || origin.records.length > v.records) throw invalid()
    const anchors = new Set<string>()
    for (const ref of origin.records) {
      if (!Array.isArray(ref) || ref.length !== 3) throw invalid()
      const [file, step, pc] = ref
      if (!Number.isInteger(file) || file < 0 || file >= v.records || !Number.isInteger(step) || step < 0 || step >= 2048) throw invalid()
      if (!known.has(pc)) throw new Error('路径引用了当前函数图以外的地址。')
      anchors.add(pc)
    }
    sites[index - 1] = [...anchors]
  }
  const note = `// 导入 ${v.records} 份记录，含 ${v.live_records} 份原生观测 · 仅覆盖已记录路径，未在本窗口重放`
  return {graph, sites:[[], ...sites], title:graph.entry, language:'observed', text:`${note}\n${v.text}`,
    address:graph.entry, status:'partial', warnings:['外部记录仅供核对。未观测路径和原始类型仍未知。'], related:[]}
}

export function ImportRuntime({binaryId, assembly, apply, notify}: {
  binaryId:string; assembly:Content; apply:(data:Content)=>void; notify:(message:string)=>void
}) {
  const input = useRef<HTMLInputElement>(null)
  const [busy,setBusy] = useState(false)
  async function load(file?:File) {
    if (!file || busy) return
    setBusy(true)
    try {
      if (file.size > 4 * 1024 * 1024) throw new Error('路径证据超过 4 MiB，请减少合并的记录数。')
      const data = runtimeView(JSON.parse(await file.text()),binaryId,assembly)
      if (input.current) apply(data)
    } catch (error) {
      if (input.current) notify(error instanceof SyntaxError ? '文件不是有效的 JSON。' : String(error instanceof Error ? error.message : error))
    } finally { setBusy(false) }
  }
  return <><input type="file" hidden ref={input} aria-label="选择路径证据" accept=".json,application/json" onChange={e=>{
    const file=e.currentTarget.files?.[0]; e.currentTarget.value=''; void load(file)
  }}/><button className="subtle source-swap" disabled={busy} title="选择离线重建生成的 evidence.json，按当前函数核对地址" onClick={()=>input.current?.click()}>{busy?'读取中…':'导入路径'}</button></>
}
