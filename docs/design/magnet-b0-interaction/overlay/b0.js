/* B0 -- the amendment's markup, built in the page over the LIVE Space Magnet.
 *
 * Presentation only. Nothing here calls an API, changes a record or presses a
 * live control: every control is drawn in the state the screenshot is of, and
 * the report maps each one to the operation it would trigger. The data comes
 * from `model`, which the renderer reduced from what TEST itself served.
 */
window.B0 = (function () {
  const esc = (s) => String(s == null ? '' : s)
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

  /* --- icons: one stroke set, currentColor, no emoji ------------------- */
  const svg = (inner, w, cls) => `<svg class="${cls || 'b0-i'}" viewBox="0 0 24 24" fill="none" stroke="currentColor"
      stroke-width="${w || 1.7}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${inner}</svg>`;
  const I = {
    add: svg('<path d="M12 5v14M5 12h14"/>'),
    configure: svg('<path d="M4 7h7M15 7h5M4 17h3M11 17h9"/><circle cx="13" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>'),
    collect: svg('<path d="M12 3v10M8 9l4 4 4-4"/><path d="M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3"/>'),
    refresh: svg('<path d="M20.5 12a8.5 8.5 0 1 1-2.6-6.1"/><path d="M20.5 4v5h-5"/>'),
    summarize: svg('<path d="M12 3.5l1.7 4.6 4.6 1.7-4.6 1.7L12 16.1l-1.7-4.6L5.7 9.8l4.6-1.7z"/><path d="M18.5 15.5l.7 1.8 1.8.7-1.8.7-.7 1.8-.7-1.8-1.8-.7 1.8-.7z"/>'),
    ask: svg('<path d="M21 11.5a7.5 7.5 0 0 1-7.5 7.5H9l-4.5 3V11.5A7.5 7.5 0 0 1 12 4h1.5A7.5 7.5 0 0 1 21 11.5z"/><path d="M10.4 9.6a2.1 2.1 0 0 1 3.9 1c0 1.4-2 1.6-2 3"/><path d="M12.3 15.6h.01" stroke-width="2.2"/>'),
    chev: svg('<path d="M9 5l7 7-7 7"/>', 2, 'b0-chev'),
    date: svg('<rect x="3.5" y="5" width="17" height="15" rx="2.5"/><path d="M3.5 10h17M8 3.5v3M16 3.5v3"/>'),
    search: svg('<circle cx="11" cy="11" r="6.5"/><path d="M16 16l4.5 4.5"/>'),
    feed: svg('<path d="M5 18.5h.01" stroke-width="2.6"/><path d="M5 12.5a6 6 0 0 1 6 6"/><path d="M5 6.5a12 12 0 0 1 12 12"/>'),
    globe: svg('<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17M12 3.5c2.5 2.5 2.5 14.5 0 17M12 3.5c-2.5 2.5-2.5 14.5 0 17"/>'),
    chat: svg('<path d="M21 11.5a7.5 7.5 0 0 1-7.5 7.5H9l-4.5 3V11.5A7.5 7.5 0 0 1 12 4h1.5A7.5 7.5 0 0 1 21 11.5z"/>'),
    file: svg('<path d="M14 3.5H7a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8.5z"/><path d="M14 3.5v5h5"/>'),
    warn: svg('<path d="M12 4.5l8.5 15h-17z"/><path d="M12 10v4M12 16.8h.01" stroke-width="2.1"/>'),
    trash: svg('<path d="M4.5 7h15M9.5 7V5h5v2M6.5 7l.8 12a2 2 0 0 0 2 1.9h5.4a2 2 0 0 0 2-1.9l.8-12"/>'),
    open: svg('<path d="M14 4.5h5.5V10M19.5 4.5L11 13"/><path d="M18 14v4.5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-10a2 2 0 0 1 2-2h4.5"/>'),
  };
  const kindIcon = { 'web-search': I.search, 'rss-atom': I.feed, web: I.globe, conversation: I.chat, filesystem: I.file };

  /* --- 1. the action rail ---------------------------------------------- */
  // One set for the whole Magnet, above the tab row, in the same order on every
  // tab: declare/configure a source, collect, then understand.
  function rail(m, s) {
    const act = (id, icon, name, tip, extra) => {
      const cls = ['b0-act'];
      if (s.busy === id) cls.push('b0-busy');
      if (s.focusAct === id) cls.push('b0-focus');
      if (s.openAct === id) cls.push('b0-on');
      const exp = (id === 'add' || id === 'ask') ? ` aria-expanded="${s.openAct === id}"` : '';
      return `<button type="button" class="${cls.join(' ')}" data-b0="${id}" aria-label="${esc(name)}"
        title="${esc(tip)}"${exp}${s.busy === id ? ' aria-busy="true"' : ''}>${icon}${
        s.tip === id ? `<span class="b0-tip" role="tooltip">${esc(tip)}</span>` : ''}${extra || ''}</button>`;
    };
    let chip = '';
    if (s.chip === 'collect') {
      chip = `<span class="b0-chip b0-chip-collect" role="status"><i class="b0-chip-dot"></i>
        <b>Collecting</b> RSS / Atom feeds &middot; 6 of 14<span class="b0-chip-bar"><i style="width:43%"></i></span></span>`;
    } else if (s.chip === 'summarize') {
      chip = `<span class="b0-chip b0-chip-summar" role="status"><i class="b0-chip-dot"></i>
        <b>Summarizing</b> 89 collected items &middot; nothing is being collected<span class="b0-chip-bar"><i style="width:28%"></i></span></span>`;
    } else if (s.chip === 'error') {
      chip = `<span class="b0-chip b0-chip-error" role="status"><i class="b0-chip-dot"></i>
        <b>UGreen could not be collected</b> &middot; nothing was changed</span>`;
    } else {
      chip = `<span class="b0-chip"><i class="b0-chip-dot"></i>Collected ${esc(m.lastCollected)} &middot; summary ${esc(m.summaryAge)}</span>`;
    }
    return `<div class="b0-rail" role="toolbar" aria-label="Magnet actions">
      <span class="b0-rail-group" role="group" aria-label="Sources">
        ${act('add', I.add, 'Add a source', 'Add a source — conversation, held files, web page, RSS / Atom feed, web search',
          s.openAct === 'add' ? '' : '')}
        ${act('configure', I.configure, 'Configure a source', 'Configure a source — what it collects, and how much')}
      </span><span class="b0-rail-rule"></span>
      <span class="b0-rail-group" role="group" aria-label="Collect">
        ${act('collect', I.collect, 'Collect now', 'Collect now — fetch what every source has published since the last sweep')}
        ${act('refresh', I.refresh, 'Refresh the collection', 'Refresh the collection — re-read what is already held, without fetching')}
      </span><span class="b0-rail-rule"></span>
      <span class="b0-rail-group" role="group" aria-label="Understand">
        ${act('summarize', I.summarize, 'Regenerate the summary', 'Regenerate the summary — re-read what is held; collects nothing')}
        ${act('ask', I.ask, 'Ask a question', 'Ask a question, or ask the last one again — answered here, in place')}
      </span>
      <span class="b0-rail-gap"></span>${chip}</div>`;
  }

  /* --- 2. the in-place ask row ----------------------------------------- */
  // It sits at the TOP of the reading area, on Summary and on Perspectives, so
  // asking never means scrolling to the bottom of the page or changing tab.
  function ask(m, s) {
    if (s.ask !== 'open') {
      return `<div class="b0-ask"><button type="button" class="b0-ask-rest${s.ask === 'focus-rest' ? ' b0-focus' : ''}"
        aria-label="Ask a question about this Magnet, or ask the last question again">${I.ask}
        <span>Ask about this Magnet &mdash; or ask <q>${esc(m.lastQuestionShort)}</q> again</span></button></div>`;
    }
    return `<div class="b0-ask"><form class="b0-ask-open" aria-label="Ask about this Magnet">
      <div class="b0-ask-prev">Last asked ${esc(m.lastAskedWhen)} <q>${esc(m.lastQuestionShort)}</q>
        <span class="b0-grow"></span><button type="button" class="mgd-link mgd-small" data-b0="reask">Ask it again</button></div>
      <div class="b0-ask-text">${esc(s.draft || '')}<span class="b0-caret"></span></div>
      <div class="b0-ask-foot"><span class="mgd-hint">Answered here, under this line &mdash; the page does not move and the tab does not change.</span>
        <button type="button" class="mgd-button" data-b0="send">Ask</button></div></form></div>`;
  }

  /* --- 3. the Sources accordion ---------------------------------------- */
  function filters(s) {
    const f = (label, value, set) => `<span class="b0-filter"><span class="b0-filter-label">${esc(label)}</span>
      <span class="b0-filter-value${set ? ' b0-set' : ''}">${I.date}${esc(value)}</span></span>`;
    return `<div class="b0-filters" role="group" aria-label="Filter sources by date">
      ${f('Source added', s.filterAdded || 'Any time', !!s.filterAdded)}
      ${f('Last collected', s.filterCollected || 'Any time', !!s.filterCollected)}
      <span class="b0-filter-note">Both dates are the <b>source's</b> own: when it was declared on this Magnet, and when it last
        fetched. A collected item's own published date is filtered in Collection, not here.</span></div>`;
  }

  function items(src, s) {
    if (!src.items.length) return '';
    const shown = src.items.slice(0, s.itemsShown || 4);
    const rest = src.results - shown.length;
    return `<div class="b0-items">${shown.map((it) => `<span class="b0-item">
      <span class="b0-item-name">${esc(it.headline)}</span><span class="b0-item-at">${esc(it.at)}</span></span>`).join('')}
      ${rest > 0 ? `<div class="b0-more"><button type="button" class="mgd-link mgd-small">${rest} more in this source &rarr;</button></div>` : ''}</div>`;
  }

  function editor(src) {
    return `<div class="b0-editor" role="group" aria-label="Configure ${esc(src.name)}">
      <h4>${esc(src.typeLabel)} &middot; what this source collects</h4>
      <div class="b0-field"><span class="b0-field-label">Feed address</span>
        <span class="b0-input b0-focused">${esc(src.url || src.name)}</span></div>
      <div class="b0-field"><span class="b0-field-label">How much of it this Magnet keeps</span>
        <span class="b0-input">Everything published since 27 Nov 2026 &middot; whole entries</span></div>
      <div class="b0-field"><span class="b0-field-label">Declared</span>
        <span class="b0-input b0-ro">${esc(src.added)} &middot; shared with no other Magnet</span></div>
      <div class="b0-editor-foot"><button type="button" class="mgd-button" data-b0="save">Save</button>
        <button type="button" class="mgd-button mgd-secondary" data-b0="cancel">Cancel</button>
        <span class="b0-editor-note">Saving changes what is collected next time. It collects nothing now.</span></div></div>`;
  }

  function source(src, s) {
    const open = s.openSource === src.id;
    const editing = s.editSource === src.id;
    let state = '';
    if (src.status === 'unavailable') {
      state = `<span class="b0-src-state b0-bad">${I.warn} Unavailable &mdash; nothing has been collected from it yet</span>`;
    } else if (s.busySource === src.id) {
      state = `<span class="b0-src-state b0-run">${I.collect} Collecting&hellip; 6 of 14 entries read</span>`;
    }
    const act = (id, icon, name) => `<button type="button" class="b0-act" data-b0="${id}:${src.id}"
      aria-label="${esc(name)} — ${esc(src.name)}" title="${esc(name)}">${icon}</button>`;
    return `<section class="b0-src">
      <div class="b0-src-head">
        <button type="button" class="b0-src-open" aria-expanded="${open}">${I.chev}
          <span><span class="b0-src-name">${esc(src.name)}</span>
            <span class="b0-src-dates">Added <b>${esc(src.added)}</b> &middot; last collected
              ${src.collected ? `<b>${esc(src.collected)}</b>` : '<span class="b0-unknown">never</span>'}
              &middot; ${esc(src.resultLabel)}</span>${state}</span></button>
        <span class="b0-src-acts">${act('configure', I.configure, 'Configure')}${act('collect', I.collect, 'Collect now')}${act('remove', I.trash, 'Remove from this Magnet')}</span>
      </div>
      ${editing ? editor(src) : ''}
      ${open && !editing ? items(src, s) : ''}</section>`;
  }

  function group(g, s) {
    const open = (s.openTypes || []).indexOf(g.id) >= 0;
    return `<section class="b0-type">
      <button type="button" class="b0-type-head" aria-expanded="${open}">${I.chev}
        <span class="b0-type-name">${esc(g.label)}</span>
        <span class="b0-type-count">${esc(g.count)}</span></button>
      ${open ? `<div class="b0-type-body">${g.sources.map((x) => source(x, s)).join('')}</div>` : ''}</section>`;
  }

  function panel(m, s) {
    // the filters actually filter: a set filter hides what it excludes and says
    // how much it hid, so the accordion is never silently partial.
    let groups = m.groups, hidden = 0;
    if (s.filterCollected === 'Never collected') {
      groups = m.groups.map((g) => Object.assign({}, g, { sources: g.sources.filter((x) => !x.collected) }))
        .filter((g) => g.sources.length);
      hidden = m.groups.reduce((n, g) => n + g.sources.length, 0)
        - groups.reduce((n, g) => n + g.sources.length, 0);
    }
    const kinds = s.openAct === 'add' || s.addOpen
      ? `<div class="b0-kinds" role="group" aria-label="What kind of source">
          ${m.kinds.map((k) => `<button type="button" class="b0-kind">${kindIcon[k.id] || I.globe}${esc(k.label)}</button>`).join('')}</div>`
      : '';
    return `<div class="b0-panel">
      <div class="b0-panel-head"><h3>Sources</h3><span class="b0-grow"></span>
        <button type="button" class="b0-addnew" aria-expanded="${!!(s.openAct === 'add' || s.addOpen)}">${I.add}Add new</button></div>
      ${kinds}${filters(s)}
      ${hidden ? `<p class="b0-hidden">${hidden} source${hidden === 1 ? '' : 's'} hidden by the
        <b>Last collected</b> filter. <button type="button" class="mgd-link mgd-small">Clear it</button></p>` : ''}
      <div class="b0-acc">${groups.map((g) => group(g, s)).join('')}</div></div>`;
  }

  return { rail, ask, panel, banner: (t) => `<div class="b0-banner">${esc(t)}</div>` };
}());
