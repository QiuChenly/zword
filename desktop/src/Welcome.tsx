import { useState } from 'react'
import { ArrowRight, Check, ChevronRight, Clock3, Cpu, File, FileBox, FolderOpen, Monitor, X } from 'lucide-react'
import { JobProgress } from './Activity'
import { bytes, Dialog, IconButton } from './common'
import type { Input } from './contract'
import { native } from './bridge'

export type Recent = Pick<Input, 'name' | 'path' | 'size'> & { arch: string; at: number }
export type Job = { type: 'choose' | 'opening' | 'preparing' | 'exporting'; file?: Input; slice?: string }

// Three stacked sheets correspond to the file, decoded instructions and source view.
export function Stack() {
  return <svg aria-hidden="true" className="stack" viewBox="0 0 330 200" fill="none">
    <defs>
      <linearGradient id="sheet" x2="1" y2=".9"><stop stopColor="#9badff"/><stop offset="1" stopColor="#536cde"/></linearGradient>
      <linearGradient id="face" x2=".6" y2="1"><stop stopColor="#657ffc"/><stop offset="1" stopColor="#3e54d2"/></linearGradient>
      <linearGradient id="depth" x2="1"><stop stopColor="#4251c9"/><stop offset="1" stopColor="#788cfc"/></linearGradient>
      <pattern id="grid" width="30" height="16" patternUnits="userSpaceOnUse"><circle cx="2" cy="2" r="1" fill="currentColor" opacity=".28"/></pattern>
    </defs>
    <rect y="15" width="330" height="169" fill="url(#grid)"/>
    <g stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" opacity=".65">
      <path d="m25 111 55 29m174-4 53-28m-26-56 22 12M43 56l19-10" strokeDasharray="4 5" />
      <path d="M68 76h10m-5-5v10M273 93h10m-5-5v10M247 155h8m-4-4v8M108 25h8m-4-4v8" />
    </g>
    <ellipse cx="161" cy="146" rx="85" ry="26" fill="#405bd6" opacity=".13" style={{filter:'blur(13px)'}} />
    <path d="M82 113q-6 3 0 7l73 41q9 5 18 0l74-41q6-4 0-7l-73-40q-10-5-19 0z" fill="var(--art-back)" stroke="#8598ee" strokeWidth="1.3"/>
    <path d="m88 119 68 37q8 4 16 0l69-37" stroke="#8099ff" strokeDasharray="3 4"/>
    <path d="M80 89v6q0 3 5 6l71 39q8 4 16 0l72-39q5-3 5-6v-6" fill="url(#depth)"/>
    <path d="M83 85q-7 4 0 8l72 40q9 5 18 0l73-40q7-4 0-8l-73-40q-9-5-18 0z" fill="url(#sheet)" stroke="#a9b9ff" />
    <path d="m104 92 43 24m6 3 3 2m18 0 49-27" stroke="#d6ddff" strokeWidth="2.5" strokeLinecap="round"/>
    <path d="M80 62v6q0 3 5 6l71 39q8 4 16 0l72-39q5-3 5-6v-6" fill="url(#depth)"/>
    <path d="M83 58q-7 4 0 8l72 40q9 5 18 0l73-40q7-4 0-8l-73-40q-9-5-18 0z" fill="url(#face)" stroke="#a1b4ff" strokeWidth="1.4"/>
    <g transform="matrix(.85 .47 -.85 .47 164 15)">
      <rect x="12" y="12" width="76" height="76" rx="14" stroke="#b8cbff" strokeOpacity=".45" />
      <path d="M35 37 22 50l13 13m30-26 13 13-13 13" stroke="white" strokeWidth="5.5" strokeLinecap="round" strokeLinejoin="round"/>
      <path d="M55 31 45 69" stroke="#9effe4" strokeWidth="5.5" strokeLinecap="round"/>
    </g>
    <g stroke="currentColor" fill="var(--surface)" strokeWidth="1.5"><circle cx="22" cy="109" r="3"/><circle cx="309" cy="106" r="3"/><circle cx="64" cy="45" r="2.5"/></g>
  </svg>
}

export function Welcome({ open, recent, update }: {
  open: (path?: string) => void; recent: Recent[]; update: (items: Recent[]) => void
}) {
  return <main className="welcome">
    <div className="landing">
      <div className="drop-box">
        <Stack />
        <h1>{native ? '拖入文件，开始分析' : 'Zword 桌面工作台'}</h1>
        {native ? <>
          <p>将二进制文件或应用包拖到窗口任意位置</p>
          <button className="primary open-file" onClick={() => open()}><FolderOpen />打开文件 <kbd>⌘ O</kbd></button>
          <div className="formats">Mach-O<span/> ELF<span/> PE<span/> .app</div>
        </> : <>
          <p>浏览器预览无法访问本地分析引擎。<br/>请在桌面应用中打开文件。</p>
          <div className="browser-label"><Monitor/>浏览器预览</div>
        </>}
      </div>
      <section className="recent" aria-label="最近打开">
        <div className="recent-head"><h2><Clock3/>最近打开</h2>{recent.length > 0 && <button onClick={() => update([])}>清空记录</button>}</div>
        {recent.length === 0 ? <div className="welcome-empty"><FileBox strokeWidth={1.25}/><strong>还没有分析记录</strong><p>打开的文件会保留在这里，<br/>方便下次回到工作台。</p></div> :
          <div className="recent-list">{recent.map(item => <div className="recent-row" key={item.path}>
            <button disabled={!native} onClick={() => open(item.path)} title={item.path} className="recent-file"><File/>
              <span><b>{item.name}</b><small>{item.arch} · {bytes(item.size)} · {new Date(item.at).toLocaleDateString('zh-CN', { month: 'short', day: 'numeric' })}</small></span><ChevronRight />
            </button>
            <IconButton label={`移除 ${item.name} 的记录`} onClick={() => update(recent.filter(r => r.path !== item.path))}><X /></IconButton>
          </div>)}</div>}
      </section>
    </div>
  </main>
}

export function JobModal({ job, run, cancel }: { job: Job; run: (file: Input, slice?: string) => void; cancel: () => void }) {
  const { file, type } = job
  const [slice, select] = useState(file?.slices[0]?.id)
  const title = { choose: '选择目标架构', preparing: '正在建立索引', opening: '打开文件', exporting: '导出分析工程' }[type]
  return <Dialog title={title} close={cancel}>
    {file && <div className="file-summary"><File /><div><strong>{file.name}</strong><small title={file.path}>{file.path}</small></div></div>}
    {file && type === 'choose' ? <form onSubmit={e => { e.preventDefault(); run(file, slice) }}>
      <div className="slices">{file.slices.map(part => <label key={part.id} className={part.id === slice ? 'selected' : ''}>
        <input type="radio" value={part.id} name="slice" checked={part.id === slice} onChange={() => select(part.id)} />
        <Cpu/><b>{part.name}</b><span>{part.size != null ? bytes(part.size) : ''}</span>{part.id === slice && <Check/>}
      </label>)}</div>
      <footer><button className="secondary" type="button" onClick={cancel}>取消</button><button className="primary" data-autofocus>开始分析<ArrowRight /></button></footer>
    </form> : <>
      <JobProgress id={file?.id} label={type === 'preparing' ? '正在解析映像、函数与类型元数据…' : type === 'exporting' ? '请选择保存位置，生成本地工程…' : '正在读取文件信息…'}/>
      <footer><button className="secondary" onClick={cancel}>取消</button></footer>
    </>}
  </Dialog>
}
