import { useLayoutEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { ChevronLeft, ChevronRight, Circle, Cpu, Download, Play, Square, StepForward } from 'lucide-react'
import './LiveControls.css'

type Target = { id: string; slice?: string; entry: string }
type Props = Target & {
  breakpoint?: string
  onBreak: (pc?: string) => void
  onCursor: (pc?: string) => void
  onSplit: () => void
}
type Action = 'launch' | 'breakpoint' | 'continue' | 'snapshot' | 'record' | 'stop' | 'replay' | 'list' | 'get'
type Registers = Record<string, string>
type Region = { start: string; size: number; perm: string; name?: string; data: string; truncated?: boolean; code?: boolean }
type Change = { op: string; address: string; size: number; value: string }
type Step = { pc: string; registers?: Registers; changes?: Change[] }
type ReplayStep = { pc: string; changes: Registers; memory: { op: string; address: string; size: number; value: string }[]; matched?: boolean }
type Replay = {
  matched: number; total: number; actual?: number; equal: boolean; detail: string; stop?: string
  steps: ReplayStep[]
  path?: { statements: { code: string; step: number; derived: boolean; kind?: string }[] }
  final?: Registers
}
type RecordingInfo = { id: string; label: string; pc: string; steps: number; compatible: boolean; saved?: string; entry?: string }
type Live = {
  state: 'ready' | 'stopped' | 'recorded' | 'exited'
  pid?: number; pc?: string; registers?: Registers; threads?: { id: number; pc: string }[]
  regions?: Region[]; truncated?: boolean; steps?: Step[]; stopReason?: string
  recording?: string; label?: string; entry?: string; replay?: Replay; recordings?: RecordingInfo[]
}
type Run = { session?: string; busy?: Action; live?: Live; error?: string; replacing?: string }
type Query = { action: Action; session: string; address?: string; recording?: string; label?: string }
type Frame = 'initial' | 'final' | number
const progress = {
  launch: '正在通过 LLDB 启动目标…', breakpoint: '正在设置断点…', continue: '正在运行到断点…',
  record: '正在单步录制寄存器与内存变化…', stop: '正在结束调试…',
  snapshot: '正在读取本地快照…', replay: 'Unicorn 正在从快照模拟…', list: '正在读取录制列表…', get: '正在读取录制…',
}
const status = { ready: '已启动并暂停', stopped: '已命中断点', recorded: '已录制 · 快照已保存在本机', exited: '目标已退出' }
const GPR = ['rax', 'rbx', 'rcx', 'rdx', 'rsi', 'rdi', 'rbp', 'rsp', 'r8', 'r9', 'r10', 'r11', 'r12', 'r13', 'r14', 'r15', 'rflags', 'rip']

function debug({ id, slice, entry }: Target, query: Query) {
  return invoke<Live>('analyze', { request: {
    id, slice, operation: 'debug', item: { address: entry }, query: JSON.stringify(query),
  } })
}
const randomSession = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join('')

function framePC(live: Live, frame: Frame) {
  if (frame === 'initial') return live.pc ?? live.steps?.[0]?.pc
  if (frame === 'final') return live.steps?.at(-1)?.pc
  return live.steps?.[frame]?.pc ?? live.pc
}

export function LiveControls(props: Props) {
  return <LiveSession key={JSON.stringify([props.id, props.slice, props.entry])} {...props} />
}

function LiveSession(props: Props) {
  const { id, slice, entry, breakpoint, onBreak, onCursor } = props
  const [run, setRun] = useState<Run>({})
  const { busy, live, error } = run
  const [saved, setSaved] = useState<{ items: RecordingInfo[]; selected?: string }>()
  const choice = saved?.items.find(item => item.id === saved.selected)
  const [label, setLabel] = useState('')
  const name = label.trim()
  const invalidName = Array.from(name).length > 80 || /\p{Cc}/u.test(name)
  const [expanded, setExpanded] = useState(false)
  const [frame, setFrame] = useState<Frame>(0)
  const panel = useRef<HTMLElement>(null)
  const current = useRef<{ session: string; process: boolean; pending: boolean } | null>(null)
  // Local record reads (list/get/replay) need a well-formed session id but no live worker.
  const local = useRef(randomSession())
  const callbacks = useRef(props)
  useLayoutEffect(() => { callbacks.current = props })

  // Reads of local records never start LLDB or Unicorn.
  useLayoutEffect(() => {
    let mounted = true
    const session = randomSession()
    callbacks.current.onCursor(undefined)
    void debug({ id, slice, entry }, { action: 'list', session }).then(reply => {
      if (!mounted || !Array.isArray(reply.recordings)) return
      const items = reply.recordings
      const best = items.find(item => item.compatible)
      setSaved(items.length ? { items, selected: best?.id } : undefined)
      if (best) void load(best.id, session)
    }).catch(() => { if (mounted) setSaved(undefined) })
    return () => {
      mounted = false
      const active = current.current
      current.current = null
      if (active?.process) {
        void debug({ id, slice, entry }, { action: 'stop', session: active.session }).catch(() => {})
      }
      callbacks.current.onCursor(undefined)
    }
  }, [id, slice, entry])

  async function load(recording: string, session = randomSession()) {
    try {
      const reply = await debug({ id, slice, entry }, { action: 'get', session, recording })
      if (reply.state !== 'recorded') return
      const { recordings, ...result } = reply as Live & { recordings?: RecordingInfo[] }
      setSaved(previous => ({ items: recordings ?? previous?.items ?? [], selected: recording }))
      setRun({ live: result })
      setFrame(0)
      setExpanded(true)
    } catch (reason) {
      const message = (reason instanceof Error ? reason.message : String(reason)) || '无法读取这条录制。'
      setRun({ error: message })
    }
  }

  function finish(message?: string) {
    current.current = null
    callbacks.current.onCursor(undefined)
    setExpanded(false)
    setRun({ error: message })
  }

  async function send(action: Action, recording?: string, notice?: string): Promise<void> {
    const active = current.current
    if (active?.pending && (action !== 'stop' || !active.process)) return
    if (action === 'replay' && (live?.state !== 'recorded' || choice?.compatible === false)) return
    if (action === 'launch' && recording && recording !== choice?.id) return
    const liveAction = action === 'continue' || action === 'record' || action === 'stop'
    const session = action === 'launch' || action === 'list' ? randomSession()
      : liveAction ? run.session : run.session ?? local.current
    if (!session) return
    const request = { session, pending: true, process: action === 'launch' || action === 'breakpoint' || action === 'continue' || action === 'record' }
    current.current = request
    if (panel.current) panel.current.scrollTop = 0
    const query: Query = { action, session }
    if (action === 'launch') {
      query.recording = recording
      if (!recording) query.label = name || undefined
    }
    if ((action === 'continue' || action === 'breakpoint') && breakpoint) query.address = breakpoint
    if ((action === 'replay' || action === 'get') && recording) query.recording = recording
    if (action === 'snapshot') query.recording = recording
    const replacing = action === 'launch' ? recording : action === 'list' ? undefined : run.replacing
    if (action === 'launch' || action === 'list') callbacks.current.onCursor(undefined)
    setRun({ session, busy: action, replacing, live: action === 'launch' || action === 'list' ? undefined : live })
    let reply: Live
    try {
      if (action === 'continue') {
        // The first continue arms the breakpoint separately; from a later stop
        // the host accepts the address together with continue.
        if (live?.state === 'ready') {
          const armed = await debug(props, { action: 'breakpoint', session, address: breakpoint })
          if (current.current !== request) return
          if ((armed as { state?: string }).state !== 'set') throw new Error('断点设置失败，请检查断点地址。')
          reply = await debug(props, { action: 'continue', session })
        } else {
          reply = await debug(props, query)
        }
      } else {
        reply = await debug(props, query)
      }
      if (current.current !== request) return
      if ((action === 'launch' && reply?.state !== 'ready' && reply?.state !== 'exited') ||
          (action === 'breakpoint' && (reply as { state?: string }).state !== 'set') ||
          (action === 'continue' && reply?.state !== 'stopped' && reply?.state !== 'exited') ||
          (action === 'snapshot' && reply?.state !== 'stopped' && reply?.state !== 'recorded' && reply?.state !== 'exited') ||
          (action === 'record' && reply?.state !== 'recorded') ||
          (action === 'replay' && reply?.state !== 'recorded') ||
          (action === 'get' && reply?.state !== 'recorded') ||
          (reply?.state === 'recorded' && reply.steps != null && !Array.isArray(reply.steps)) ||
          (reply?.recordings != null && !Array.isArray(reply.recordings)) ||
          (action === 'replay' && !Array.isArray(reply.replay?.steps))) {
        throw new Error('调试模块返回的状态或记录无效。')
      }
      if (reply.state === 'recorded' && reply.recording) {
        const expected = action === 'record' ? replacing : query.recording
        const items = reply.recordings ?? saved?.items
        if ((expected && reply.recording !== expected) ||
            (items?.length && action !== 'get' && !items.some(item => item.id === reply.recording))) {
          throw new Error('快照与所选录制或当前版本不一致。')
        }
      }
    } catch (reason) {
      if (current.current !== request) return
      const message = (reason instanceof Error ? reason.message : String(reason)) || '调试请求失败，请重试。'
      if (request.process && action !== 'breakpoint') {
        await debug(props, { action: 'stop', session }).catch(() => {})
        if (current.current === request) finish(message)
      } else if (action === 'stop') {
        current.current = null
        setRun({ live, error: message })
      } else {
        current.current = null
        setRun(action === 'list' ? {} : { session, live, error: [notice, message].filter(Boolean).join(' · ') })
      }
      return
    }
    request.pending = false
    if (action === 'list') {
      current.current = null
      const items = reply.recordings ?? []
      setSaved(items.length ? { items, selected: items.find(i => i.compatible)?.id } : undefined)
      if (!items.length) setRun({})
      return
    }
    if (action === 'replay') {
      current.current = null
      const { recordings, ...result } = reply
      if (recordings !== undefined) setSaved(previous => ({ items: recordings, selected: result.recording ?? previous?.selected }))
      setRun({ live: result, error: notice })
      setExpanded(true)
      const replay = result.replay!
      const first = replay.equal ? 0 : Math.min(replay.matched, (result.steps?.length ?? 1) - 1)
      setFrame(Math.max(0, first))
      callbacks.current.onCursor(result.steps?.[first]?.pc ?? result.pc)
      return
    }
    if (action === 'record' || action === 'get') {
      current.current = null
      const { recordings, ...result } = reply
      setSaved(previous => ({ items: recordings ?? previous?.items ?? [], selected: result.recording }))
      setRun({ live: result, error: notice })
      setFrame(0)
      setExpanded(true)
      callbacks.current.onCursor(result.steps?.[0]?.pc ?? result.pc)
      return
    }
    if (action === 'stop' || reply.state === 'exited') {
      if (action === 'stop' && choice && choice.compatible !== false) {
        // Stopping ends the live worker; keep the selected saved recording on
        // screen so it can still be replayed or explicitly re-recorded.
        current.current = null
        callbacks.current.onCursor(undefined)
        setExpanded(false)
        setRun({})
        void load(choice.id, local.current)
        return
      }
      const ended = action === 'stop' ? { ...live } : undefined
      finish(action === 'stop' && ended ? undefined : status.exited)
      return
    }
    if (action === 'snapshot') {
      if (!reply.regions) setRun({ session, live, error: notice })
      return
    }
    if (action === 'breakpoint') {
      setRun({ session, live, error: notice })
      return
    }
    const { recordings, ...result } = reply
    // Stop replies carry registers and pc; the full memory map arrives with a
    // separate snapshot request, which may be bounded and heavy.
    setRun({ session: result.state === 'exited' ? undefined : session, live: result, error: notice,
      replacing: result.state === 'ready' || result.state === 'stopped' ? replacing : undefined })
    if (result.state === 'ready') {
      setExpanded(false)
      callbacks.current.onSplit()
    }
    callbacks.current.onCursor(framePC(result, 0))
    if (result.state === 'stopped') {
      try {
        // The stop reply carries the PC and registers; the memory map is a
        // separate, bounded snapshot request made once the process is paused.
        const snapshot = await debug(props, { action: 'snapshot', session })
        if (current.current !== request) return
        if (snapshot.state !== 'stopped' || !Array.isArray(snapshot.regions)) throw new Error('进程快照数据无效。')
        const merged: Live = { ...result, ...snapshot, state: 'stopped', pid: result.pid ?? snapshot.pid }
        setRun({ session, live: merged, error: notice, replacing })
        setExpanded(true)
        callbacks.current.onCursor(framePC(merged, 0))
      } catch (reason) {
        if (current.current !== request) return
        const message = (reason instanceof Error ? reason.message : String(reason)) || '进程快照读取失败。'
        setRun({ session, live: result, error: message, replacing })
      }
    }
  }

  const state = live?.state
  const recorded = state === 'recorded'
  const canLaunch = !busy && (!run.session || recorded)
  const canSet = canLaunch || !busy && (state === 'ready' || state === 'stopped')
  const canStop = !!run.session && !recorded && busy !== 'stop' && busy !== 'list' && busy !== 'get'
  const hasDetails = recorded || state === 'stopped' || state === 'ready'
  const selected = !!breakpoint && breakpoint === entry
  const hint = breakpoint ? `断点 ${breakpoint}` : '点击 ASM 左侧设置指令断点'
  const incompatible = !state && choice?.compatible === false
  const description = busy ? progress[busy] : state ? status[state]
    : incompatible ? '旧构建的录制，需重新录制后才能查看或模拟' : saved?.items.length ? '选择一条录制，或启动新的调试' : '自定义录制'
  return <section ref={panel} className="live-controls" aria-label="LLDB 调试">
    <div className="live-bar">
      <div className="live-setup" role="group" aria-label="自定义录制">
        <label>新录制<input aria-label="录制名称" aria-invalid={invalidName} placeholder="留空自动命名" autoComplete="off" value={label}
          disabled={!canLaunch} onChange={event => setLabel(event.target.value)} /></label>
        <button type="button" className="live-launch" disabled={!canLaunch || invalidName} onClick={() => send('launch')}
          title="通过 LLDB 启动当前打开的程序，在调试器首次停止处暂停"><Play />启动 LLDB</button>
      </div>
      <div className="live-actions" role="group" aria-label="调试操作">
        <button type="button" disabled={!canSet} aria-pressed={selected} onClick={() => onBreak(selected ? undefined : entry)}
          title={`${selected ? '取消' : '设置'}函数入口断点 ${entry}`}><span className="live-point" />在函数入口断点</button>
        <button type="button" className="live-continue" disabled={!!busy || (state !== 'ready' && state !== 'stopped') || !breakpoint}
          title={hint} onClick={() => send('continue')}><StepForward />继续到断点</button>
        <button type="button" className="live-record" disabled={!!busy || state !== 'stopped'}
          title="命中后单步录制寄存器变化和内存写入" onClick={() => send('record')}><Circle />开始录制</button>
        <button type="button" className="live-stop" disabled={!canStop}
          onClick={() => send('stop')}><Square />结束调试</button>
      </div>
      <div className="live-library" role="group" aria-label="项目录制">
        <label>已保存<select aria-label="录制列表" disabled={!canLaunch || !saved?.items.length}
          value={choice?.id ?? ''} title={choice ? `${choice.label} · ${choice.pc}` : '选择本项目的录制'}
          onChange={event => {
            const item = saved?.items.find(item => item.id === event.target.value)
            if (!item) return
            void send('get', item.id)
          }}>
          {!choice && <option value="" disabled>{saved?.items.length ? '选择录制' : saved ? '上次录制' : '暂无录制'}</option>}
          {saved?.items.map((item, i) => <option key={item.id} value={item.id}>
            {i + 1} · {item.label} · {item.compatible ? `${item.steps} 步` : '旧版本'}
          </option>)}
        </select></label>
        <button type="button" disabled={!canLaunch || !choice} onClick={() => choice && send('launch', choice.id)}
          title="重新启动目标，录制成功后仅替换所选记录">重新录制</button>
        <button type="button" disabled={!canLaunch || !choice || busy === 'get'} onClick={() => choice && send('get', choice.id)}
          title="读取所选录制及其断点快照">加载已保存</button>
        {recorded && <button type="button" className="live-replay" disabled={!!busy} onClick={() => send('replay', live?.recording)}
          title="用 Unicorn 从已保存的断点快照模拟，逐步对照 LLDB 记录"><Cpu />从快照模拟</button>}
      </div>
      {hasDetails && <button type="button" className="live-disclosure" disabled={!!busy} aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}><ChevronRight />记录详情</button>}
      <div className="live-status" role="status">
        <strong>{description}</strong>
        {run.replacing && choice && <span className="live-replacing">正在重录「{choice.label}」，成功后替换</span>}
        {!busy && !recorded && live?.pid != null && <span>PID {live.pid}</span>}
        {canSet && !recorded && <span>{hint}</span>}
        {!busy && state === 'stopped' && live?.pc && <code>{live.pc}</code>}
        {!busy && recorded && <span>{live?.steps?.length ?? 0} 步</span>}
        {!busy && recorded && live?.regions && <span>{live.regions.length} 个内存区域</span>}
      </div>
    </div>
    {invalidName && canLaunch && <p className="live-error" role="alert">录制名称最多 80 个字符，不能包含控制字符。</p>}
    {error && <p className="live-error" role="alert">{error}</p>}
    {!busy && expanded && hasDetails && live && <Recording live={live} entry={entry} slice={slice} frame={frame}
      select={next => { setFrame(next); onCursor(framePC(live, next)) }} />}
  </section>
}

type RecordingProps = Pick<Target, 'entry' | 'slice'> & { live: Live; frame: Frame; select: (f: Frame) => void }
function Recording({ live, entry, slice, frame, select }: RecordingProps) {
  const [downloadError, setDownloadError] = useState(false)
  const { steps = [], registers, replay } = live
  const recorded = live.state === 'recorded'
  const pc = framePC(live, frame)
  const count = steps.length
  const index = typeof frame === 'number' ? frame : -1
  const frameRegisters = index >= 0 ? steps[index]?.registers ?? registers : registers
  const prior = index > 0 ? steps[index - 1]?.registers : registers
  const writes = index >= 0 ? steps[index]?.changes ?? [] : []
  const regions = live.regions ?? []
  const [page, setPage] = useState(0)
  const region = regions.length ? regions[Math.min(page, regions.length - 1)] : undefined

  function download() {
    const link = document.createElement('a')
    try {
      const { recordings, ...data } = live
      void recordings
      const blob = new Blob([JSON.stringify({ entry, slice: slice ?? null, breakpoint: live.pc, ...data }, null, 2)], { type: 'application/json' })
      const url = URL.createObjectURL(blob)
      link.href = url
      const suffix = live.recording && /^[\da-f]{32}$/.test(live.recording) ? `-${live.recording}` : ''
      link.download = `zword-lldb-${/^0x[\da-f]+$/i.test(entry) ? entry : 'record'}${suffix}.json`
      document.body.append(link)
      link.click()
      setDownloadError(false)
    } catch {
      setDownloadError(true)
    } finally {
      link.remove()
      if (link.href) window.setTimeout(() => URL.revokeObjectURL(link.href), 1000)
    }
  }

  return <div className="live-details">
    {replay && <Comparison steps={steps} replay={replay} select={select} />}
    <div className="live-playback">
      <strong>{replay ? 'Unicorn 回放' : 'LLDB 记录'}</strong>
      <span>{count} 步</span>
      {pc && <button type="button" className="live-pc" title="定位到 ASM 指令" onClick={() => select(frame)}>PC {pc}</button>}
      {recorded && <button type="button" className="live-download" onClick={download}><Download />下载 JSON</button>}
    </div>
    {index >= 0 && count > 0 && <div className="live-scrub">
      <button type="button" aria-label="上一步" title="上一步" disabled={!index} onClick={() => select(index - 1)}><ChevronLeft /></button>
      <input type="range" aria-label="回看步骤" min={1} max={count} value={index + 1} disabled={count < 2}
        onChange={e => select(e.currentTarget.valueAsNumber - 1)} />
      <button type="button" aria-label="下一步" title="下一步" disabled={index + 1 >= count} onClick={() => select(index + 1)}><ChevronRight /></button>
      <span>{index + 1} / {count} 步</span>
    </div>}
    {downloadError && <p className="live-error" role="alert">无法下载 JSON 记录，请重试。</p>}
    <RegistersView registers={frameRegisters} prior={prior} />
    {!!writes.length && <div className="live-delta"><span>第 {index + 1} 步内存写入</span>{writes.map((w, i) => <code key={i}>{w.op} {w.address} · {w.size} 字节 · {w.value}</code>)}</div>}
    {region && <div className="live-regions">
      <div className="live-playback">
        <strong>内存区域</strong><span>{regions.length} 个{live.truncated ? ' · 超出预算已截断' : ''}</span>
        <label>区域<select aria-label="内存区域" value={Math.min(page, regions.length - 1)}
          onChange={event => setPage(Number(event.target.value))}>
          {regions.map((item, i) => <option key={`${item.start}:${i}`} value={i}>
            {i + 1} · {item.name || '匿名'} · {item.perm} · {item.size} 字节 · {item.start}{item.truncated ? ' · 截断' : ''}
          </option>)}
        </select></label>
      </div>
      <RegionView key={`${region.start}:${region.size}`} region={region} />
    </div>}
    {replay?.path?.statements?.length ? <div className="live-path" role="group" aria-label="模拟路径伪代码">
      {replay.path.statements.map(({ step, code, derived }, i) => {
        const site = replay.steps[step]?.pc
        if (!site || step >= replay.matched) return null
        return <button type="button" key={i} aria-current={index === step ? 'step' : undefined}
          onClick={() => select(step)}><span>第 {step + 1} 步</span><code>{site}</code>
          <span>{derived ? '推断' : '仅观测'}</span><code>{code}</code></button>
      })}
    </div> : null}
  </div>
}

function RegistersView({ registers, prior }: { registers?: Registers; prior?: Registers }) {
  if (!registers || !Object.keys(registers).length) return null
  return <div className="live-memory" role="group" aria-label="寄存器">
    {GPR.filter(r => r in registers).map(name => {
      const value = registers[name]
      const changed = prior && prior[name] !== undefined && prior[name] !== value
      return <div key={name}>
        <div><strong>{name}</strong>{changed && <b title={`原值 ${prior![name]}`}>已变化</b>}</div>
        <code>{changed ? <mark>{value}</mark> : value}</code>
      </div>
    })}
  </div>
}

function RegionView({ region }: { region: Region }) {
  const [page, setPage] = useState(0)
  const bytes = region.data ?? ''
  const perPage = 256
  const total = Math.ceil(bytes.length / 2)
  const pages = Math.max(1, Math.ceil(total / perPage))
  const current = Math.min(page, pages - 1)
  const start = current * perPage
  const chunk = bytes.slice(start * 2, (start + perPage) * 2)
  let base = 0n
  try { base = BigInt(region.start) } catch { base = 0n }
  const address = (n: number) => `0x${(base + BigInt(n)).toString(16)}`
  return <div className="live-region">
    <div className="live-playback">
      <code>{region.start}</code><span>{region.name || '匿名区域'}</span><span>{region.perm}</span>
      <span>{region.size} 字节{region.truncated ? ' · 未完整读取' : ''}</span>
      <button type="button" disabled={current <= 0} onClick={() => setPage(current - 1)}>上一页</button>
      <span>第 {current + 1} / {pages} 页</span>
      <button type="button" disabled={current + 1 >= pages} onClick={() => setPage(current + 1)}>下一页</button>
    </div>
    <div className="live-hex">{Array.from({ length: Math.ceil(chunk.length / 32) }, (_, i) => {
      const line = chunk.slice(i * 32, i * 32 + 32)
      return <div key={i}><span>{address(start + i * 16)}</span><code>{line.match(/../g)?.join(' ')}</code></div>
    })}</div>
  </div>
}

function Comparison({ steps, replay, select }: { steps: Step[]; replay: Replay; select: (f: Frame) => void }) {
  const { matched, total, equal, detail } = replay
  const expected = steps[matched]
  const actual = replay.steps[matched]
  // Recorded steps store full registers; the replay reports only changed ones.
  const prior = matched > 0 ? steps[matched - 1]?.registers ?? steps[0]?.registers : steps[0]?.registers
  const replayChanges = actual?.changes ?? {}
  const regDiffs: { name: string; recorded?: string; simulated?: string }[] = []
  if (expected && prior) {
    for (const [name, value] of Object.entries(expected.registers ?? {})) {
      if (name === 'rip' || prior[name] === value) continue
      const simulated = replayChanges[name]
      if (simulated !== undefined && canonicalHex(simulated) === canonicalHex(value)) continue
      regDiffs.push({ name, recorded: value, simulated })
    }
  }
  const writeKey = (change: Change) => `${canonicalHex(change.address)}:${change.size}:${canonicalHex(change.value)}`
  const recordedWrites = (expected?.changes ?? []).filter(change => change.op === 'write')
  const replayWrites = (actual?.memory ?? []).filter(change => change.op === 'write')
  const replayKeys = new Set(replayWrites.map(writeKey))
  const recordedKeys = new Set(recordedWrites.map(writeKey))
  const missingWrites = recordedWrites.filter(change => !replayKeys.has(writeKey(change)))
  const extraWrites = replayWrites.filter(change => !recordedKeys.has(writeKey(change)))
  return <div className="live-comparison" role="status">
    <strong className={equal ? 'live-match' : 'live-mismatch'}>Unicorn · {equal ? '一致' : '连续一致'} {matched}/{total} 步</strong>
    <span>{detail}</span>
    {!equal && <div className="live-divergence">
      {expected || actual ? <>
        <strong>首处分歧 · 第 {matched + 1} 步</strong>
        {expected ? <button type="button" onClick={() => select(matched)}>LLDB {expected.pc}</button> : '录制已结束'}
        {actual ? <button type="button" onClick={() => select(matched)}>Unicorn {actual.pc}</button> : '模拟已结束'}
        {expected && actual && expected.pc !== actual.pc && <code>PC {expected.pc} → {actual.pc}</code>}
        {regDiffs.slice(0, 8).map(diff => <code key={diff.name}>{diff.name} {diff.recorded ?? '—'} → {diff.simulated ?? '—'}</code>)}
        {regDiffs.length > 8 && <span>另有 {regDiffs.length - 8} 个寄存器差异</span>}
        {missingWrites.slice(0, 8).map((change, i) => <code key={`missing:${i}`}>缺少写入 {change.address} · {change.size} 字节 · {change.value}</code>)}
        {extraWrites.slice(0, 8).map((change, i) => <code key={`extra:${i}`}>多出写入 {change.address} · {change.size} 字节 · {change.value}</code>)}
        {(missingWrites.length > 8 || extraWrites.length > 8) &&
          <span>另有 {Math.max(0, missingWrites.length - 8) + Math.max(0, extraWrites.length - 8)} 条内存差异</span>}
      </> : <><strong>首处分歧 · 停止原因</strong>
        {!!steps.length && <button type="button" onClick={() => select(steps.length - 1)}>末步 PC {steps.at(-1)?.pc}</button>}</>}
    </div>}
  </div>
}

function canonicalHex(value: string) {
  try { return `0x${BigInt(value).toString(16)}` } catch { return value.toLowerCase() }
}
