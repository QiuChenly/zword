import { useEffect, useRef, useState, type ReactNode } from 'react'
import { AlertCircle, ArrowDownToLine, ArrowUpFromLine, Boxes, Braces, CaseSensitive, Check, ChevronsLeftRight, CircleDashed, CodeXml, Copy, Cuboid, FileCode, Layers3, Moon, RefreshCw, Sun, X } from 'lucide-react'
import type { Input, Item, Overview, Section, View } from './contract'

export type Session = { file: Input; slice?: string; summary: Overview }
export const sections = {
  functions: { label: '函数', icon: Braces, title: '函数列表', view: 'decompile' },
  strings: { label: '字符串', icon: CaseSensitive, title: '字符串', view: 'references' },
  classes: { label: 'C++', icon: Boxes, title: 'C++ 类', view: 'declaration' },
  swift: { label: 'Swift', icon: FileCode, title: 'Swift 类型', view: 'declaration' },
  objc: { label: 'ObjC', icon: Cuboid, title: 'Objective-C 类', view: 'declaration' },
  qt: { label: 'Qt', icon: CodeXml, title: 'Qt 元对象', view: 'declaration' },
  imports: { label: '导入', icon: ArrowDownToLine, title: '导入符号', view: 'references' },
  exports: { label: '导出', icon: ArrowUpFromLine, title: '导出符号', view: 'decompile' },
  segments: { label: '映像', icon: Layers3, title: '映像分段', view: 'bytes' },
} as const
export const sectionKeys = Object.keys(sections) as Section[]
export const viewLabels: Record<View, string> = {
  declaration: '声明', decompile: '伪代码', assembly: '指令', references: '交叉引用', callers: '调用方', callees: '被调函数', ir: 'IR', bytes: '字节', trace: '模拟执行',
}
export const statusText = (value: string) => ({ ready: '就绪', ok: '就绪', complete: '完整', partial: '部分解析', failed: '失败', unsupported: '不支持', unavailable: '不可用', preparing: '索引中', truncated: '已截断', cancelled: '已取消', inferred: '推断' }[value] ?? value)
export function bytes(n?: number) {
  if (!Number.isFinite(n) || n === undefined || n < 0) return '—'
  const index = n > 0 ? Math.min(4, Math.floor(Math.log(n) / Math.log(1024))) : 0
  return `${(n / (1024 ** index)).toLocaleString('en-US', { maximumFractionDigits: 1 })} ${['B', 'KiB', 'MiB', 'GiB', 'TiB'][index]}`
}
export type Theme = 'light' | 'dark'
export function persisted<T>(key: string, fallback: T, check: (item: unknown) => boolean) {
  try { const item = JSON.parse(localStorage.getItem(`zw.${key}`) ?? 'null'); if (check(item)) return item as T } catch { /* Optional local preferences. */ }
  return fallback
}
export function save(key: string, value: unknown) {
  try { localStorage.setItem(`zw.${key}`, JSON.stringify(value)) } catch { /* Private storage may be unavailable. */ }
}
export function ThemeSwitch({ theme, toggle }: { theme: Theme; toggle: () => void }) {
  const Icon = theme === 'dark' ? Sun : Moon
  return <IconButton label={`切换至${theme === 'dark' ? '浅' : '深'}色模式`} onClick={toggle}><Icon /></IconButton>
}
export function IconButton({ label, children, className = '', ...attrs }: React.ButtonHTMLAttributes<HTMLButtonElement> & { label: string }) {
  return <button type="button" className={`icon-button ${className}`} title={label} aria-label={label} {...attrs}>{children}</button>
}
export function CopyButton({ value, label = '复制', notify, children }: { value: string; label?: string; notify: (v: string) => void; children?: ReactNode }) {
  const [done, setDone] = useState(false)
  useEffect(() => { if (!done) return; const t = setTimeout(() => setDone(false), 1400); return () => clearTimeout(t) }, [done])
  async function copy() {
    try {
      if (!navigator.clipboard) throw new Error()
      await navigator.clipboard.writeText(value)
      setDone(true)
    } catch {
      const temp = document.createElement('textarea')
      temp.value = value; temp.className = 'clipboard'; document.body.appendChild(temp)
      const back = document.activeElement
      temp.select()
      try { if (document.execCommand('copy')) setDone(true); else notify('复制失败，请选中文字后按 ⌘C。') }
      catch { notify('无法访问剪贴板。') }
      finally { temp.remove(); if (back instanceof HTMLElement) back.focus() }
    }
  }
  return <IconButton className={children ? 'copy-text' : ''} label={done ? '已复制' : label} onClick={copy} disabled={!value}>{children}{done ? <Check className="success" /> : <Copy />}</IconButton>
}
import { Wait } from './Activity'
export function Blank({ busy, text, retry, children }: { busy?: boolean; text: string; retry?: () => void; children?: ReactNode }) {
  if (busy) return <div className="blank"><Wait text={text}/></div>
  return <div className="blank" role={retry ? 'alert' : 'status'}>
    {retry ? <AlertCircle /> : <CircleDashed />}
    <span>{text}</span>{retry && <button onClick={retry} className="subtle"><RefreshCw />重试</button>}{children}
  </div>
}
export function Dialog({ title, close, children, wide }: { title: string; close: () => void; children: ReactNode; wide?: boolean }) {
  const modal = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const back = document.activeElement
    const el = modal.current!
    el.showModal()
    el.querySelector<HTMLElement>('[data-autofocus]')?.focus()
    return () => { el.close(); if (back instanceof HTMLElement && back.isConnected) back.focus() }
  }, [])
  return <dialog ref={modal} className={wide ? 'wide' : ''} aria-label={title} onCancel={e => { e.preventDefault(); close() }} onClick={e => { if (e.target === e.currentTarget) close() }}>
    <div className="dialog-content"><div className="dialog-title"><h2>{title}</h2><IconButton label="关闭" onClick={close}><X /></IconButton></div>{children}</div>
  </dialog>
}
export function Mark({ small }: { small?: boolean }) {
  return <div className={`mark ${small ? 'small' : ''}`}><img src="/zword.svg" alt="" />Zword</div>
}
export const isCode = (item: Item) => /^(function|method|slot|symbol|export|implementation|caller|callee)$/.test(item.kind)
export function Glyph({ kind }: { kind: string }) {
  const [symbol, color] = /class|swift|objc|qt|struct|protocol/.test(kind) ? ['C', 'gold']
    : /string/.test(kind) ? ['“', 'green'] : /field|property/.test(kind) ? ['P', 'violet']
      : /method|slot/.test(kind) ? ['M', 'violet'] : /function/.test(kind) ? ['ƒ', 'blue'] : ['', 'gray']
  return <span aria-hidden="true" className={`glyph ${color}`}>{symbol || <ChevronsLeftRight />}</span>
}
