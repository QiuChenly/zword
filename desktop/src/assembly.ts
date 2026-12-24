import { useMemo } from 'react'
import type { Content } from './contract'

export type Side = 'code' | 'asm'
export type Selection = { side: Side; row: number; artifact: string }
export type Alignment = {
  links: Map<number, number[]>; selected: number[]; choose: (row: number) => void
}

// Keep both directions many-to-many. A comparison and its branch can belong to
// one line, and more than one statement can cite the same instruction.
function linkRows(code: string[][], asm: string[][]) {
  const index = new Map<string, number>()
  asm.forEach(([pc], i) => { if (pc) index.set(pc, i) })
  const forward = new Map<number, number[]>()
  const back = new Map<number, number[]>()
  code.forEach((sites, i) => {
    const rows: number[] = []
    for (const pc of sites) {
      const j = index.get(pc)
      if (j == null) continue
      rows.push(j)
      const lines = back.get(j) ?? []
      lines.push(i)
      back.set(j, lines)
    }
    if (rows.length) forward.set(i, rows)
  })
  return { code: forward, asm: back }
}

export function useAlignment(code: Content | undefined, asm: Content | undefined, source: boolean,
  selection: Selection | null, select: (selection: Selection) => void) {
  const artifact = code?.graph?.artifact
  const aligned = !source || code?.sourceBasis === 'readable_view'
  const links = useMemo(() => {
    if (!aligned || !artifact || artifact !== asm?.graph?.artifact || code?.graph?.entry !== asm.graph.entry || !code?.sites || !asm.sites) return
    return linkRows(code.sites, asm.sites)
  }, [code, asm, aligned, artifact])
  if (!links || !artifact) return
  const current = selection?.artifact === artifact ? selection : null
  const pane = (side: Side): Alignment => {
    const local = current?.side === side
    const selected = !current ? [] : local ? [current.row] : links[current.side].get(current.row) ?? []
    return {
      links: links[side], selected,
      choose: row => select({ side, row, artifact }),
    }
  }
  return { code: pane('code'), asm: pane('asm') }
}
