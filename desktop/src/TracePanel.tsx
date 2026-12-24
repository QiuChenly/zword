import { memo, useCallback, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { ArrowRight, ChevronLeft, ChevronRight, Cpu, Download, ListOrdered, Play, RefreshCw } from 'lucide-react'
import { Blank } from './common'
import './TracePanel.css'

type Props = { id: string; binaryId?: string; slice?: string; address: string; onSite: (address: string) => void }
const kinds = { read: '读取', write: '写入', return: '返回', branch: '条件' }
type Statement = { step: number; kind: keyof typeof kinds; code: string; value: string; derived: boolean }
type PathView = {
  visited: number; available: number; branches: number; stack_writes: number
  unknown: number; truncated: boolean; statements: Statement[]
}
type Registers = Record<string, string>
type Step = {
  pc: string; instruction: string; next: string; changes: Registers
  memory: { op: 'read' | 'write'; address: string; size: number; value: string }[]
}
const stops = {
  returned: '已返回', limit: '达到步数上限', call: '遇到调用', external: '离开函数',
  unsupported: '不支持的指令', fault: '模拟异常', timeout: '模拟超时',
}
type Trace = {
  backend: string; entry: string; stop: keyof typeof stops; detail: string
  initial: Registers; final: Registers; steps: Step[]; path?: PathView
}
type TraceRecord = Pick<Props, 'binaryId' | 'slice'> & { trace: Trace }
const pageSize = 100
const parameters = ['RDI', 'RSI', 'RDX', 'RCX', 'R8', 'R9']

function integerArgument(input: string) {
  const value = input.trim()
  if (!value) return '0'
  const match = /^([+-]?)(?:0x([\da-f]+)|(\d+))$/i.exec(value)
  if (!match) return ''
  // Check magnitude separately because BigInt does not accept a sign before a hex prefix.
  const digits = (match[2] ?? match[3]).replace(/^0+/, '') || '0'
  if (digits.length > (match[2] ? 16 : 20)) return ''
  const magnitude = match[2] ? `0x${digits}` : digits
  const negative = match[1] === '-'
  const limit = negative ? 1n << 63n : (1n << 64n) - 1n
  if (BigInt(magnitude) > limit) return ''
  return negative ? `-${magnitude}` : magnitude
}

function Site({ address, onSite, label, tabIndex }: Pick<Props, 'address' | 'onSite'> & { label: string; tabIndex?: number }) {
  const title = `${label} · 查看汇编 ${address}`
  return <button type="button" className="trace-site" title={title} aria-label={title} tabIndex={tabIndex}
    onClick={() => onSite(address)}>{address}</button>
}

export function TracePanel(props: Props) {
  // Each target owns its input and async state, including when navigating A → B → A.
  const { id, binaryId, slice, address } = props
  return <TraceSession key={JSON.stringify([id, binaryId, slice, address])} {...props} />
}

function TraceSession({ id, binaryId, slice, address, onSite }: Props) {
  const [inputs, setInputs] = useState(() => parameters.map(() => ''))
  const [stepLimit, setStepLimit] = useState('256')
  const [bufferOpen, setBufferOpen] = useState(false)
  const [pointerArg, setPointerArg] = useState(0)
  const [bufferInput, setBufferInput] = useState('')
  const [run, setRun] = useState<{ busy?: boolean; error?: string; trace?: Trace }>({})
  const { busy, error, trace } = run
  const hex = bufferOpen ? bufferInput.replace(/\s/g, '') : ''
  const badBuffer = hex.length > 512 || hex.length % 2 !== 0 || /[^\da-f]/i.test(hex)
  const buffer = hex ? { arg: pointerArg, hex } : undefined
  const pointerReg = parameters[pointerArg]
  const pointer = trace?.initial[pointerReg.toLowerCase()] ?? trace?.initial[pointerReg]
  // The provider supplies the pointer. Keep the original integer draft for when the buffer is off.
  const args = inputs.map((value, i) => i === buffer?.arg ? '0' : integerArgument(value))
  const invalid = args.indexOf('')
  const steps = Number(stepLimit)
  const badLimit = !/^\d+$/.test(stepLimit) || steps < 1 || steps > 2048
  const warning = invalid >= 0 ? `${parameters[invalid]} 请输入有符号或无符号 64 位整数。`
    : badLimit ? '模拟步数须为 1 至 2048 之间的整数。'
    : badBuffer ? '缓冲区初值需为 1 至 256 字节，每字节两位十六进制数字，可用空格分隔。' : ''

  async function simulate() {
    if (busy || warning || !address) return
    setRun({ busy: true })
    try {
      const trace = await invoke<Trace>('analyze', { request: {
        id, slice, operation: 'trace', item: { address }, query: JSON.stringify({ args, steps, buffer }),
      } })
      if (!Array.isArray(trace?.steps) || !trace.initial || !trace.final) throw new Error('未收到完整的模拟结果。')
      setRun({ trace })
    } catch (reason) {
      setRun({ error: (reason instanceof Error ? reason.message : String(reason)) || '模拟失败，请重试。' })
    }
  }

  return <section className="trace-panel" aria-label="Unicorn 单函数模拟">
    <header className="trace-head">
      <h2><Cpu />Unicorn 单函数模拟</h2>
      <span>入口 {address ? <Site label="函数入口" address={trace?.entry || address} onSite={onSite} /> : '—'}</span>
      <div className="trace-actions">
        <label>模拟步数<input type="number" min={1} max={2048} step={1} value={stepLimit} disabled={busy}
          aria-invalid={badLimit} onChange={e => { setStepLimit(e.target.value); setRun({}) }} /></label>
        <button type="button" className="primary" disabled={busy || !!warning || !address} onClick={simulate}>
          {busy ? <><RefreshCw className="spin" />模拟中…</> : error ? <><RefreshCw />重试</> : <><Play />运行模拟</>}
        </button>
      </div>
    </header>
    <div className="trace-config">
      <div className="trace-caption"><h3>x86_64 SysV 整数参数</h3><span>64 位十进制或 0x 十六进制，可带正负号，留空为 0</span></div>
      <div className="trace-args">
        {parameters.map((name, i) => <label key={name}><span>{name}</span>
          <input type="text" spellCheck={false} autoComplete="off" placeholder="0" value={i === buffer?.arg ? '指针' : inputs[i]}
            title={i === buffer?.arg ? '使用私有缓冲区指针' : inputs[i] || '0'}
            disabled={busy || i === buffer?.arg} aria-invalid={!args[i]} onChange={e => {
              const next = [...inputs]
              next[i] = e.target.value
              setInputs(next)
              setRun({})
            }} />
        </label>)}
      </div>
      <div className="trace-options">
        <button type="button" className="trace-buffer-toggle" disabled={busy} aria-expanded={bufferOpen} onClick={() => {
          if (bufferInput.trim()) setRun({})
          setBufferOpen(!bufferOpen)
        }}><ChevronRight />私有缓冲区</button>
        <p>仅整数 ABI，使用隔离栈。遇到调用或系统调用即停止。轨迹仅供回看，不支持实时调试。</p>
      </div>
      {bufferOpen && <div className="trace-buffer">
        <div className="trace-buffer-fields">
          <label>指针参数<select disabled={busy} value={pointerArg} onChange={e => {
            setPointerArg(Number(e.target.value))
            if (buffer) setRun({})
          }}>
            {parameters.map((name, i) => <option key={name} value={i}>{name}</option>)}
          </select></label>
          <label>缓冲区初值<input type="text" spellCheck={false} autoComplete="off" placeholder="41 42 43 00" value={bufferInput}
            disabled={busy} aria-invalid={badBuffer} onChange={e => { setBufferInput(e.target.value); setRun({}) }} /></label>
        </div>
        <p>输入 1 至 256 字节十六进制数，可用空格分隔。私有缓冲区共 4096 字节，余下补零。</p>
        {!buffer && <p>留空或收起后使用普通整数参数。模拟不执行内部调用、外部调用或系统服务。</p>}
        {buffer && !badBuffer && <p>
          <strong>{pointerReg}</strong> 使用缓冲区指针{pointer && <code> {pointer}</code>}，已填 {hex.length / 2} 字节。收起可恢复整数参数。
        </p>}
      </div>}
      {warning && <p role="alert" className="trace-warning">{warning}</p>}
    </div>
    {busy ? <Blank busy text="正在模拟函数…" /> : error ? <div className="blank" role="alert"><span>{error}</span></div>
      : trace ? <TraceResult trace={trace} binaryId={binaryId} slice={slice} onSite={onSite} />
        : <div className="blank trace-empty" role="status"><ListOrdered /><h3>尚无指令轨迹</h3>
          <span>{address ? '点击「运行模拟」，逐步查看寄存器变化和内存读写。' : '请选择有入口地址的函数。'}</span>
        </div>}
  </section>
}

function downloadRecord({ binaryId, slice, trace }: TraceRecord) {
  // Export the original response, independent of the page, view and collapsed conditions.
  const record = { entry: trace.entry, slice: slice ?? null, binaryId: binaryId ?? null, trace }
  const blob = new Blob([JSON.stringify(record, null, 2)], { type: 'application/json' })
  const link = document.createElement('a')
  const url = URL.createObjectURL(blob)
  try {
    link.href = url
    link.download = `zword-trace-${/^0x[\da-f]+$/i.test(trace.entry) ? trace.entry : 'record'}.json`
    document.body.append(link)
    link.click()
  } finally {
    link.remove()
    window.setTimeout(() => URL.revokeObjectURL(url), 1000)
  }
}

function TraceResult({ trace, binaryId, slice, onSite }: TraceRecord & Pick<Props, 'onSite'>) {
  const [downloadError, setDownloadError] = useState(false)
  const { steps, stop, final } = trace
  const returned = stop === 'returned'
  function download() {
    try {
      downloadRecord({ binaryId, slice, trace })
      setDownloadError(false)
    } catch {
      setDownloadError(true)
    }
  }
  return <>
    <div className="trace-result" role="status">
      <div className="trace-summary">
        <strong className={returned ? 'success' : 'trace-warning'}><i className={`dot${returned ? '' : ' warn'}`} />{stops[stop] ?? stop}</strong>
        <span>共 {steps.length} 步</span><span>{trace.backend}</span>
        <span className="trace-rax">{returned ? '返回 RAX' : '停止时 RAX'} <code>{final.rax ?? final.RAX ?? '—'}</code></span>
      </div>
      <div className="trace-report">
        <p>{trace.detail}</p>
        <button type="button" className="subtle" onClick={download} title="下载本次模拟的完整 JSON 记录"><Download />下载原始记录</button>
      </div>
      {downloadError && <p role="alert" className="trace-warning">无法下载 JSON 记录，请重试。</p>}
    </div>
    {steps.length === 0 ? <Blank text="没有可回看的指令步骤" /> : <TraceBody trace={trace} onSite={onSite} />}
  </>
}

type Row = { step: number; statement?: Statement }

function TraceBody({ trace, onSite }: { trace: Trace; onSite: Props['onSite'] }) {
  const { steps, path } = trace
  const instructions = useMemo<Row[]>(() => steps.map((_, step) => ({ step })), [steps])
  const statements = useMemo<Row[]>(() => (path?.statements ?? [])
    .filter(s => Number.isInteger(s.step) && steps[s.step])
    .map(statement => ({ step: statement.step, statement })), [path, steps])
  const effects = useMemo(() => statements.filter(row => row.statement?.kind !== 'branch'), [statements])
  const [current, select] = useState(instructions[0])
  const [asPath, setPath] = useState(false)
  const [conditions, setConditions] = useState(true)
  const rows = !asPath ? instructions : conditions ? statements : effects
  const index = rows.indexOf(current)
  const start = Math.max(0, Math.floor(index / pageSize) * pageSize)
  const list = useRef<HTMLDivElement>(null)
  const focusRow = useRef(false)
  const choose = useCallback((i: number) => { if (rows[i]) select(rows[i]) }, [rows])

  function switchList(toPath: boolean, expanded = conditions) {
    const next = !toPath ? instructions : expanded ? statements : effects
    // Several observations can belong to the same execution step, even at a repeated PC.
    if (!next.includes(current)) {
      select(next.find(row => row.step >= current.step) ?? next.at(-1) ?? instructions[current.step])
    }
    setPath(toPath)
    setConditions(expanded)
  }
  useLayoutEffect(() => {
    const button = list.current?.querySelector<HTMLButtonElement>('[aria-current="step"]')
    if (focusRow.current) button?.focus({ preventScroll: true })
    focusRow.current = false
    button?.scrollIntoView({ block: 'nearest' })
  }, [current, rows])
  function navigate(e: KeyboardEvent<HTMLDivElement>) {
    if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return
    const positions: Record<string, number> = { ArrowUp: index - 1, ArrowDown: index + 1, Home: 0, End: rows.length - 1 }
    const next = positions[e.key]
    if (next === undefined) return
    e.preventDefault()
    if (next === index || !rows[next]) return
    focusRow.current = true
    choose(next)
  }

  return <div className={`trace-body${asPath ? ' showing-path' : ''}`}>
    <section className="trace-timeline" aria-label={asPath ? '路径伪代码' : '指令轨迹'}>
      <header className="trace-toolbar">
        <div className="trace-switch" role="group" aria-label="模拟结果视图">
          <button type="button" aria-pressed={!asPath} onClick={() => switchList(false)}>指令轨迹</button>
          <button type="button" aria-pressed={asPath} onClick={() => switchList(true)} disabled={!path}
            title={path ? '查看本次模拟经过的路径' : '当前模拟模块未提供路径伪代码'}>路径伪代码</button>
        </div>
        <span className="mono" aria-live="polite">{index + 1} / {rows.length}</span>
        <div className="trace-actions">
          <button type="button" className="subtle" onClick={() => choose(index - 1)} disabled={index <= 0}><ChevronLeft />{asPath ? '上一条' : '上一步'}</button>
          <button type="button" className="subtle" onClick={() => choose(index + 1)} disabled={index + 1 >= rows.length}>{asPath ? '下一条' : '下一步'}<ChevronRight /></button>
        </div>
      </header>
      {asPath && path && <div className="trace-coverage">
        <span title="按地址去重的已访问指令数 / 当前函数指令数">仅本次模拟路径 · 指令覆盖 <b>{path.visited} / {path.available}</b>（按地址去重）</span>
        <button type="button" className="trace-buffer-toggle" aria-label="控制条件" aria-expanded={conditions}
          disabled={statements.length === effects.length} onClick={() => switchList(true, !conditions)}><ChevronRight />控制条件 {path.branches}</button>
        <span>栈写入 {path.stack_writes}</span>
        <span className={path.unknown ? 'trace-warning' : ''}>未推断 {path.unknown}</span>
        {path.truncated && <strong className="trace-warning">路径伪代码已截断</strong>}
        {statements.length < path.statements.length && <span className="trace-warning">另有 {path.statements.length - statements.length} 条语句缺少对应步骤</span>}
      </div>}
      {rows.length > pageSize && <div className="trace-pages">
        <button type="button" className="subtle" disabled={!start} onClick={() => choose(start - pageSize)}>上一页</button>
        <span>第 {start + 1}–{Math.min(rows.length, start + pageSize)} 条</span>
        <button type="button" className="subtle" disabled={start + pageSize >= rows.length} onClick={() => choose(start + pageSize)}>下一页</button>
      </div>}
      <div className="trace-list scroll" ref={list} onKeyDown={navigate}>
        {!rows.length && <p className="trace-no-statements">{statements.length ? '控制条件已折叠，展开可查看语句。' : '本次路径没有可显示的语句，请查看指令轨迹。'}</p>}
        {rows.slice(start, start + pageSize).map((row, offset) => <TraceRow key={start + offset} step={steps[row.step]} row={row}
          index={start + offset} selected={current === row} select={choose} onSite={onSite} />)}
      </div>
    </section>
    <StepDetail trace={trace} index={current.step} onSite={onSite} />
  </div>
}

const TraceRow = memo(function TraceRow({ step, row, index, selected, select, onSite }: {
  step: Step; row: Row; index: number; selected: boolean; select: (index: number) => void; onSite: Props['onSite']
}) {
  const { statement } = row
  const label = `第 ${row.step + 1} 步`
  const code = statement?.code || (statement ? '未推断' : step.instruction)
  const observation = statement ? `观测值 ${statement.value || '—'}` : ''
  return <div className={`trace-row${selected ? ' selected' : ''}${statement ? ' trace-path-row' : ''}`}>
    <span>{row.step + 1}</span>
    <Site address={step.pc} label={statement ? `路径${label}` : `指令 ${row.step + 1}`} onSite={onSite} tabIndex={selected ? 0 : -1} />
    <button type="button" className={statement ? 'trace-statement' : 'trace-instruction'} title={code}
      aria-label={statement ? `${label} ${kinds[statement.kind]} ${statement.derived ? '推断' : '仅观测'} ${code} ${observation}` : `${label} ${code}`}
      tabIndex={selected ? 0 : -1} aria-current={selected ? 'step' : undefined} onClick={() => select(index)}>
      {statement ? <>
        <code>{code}</code>
        <small><b>{kinds[statement.kind]}</b><span className={statement.derived ? '' : 'trace-warning'}>{statement.derived ? '推断' : '仅观测'}</span>
          <span>观测值 <code>{statement.value || '—'}</code></span>
        </small>
      </> : <>
        <span>{code}</span>
        {step.memory.length > 0 && <small>{step.memory.map(m => m.op === 'read' ? '读' : '写').join('·')}</small>}
      </>}
    </button>
  </div>
})

function StepDetail({ trace, index, onSite }: { trace: Trace; index: number; onSite: Props['onSite'] }) {
  const step = trace.steps[index]
  // Index just the changed registers once so a jump near the end does not replay the trace.
  const deltas = useMemo(() => {
    const state = { ...trace.initial }
    return trace.steps.map(row => Object.entries(row.changes).map(([name, value]) => {
      const before = state[name]
      state[name] = value
      return { name, before, value }
    }))
  }, [trace])
  const changes = deltas[index]
  return <section className="trace-detail" aria-label="步骤详情">
    <header className="trace-toolbar">
      <h3>第 {index + 1} 步</h3>
      <Site label="当前指令" address={step.pc} onSite={onSite} /><ArrowRight aria-hidden="true" />
      {trace.stop === 'returned' && index === trace.steps.length - 1
        ? <span>返回调用方</span>
        : <Site label="下一地址" address={step.next} onSite={onSite} />}
    </header>
    <div className="trace-effects scroll" key={index}>
      <code className="trace-current">{step.instruction}</code>
      <h4>寄存器变化</h4>
      {changes.length === 0 && <p>无寄存器变化</p>}
      {changes.map(({ name, before, value }) => <div className="trace-change" key={name}>
        <b className="reg">{name.toUpperCase()}</b><code>{before ?? '—'}</code>
        <ArrowRight aria-label="变为" /><code>{value}</code>
      </div>)}
      <h4>内存读写</h4>
      {step.memory.length === 0 && <p>无内存读写</p>}
      {step.memory.map((access, i) => <div className="trace-memory" key={i}>
        <b className={access.op === 'read' ? 'type' : 'number'}>{access.op === 'read' ? '读' : '写'}</b>
        <span>{access.size} B</span><code>{access.address}</code><code>{access.value}</code>
      </div>)}
    </div>
  </section>
}
