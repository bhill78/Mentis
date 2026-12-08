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

/** WHERE ONE KEY GOES in a composer with an `@`/`#`/`/` palette, in order:
 *  the open palette, unless the key is a send key -- a palette took Ctrl/⌘
 *  Enter as "pick", rewrote the token at the caret and sent nothing
 *  (instr-integrity F1) -- then nothing while an IME composes, then the send
 *  keys. `palette` is the open palette's handler (true: it took the key), or
 *  null with none open. Both the Fluid composer and the Quiet Mark 1 composer
 *  route their keys here. */
export type KeyRoute = 'palette' | 'composing' | 'send' | 'record-only' | null

export function routeKey(
  e: { key: string; ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; shiftKey?: boolean },
  palette: ((e: never) => boolean) | null,
  composing: boolean,
): KeyRoute {
  const send = sendKey(e)
  if (palette && send === null && (palette as (e: unknown) => boolean)(e)) return 'palette'
  if (composing) return 'composing'
  return send
}
