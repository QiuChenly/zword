import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { ArrowRight, Bookmark, ChevronRight, Command, CornerDownLeft, Cpu, FileCode2, Hash, Search, X } from 'lucide-react'
import type { Content, Item, Overview, Page, Request, Section, View } from './contract'
import { Blank, bytes, Dialog, Glyph, IconButton, isCode, sectionKeys, sections, type Session, statusText } from './common'
import { analyze, cancelled, message, useResult } from './bridge'
import { addressOf, addressPattern } from './Listing'
import { SummaryDiagnostics } from './SummaryDiagnostics'

// The host cancels all in-flight reads on a file when a prepare or export is
// cancelled. Only the still-visible read may recover, once per visit.
export function useWorkspaceRead<T extends Content | Page>(request: (Request & { operation: 'list' | 'view' }) | null, delay = 0) {
  const key = request ? JSON.stringify(request) : ''
  const result = useResult<T>(request, delay)
  const [visit, setVisit] = useState({ key, recovered: false })
  // A → B (pending) → A can still match the bridge's last result. Invalidate
  // that attempt before rendering links or moving focus to the previous DOM.
  if (visit.key !== key) {
    setVisit({ key, recovered: false })
    if (result.data || result.error) result.retry()
  } else if (result.error && cancelled(result.error) && !visit.recovered) {
    setVisit({ key, recovered: true })
    result.retry()
  }
  return result
}

export type Location = { section: Section; item?: Item; query: string; offset: number; view: View; bookmarks?: boolean; referenceOffset?: number }
export function route(section: Section, item?: Item): Location {
  return { section, item, query: '', offset: 0, view: item && isCode(item) ? 'decompile' : sections[section].view }
}
export function functionSearch(name: string): Location {
  return { ...route('functions'), query: name }
}
export function functionRoute(value: string): Location {
  const address = addressOf(value)
  if (!address) return functionSearch(value)
  return route('functions', { id: address, name: address, kind: 'function', address })
}
// Type links use the host item ID (or C++ class name) even without an address.
// A class address points at metadata and must never be opened as a function.
export function relatedRoute(from: Location, item: Item): Location | null {
  const kind = item.kind === 'class' ? 'classes' : item.kind
  if (kind === 'classes' || kind === 'swift' || kind === 'objc' || kind === 'qt') {
    if (kind !== from.section) return route(kind, item)
    return { ...from, item, view: 'declaration', referenceOffset: 0 }
  }
  if (kind === 'field' || kind === 'property') return null
  if (kind === 'string') return { ...from, item, view: 'references', referenceOffset: 0 }
  if (!item.address || !addressPattern.test(item.address)) {
    if (!isCode(item) || !item.name?.trim()) return null
    // A name such as sub_1234 is still just a search term without an address.
    return functionSearch(item.name.trim())
  }
  if (kind === 'instruction') return { ...from, item: { ...item, name: item.address }, view: 'assembly', referenceOffset: 0 }
  return { ...from, item, view: 'decompile', referenceOffset: 0 }
}
export type Saved = Pick<Location, 'section' | 'view'> & { item: Item }
const same = (a?: Item, b?: Item) => a && b && a.id === b.id && a.kind === b.kind
const LIST_PAGE = 100
const LIST_ROW = 52

export function Navigator({ session, location, navigate, scroll, bookmarks, remove }: {
  session: Session; location: Location; navigate: (loc: Location, replace?: boolean) => void;
  scroll: { top: number }; bookmarks: Saved[]; remove: (index: number) => void
}) {
  const { section, query, item } = location
  const [items, setItems] = useState<Item[]>([])
  const [total, setTotal] = useState<number>()
  const [status, setStatus] = useState<string>()
  const [warnings, setWarnings] = useState<string[]>([])
  const [loading, setLoading] = useState(false)
  const [loadingMore, setLoadingMore] = useState(false)
  const [error, setError] = useState<string>()
  const [moreError, setMoreError] = useState<string>()
  const [attempt, setAttempt] = useState(0)
  const [scrollTop, setScrollTop] = useState(0)
  const [viewport, setViewport] = useState(600)
  const [cursor, setCursor] = useState(-1)
  const rows = useRef<HTMLDivElement>(null)
  const search = useRef<HTMLInputElement>(null)
  const requestId = useRef(0)
  const loadingMoreRef = useRef(false)
  const nextRef = useRef<number|undefined>(undefined)
  const listKey = [session.file.id, session.slice ?? '', section, query.trim(), location.bookmarks ? 'bookmarks' : 'list'].join('|')
  // The first page of a list; every later page loads as the scroll reaches
  // the end of what is shown. Rows are virtualized: only the visible window
  // (plus a small overscan) is in the DOM.
  useEffect(() => {
    requestId.current += 1
    const id = requestId.current
    loadingMoreRef.current = false
    nextRef.current = undefined
    setItems([])
    setTotal(undefined)
    setStatus(undefined)
    setWarnings([])
    setError(undefined)
    setMoreError(undefined)
    setLoading(!location.bookmarks)
    setLoadingMore(false)
    setScrollTop(0)
    if (rows.current) rows.current.scrollTop = 0
    if (location.bookmarks) return
    analyze<Page>({ id: session.file.id, slice: session.slice, operation: 'list', section, query: query.trim(), offset: 0, limit: LIST_PAGE })
      .then(page => {
        if (requestId.current !== id) return
        setLoading(false)
        setItems(page.items)
        setTotal(page.total)
        setStatus(page.status)
        setWarnings(page.warnings ?? [])
        nextRef.current = page.next ?? undefined
      }, reason => {
        if (requestId.current !== id) return
        setLoading(false)
        setError(message(reason))
      })
    return () => { requestId.current += 1 }
  }, [listKey, attempt])
  const loadMore = useCallback(() => {
    if (location.bookmarks || loadingMoreRef.current) return
    const offset = nextRef.current
    if (offset == null) return
    const id = requestId.current
    loadingMoreRef.current = true
    setLoadingMore(true)
    setMoreError(undefined)
    analyze<Page>({ id: session.file.id, slice: session.slice, operation: 'list', section, query: query.trim(), offset, limit: LIST_PAGE })
      .then(page => {
        if (requestId.current !== id) return
        loadingMoreRef.current = false
        setLoadingMore(false)
        setItems(old => {
          const seen = new Set(old.map(row => row.id))
          return [...old, ...page.items.filter(row => !seen.has(row.id))]
        })
        setTotal(page.total)
        setStatus(page.status)
        setWarnings(page.warnings ?? [])
        nextRef.current = page.next ?? undefined
      }, reason => {
        if (requestId.current !== id) return
        loadingMoreRef.current = false
        setLoadingMore(false)
        setMoreError(message(reason))
      })
  }, [listKey])
  const marks = bookmarks.map((m, i) => ({ m, i })).filter(({ m }) => m.item.name.toLowerCase().includes(query.toLowerCase()))
  const allItems = location.bookmarks ? marks.map(({ m }) => m.item) : items
  const shownTotal = location.bookmarks ? allItems.length : total
  const selected = allItems.findIndex(row => same(row, item))
  const active = cursor >= 0 && cursor < allItems.length ? cursor : Math.max(0, selected)
  const refs = useRef<Array<HTMLButtonElement | null>>([])
  useLayoutEffect(() => {
    const el = rows.current
    if (!el) return
    const update = () => setViewport(el.clientHeight)
    update()
    const observer = new ResizeObserver(update)
    observer.observe(el)
    return () => observer.disconnect()
  }, [allItems.length > 0, listKey])
  useEffect(() => {
    if (cursor < 0) return
    const el = refs.current[cursor]
    if (el) el.focus({ preventScroll: true })
    if (cursor >= allItems.length - 10) loadMore()
  }, [cursor, scrollTop, allItems.length > 0])
  function choose(i: number) {
    const row = allItems[i]
    if (!row) return
    if (location.bookmarks) {
      const { m } = marks[i]; navigate({ ...route(m.section, m.item), view: m.view })
    } else {
      navigate({ ...location, item: row, view: sections[section].view, referenceOffset: 0 })
    }
  }
  function filter(q: string) { navigate({ ...location, query: q, offset: 0 }, true) }
  const heading = location.bookmarks ? '书签' : sections[section].title
  const start = Math.max(0, Math.floor(scrollTop / LIST_ROW) - 6)
  const end = Math.min(allItems.length, Math.ceil((scrollTop + viewport) / LIST_ROW) + 6)
  const visible = allItems.slice(start, end)
  const ensureVisible = (index: number) => {
    const el = rows.current
    if (!el) return
    const top = index * LIST_ROW
    if (top < el.scrollTop) el.scrollTop = top
    else if (top + LIST_ROW > el.scrollTop + el.clientHeight) el.scrollTop = top + LIST_ROW - el.clientHeight
  }
  return <aside className="navigator" aria-label={heading} onKeyDown={e => {
    if (e.nativeEvent.isComposing) return
    if (e.key === 'Escape' && query) { filter(''); search.current?.focus() }
    if (e.key === 'Enter' && e.target === search.current) { e.preventDefault(); choose(active) }
    if (!['ArrowDown', 'ArrowUp'].includes(e.key) || !allItems.length) return
    e.preventDefault()
    const step = e.key === 'ArrowDown' ? 1 : -1
    if (step > 0 && active >= allItems.length - 5) loadMore()
    const nextIndex = e.target === search.current
      ? (e.key === 'ArrowUp' ? allItems.length - 1 : 0)
      : Math.min(allItems.length - 1, Math.max(0, active + step))
    setCursor(nextIndex)
    ensureVisible(nextIndex)
  }}>
    <header><h2>{heading}</h2>{shownTotal !== undefined && <span>{shownTotal.toLocaleString('en-US')}</span>}</header>
    <div className="nav-search"><Search /><input ref={search} type="text" value={query} aria-label={`筛选${heading}`} spellCheck={false} placeholder="名称或地址" onChange={e => filter(e.target.value)} />{query ? <IconButton label="清空筛选" onClick={() => { filter(''); search.current?.focus() }}><X/></IconButton> : <kbd>⇧⌘F</kbd>}</div>
    {warnings.length ? <div className="list-notice" title={warnings.join('\n')}>{warnings[0]}</div> : null}
    {loading || error ? <Blank busy={loading} text={error || '正在读取…'} retry={error ? () => setAttempt(a => a + 1) : undefined} /> : allItems.length === 0 ? <Blank text={query ? '未找到匹配项' : location.bookmarks ? '使用 ⌘D 收藏当前条目' : `没有可显示的${heading}`}>
      {query && <button className="subtle" onClick={() => filter('')}>清空筛选</button>}
    </Blank> : <div className="symbol-list" ref={rows} onScroll={e => {
      const el = e.currentTarget
      scroll.top = el.scrollTop
      setScrollTop(el.scrollTop)
      if (el.scrollHeight - el.scrollTop - el.clientHeight < 600) loadMore()
    }}>
      {start > 0 && <div style={{ height: start * LIST_ROW }} aria-hidden="true" />}
      {visible.map((row, i) => {
        const index = start + i
        return <div className="symbol-row" key={`${row.id}:${index}`} style={{ height: LIST_ROW }}>
          <button className="symbol" aria-current={same(row, item) ? 'location' : undefined} ref={el => { refs.current[index] = el }} tabIndex={index === active ? 0 : -1} onFocus={() => setCursor(index)} onClick={() => choose(index)} title={[row.name, row.parent, row.address, row.detail].filter(Boolean).join('\n')}>
            <Glyph kind={row.kind}/><span><b>{row.name || row.address || '未命名'}</b><small>{row.address || row.parent || row.detail || row.kind}</small></span>
            {row.size != null && !location.bookmarks && <span className="item-size">{bytes(row.size)}</span>}
          </button>
          {location.bookmarks && <IconButton label={`移除 ${row.name} 书签`} onClick={() => remove(marks[index].i)}><X /></IconButton>}
        </div>
      })}
      {end < allItems.length && <div style={{ height: (allItems.length - end) * LIST_ROW }} aria-hidden="true" />}
    </div>}
    {!location.bookmarks && <footer><span>{allItems.length ? `${allItems.length.toLocaleString('en-US')} / ${total !== undefined ? total.toLocaleString('en-US') : '…'}` : status ? statusText(status) : '—'}{loadingMore ? ' · 正在加载…' : ''}</span>{moreError && <button className="subtle" onClick={() => { setMoreError(undefined); loadMore() }} title={moreError}>重试加载</button>}</footer>}
  </aside>
}

export function Summary({ session, navigate, openAddress }: { session: Session; navigate: (loc: Location) => void; openAddress: (s: string) => void }) {
  const { file, summary } = session
  const { counts, warnings, binaryId, entry } = summary
  return <div className="summary scroll">
    <div className="summary-inner">
      <div className="summary-top"><div className="summary-icon"><FileCode2 /></div><div><h1 title={file.path}>{file.name}</h1><small><Cpu />{summary.arch} · {summary.format} · {bytes(file.size)}</small></div></div>
      <dl>
        <dt>文件位置</dt><dd>{file.path}</dd>
        <dt>映像 ID</dt><dd>{binaryId}</dd>
        {entry && <><dt>入口地址</dt><dd><button className="inline-link" onClick={() => openAddress(entry)}>{entry} <ArrowRight /></button></dd></>}
      </dl>
      <h3>浏览映像</h3>
      <div className="summary-sections">{sectionKeys.map(key => {
        const { icon: Icon, title } = sections[key]
        return <button key={key} onClick={() => navigate(route(key))}><Icon/><span>{title}</span><b>{counts[key]?.toLocaleString('en-US')}</b><ChevronRight/></button>
      })}</div>
      <SummaryDiagnostics warnings={warnings}/>
    </div>
  </div>
}

export function Palette({ close, session, navigate, openAddress, open, saved }: {
  close: () => void; session: Session; navigate: (loc: Location) => void; openAddress: (addr: string) => void; open: () => void; saved: () => void
}) {
  const [q, setQ] = useState('')
  const [selected, select] = useState(0)
  const value = q.trim()
  const addr = addressOf(value)
  const { data, busy, error } = useWorkspaceRead<Page>(value && !addr ? { id: session.file.id, slice: session.slice, operation: 'list', section: 'functions', query: value, limit: 10, offset: 0 } : null, 180)
  const options = addr ? [{ name: `跳转到 ${addr}`, icon: Hash, detail: '地址', run: () => openAddress(addr) }] : [
    ...((data?.items ?? []).map(item => ({ name: item.name, icon: BracesIcon, detail: item.address, run: () => navigate({ ...route('functions', item), query: value }) }))),
    ...[
      { name: '打开文件', icon: FileCode2, detail: '⌘O', run: open },
      { name: '浏览书签', icon: Bookmark, detail: '', run: saved },
      ...sectionKeys.map(section => ({ name: sections[section].title, icon: sections[section].icon, detail: '', run: () => navigate(route(section)) })),
    ].filter(opt => opt.name.toLowerCase().includes(value.toLowerCase())),
  ]
  const index = Math.min(selected, Math.max(0, options.length - 1))
  function execute(i: number) { const opt = options[i]; if (opt) { close(); opt.run() } }
  const list = useRef<HTMLDivElement>(null)
  useEffect(() => { list.current?.children[index]?.scrollIntoView({ block: 'nearest' }) }, [index, data])
  return <Dialog title="快速跳转" close={close} wide>
    <div className="command-input"><Command/><input type="text" data-autofocus spellCheck={false} value={q} placeholder="输入函数名、0x 地址或操作名称" aria-label="快速跳转" onChange={e => { setQ(e.target.value); select(0) }} onKeyDown={e => {
      if (e.nativeEvent.isComposing || !options.length) return
      if (e.key === 'Enter') { e.preventDefault(); execute(index) }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); select((index + (e.key === 'ArrowDown' ? 1 : -1) + options.length) % options.length) }
    }}/>{busy && <span className="dot"/>}</div>
    <div className="palette-list" ref={list}>{options.map(({name, icon: Icon, detail}, i) => <button key={`${name}-${i}`} onClick={() => execute(i)} className={i === index ? 'focused' : ''}><Icon/><span>{name}</span><small>{detail}</small><CornerDownLeft/></button>)}</div>
    {!options.length && <p className="palette-hint">{busy ? '正在搜索…' : error ?? '没有匹配的函数或操作'}</p>}
  </Dialog>
}
const BracesIcon = sections.functions.icon
export const contentStatus = (summary: Overview) => summary.warnings?.length ? summary.warnings.join('\n') : summary.status
