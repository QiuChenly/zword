import { invoke, isTauri } from '@tauri-apps/api/core'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { useEffect, useRef, useState } from 'react'
import type { Content, Input, Overview, Page, Request } from './contract'

import { dismissTask, taskLabel, track } from './Activity'
export const native = isTauri()
export const openInput = (path: string | null) => track('打开文件', () => invoke<Input>('open_input', { path }))
export const analyze = <T extends Content | Page | Overview | string>(request: Request) => {
  const run = () => invoke<T>('analyze', { request })
  if (request.operation === 'cancel') {
    dismissTask(request)
    return run()
  }
  return track(taskLabel(request), run, request)
}
export const message = (error: unknown) => error instanceof Error ? error.message : String(error)
export const cancelled = (error: unknown) => /^cancel(l)?ed$/i.test(message(error).trim())

export function useFileDrop(open: (path: string) => void, report: (reason: string) => void) {
  const [drag, setDrag] = useState(false)
  const current = useRef({ open, report })
  current.current = { open, report }
  useEffect(() => {
    let disposed = false
    const prevent = (e: DragEvent) => {
      e.preventDefault()
      if (e.type === 'drop' && !native) current.current.report('请在 Zword 桌面应用内拖放文件。')
    }
    const reset = () => setDrag(false)
    window.addEventListener('dragover', prevent)
    window.addEventListener('drop', prevent)
    window.addEventListener('blur', reset)
    const off = native ? getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (disposed) return
      if (payload.type === 'enter' || payload.type === 'over') setDrag(true)
      else reset()
      if (payload.type !== 'drop') return
      if (payload.paths.length !== 1 || !payload.paths[0]) current.current.report('一次请拖入一个文件或应用包。')
      else current.current.open(payload.paths[0])
    }).catch(() => {
      if (!disposed) current.current.report('无法接收拖放，请使用打开文件按钮。')
    }) : null
    return () => {
      disposed = true
      void off?.then(stop => stop?.())
      window.removeEventListener('dragover', prevent)
      window.removeEventListener('drop', prevent)
      window.removeEventListener('blur', reset)
    }
  }, [])
  return drag
}

// A result belongs only to the exact request that started it. The identity
// check also prevents a stale pane flashing between render and effect cleanup.
export type Result<T> = { data?: T; error?: string; busy: boolean; retry: () => void }
export function useResult<T extends Content | Page>(request: Request | null, delay = 0): Result<T> {
  const [attempt, setAttempt] = useState(0)
  const key = request ? JSON.stringify(request) : ''
  const [state, setState] = useState<{ key: string; data?: T; error?: string; attempt: number }>()
  useEffect(() => {
    if (!key) return
    let active = true
    const timer = setTimeout(() => {
      analyze<T>(JSON.parse(key)).then(data => {
        if (active) setState({ key, data, attempt })
      }, error => {
        if (active) setState({ key, error: message(error), attempt })
      })
    }, delay)
    return () => { active = false; clearTimeout(timer) }
  }, [key, attempt, delay])
  const valid = state?.key === key && state.attempt === attempt
  return { data: valid ? state.data : undefined, error: valid ? state.error : undefined,
    busy: Boolean(key && !valid), retry: () => setAttempt(a => a + 1) }
}
