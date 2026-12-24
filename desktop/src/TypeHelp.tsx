import { useCallback, useEffect, useEffectEvent, useRef, useState, type MouseEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { BookOpen, Search, X } from 'lucide-react'
import type { TypeHelp } from './contract'
import { Blank, Dialog, IconButton } from './common'
import { message } from './bridge'

// Match the identifier arguments emitted by the offline layout probes.
function validQuery(name: string) {
  return name.length <= 128 && /^(?:[A-Za-z_]\w*(?:::|\.))?[A-Za-z_]\w*(?: *< *[A-Za-z_]\w* *(?:, *[A-Za-z_]\w* *)*>)?$/.test(name)
}

// Listing renders punctuation and identifiers as separate nodes. Preserve
// the surrounding qualifier and argument list when hovering a type name.
function hoveredName(el: HTMLElement) {
  const name = el.dataset.word ?? ''
  const code = el.parentElement
  if (code?.tagName !== 'CODE') return name
  const range = document.createRange()
  range.selectNodeContents(code)
  range.setEndBefore(el)
  const before = range.toString()
  const shown = el.textContent ?? name
  const after = (code.textContent ?? '').slice(before.length + shown.length)
  const qualifier = before.slice(-130).match(/[\w.:]*(?:::|\.) *$/)?.[0].trimEnd() ?? ''
  const args = after.match(/^ *<[^<>\n]{1,128}>/)?.[0] ?? ''
  if ((!args && /^ *</.test(after)) || /^(?:\.|::)/.test(after)) return ''
  return qualifier + name + args
}
function Docs({ name, arch, entries, pack }: { name: string; arch: string; entries?: TypeHelp[]; pack?: string }) {
  const key = JSON.stringify([arch, name, pack])
  const [result, setResult] = useState<{ key: string; values?: TypeHelp[]; error?: string }>()
  useEffect(() => {
    // A rebuild can switch the active pack without changing name or arch.
    // Reopening a hint must query the current generation, including after a miss.
    if (entries || !validQuery(name)) return
    let active = true
    const timer = setTimeout(() => {
      void invoke<TypeHelp[]>('type_help', { name, arch, pack: pack || null }).then(values => {
        if (!Array.isArray(values)) throw new Error('无效的词条')
        if (active) setResult({ key, values })
      }).catch(e => { if (active) setResult({ key, error: message(e) }) })
    }, 175)
    return () => { active = false; clearTimeout(timer) }
  }, [name, key, arch, entries, pack])
  if (!name) return <Blank text="输入准确的关键字、数据类型或运行时函数名" />
  if (!validQuery(name)) return <Blank text="请输入标识符或具体类型，例如 std::map<int, int>" />
  const items = entries ?? (result?.key === key ? result.values : undefined)
  if (result?.key === key && result.error) return <Blank text={result.error}/>
  if (!items) return <Blank busy text="正在检索文档…" />
  if (!items.length) return <div className="no-doc">未找到 <code>{name}</code> 的本地文档</div>
  return <div className="docs">{items.map((entry,i) => <article key={i}>
    <header><b>{entry.name}</b><small>{[...new Set([entry.language,entry.module].filter(Boolean))].join(' · ')}</small></header>
    <pre>{entry.declaration}</pre>
    {entry.doc && <p>{entry.doc}</p>}
    <div className="abi-tags">{entry.arch && <span>{entry.arch}</span>}
      {entry.size != null && entry.alignment != null && entry.arch && <>
        <span>资料包实测</span><span>大小 {entry.size} B</span><span>对齐 {entry.alignment} B</span>
      </>}
    </div>
    <small>来源 · {entry.origin}</small>
    {entry.size != null && <small>实测值仅适用于所列类型、架构和来源，尚未核对当前程序的 ABI。</small>}
  </article>)}</div>
}

function PackSearch({ name, arch }: {name: string; arch: string}) {
  const [packs, setPacks] = useState<string[]>([])
  const [pack, setPack] = useState('')
  useEffect(() => {
    let active = true
    void invoke<string[]>('type_packs').then(values => {
      if (active && Array.isArray(values)) setPacks(values.filter(id => typeof id === 'string'))
    }).catch(() => { /* Older hosts have only unfiltered search. */ })
    return () => { active = false }
  }, [])
  return <>
    {packs.length > 0 && <label className="pack-choice">资料来源
      <select value={pack} onChange={e => setPack(e.target.value)} aria-label="资料来源">
        <option value="">所有来源及内置语法</option>
        {packs.map(id => <option key={id} value={id}>{id}</option>)}
      </select>
    </label>}
    <Docs name={name} arch={arch} pack={pack}/>
  </>
}

type Hint = { name: string; entries: TypeHelp[]; left: number; top: number; above: boolean }
export function useTypeHelp(arch: string) {
  const [hint, setHint] = useState<Hint | null>(null)
  const [search, setSearch] = useState<string | null>(null)
  const timer = useRef<number | undefined>(undefined)
  const anchor = useRef<HTMLElement | null>(null)
  const request = useRef(0)
  const hold = useCallback(() => { request.current++; window.clearTimeout(timer.current) }, [])
  const dismiss = useCallback(() => { hold(); setHint(null); anchor.current = null }, [hold])
  const leave = useCallback(() => { hold(); timer.current = window.setTimeout(dismiss, 135) }, [hold, dismiss])
  const lookup = useCallback(() => {
    const selected = window.getSelection()?.toString().trim() ?? ''
    const hovered = anchor.current ? hoveredName(anchor.current) : ''
    setSearch(validQuery(selected) ? selected : validQuery(hovered) ? hovered : '')
    dismiss()
  }, [dismiss])
  const hover = useCallback((event: MouseEvent<HTMLElement>) => {
    const el = event.target instanceof HTMLElement ? event.target.closest<HTMLElement>('[data-word]') : null
    if (!el || !el.dataset.word || !validQuery(el.dataset.word)) { leave(); return }
    if (anchor.current === el && hint) { hold(); return }
    hold(); setHint(null); anchor.current = el
    const visit = request.current
    timer.current = window.setTimeout(async () => {
      if (!el.isConnected || !el.matches(':hover') || document.querySelector('dialog[open]') || el.closest('button,a,[data-address]')) return
      const name = hoveredName(el)
      if (!validQuery(name) || /^(?:sub_|loc_|g_|0x)[0-9a-f]+$/i.test(name)) return
      // Only an explicit documentation search needs an empty or error state.
      const entries = await invoke<TypeHelp[]>('type_help', { name, arch }).catch(() => [])
      if (!Array.isArray(entries) || !entries.length || visit !== request.current || !el.isConnected || !el.matches(':hover')) return
      const r = el.getBoundingClientRect()
      const above = r.top > window.innerHeight / 2
      setHint({ name, entries, left: Math.max(10, Math.min(r.left, window.innerWidth - 394)), top: above ? window.innerHeight - r.top + 4 : r.bottom + 4, above })
    }, 475)
  }, [hold, leave, hint, arch])
  useEffect(() => { dismiss() }, [arch, dismiss])
  const onScroll = useEffectEvent((e: Event) => {
    const el = anchor.current
    if (e.target instanceof Element && (e.target.closest('.hint') || (el && !e.target.contains(el)))) return
    // A pane scroll queued before mouseover can arrive after it. Pending lookups
    // recheck hover and measure the token after IPC. Open hints have fixed coordinates.
    if (!hint && el?.matches(':hover')) return
    dismiss()
  })
  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (document.querySelector('dialog[open]')) return
      if (e.key === 'F1' || ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'k')) { e.preventDefault(); lookup() }
      else if (e.key === 'Escape') dismiss()
    }
    window.addEventListener('keydown', onKey)
    window.addEventListener('scroll', onScroll, true)
    window.addEventListener('blur', dismiss)
    window.addEventListener('resize', dismiss)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('scroll', onScroll, true)
      window.removeEventListener('blur', dismiss)
      window.removeEventListener('resize', dismiss)
      hold()
    }
  }, [dismiss, lookup, hold])
  const overlay = <>
    {hint && <aside className="hint" role="tooltip" onMouseEnter={hold} onMouseLeave={leave} style={{left:hint.left, [hint.above ? 'bottom' : 'top']:hint.top}}>
      <header><BookOpen/>类型与语法<button onClick={lookup}>打开文档 <kbd>⇧⌘K</kbd></button><IconButton label="关闭提示文档" onClick={dismiss}><X/></IconButton></header>
      <Docs arch={arch} name={hint.name} entries={hint.entries}/>
    </aside>}
    {search !== null && <Dialog title="类型与语法" close={() => setSearch(null)} wide>
      <div className="command-input"><Search/><input autoComplete="off" spellCheck={false} data-autofocus value={search} aria-label="查找词条" placeholder="例如 std::vector<int>、Swift.Array<Int>、guard" onChange={e => setSearch(e.target.value)} onFocus={e => e.currentTarget.select()} /></div>
      <div className="doc-examples">{['QString','std::vector<int>','Swift.Array<Int>','if','guard','uint64_t','objc_msgSend'].map(key => <button className="subtle" key={key} onClick={() => setSearch(key)}>{key}</button>)}</div>
      <PackSearch name={search.trim()} arch={arch}/>
    </Dialog>}
  </>
  return { hover, leave, lookup, dismiss, overlay }
}
