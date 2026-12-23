import { Fragment, memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { ChevronDown, ChevronUp, Search, WrapText, X } from 'lucide-react'
import { CopyButton, IconButton, isCode, statusText } from './common'
import type { Content, Item } from './contract'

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

type Go = (target: string | Item, origin: HTMLButtonElement) => void
const Line = memo(function Line({ value, query, go, searchField, fields, symbols, scalar }: {
  value: string; query: string; go: Go; searchField: (name: string) => void; fields: Set<string>; symbols: Map<string, Item | null>; scalar: boolean
}) {
  const parts = value.length > 5000 ? [value] : value.match(token) ?? []
  function labelFor(s: string) { return query && s.toLocaleLowerCase().includes(query) ? <mark>{s}</mark> : s }
  function jumpLink(s: string, i: number, target: string | Item, address?: string) {
    const hint = address ? `跳转到 ${address}` : `按名称查找函数 ${s}`
    return <button key={i} className={`inline-link jump ${/^\d/.test(s) ? 'number' : 'fn'}`} tabIndex={-1} title={`${hint} · ⌘[ 返回`} onClick={event => go(target, event.currentTarget)}>{labelFor(s)}</button>
  }
  return <>{parts.map((s, i) => {
    const className = syntax(s, parts[i + 1])
    if (className === 'comment' || value.length > 5000) {
      return <span key={i} className={className}>{s.split(embeddedReference).map((part, j) => {
        const address = j % 2 ? inlineAddress(part) : undefined
        return address ? jumpLink(part, j, address, address) : <Fragment key={j}>{labelFor(part)}</Fragment>
      })}</span>
    }
    // Scalar views contain only constants and inline arithmetic. A bound is
    // rendered as min/max even when there was no call to a function.
    if (scalar && (className === 'number' || (className === 'fn' && (s === 'min' || s === 'max')))) {
      return <span key={i} className={className}>{labelFor(s)}</span>
    }
    const target = symbols.get(s)
    const address = inlineAddress(s)
    if (address) return jumpLink(s, i, target?.address ? target : address, target?.address || address)
    const label = labelFor(s)
    if (fields.has(s)) return <button key={i} className="inline-link property" tabIndex={-1} title={`查找字段 ${s}`} onClick={() => searchField(s)}>{label}</button>
    if (target !== undefined || (className === 'fn' && /^[@a-zA-Z_$]/.test(s))) {
      return jumpLink(s, i, target ?? s, target?.address)
    }
    const word = /^[@a-zA-Z_$]/.test(s) && className !== 'reg' ? s : undefined
    return className || word ? <span className={className} key={i} data-word={word}>{label}</span> : <Fragment key={i}>{label}</Fragment>
  })}</>
})

type Props = {
  data: Content; text: string; label: string; go: Go; notify: (msg: string) => void;
  find: { query: string } | null; onField: (name: string) => void; position: { top: number; left: number };
  font: number; children?: React.ReactNode
}
const chunk = 350
export function Listing({ data, text, label, go, find, notify, onField, position, font, children }: Props) {
  const rows = useMemo(() => text.replace(/\n$/, '').split('\n'), [text])
  const scalar = text === data.source && ['integer_ir', 'integer_cfg', 'swift_integer_cfg', 'swift_constant_store_ir'].includes(data.sourceBasis ?? '')
  const fields = useMemo(() => new Set(data.fields?.map(item => item.name)), [data])
  const symbols = useMemo(() => {
    const byName = new Map<string, Item | null>()
    for (const row of data.related ?? []) {
      if (!row.name || !isCode(row)) continue
      // Overloads need a user choice. Never pick an implementation by array order.
      byName.set(row.name, byName.has(row.name) ? null : row)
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
  const visible = Math.max(limit, active != null ? active + 30 : 0)
  const [cursor, setCursor] = useState(-1)
  useLayoutEffect(() => {
    if (area.current) { area.current.scrollTop = position.top; area.current.scrollLeft = position.left }
  }, [position])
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
      if (visible < rows.length && el.scrollHeight - el.scrollTop - el.clientHeight < 500) increase()
    }}>
      <div className="lines">{rows.slice(0, visible).map((row, i) => <div key={i} data-line={i} className={`line ${active === i ? 'finding' : cursor === i ? 'selected' : ''}`} onClick={() => setCursor(i)}>
        <span className="line-no" aria-hidden="true">{i + 1}</span><code><Line value={row} scalar={scalar} query={lower} go={go} fields={fields} symbols={symbols} searchField={onField}/></code>
      </div>)}</div>
      {visible < rows.length && <button className="subtle more-lines" onClick={increase}>继续显示 {Math.min(chunk, rows.length - visible)} 行</button>}
    </div>
    {data.status && !['complete', 'ready', 'ok'].includes(data.status) && <div className="code-note" title={data.warnings?.join('\n')}>{statusText(data.status)} · {data.warnings?.[0] ?? '部分信息缺少证据，请结合原始指令核对。'}</div>}
  </section>
}
