import { Component, useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import { ChevronRight, FileUp, Keyboard, ShieldCheck, X } from 'lucide-react'
import '@fontsource/jetbrains-mono/latin-400.css'
import '@fontsource/jetbrains-mono/latin-500.css'
import { analyze, cancelled, message, native, openInput, useFileDrop } from './bridge'
import { CopyButton, Dialog, IconButton, Mark, ThemeSwitch, persisted, save, type Session, type Theme } from './common'
import { Welcome, JobModal, type Job, type Recent } from './Welcome'
import { Workspace } from './Workspace'
import type { Input, Overview, Section } from './contract'
import './style.css'
import { ActivityBar } from './Activity'

class Boundary extends Component<{ children: ReactNode }, { error?: string }> {
  state: { error?: string } = {}
  static getDerivedStateFromError(error: unknown) { return { error: message(error) } }
  render() {
    return this.state.error ? <div className="blank" role="alert"><h1>工作台显示异常</h1><p>{this.state.error}</p><button className="secondary" onClick={() => window.location.reload()}>重新加载</button></div> : this.props.children
  }
}
const recentValid = (raw: unknown) => Array.isArray(raw) && raw.length <= 8 && raw.every(v => v && typeof v.name === 'string' && typeof v.path === 'string' && typeof v.arch === 'string' && Number.isFinite(v.size) && Number.isFinite(v.at))
const keys = [['打开文件', '⌘ O'], ['快速跳转', '⌘ K'], ['类型与语法查词', '⇧ ⌘ K / F1'], ['后退 / 前进', '⌘ [  /  ⌘ ]'], ['筛选列表', '⇧ ⌘ F'], ['显示或隐藏列表', '⌘ B'], ['在代码中查找', '⌘ F'], ['并排查看指令', '⌘ J'], ['切换书签', '⌘ D'], ['调整字号', '⌘ +  /  ⌘ -'], ['还原字号', '⌘ 0'], ['显示快捷键', '⌘ /'], ['取消 / 关闭', 'Esc']]

function App() {
  const [theme, setTheme] = useState<Theme>(() => persisted<Theme>('theme', window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light', t => t === 'dark' || t === 'light'))
  const [session, enter] = useState<Session | null>(null)
  const [recent, setRecent] = useState<Recent[]>(() => persisted('recent', [], recentValid))
  const [job, setJob] = useState<Job | null>(null)
  const [keysVisible, shortcuts] = useState(false)
  const [notice, show] = useState('')
  const [savedAt, setSavedAt] = useState('')
  const generation = useRef(0)
  const running = useRef<Job | null>(null)
  const timer = useRef<number | undefined>(undefined)
  const notify = useCallback((text: string) => {
    show(text); window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => show(''), 7000)
  }, [])
  function update(entries: Recent[]) { setRecent(entries); save('recent', entries) }
  function toggle() { const next = theme === 'light' ? 'dark' : 'light'; setTheme(next); save('theme', next) }
  function stage(next: Job | null) { running.current = next; setJob(next) }
  function cancel() {
    const taskId = generation.current++
    const current = running.current
    stage(null)
    if (current?.file && (current.type === 'exporting' || current.type === 'preparing')) {
      const scope = current.type === 'preparing' ? 'prepare' : 'export'
      void analyze<string>({ id: current.file.id, slice: current.slice, operation: 'cancel', scope, taskId })
        .catch(e => { if (generation.current === taskId + 1) notify(message(e)) })
    }
  }
  function fail(n: number, err: unknown) {
    if (generation.current !== n) return
    stage(null)
    if (!cancelled(err)) notify(message(err) || '操作失败，请重试。')
  }
  async function prepare(file: Input, slice?: string) {
    // A new slice supersedes only the foreground job. The visible slice keeps its reads.
    if (running.current?.type === 'preparing' || running.current?.type === 'exporting') cancel()
    const n = ++generation.current
    stage({ type: 'preparing', file, slice })
    try {
      const summary = await analyze<Overview>({ id: file.id, slice, operation: 'prepare', taskId: n })
      if (generation.current !== n) return
      if (!summary?.binaryId || !summary.counts) throw new Error('分析引擎未返回映像概览。')
      if (session && session.file.id !== file.id) release(session)
      enter({ file, summary, slice }); stage(null); show('')
      const { name, path, size } = file
      update([{ name, path, size, arch: summary.arch, at: Date.now() }, ...recent.filter(r => r.path !== path)].slice(0, 8))
    } catch (error) { fail(n, error) }
  }
  async function open(path?: string) {
    if (!native) { notify('请在 Zword 桌面应用内打开文件。'); return }
    if (running.current) { notify('请先取消或完成当前操作。'); return }
    const n = ++generation.current
    shortcuts(false); setSavedAt(''); show(''); stage({ type: 'opening' })
    try {
      const file = await openInput(path ?? null)
      if (generation.current !== n) return
      if (!file?.id || !Array.isArray(file.slices)) throw new Error('无法识别文件。')
      if (file.slices.length > 1) stage({ type: 'choose', file })
      else await prepare(file, file.slices[0]?.id)
    } catch (error) { fail(n, error) }
  }
  function release(s: Session) { void analyze<string>({ id: s.file.id, slice: s.slice, operation: 'cancel' }).catch(() => {}) }
  function home() { if (session) release(session); enter(null); show('') }
  async function exportProject(section: Section) {
    if (!session || running.current) return
    const { file, slice } = session
    const n = ++generation.current
    stage({ type: 'exporting', file, slice })
    try {
      const destination = await analyze<string>({ id: file.id, slice, operation: 'export', section, taskId: n })
      if (n === generation.current) { stage(null); setSavedAt(destination) }
    } catch (error) { fail(n, error) }
  }
  const drag = useFileDrop(path => {
    if (document.querySelector('dialog[open]')) { notify('请先关闭对话框再拖放文件。'); return }
    void open(path)
  }, notify)
  useEffect(() => {
    document.documentElement.dataset.theme = theme
    document.title = session ? `${session.file.name} — Zword` : 'Zword'
    function key(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey) || e.isComposing || document.querySelector('dialog[open]')) return
      if (e.key.toLowerCase() === 'o') { e.preventDefault(); void open() }
      if (e.key === '/') { e.preventDefault(); shortcuts(true) }
    }
    window.addEventListener('keydown', key)
    return () => window.removeEventListener('keydown', key)
  })
  return <div className="app">
    <ActivityBar/>
    {session ? <Workspace key={`${session.file.id}:${session.slice ?? ''}`} session={session} open={() => open()} home={home} switchSlice={id => prepare(session.file, id)} theme={theme} toggle={toggle} shortcuts={() => shortcuts(true)} notify={notify} onExport={exportProject}/> : <>
      <header className="topbar landing-top"><Mark/><span className="bar-sep"/><span>二进制分析工作台</span><div className="fill"/><ThemeSwitch theme={theme} toggle={toggle}/><IconButton label="键盘快捷键" onClick={() => shortcuts(true)}><Keyboard/></IconButton></header>
      <Welcome open={open} recent={recent} update={update}/>
      <footer className="landing-bottom"><ShieldCheck/>本机静态分析，不运行目标程序<div className="fill"/><button onClick={() => shortcuts(true)}>查看快捷键 <kbd>⌘ /</kbd><ChevronRight/></button></footer>
    </>}
    {drag && !job && <div className="drop-overlay"><FileUp/>松开以打开文件</div>}
    {keysVisible && <Dialog title="键盘快捷键" close={() => shortcuts(false)}><div className="shortcut-list">{keys.map(([label, shortcut]) => <div key={label}>{label}<kbd>{shortcut}</kbd></div>)}</div></Dialog>}
    {savedAt && <Dialog title="工程已导出" close={() => setSavedAt('')}><div className="destination"><span>{savedAt}</span><CopyButton label="复制路径" value={savedAt} notify={notify}/></div></Dialog>}
    {job && <JobModal key={`${job.type}:${job.file?.id}`} job={job} cancel={cancel} run={prepare}/>}
    {notice && <div role="alert" className="toast"><span>{notice}</span><IconButton label="关闭提示" onClick={() => show('')}><X/></IconButton></div>}
  </div>
}
createRoot(document.getElementById('root')!).render(<Boundary><App/></Boundary>)
