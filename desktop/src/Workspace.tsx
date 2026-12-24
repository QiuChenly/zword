import { useCallback, useEffect, useRef, useState } from 'react'
import { ArrowLeft, ArrowRight, Bookmark, BookOpen, ChevronDown, ChevronRight, Columns2, Download, File, FolderOpen, Home, Info, Keyboard, PanelLeft, PanelRight, Search, X } from 'lucide-react'
import type { Content, Item, Request, Section, View } from './contract'
import { Blank, CopyButton, Dialog, Glyph, IconButton, ThemeSwitch, bytes, isCode, persisted, save, sectionKeys, sections, statusText, viewLabels, type Theme, type Session } from './common'
import { Navigator, Palette, Summary, contentStatus, functionRoute, functionSearch, relatedRoute, route, useWorkspaceRead, type Location, type Saved } from './Navigation'
import { Listing, addressPattern } from './Listing'
import { useAlignment, type Selection } from './assembly'
import { useTypeHelp } from './TypeHelp'
import { TracePanel } from './TracePanel'
import { ImportRuntime } from './RuntimeView'
import { LiveControls } from './LiveControls'

type Props = { session: Session; open: () => void; home: () => void; switchSlice: (slice: string) => void; theme: Theme; toggle: () => void; shortcuts: () => void; notify: (msg: string) => void; onExport: (section: Section) => void }
type LinkOrigin = { asm: boolean; line: string; index: number; text: string | null }
function point(location: Location, reading = true, split = false) {
  return { location, reading, split, list: { top: 0 }, code: { top: 0, left: 0 }, asm: { top: 0, left: 0 }, member: '', link: null as LinkOrigin | null, selection: null as Selection | null }
}
type NavigationStack = { points: ReturnType<typeof point>[]; cursor: number; focus?: 'document' | 'filter' }
// A slice switch remounts Workspace with the same Input. Closing the file releases its history.
const histories = new WeakMap<Session['file'], Map<Session['slice'], NavigationStack>>()
const bookmarkKey = (s: Session) => `marks.${s.summary.binaryId}.${s.summary.arch}`
const canSave = (raw: unknown) => Array.isArray(raw) && raw.length <= 250 && raw.every(m => m && sectionKeys.includes(m.section) && Object.hasOwn(viewLabels, m.view) && typeof m.item?.id === 'string' && typeof m.item?.name === 'string' && typeof m.item?.kind === 'string')
const isType = (s: Section) => sections[s].view === 'declaration'
const itemAddress = (item?: Item) => item?.address && addressPattern.test(item.address) ? item.address : undefined
const historyMax = 80
function focusMember(member?: HTMLElement | null) {
  const group = member?.closest('details')
  if (group) group.open = true
  member?.focus()
}

// Sessions are immutable: a new object is only created when a file is opened,
// while slice switches keep the same session object.
const started = new WeakSet<object>()
export function Workspace({ session, open, home, switchSlice, theme, toggle, shortcuts, notify, onExport }: Props) {
  const { file, summary, slice } = session
  const fresh = useRef(started.has(session))
  started.add(session)
  const docs = useTypeHelp(summary.arch)
  // The history of the first open lives only for that session; a reopened
  // file starts at the function list.
  const [stack, setStack] = useState<NavigationStack>(() => {
    if (fresh.current) return { points: [point(route('functions'))], cursor: 0 }
    const history = histories.get(file)?.get(slice)
    if (history) return history
    return { points: [point(route('functions'))], cursor: 0 }
  })
  useEffect(() => {
    const slices = histories.get(file) ?? new Map<Session['slice'], NavigationStack>()
    slices.set(slice, { points: stack.points, cursor: stack.cursor })
    histories.set(file, slices)
  }, [file, slice, stack])
  const documentPane = useRef<HTMLElement>(null)
  const here = stack.points[stack.cursor]
  const { reading, split } = here
  const previous = stack.points[stack.cursor - 1]?.location
  const loc = here.location
  const { section, item, view } = loc
  const [sidebar, setSidebar] = useState(true)
  const [details, setDetails] = useState(true)
  const [width, setWidth] = useState(window.innerWidth)
  const [navWidth, setNavWidth] = useState(() => persisted('navigator', 276, n => typeof n === 'number' && n >= 210 && n <= 480))
  const [font, setFont] = useState(() => persisted('font', 13, n => typeof n === 'number' && n >= 11 && n <= 20))
  const [dialog, setDialog] = useState<'palette' | 'export' | 'info' | 'inspector' | null>(null)
  const [bookmarks, setBookmarks] = useState(() => persisted<Saved[]>(bookmarkKey(session), [], canSave))
  const [find, setFind] = useState<{ query: string; pane: 'code' | 'asm' } | null>(null)
  const assemblyPane = useRef<HTMLDivElement>(null)
  const [exportType, setExport] = useState<Section>('swift')
  const maxNav = Math.min(480, Math.floor(width * .32))
  const shownNavWidth = Math.min(navWidth, maxNav)
  const available = width - 54 - (sidebar ? shownNavWidth : 0)
  const tracing = view === 'trace'
  const canTrace = summary.traceBackend === 'Unicorn' && summary.arch === 'x86_64' && !!itemAddress(item) && !!item && isCode(item)
  const allowSplit = !tracing && Boolean(itemAddress(item)) && view !== 'assembly' && (section === 'functions' || section === 'exports' || (item != null && isCode(item)))
  const splitActive = split && allowSplit
  const compact = available < (splitActive ? 1140 : 830)
  const hasMark = item && bookmarks.some(b => b.section === section && b.item.id === item.id)
  const referenceOffset = loc.referenceOffset ?? 0
  const request = { id: file.id, slice, operation: 'view', section, view, item, offset: referenceOffset } as const satisfies Request
  const primary = useWorkspaceRead<Content & { next?: number; total?: number }>(item && !tracing ? request : null)
  const data = primary.data
  const graph = view === 'decompile' ? data?.graph : undefined
  const waitingForGraph = splitActive && view === 'decompile' && primary.busy
  const assembly = useWorkspaceRead<Content>(!splitActive || waitingForGraph ? null : {
    ...request, view: 'assembly', ...(graph && item ? { graph, item: { ...item, address: graph.entry } } : {}),
  })
  const [breakpoint, setBreakpoint] = useState<string>()
  const [reopened] = useState(() => histories.has(file))
  const [debugCursor, setDebugCursor] = useState<string>()
  // Any complete function graph in a Mach-O slice can be debugged; the debug
  // bar never launches anything until the operator asks.
  const lab = view === 'decompile' && graph?.entry && /^(?:macho|mach-o)$/i.test(summary.format) && canTrace ? graph.entry : undefined
  const debugRow = lab && debugCursor ? assembly.data?.sites?.findIndex(s => s[0] === debugCursor) : undefined
  const [imported, setImported] = useState<{location: Location; data: Content}>()
  const live = splitActive && imported?.location === loc && graph && imported.data.graph?.artifact === graph.artifact && assembly.data?.graph?.artifact === graph.artifact ? imported.data : undefined
  const showSource = Boolean(!live && reading && data?.source)
  function showRuntime(result?: Content) {
    setImported(result ? {location:loc,data:result} : undefined)
    setFind(null)
    setStack(prev => {
      const points = [...prev.points]
      points[prev.cursor] = { ...points[prev.cursor], selection:null, link:null, code:{ top:0,left:0 } }
      return {points, cursor:prev.cursor}
    })
  }
  const selection = graph && debugRow != null && debugRow >= 0 ? {side:'asm' as const, row:debugRow, artifact:graph.artifact} : here.selection
  const alignment = useAlignment(live ?? data, assembly.data, showSource, selection, selection => {
    setDebugCursor(undefined)
    setStack(prev => {
      if (prev.points[prev.cursor] !== here) return prev
      const points = [...prev.points]
      points[prev.cursor] = { ...here, selection }
      return { points, cursor: prev.cursor }
    })
  })
  const code = live?.text ?? ((showSource ? data?.source : data?.text) || '')
  const navTitle = loc.bookmarks ? '书签' : sections[section].title
  const tabOptions = (Object.keys(viewLabels) as View[]).filter(v => {
    if (!item) return false
    if (item.kind === 'string' || item.kind === 'segment') return v === 'references' || v === 'bytes'
    if (v === 'trace') return canTrace
    if (v === 'declaration') return isType(section) && (item.kind === section || (section === 'classes' && item.kind === 'class'))
    if (v === 'assembly' && item.kind === 'instruction') return true
    if (v === 'bytes' || v === 'references') return Boolean(itemAddress(item)) || v === view
    return v === view || Boolean(itemAddress(item)) && (!isType(section) || isCode(item))
  })
  const navigate = useCallback((next: Location, replace = false, focus?: NavigationStack['focus']) => {
    setStack(prev => {
      const current = prev.points[prev.cursor]
      const from = current.location
      const sameItem = from.item?.id === next.item?.id && from.item?.kind === next.item?.kind && from.section === next.section
      const sameView = sameItem && from.view === next.view && (from.referenceOffset ?? 0) === (next.referenceOffset ?? 0)
      if (sameView && from.offset === next.offset && from.query === next.query && from.bookmarks === next.bookmarks) return prev
      const target = point(next, current.reading, current.split)
      if (from.section === next.section && from.query === next.query && from.offset === next.offset && from.bookmarks === next.bookmarks) target.list = { ...current.list }
      if (sameView) { target.code = { ...current.code }; target.asm = { ...current.asm } }
      const points = [...prev.points.slice(0, prev.cursor + (replace ? 0 : 1)), target].slice(-historyMax)
      return { points, cursor: points.length - 1, focus }
    })
    setFind(null)
  }, [])
  useEffect(() => { docs.dismiss() }, [here, reading, splitActive, dialog, docs.dismiss])
  useEffect(() => {
    if (stack.focus === 'filter') document.querySelector<HTMLInputElement>('.nav-search input')?.focus()
    if (stack.focus === 'document') {
      documentPane.current?.focus({ preventScroll: true })
      // Open once on history traversal. A late response must respect Escape.
      if (here.member && compact) setDialog('inspector')
    }
  }, [stack.focus, loc])
  useEffect(() => {
    if (dialog !== 'inspector' || !here.member || !data) return
    const modal = document.activeElement?.closest('dialog[open]')
    focusMember(modal?.querySelector<HTMLElement>(`[data-member="${CSS.escape(here.member)}"]`))
  }, [dialog, here, data])
  useEffect(() => {
    const pane = documentPane.current
    // The user may have started typing or moved to another control while loading.
    if (!pane || document.activeElement !== pane) return
    const origin = here.link
    const right = origin?.asm && splitActive
    if (right ? waitingForGraph || assembly.busy : primary.busy) return
    const scope = right ? assemblyPane.current : pane.querySelector('.pane')
    if (origin) {
      const row = scope?.querySelector(`[data-line="${origin.line}"]`)
      const button = row?.querySelectorAll<HTMLButtonElement>('.jump')[origin.index]
      if (button && button.textContent === origin.text) {
        button.focus({ preventScroll: true })
        return
      }
    }
    const member = here.member && pane.querySelector<HTMLElement>(`[data-member="${CSS.escape(here.member)}"]`)
    if (member) focusMember(member)
    else scope?.querySelector<HTMLElement>('.code-scroll')?.focus({ preventScroll: true })
  }, [here, data, primary.busy, assembly.busy, splitActive])
  const step = (d: number) => {
    setStack(old => {
      const cursor = old.cursor + d
      return old.points[cursor] ? { ...old, cursor, focus: 'document' } : old
    })
    setFind(null)
  }
  const follow = useCallback((next: Location, member = '', origin?: HTMLButtonElement) => {
    setDialog(null)
    const current = here.location
    if (next.item && next.item.id === current.item?.id && next.item.kind === current.item.kind && next.section === current.section && next.view === current.view) {
      notify(`已在 ${next.item.name} 的${viewLabels[next.view]}视图`)
      return
    }
    here.member = member
    const row = origin?.closest<HTMLElement>('[data-line]')
    here.link = row && origin ? {
      asm: !!assemblyPane.current?.contains(origin), line: row.dataset.line!,
      index: Array.from(row.querySelectorAll<HTMLButtonElement>('.jump')).indexOf(origin), text: origin.textContent,
    } : null
    if (!next.item) {
      setSidebar(true)
      notify(`未确定目标地址，已按名称查找 ${next.query} · ⌘[ 返回`)
    }
    navigate(next, false, next.item ? 'document' : 'filter')
  }, [here, navigate, notify])
  const jump = useCallback((target: string | Item, origin?: HTMLButtonElement) => {
    // Declaration addresses arrive as host items. Plain inline text is a name,
    // even if it resembles a generated address. Palette input stays unrestricted.
    if (typeof target === 'string' && loc.view === 'declaration' && origin) {
      follow(functionSearch(target), '', origin)
      return
    }
    const next = typeof target === 'string' ? functionRoute(target) : relatedRoute(loc, target)
    if (next) follow(next, '', origin)
  }, [follow, loc])
  const locate = useCallback((query: string) => { setFind({ query, pane: 'code' }); setDialog(null) }, [])
  // Opening the ASM pane for a debug cursor must be idempotent: launch and
  // the first stop cursor arrive together from the same render pass.
  function showSplit() {
    setFind(null)
    setStack(old => {
      const current = old.points[old.cursor]
      if (!current || current.split) return old
      const points = [...old.points]
      points[old.cursor] = { ...current, split: true }
      return { points, cursor: old.cursor }
    })
  }
  function updateView(toggle: 'split' | 'reading') {
    if (toggle === 'reading' || find?.pane === 'asm' || live) setFind(null)
    if (live && toggle === 'split') setImported(undefined)
    setStack(old => {
      const points = [...old.points]
      const current = points[old.cursor]
      points[old.cursor] = toggle === 'split'
        ? { ...current, split: !current.split, ...(live ? {selection:null,code:{top:0,left:0}} : {}) }
        : { ...current, reading: !current.reading, code: { top: 0, left: 0 }, link: null }
      return { points, cursor: old.cursor }
    })
  }
  const marks = () => { setSidebar(true); navigate({ ...route('functions'), bookmarks: true }) }
  const updateMarks = (entries: Saved[]) => {
    if (entries.length > 250) { notify('此映像最多保留 250 个书签。'); return }
    setBookmarks(entries); save(bookmarkKey(session), entries)
  }
  function toggleMark() {
    if (!item) return
    updateMarks(hasMark ? bookmarks.filter(b => b.section !== section || b.item.id !== item.id) : [{ section, item, view }, ...bookmarks])
  }
  useEffect(() => {
    const onResize = () => setWidth(window.innerWidth)
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (document.querySelector('dialog[open]') || !(e.metaKey || e.ctrlKey) || e.isComposing) return
      const k = e.key.toLowerCase()
      if (e.shiftKey && k === 'f') {
        e.preventDefault(); setSidebar(true)
        requestAnimationFrame(() => { const box = document.querySelector<HTMLInputElement>('.nav-search input'); box?.focus(); box?.select() })
        return
      }
      if (e.shiftKey && k === 'k') return
      if (k === 'k') setDialog('palette')
      else if (k === 'b') setSidebar(!sidebar)
      else if (k === 'd' && item) toggleMark()
      else if (k === 'f' && (code || assembly.data?.text)) {
        const inAssembly = assembly.data?.text && (!code || assemblyPane.current?.contains(document.activeElement))
        setFind({ query: '', pane: inAssembly ? 'asm' : 'code' })
      } else if (k === '[' || k === ']') step(k === '[' ? -1 : 1)
      else if (['=', '+', '-', '0'].includes(k)) {
        const n = k === '0' ? 13 : Math.max(11, Math.min(20, font + (k === '-' ? -1 : 1)))
        save('font', n); setFont(n)
      } else if (k === 'j' && allowSplit) updateView('split')
      else return
      e.preventDefault()
    }
    window.addEventListener('keydown', key)
    return () => window.removeEventListener('keydown', key)
  })
  const inspector = <Inspector data={data} location={loc} link={follow} locate={locate} code={code} />
  const setPane = (size: number) => { const n = Math.round(Math.min(maxNav, Math.max(210, size))); setNavWidth(n); save('navigator', n) }
  const label = live ? '路径重建' : showSource ? '近源码' : data?.language || viewLabels[view]
  return <>
    <header className="topbar work-top">
      <button className="logo-button" title="返回首页" aria-label="返回首页" onClick={home}><img src="/zword.svg" alt=""/><Home/></button>
      <IconButton label="后退  ⌘[" disabled={stack.cursor === 0} onClick={() => step(-1)}><ArrowLeft /></IconButton>
      <IconButton label="前进  ⌘]" disabled={stack.cursor === stack.points.length - 1} onClick={() => step(1)}><ArrowRight /></IconButton>
      <span className="bar-sep" />
      <button className="file-name" title={file.path} onClick={() => setDialog('info')}><File/><b>{file.name}</b></button>
      {file.slices.length > 1 ? <span className="arch-picker"><select aria-label="切换目标架构" autoFocus={reopened} value={slice} onChange={e => switchSlice(e.target.value)}>
        {file.slices.map(s => <option key={s.id} value={s.id}>{s.name}</option>)}
      </select><ChevronDown /></span> : <span className="chip">{summary.arch}</span>}
      <button className="palette-trigger" onClick={() => setDialog('palette')} title="快速跳转  ⌘K"><Search/><span>跳转到函数或地址</span><kbd>⌘ K</kbd></button>
      <div className="top-tools">
        <IconButton label="打开文件  ⌘O" onClick={open}><FolderOpen /></IconButton>
        <button className="secondary export-button" onClick={() => { setExport(section === 'qt' ? 'qt' : 'swift'); setDialog('export') }}><Download />导出工程</button>
        <span className="bar-sep"/><IconButton label="类型与语法  ⇧⌘K" onClick={docs.lookup}><BookOpen/></IconButton><ThemeSwitch theme={theme} toggle={toggle}/><IconButton label="键盘快捷键" onClick={shortcuts}><Keyboard/></IconButton>
      </div>
    </header>
    <div className="workspace">
      <nav className="rail" aria-label="分析分类">
        {sectionKeys.map(key => { const { label, icon: Icon, title } = sections[key]; return <button key={key} aria-current={!loc.bookmarks && key === section ? 'page' : undefined} title={title} onClick={() => { setSidebar(true); if (key !== section || loc.bookmarks) navigate(route(key)) }}><Icon/>{label}</button> })}
        <div className="rail-space"/><button onClick={marks} aria-current={loc.bookmarks ? 'page' : undefined}><Bookmark/>书签</button>
      </nav>
      {sidebar && <div className="nav-area" style={{ width: shownNavWidth }}>
        <Navigator session={session} location={loc} navigate={navigate} scroll={here.list} bookmarks={bookmarks} remove={i => updateMarks(bookmarks.filter((_, j) => j !== i))} />
        <div role="separator" aria-orientation="vertical" aria-label="调整列表宽度" aria-valuemin={210} aria-valuemax={maxNav} aria-valuenow={shownNavWidth} tabIndex={0} className="resize" onDoubleClick={() => setPane(276)}
          onPointerDown={e => e.currentTarget.setPointerCapture(e.pointerId)} onPointerMove={e => { if (e.currentTarget.hasPointerCapture(e.pointerId)) setPane(e.clientX - 54) }}
          onKeyDown={e => { if (['ArrowLeft','ArrowRight'].includes(e.key)) { e.preventDefault(); setPane(shownNavWidth + (e.key === 'ArrowLeft' ? -12 : 12)) } }} />
      </div>}
      <main className="document" ref={documentPane} tabIndex={-1}>
        <div className="breadcrumbs">
          <IconButton label="显示或隐藏列表  ⌘B" aria-pressed={sidebar} onClick={() => setSidebar(!sidebar)}><PanelLeft/></IconButton>
          <button className="crumb" title="显示映像概览" onClick={() => navigate(route(section))}>{navTitle}</button><ChevronRight/>
          <strong title={data?.title || item?.name}>{data?.title || item?.name || '映像概览'}</strong>
          {item && <div className="crumb-tools">
            {item.address && <span className="address" title={item.address}>{item.address}<CopyButton value={item.address} label="复制地址" notify={notify}/></span>}
            <IconButton label={hasMark ? '移除书签  ⌘D' : '添加书签  ⌘D'} aria-pressed={Boolean(hasMark)} onClick={toggleMark}><Bookmark fill={hasMark ? 'currentColor' : 'none'}/></IconButton>
            {allowSplit && <button className="asm-toggle" title="并排查看指令  ⌘J" aria-label="ASM 对照 · 并排查看指令  ⌘J" aria-pressed={splitActive} onClick={() => updateView('split')}><Columns2/>ASM 对照</button>}
            {!tracing && <IconButton label="显示或隐藏检查器" aria-pressed={details && !compact} onClick={() => compact ? setDialog('inspector') : setDetails(!details)}><PanelRight/></IconButton>}
          </div>}
        </div>
        {!item ? <Summary session={session} navigate={navigate} openAddress={jump}/> : <>
          <div className="tabs" role="navigation" aria-label="视图">{tabOptions.map(key => <button key={key} aria-current={key === view ? 'page' : undefined} onClick={() => navigate({ ...loc, view: key, referenceOffset: 0 })}>{viewLabels[key]}</button>)}</div>
          {lab && <LiveControls id={file.id} slice={slice} entry={lab} breakpoint={breakpoint} onBreak={setBreakpoint}
            onCursor={pc => { setDebugCursor(pc); if (pc) showSplit() }}
            onSplit={showSplit}/>}
          <div className={`panes ${splitActive ? 'two' : ''} ${available < 740 ? 'stacked' : ''}`}>
            <div className="documents" onMouseOver={docs.hover} onMouseLeave={docs.leave} onPointerDown={docs.dismiss}>
              <div className="pane">{tracing ? canTrace && item.address
                ? <TracePanel key={`${file.id}:${slice}:${item.address}`} id={file.id} slice={slice} binaryId={summary.binaryId} address={item.address}
                    onSite={address => jump({ kind:'instruction', id:`trace:${address}`, address, name:address })}/>
                : <Blank text="该切片没有可用的模拟模块。请切回伪代码。"/>
                : data && code ? <Listing key={`${stack.cursor}:${item.id}:${view}:${showSource}:${!!live}`} data={live ?? data} text={code} alignment={alignment?.code} declaration={view === 'declaration'} label={label} go={jump} onField={locate} position={here.code} font={font} find={find?.pane === 'code' ? find : null} notify={notify}>
                {(referenceOffset > 0 || data.next != null) && <div className="reference-pager">
                  <IconButton label="上一页关联" disabled={referenceOffset === 0} onClick={() => navigate({ ...loc, referenceOffset: Math.max(0, referenceOffset - 128) })}><ArrowLeft /></IconButton>
                  <span>{Math.floor(referenceOffset / 128) + 1}{data.total != null ? ` / ${Math.ceil(data.total / 128)}` : ''}</span>
                  <IconButton label="下一页关联" disabled={data.next == null || data.next <= referenceOffset} onClick={() => navigate({ ...loc, referenceOffset: data.next })}><ArrowRight /></IconButton>
                </div>}
                {live && <button className="subtle source-swap" onClick={() => showRuntime()}>返回静态</button>}
                {!live && data.source && <button className="subtle source-swap" title="在类型化表达式与底层伪代码之间切换" onClick={() => updateView('reading')}>{showSource ? '查看原生' : '近源码'}</button>}
              </Listing> : <Blank busy={primary.busy} text={primary.error || (primary.busy ? '正在读取…' : (data?.warnings?.[0] || '当前视图没有结果'))} retry={primary.error ? primary.retry : undefined} />}</div>
              {splitActive && <div className="pane" ref={assemblyPane}>{assembly.data?.text ? <Listing key={`asm:${stack.cursor}:${item.id}`} data={assembly.data} text={assembly.data.text} alignment={alignment?.asm} breakpoint={breakpoint} onBreak={lab ? setBreakpoint : undefined} label={assembly.data.graph ? '函数 ASM' : '顺序指令 · 可跨函数'} go={jump} onField={locate} position={here.asm} font={font} find={find?.pane === 'asm' ? find : null} notify={notify}>
                {graph && assembly.data.graph && <ImportRuntime binaryId={summary.binaryId} assembly={assembly.data} apply={showRuntime} notify={notify}/>}
                {graph && showSource && !alignment && <button className="subtle source-swap" title="近源码没有逐行地址，切换到原生伪代码对照" onClick={() => updateView('reading')}>原生行定位</button>}
              </Listing>
                : <Blank busy={assembly.busy || waitingForGraph} text={assembly.error || (assembly.busy || waitingForGraph ? '正在读取指令…' : '没有指令')} retry={assembly.error ? assembly.retry : undefined}/>}</div>}
            </div>
            {!tracing && details && !compact && <aside className="inspector" key={`${section}:${item.id}:${view}:${referenceOffset}:${showSource}`}><header><h3>检查器</h3><IconButton label="收起检查器" onClick={() => setDetails(false)}><X/></IconButton></header>{inspector}</aside>}
          </div>
        </>}
      </main>
    </div>
    <footer className="statusbar"><button title={contentStatus(summary)} onClick={() => setDialog('info')}><span className={`dot ${summary.status === 'partial' ? 'warn' : ''}`}/>{statusText(summary.status)}<Info /></button><span>{summary.format}</span><span>{summary.arch}</span><span>{bytes(file.size)}</span>
      {previous?.item && previous.item.id !== item?.id && <button className="return-link" title={`返回 ${previous.item.name} · ⌘[`} onClick={() => step(-1)}><ArrowLeft/><span>返回 {previous.item.name}</span><kbd>⌘[</kbd></button>}
      <div className="fill"/>{data && <span>{viewLabels[view]} · {statusText(data.status)}</span>}<CopyButton label="复制 ID" value={summary.binaryId} notify={notify}>{summary.binaryId.slice(0, 12)}</CopyButton></footer>
    {docs.overlay}
    {dialog === 'palette' && <Palette close={() => setDialog(null)} session={session} navigate={navigate} openAddress={jump} open={open} saved={marks}/>}
    {dialog === 'info' && <Dialog wide title="映像信息" close={() => setDialog(null)}><Summary session={session} navigate={l => { setDialog(null); setSidebar(true); navigate(l) }} openAddress={v => { setDialog(null); jump(v) }}/></Dialog>}
    {dialog === 'inspector' && <Dialog title="检查器" close={() => setDialog(null)}>{inspector}</Dialog>}
    {dialog === 'export' && <Dialog title="导出分析工程" close={() => setDialog(null)}>
      <p className="intro">导出当前架构的声明、索引及可恢复的方法片段。</p>
      <div className="slices">{(['swift','qt'] as const).map(key => <label key={key} className={key === exportType ? 'selected' : ''}><input type="radio" name="exportType" checked={key === exportType} onChange={() => setExport(key)} />{key === 'qt' ? 'Qt / C++ 元对象' : 'Swift / Objective-C'}</label>)}</div>
      <footer><button className="secondary" onClick={() => setDialog(null)}>取消</button><button className="primary" onClick={() => { setDialog(null); onExport(exportType) }}>选择保存位置<ChevronRight/></button></footer>
    </Dialog>}
  </>
}

function Inspector({ data, location, link, locate, code }: { data?: Content; location: Location; link: (next: Location, member: string) => void; locate: (v: string) => void; code: string }) {
  const fields = data?.fields ?? []
  const related = data?.related ?? []
  const parameters = data?.parameters ?? []
  const roles: Record<string, string> = { record:'结构体指针', outputSlot:'间接写入', inout:'读写', input:'读取', output:'写入', ptr:'指针', selector:'分支选择', checkedValue:'比较', storedValue:'写入值', forwarded:'转发', arg:'用途未定' }
  return <div className="inspector-body scroll">
    {data?.warnings?.map((w, i) => <p className="warning" key={i}>{w}</p>)}
    {!!parameters.length && <section><h4>参数用途推断<small>{parameters.length}</small></h4>
      {parameters.map(p => <details className="parameter" key={p.register}>
        <summary><b>{p.name}</b> · {Object.hasOwn(roles, p.role) ? roles[p.role] : '原型参数'}<small>{p.register.toUpperCase()} · {p.conflict ? '类型证据冲突' : p.type || '类型未确定'}</small></summary>
        {!p.facts.length && <small>仅确认入口参数位置</small>}
        {p.facts.map(({ address, detail }, i) => {
          const id = `parameter:${p.register}:${i}`
          if (!address || !addressPattern.test(address)) return <small key={id}>{detail}</small>
          const site = { kind: 'instruction', id, name: detail, address }
          const next = relatedRoute(location, site)
          return <button className="member field" key={id} data-member={id} disabled={!next} onClick={() => next && link(next, id)}><span><b>{address}</b><small>{detail}</small></span><ChevronRight/></button>
        })}
      </details>)}
    </section>}
    {[{ title: '字段', rows: fields }, { title: '关联条目', rows: related }].map(group => group.rows.length > 0 && <section key={group.title}><h4>{group.title}<small>{group.rows.length}</small></h4>
      {group.rows.map((r, i) => {
        const next = relatedRoute(location, r)
        const action = !next ? '在当前内容中查找' : !next.item ? '按名称查找函数' : `跳转到${viewLabels[next.view]}`
        const hint = next ? `${action} · ⌘[ 返回` : action
        const hasEvidence = r.accessors?.some(link => link.kind === 'instruction')
        return <div key={`${r.id}:${i}`}>
          <button className={r.kind === 'field' ? 'member field' : 'member'} data-member={r.id} disabled={!next && !code} title={[r.name,r.detail,next?.item?.address || r.address,hint].filter(Boolean).join('\n')} onClick={() => next ? link(next, r.id) : locate(r.name)}>
            <Glyph kind={r.kind}/><span><b>{r.name}</b><small>{next && !next.item ? action : r.detail || next?.item?.address || r.address}</small></span>{next?.item ? <ChevronRight/> : <Search/>}
          </button>
          {!!r.accessors?.length && <div role="group" aria-label={`${r.name} 的${hasEvidence ? '访问方法与类型证据' : '访问方法'}`} style={{ display:'flex', flexWrap:'wrap', paddingLeft:22, gap:2 }}>
            {r.accessors.map(method => {
              const destination = relatedRoute(location, method)
              if (!destination) return null
              // The same method can also appear under other fields and in the related list.
              const member = JSON.stringify([r.id, method.id])
              const label = destination.view === 'assembly' ? '跳转到汇编' : destination.item ? '跳转到方法' : '按名称查找函数'
              return <button key={member} data-member={member} className="subtle" style={{ maxWidth:'100%' }} title={[method.name, method.detail, method.address, `${label} · ⌘[ 返回`].filter(Boolean).join('\n')} onClick={() => link(destination, member)}>
                <span style={{ overflow:'hidden', textOverflow:'ellipsis' }}>{method.name}</span>{destination.item ? <ChevronRight/> : <Search/>}
              </button>
            })}
          </div>}
        </div>
      })}</section>)}
    {fields.length + related.length + parameters.length === 0 && <Blank text={data ? '暂无可关联的字段或方法' : '等待视图数据'} />}
  </div>
}
