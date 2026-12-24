import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { ChevronDown, ChevronUp, Search, WrapText, X } from 'lucide-react'
import { CopyButton, IconButton, isCode, statusText } from './common'
import type { Content, Item } from './contract'
import type { Alignment } from './assembly'

const token = /\/\/.*|\/\*.*?\*\/|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|\b(?:0x[\da-f]+|\d+(?:\.\d+)?)(?:u(?:ll?)?|ll?u?)?\b|[@a-z_$][\w$]*|\s+|./giu
const embeddedReference = /("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|\b(?:sub_|0x)[\da-f]{1,16}\b)/gi
const words = new Set('actor break case catch class const continue default do else enum extension extern final for func goto guard if import in inline internal let namespace new nil nullptr operator override private protocol public return self static struct super switch throw throws true false typealias union using var virtual void weak while @interface @implementation @end @property @protocol async await'.split(' '))
const assembly = new Set('adr adrp add and b bl blr br cbz cbnz cmp csel eor je jle jmp jne ldp ldr ldrb lea mov movq movs mul nop or pop push ret shl shr stp str strb sub subq test tst xor call'.split(' '))
export const addressPattern = /^0x[\da-f]{1,16}$/i
// Preserve 64-bit addresses as strings, including when the renderer prints a decimal literal.
export function addressOf(text: string) {
  const hex = /^(?:sub_|0x)([\da-f]{1,16})$/i.exec(text)
  if (hex) return `0x${hex[1].toLowerCase().replace(/^0+(?=.)/, '')}`
  if (/^[1-9]\d{4,19}$/.test(text)) {
    const n = BigInt(text)
    if (n >= 65536n && n <= 0xffffffffffffffffn) return `0x${n.toString(16)}`
  }
}
function inlineAddress(text: string) {
  if (/^sub_/i.test(text)) return addressOf(text)
  // Avoid treating small offsets, flags and array indices as addresses.
  if (!/^\$?\d/.test(text)) return
  const value = text.replace(/^\$/, '').replace(/(?:u(?:ll?)?|ll?u?)$/i, '')
  if (/^0x/i.test(value) && value.length < 6) return
  return addressOf(value)
}
const syntax = (s: string, next?: string) => {
  if (s.startsWith('/')) return 'comment'
  if (s.startsWith('"') || s.startsWith("'")) return 'literal'
  if (/^\d/.test(s)) return 'number'
  if (words.has(s)) return 'keyword'
  if (assembly.has(s)) return 'op'
  if (/^(?:[wxvqs]\d+|r\d+[dbw]?|r[abcd]x|rsp|sp|rsi|rdi|rbp|xmm\d+)$/.test(s)) return 'reg'
  if (next === '(') return 'fn'
  if (/^(?:[A-Z]|u?int\d+_t|size_t|float|double|int|bool)/.test(s)) return 'type'
  return ''
}

// Declarations mix code with descriptors, type records and field offset slots.
// Only link an address when this declaration identifies a unique code item.
function declarationLinks(data: Content) {
  const links = new Map<string, Item | null>()
  function add(item: Item) {
    if (!item.address || !addressPattern.test(item.address)) return
    const pc = addressOf(item.address)
    if (!pc || pc === '0x0') return
    const previous = links.get(pc)
    // The same method can occur in related and under several fields.
    if (previous && previous.id === item.id && previous.kind === item.kind) return
    const code = item.kind === 'instruction' || isCode(item)
    links.set(pc, code && previous === undefined ? item : null)
  }
  const descriptor = data.address && addressOf(data.address)
  if (descriptor) links.set(descriptor, null)
  for (const row of data.related ?? []) add(row)
  for (const field of data.fields ?? []) {
    add(field)
    for (const accessor of field.accessors ?? []) add(accessor)
  }
  return links
}

type Go = (target: string | Item, origin: HTMLButtonElement) => void
const Line = memo(function Line({ value, query, go, searchField, fields, symbols, addresses, scalar, functionAsm, paramTypes }: {
  value: string; query: string; go: Go; searchField: (name: string) => void; fields: Set<string>; symbols: Map<string, Item | null>; addresses?: Map<string, Item | null>; scalar: boolean; functionAsm: boolean; paramTypes?: Map<string, string>
}) {
  // The address column selects a row. Only operands can navigate away.
  const prefix = functionAsm && /^(0x[\da-f]+ +)((?:[\da-f]{2} )+ +)/i.exec(value)
  const body = prefix ? value.slice(prefix[0].length) : value
  const parts = body.length > 5000 ? [body] : body.match(token) ?? []
  function labelFor(s: string) { return query && s.toLocaleLowerCase().includes(query) ? <mark>{s}</mark> : s }
  function jumpLink(s: string, i: number, target: string | Item, address?: string) {
    const assembly = typeof target !== 'string' && target.kind === 'instruction'
    const hint = address ? `跳转到${assembly ? '汇编' : ''} ${address}` : `按名称查找函数 ${s}`
    return <button key={i} className={`inline-link jump ${/^\d/.test(s) ? 'number' : 'fn'}`} tabIndex={-1} title={`${hint} · ⌘[ 返回`} onClick={event => go(target, event.currentTarget)}>{labelFor(s)}</button>
  }
  function addressLink(s: string, i: number, named?: Item | null) {
    // An immediate in a function listing can be a constant or a displacement.
    // Do not turn it into a guessed function start.
    if (functionAsm) return
    // Project declarations print PCs in hex. A name like sub_1234 can be
    // an unrelated selector, and decimal sizes can coincide with code PCs.
    if (addresses && !addressPattern.test(s)) return
    const address = addresses ? addressOf(s) : inlineAddress(s)
    if (!address) return
    const target = addresses ? addresses.get(address) : named?.address ? named : address
    if (!target) return <span key={i} className={syntax(s)}>{labelFor(s)}</span>
    return jumpLink(s, i, target, typeof target === 'string' ? address : target.address)
  }
  return <>{prefix && <><span className="asm-pc">{labelFor(prefix[1])}</span><span className="asm-hex">{labelFor(prefix[2])}</span></>}{parts.map((s, i) => {
    const className = syntax(s, parts[i + 1])
    if (className === 'comment' || value.length > 5000) {
      return <span key={i} className={className}>{s.split(embeddedReference).map((part, j) => {
        const link = j % 2 ? addressLink(part, j) : undefined
        return link ?? <Fragment key={j}>{labelFor(part)}</Fragment>
      })}</span>
    }
    // Scalar views contain only constants and inline arithmetic. A bound is
    // rendered as min/max even when there was no call to a function.
    if (scalar && (className === 'number' || (className === 'fn' && (s === 'min' || s === 'max')))) {
      return <span key={i} className={className}>{labelFor(s)}</span>
    }
    const target = symbols.get(s)
    const link = addressLink(s, i, target)
    if (link) return link
    const label = labelFor(s)
    if (fields.has(s)) return <button key={i} className="inline-link property" tabIndex={-1} title={`查找字段 ${s}`} onClick={() => searchField(s)}>{label}</button>
    if (target !== undefined || (className === 'fn' && /^[@a-zA-Z_$]/.test(s))) {
      return jumpLink(s, i, target ?? s, target?.address)
    }
    const parameter = paramTypes?.get(s)
    if (parameter) {
      // A parameter name shows its declared type's offline docs on hover
      // and names the parameter and type in the native tooltip.
      return <span key={i} className={className || 'type'} data-word={parameter} title={`参数 ${s}: ${parameter}`}>{label}</span>
    }
    const word = /^[@a-zA-Z_$]/.test(s) && className !== 'reg' ? s : undefined
    return className || word ? <span className={className} key={i} data-word={word}>{label}</span> : <Fragment key={i}>{label}</Fragment>
  })}</>
})

type Props = {
  data: Content; text: string; declaration?: boolean; label: string; go: Go; notify: (msg: string) => void;
  find: { query: string } | null; onField: (name: string) => void; position: { top: number; left: number };
  font: number; children?: React.ReactNode; alignment?: Alignment
  breakpoint?: string; onBreak?: (address?: string) => void
}
const chunk = 350
export function Listing({ data, text, declaration, label, go, find, notify, onField, position, font, children, alignment, breakpoint, onBreak }: Props) {
  // History records the selected row. Changing the selection should not
  // tokenize every visible instruction again just because navigation changed.
  const navigate = useRef(go)
  useLayoutEffect(() => { navigate.current = go }, [go])
  const jump = useCallback<Go>((target, origin) => navigate.current(target, origin), [])
  const functionAsm = data.language === 'asm' && !!data.graph
  const rows = useMemo(() => text.replace(/\n$/, '').split('\n'), [text])
  const addresses = useMemo(() => declaration ? declarationLinks(data) : undefined, [declaration, data])
  const scalar = text === data.source && ['integer_ir', 'integer_cfg', 'swift_integer_cfg', 'swift_constant_store_ir'].includes(data.sourceBasis ?? '')
  const fields = useMemo(() => new Set(data.fields?.map(item => item.name)), [data])
  const paramTypes = useMemo(() => {
    const map = new Map<string, string>()
    for (const row of rows) {
      const line = row.trim()
      if (!line.startsWith('func ')) continue
      const open = line.indexOf('(')
      if (open < 0) continue
      let depth = 0
      let close = -1
      for (let i = open; i < line.length; i++) {
        if (line[i] === '(') depth++
        else if (line[i] === ')' && --depth === 0) { close = i; break }
      }
      if (close < 0) continue
      for (const part of line.slice(open + 1, close).split(',')) {
        const match = /^(?:_\s+)?([A-Za-z_]\w*)\s*:\s*([A-Za-z_][\w.<>?]*)/.exec(part.trim())
        if (match) map.set(match[1], match[2])
      }
      break
    }
    return map
  }, [rows])
  const symbols = useMemo(() => {
    const byName = new Map<string, Item | null>()
    const keys = (name: string) => {
      const out = new Set<string>([name])
      const head = name.split('(')[0].trim()
      out.add(head)
      for (const sep of ['.', '::']) {
        const parts = head.split(sep)
        if (parts.length > 1) {
          out.add(parts[parts.length - 1])
          out.add(parts.slice(-2).join(sep))
        }
      }
      return [...out].filter(Boolean)
    }
    for (const row of data.related ?? []) {
      if (!row.name || !isCode(row)) continue
      const direct = row.id?.startsWith('token:') || row.id?.startsWith('call:')
      for (const key of keys(row.name)) {
        const prior = byName.get(key)
        if (prior === undefined) byName.set(key, row)
        // Overloads need a user choice, except a direct call-site token
        // link pins the very address the printed call goes to.
        else if (direct && (!prior || !prior.address || prior.id === row.id)) byName.set(key, row)
        else if (prior?.id !== row.id) byName.set(key, null)
      }
    }
    return byName
  }, [data])
  const [query, setQuery] = useState('')
  const lower = query.toLocaleLowerCase()
  const hits = useMemo(() => lower ? rows.reduce<number[]>((out, line, i) => {
    if (line.toLocaleLowerCase().includes(lower)) out.push(i)
    return out
  }, []) : [], [rows, lower])
  const [index, setIndex] = useState(0)
  const [show, setShow] = useState(false)
  const [wrap, setWrap] = useState(false)
  const [limit, setLimit] = useState(() => Math.max(chunk, Math.ceil(position.top / 18) + chunk))
  const area = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const findToggle = useRef<HTMLButtonElement>(null)
  const active = hits[index]
  const target = alignment?.selected[0]
  const selectedRows = useMemo(() => new Set(alignment?.selected), [alignment?.selected])
  const virtual = functionAsm && !wrap && rows.length > chunk * 2
  const height = font * 1.75
  const [top, setTop] = useState(position.top)
  const start = virtual ? Math.min(rows.length - chunk, Math.max(0, Math.floor(top / height) - 70)) : 0
  const visible = virtual ? Math.min(rows.length, start + chunk) : Math.max(limit, (active ?? -1) + 30, (target ?? -1) + 30)
  const [cursor, setCursor] = useState(-1)
  useLayoutEffect(() => {
    if (area.current) { area.current.scrollTop = position.top; area.current.scrollLeft = position.left }
  }, [position])
  useLayoutEffect(() => {
    const pane = area.current
    if (!pane || target == null) return
    if (!virtual) setLimit(n => Math.max(n, target + 30))
    function reveal(viewport: HTMLDivElement, index: number) {
      const row = viewport.querySelector<HTMLElement>(`[data-line="${index}"]`)
      const y = row?.offsetTop ?? (12 + index * height)
      if (y < viewport.scrollTop || y + (row?.offsetHeight ?? height) > viewport.scrollTop + viewport.clientHeight) {
        viewport.scrollTop = y - viewport.clientHeight / 3
        if (virtual) setTop(viewport.scrollTop)
      }
    }
    reveal(pane, target)
    const observer = new ResizeObserver(() => reveal(pane, target))
    observer.observe(pane)
    return () => observer.disconnect()
  }, [target, virtual, height])
  function search(q: string) { setShow(true); setQuery(q); setIndex(0) }
  function focusSearch() { input.current?.focus(); input.current?.select() }
  useEffect(() => {
    if (!find) return
    if (find.query) search(find.query)
    else setShow(true)
    focusSearch()
  }, [find])
  useEffect(() => { if (show) focusSearch() }, [show])
  useLayoutEffect(() => {
    if (active == null || !show) return
    const row = area.current?.querySelector<HTMLElement>(`[data-line="${active}"]`)
    const viewport = area.current
    if (virtual && !row && viewport) {
      viewport.scrollTop = 12 + active * height - viewport.clientHeight / 3
      setTop(viewport.scrollTop)
    }
    if (row && viewport) {
      viewport.scrollTop = row.offsetTop - viewport.clientHeight / 3
      const match = row.querySelector('mark')
      if (match && !wrap) viewport.scrollLeft = Math.max(0, match.offsetLeft - viewport.clientWidth / 2)
    }
  }, [active, show, find, wrap])
  const move = (delta: number) => { if (hits.length) setIndex(i => (i + delta + hits.length) % hits.length) }
  function closeFind() { setShow(false); setQuery(''); setIndex(0); (findToggle.current ?? area.current)?.focus() }
  const increase = () => setLimit(Math.min(rows.length, visible + chunk))
  return <section className="listing" aria-label={label}>
    <div className="listing-head">
      <span className="language">{label}</span>{children}
      <span className="listing-stats">{rows.length.toLocaleString()} 行</span>
      <button className="icon-button" ref={findToggle} aria-label={`查找${label}`} aria-pressed={show} title="在代码中查找  ⌘F" onClick={() => show ? closeFind() : search('')}><Search /></button>
      <IconButton label="自动换行" aria-pressed={wrap} onClick={() => setWrap(!wrap)}><WrapText /></IconButton>
      <CopyButton value={text} label={`复制${label}`} notify={notify} />
    </div>
    {show && <div className="find" onKeyDown={e => {
      if (e.nativeEvent.isComposing) return
      if (e.key === 'Escape') { e.stopPropagation(); closeFind() }
      if (e.key === 'Enter' && e.target === input.current) { e.preventDefault(); move(e.shiftKey ? -1 : 1) }
    }}>
      <input aria-label="在代码中查找" placeholder="查找代码" ref={input} value={query} onChange={e => search(e.target.value)} />
      <small>{hits.length ? `${index + 1}/${hits.length}` : query ? '无结果' : ''}</small>
      <IconButton label="上一处" disabled={!hits.length} onClick={() => move(-1)}><ChevronUp/></IconButton>
      <IconButton label="下一处" disabled={!hits.length} onClick={() => move(1)}><ChevronDown/></IconButton>
      <IconButton label="关闭查找" onClick={closeFind}><X /></IconButton>
    </div>}
    <div className={`code-scroll ${wrap ? 'wrap' : ''}`} tabIndex={0} role="region" ref={area} aria-label={`${label}内容`} style={{fontSize: font}} onScroll={e => {
      const el = e.currentTarget
      position.top = el.scrollTop; position.left = el.scrollLeft
      if (virtual) setTop(el.scrollTop)
      else if (visible < rows.length && el.scrollHeight - el.scrollTop - el.clientHeight < 500) increase()
    }} onKeyDown={e => {
      if (!alignment || e.target !== e.currentTarget || !['ArrowUp', 'ArrowDown'].includes(e.key) || e.metaKey || e.altKey || e.ctrlKey || e.shiftKey) return
      e.preventDefault()
      const next = (alignment.selected[0] ?? (start - 1)) + (e.key === 'ArrowDown' ? 1 : -1)
      const i = Math.min(rows.length - 1, Math.max(0, next))
      alignment.choose(i)
      area.current?.querySelector(`[data-line="${i}"]`)?.scrollIntoView({ block: 'nearest' })
    }}>
      <div className="lines" style={virtual ? { paddingTop: 12 + start * height, paddingBottom: 20 + (rows.length - visible) * height } : undefined}>{rows.slice(start, visible).map((row, index) => {
        const i = start + index
        const pc = functionAsm && onBreak ? data.sites?.[i]?.[0] : undefined
        const linked = alignment?.links.get(i)
        const selected = alignment ? selectedRows.has(i) : cursor === i
        const hint = linked ? `定位${functionAsm ? '伪代码' : '汇编'}第 ${linked.slice(0, 8).map(n => n + 1).join('、')} 行${linked.length > 8 ? ` 等 ${linked.length} 行` : ''}` : undefined
        return <div key={i} data-line={i} data-linked={linked ? true : undefined} aria-current={selected || undefined} style={virtual ? { height } : undefined} className={`line ${active === i ? 'finding' : ''} ${selected ? 'selected' : ''}`} onClick={event => {
          if ((event.target as HTMLElement).closest('button') || window.getSelection()?.isCollapsed === false) return
          if (alignment) alignment.choose(i)
          else setCursor(i)
        }}>
          {pc && onBreak ? <button type="button" className="line-no asm-break" aria-label={`断点 ${pc}`} aria-pressed={pc === breakpoint} title={`${pc === breakpoint ? '取消' : '设置'}断点 ${pc}`} onClick={() => onBreak(pc === breakpoint ? undefined : pc)}>{i + 1}</button> : <span className="line-no" title={hint} aria-hidden="true">{i + 1}</span>}<code>{data.language === 'observed' ? row : <Line value={row} scalar={scalar} query={lower} go={jump} fields={fields} symbols={symbols} addresses={addresses} searchField={onField} functionAsm={functionAsm} paramTypes={paramTypes}/>}</code>
        </div>
      })}</div>
      {!virtual && visible < rows.length && <button className="subtle more-lines" onClick={increase}>继续显示 {Math.min(chunk, rows.length - visible)} 行</button>}
    </div>
    {data.status && !['complete', 'ready', 'ok'].includes(data.status) && <div className="code-note" title={data.warnings?.join('\n')}>{statusText(data.status)} · {data.warnings?.[0] ?? '部分信息缺少证据，请结合原始指令核对。'}</div>}
  </section>
}
