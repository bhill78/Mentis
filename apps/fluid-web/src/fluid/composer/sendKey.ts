/* Which key in the Fluid composer sends, and how. The Quiet composer's rule
   (quiet/composer/Composer.tsx): sending is one explicit click or Ctrl/⌘ Enter,
   never a plain Enter. A plain Enter inserts a newline, so text entered as
   keystrokes is not sent at its first line break. Alt+Enter keeps its own
   explicit meaning: send as record only. IME composition is left to the
   caller (`isComposing` returns before this is asked). */
export type SendKey = 'send' | 'record-only' | null

export function sendKey(e: { key: string; ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; shiftKey?: boolean }): SendKey {
  if (e.key !== 'Enter') return null
  if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) return 'record-only'
  if (e.ctrlKey || e.metaKey) return 'send'
  return null
}
