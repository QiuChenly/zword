import { ChevronRight, TriangleAlert } from 'lucide-react'
import { diagnosticGroups } from './diagnosticGroups'
import './summary-diagnostics.css'

export function SummaryDiagnostics({ warnings }: { warnings: readonly string[] }) {
  if (!warnings?.length) return null
  return <section className="summary-diagnostics" aria-label="分析提示">
    <h3><TriangleAlert aria-hidden="true"/>分析提示<span>{warnings.length} 条诊断</span></h3>
    {diagnosticGroups(warnings).map(({ title, items }) => <details key={title}>
      <summary><ChevronRight aria-hidden="true"/><span>{title}</span><small>{items.length} 条</small></summary>
      <ul>{items.map(({ raw, explanation }, i) => <li key={i}>
        {explanation && <p>{explanation}</p>}
        <code dir="auto">{raw}</code>
      </li>)}</ul>
    </details>)}
  </section>
}
