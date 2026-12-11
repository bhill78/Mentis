/* A RUN'S EXECUTION MODE AND ITS PERMISSION-QUESTION HISTORY (read-only).
 *
 * The Execution Mode the run has, and, where the record holds any, the
 * permission questions answered on it, listed as history
 * (`GET /api/runs/<run>/execution`, runs/execution.ts). Nothing here changes
 * what a run may do. */

import { useEffect, useState } from 'react'
import { ago, read } from '../../api'
import { BY_WORDS, executionLine, executionPath, type ExecutionRead } from './execution'

export default function RunExecutionPanel({ run, ended }: { run: string; ended?: boolean }) {
  const [got, setGot] = useState<ExecutionRead | null>(null)
  const path = executionPath(run)
  useEffect(() => {
    let live = true
    void read<ExecutionRead>(path).then((r) => { if (live) setGot(r) }).catch(() => {})
    return () => { live = false }
  }, [path, ended])
  const x = got?.execution ?? null
  const history = got?.history ?? []
  if (!x && history.length === 0) return null
  return (
    <div className="fr-exec" aria-label="the execution mode and permission history of this run">
      {x && (
        <div className="fr-exec-line" aria-label="the execution mode of this run">
          <span title={x.acknowledged ? `Unrestricted Host accepted ${ago(x.acknowledged.at)}` : undefined}>{executionLine(x)}</span>
        </div>
      )}
      {history.length > 0 && (
        <details>
          <summary>Permission history ({history.length})</summary>
          <ul>
            {history.map((o, i) => (
              <li key={o.id ?? i} className={'fr-op fr-op-' + o.answer}>
                <details>
                  <summary>
                    <span className="fr-op-what">{o.operation?.summary ?? o.operation?.tool ?? 'an operation'}</span>
                    <span className="fr-op-by">{[o.answer, BY_WORDS[o.by] ?? o.by, o.operation?.within === false ? 'outside the task' : null, ago(o.at)].filter(Boolean).join(' · ')}</span>
                  </summary>
                  {o.operation?.command && <pre>{o.operation.command}</pre>}
                </details>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  )
}
