/* EXECUTION MODE AND HISTORICAL OPERATIONS ANSWERED ON A RUN (read-only).
 *
 * Mentis no longer approves individual runtime commands or mutates Permission
 * Mode mid-run. This panel displays the run's Execution Mode and, for
 * historical runs that recorded answered operations, lists them read-only. */

import { useEffect, useState } from 'react'
import { ago, read } from '../../api'
import type { RunConsent } from '../../composer/execution'
import { BY_WORDS, executionLine, type ConsentRead } from './consent'

export default function Consent({ run, consent, ended }: { run: string; consent: RunConsent | null | undefined; ended?: boolean }) {
  const [got, setGot] = useState<ConsentRead | null>(null)
  const path = `/api/runs/${encodeURIComponent(run)}/consent`
  const said = consent !== undefined
  useEffect(() => {
    if (!said) return
    let live = true
    void read<ConsentRead>(path).then((r) => { if (live) setGot(r) }).catch(() => {})
    return () => { live = false }
  }, [path, said, ended])
  if (!said) return null
  const x = got?.execution ?? null
  const ops = got?.operations ?? []
  if (!x && ops.length === 0) return null
  return (
    <div className="fr-consent" aria-label="the execution mode and recorded operations of this run">
      {x && (
        <div className="fr-consent-line" aria-label="the execution mode of this run">
          <span title={x.acknowledged ? `Unrestricted Host accepted ${ago(x.acknowledged.at)}` : undefined}>{executionLine(x)}</span>
        </div>
      )}
      {ops.length > 0 && (
        <details>
          <summary>Operations answered ({ops.length})</summary>
          <ul>
            {ops.map((o, i) => (
              <li key={i} className={'fr-op fr-op-' + o.answer}>
                <details>
                  <summary>
                    <span className="fr-op-what">{o.operation.summary ?? o.operation.tool ?? 'an operation'}</span>
                    <span className="fr-op-by">{[o.answer, BY_WORDS[o.by] ?? o.by, o.operation.within === false ? 'outside the task' : null, ago(o.at)].filter(Boolean).join(' · ')}</span>
                  </summary>
                  {o.operation.command && <pre>{o.operation.command}</pre>}
                </details>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  )
}
