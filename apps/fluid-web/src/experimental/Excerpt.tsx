/* A reference's opening words, under it, folded after a few lines (./excerptFold). */
import { useState } from 'react'
import { folded, folds } from './excerptFold'
import './types/data.css'

export function Excerpt({ text }: { text: string | null | undefined }) {
  const [all, setAll] = useState(false)
  const t = (text ?? '').trim()
  if (!t) return null
  const long = folds(t)
  return (
    <div className="rb-excerpt" data-excerpt={long ? (all ? 'open' : 'folded') : 'whole'}>
      <blockquote className="rb-excerpt-text">{long && !all ? folded(t) : t}</blockquote>
      {long && (
        <button type="button" className="rb-excerpt-more" aria-expanded={all}
          onClick={(ev) => { ev.stopPropagation(); setAll(!all) }}>
          {all ? 'Show less' : 'Show all of it'}
        </button>
      )}
    </div>
  )
}
