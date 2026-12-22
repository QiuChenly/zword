import { useEffect, useState, useSyncExternalStore } from 'react'
import { listen } from '@tauri-apps/api/event'
import { isTauri } from '@tauri-apps/api/core'
import { Activity, Check, Clock3 } from 'lucide-react'
import type { Request } from './contract'
import './motion.css'

type Running = { key: number; label: string; start: number; id?: string; slice?: string; operation?: string; taskId?: number; stage?: number; total?: number; detail?: string }
type Phase = { id: string; slice: string; operation: string; taskId?: number; stage: number; total: number; detail: string }
let seq = 0
let jobs: Running[] = []
const observers = new Set<() => void>()
const listenJobs = (cb: () => void) => { observers.add(cb); return () => { observers.delete(cb) } }
const snapshot = () => jobs
function publish(next: Running[]) { jobs = next; observers.forEach(f => f()) }
const sections: Record<string, string> = { swift: 'Swift 类型', objc: 'Objective-C 类', qt: 'Qt 元对象', classes: 'C++ 类型', functions: '函数列表', strings: '字符串', imports: '导入表', exports: '导出表', segments: '映像区段' }
const views: Record<string, string> = { decompile: '恢复伪代码', assembly: '解码指令', references: '查找交叉引用', callers: '查找调用方', callees: '查找被调用函数', ir: '读取中间表示', bytes: '读取字节', declaration: '还原类型声明' }
export function taskLabel(r: Request) {
  if (r.operation === 'prepare') return '建立分析索引'
  if (r.operation === 'export') return '导出工程'
  if (r.operation === 'view') return views[r.view || ''] || '读取代码'
  return (r.query ? '搜索' : '加载') + (sections[r.section || ''] || '数据')
}
export async function track<T>(label: string, run: () => Promise<T>, request?: Request) {
  const key = ++seq
  publish([...jobs, {key, label, start: performance.now(), id: request?.id, slice: request?.slice, operation: request?.operation, taskId: request?.taskId}])
  try { return await run() } finally { publish(jobs.filter(j => j.key !== key)) }
}
// An OS dialog may outlive its cancelled task. Remove the matching activity
// immediately, without touching reads, retries or any other slice.
export function dismissTask(r: Request) {
  if (r.scope && r.taskId != null) {
    publish(jobs.filter(j => !(j.id === r.id && j.slice === r.slice && j.operation === r.scope && j.taskId === r.taskId)))
  }
}
function useProgress() { return useSyncExternalStore(listenJobs, snapshot) }
function useTime(start?: number) {
  const [now, set] = useState(performance.now())
  useEffect(() => {
    if (start == null) return
    set(performance.now())
    const id = window.setInterval(() => set(performance.now()), 200)
    return () => clearInterval(id)
  }, [start])
  return start == null ? 0 : Math.max(0, now - start) / 1000
}
export function Wait({ text }: { text: string }) {
  const [since] = useState(() => performance.now())
  const sec = useTime(since)
  return <div className="local-wait" role="status"><div className="meter" role="progressbar" aria-label={text}><i/></div><div><b>{text}</b><time>{sec.toFixed(1)} s</time></div>{sec >= 8 && <small>仍在等待引擎返回，其他视图可继续使用</small>}</div>
}
export function JobProgress({ id, label }: {id?: string; label: string}) {
  const active = useProgress().find(j => j.id === id && (j.operation === 'prepare' || j.operation === 'export' || !id))
  const [since] = useState(() => performance.now())
  const sec = useTime(active?.start ?? since)
  return <div className="job-state" aria-busy="true">
    <div className="job-line"><Activity size={16}/><span role="status">{active?.detail ?? label}</span><time><Clock3 size={12}/>{sec.toFixed(1)} s</time></div>
    <div className="meter" role="progressbar" aria-label={label}><i/></div>
    {active?.total && active.stage ? <div className="job-stages">{Array.from({length:active.total}, (_,i) => <span key={i} className={i+1 === active.stage ? 'current' : i+1 < active.stage! ? 'done' : ''}>{i+1 < active.stage! ? <Check size={13}/> : i+1}</span>)}<small>步骤 {active.stage} / {active.total}</small></div> : null}
    {sec > 6 && <p>已等待 {Math.floor(sec)} 秒。首次分析大型文件可能需要几分钟，可随时取消。</p>}
  </div>
}
export function ActivityBar() {
  const active = useProgress()
  const job = active.at(-1)
  const sec = useTime(job?.start)
  useEffect(() => {
    if (!isTauri()) return
    const off=listen<Phase>('analysis-progress', ({payload:p}) => {
      if (!Number.isInteger(p.total) || p.total < 1 || p.total > 32 || !Number.isInteger(p.stage) || p.stage < 1 || p.stage > p.total) return
      publish(jobs.map(j => j.id === p.id && (j.slice ?? '') === p.slice && j.operation === p.operation
        && j.taskId === (p.taskId ?? undefined) && p.stage >= (j.stage ?? 0)
        ? { ...j, stage: p.stage, total: p.total, detail: p.detail } : j))
    }).catch(()=>undefined)
    return () => { void off.then(f=>f?.()) }
  }, [])
  if (!job || sec < .18) return null
  return <div className="global-activity" aria-live="polite"><div className="meter"><i/></div>
    {job.operation!=='prepare' && job.operation!=='export' && <div className="activity-badge"><Activity size={13}/>{job.label}{active.length>1?` · ${active.length} 项`:''}<time>{sec.toFixed(1)} s</time></div>}
  </div>
}
