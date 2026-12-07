"""The browser half of the A0 harness: real surfaces, real screenshots.

The four surfaces the plan names -- docked, floating, narrow, full-width --
are not one enumeration in the code. What they actually are:

* **narrow** is a viewport class, not a surface: `fluid/frame/narrow.ts`
  (`wide > 1024`, `medium 761-1024`, `compact <= 760`), and `@container conv`
  in quiet2.css means a narrow *column* fires the same queries.
* **full-width** is Quiet 2's maximised viewer, where `viewer.css` sets
  `max-width: none` on a rendered block.
* **floating** is a Fluid float (`section.wk-float`), reachable only above
  1024px because `Shell.tsx` mounts `<Floats/>` behind `!narrow`.
* **docked** is a Fluid workspace zone (`.wk-zone`), reached with the block
  action `keep`. The renderer's own `mode="pin"` dock (`.rb-dock`,
  `PinDock`) is NOT this: it is unmounted dead code, so a browser user cannot
  reach it at all.

Each surface is attempted, and what could not be reached is recorded as not
reached rather than quietly dropped.
"""

from __future__ import annotations

import json
import pathlib

WIDE = {"width": 1600, "height": 1000}
NARROW = {"width": 390, "height": 844}

#: Read back for every <img> that hosts an SVG artifact, and for every <svg>
#: a built-in type drew. This is supporting evidence for the screenshots, not
#: a substitute: a nonzero box is explicitly not enough.
MEASURE = r"""
() => {
  const out = {images: [], svgs: [], frames: []};
  const box = (el) => { const r = el.getBoundingClientRect();
    return {x: Math.round(r.x), y: Math.round(r.y),
            w: Math.round(r.width), h: Math.round(r.height)}; };

  for (const img of document.querySelectorAll('img')) {
    const src = img.currentSrc || img.src || '';
    if (!src.includes('/api/artifacts/')) continue;
    const r = box(img);
    out.images.push({
      src: src.split('/').pop(), alt: img.alt || '',
      natural: {w: img.naturalWidth, h: img.naturalHeight},
      rendered: r, complete: img.complete,
      // a broken image is complete with a zero natural size
      broken: img.complete && img.naturalWidth === 0,
      naturalRatio: img.naturalHeight ? +(img.naturalWidth / img.naturalHeight).toFixed(4) : null,
      renderedRatio: r.h ? +(r.w / r.h).toFixed(4) : null,
      maxHeightCss: getComputedStyle(img).maxHeight,
      objectFit: getComputedStyle(img).objectFit,
      // why a drawing with no intrinsic pixel size comes out at zero
      css: (() => { const c = getComputedStyle(img);
        return {width: c.width, height: c.height, display: c.display,
                maxWidth: c.maxWidth, aspectRatio: c.aspectRatio}; })(),
      chain: (() => { const out = []; let el = img.parentElement, n = 0;
        while (el && n++ < 4) {
          const r = el.getBoundingClientRect(), c = getComputedStyle(el);
          out.push({cls: el.className.toString().slice(0, 40),
                    w: Math.round(r.width), h: Math.round(r.height),
                    display: c.display});
          el = el.parentElement; }
        return out; })(),
    });
  }

  for (const card of document.querySelectorAll('.rb-card')) {
    const title = (card.getAttribute('aria-label') || '').slice(0, 60);
    for (const svg of card.querySelectorAll('svg')) {
      if (svg.closest('.rb-tools-btn, button')) continue;
      let bb = null;
      try { const b = svg.getBBox();
            bb = {x: Math.round(b.x), y: Math.round(b.y),
                  w: Math.round(b.width), h: Math.round(b.height)}; } catch (e) {}
      const r = box(svg);
      if (r.w < 20 && r.h < 20) continue;          // chrome icons
      // the nearest ancestor that actually clips
      let clipper = null, el = svg.parentElement;
      while (el && el !== document.body) {
        const cs = getComputedStyle(el);
        if (cs.overflow !== 'visible' || cs.overflowX !== 'visible') {
          clipper = {cls: el.className.toString().slice(0, 60),
                     overflow: cs.overflow + '/' + cs.overflowX,
                     box: box(el),
                     scrollW: el.scrollWidth, clientW: el.clientWidth,
                     scrollH: el.scrollHeight, clientH: el.clientHeight};
          break;
        }
        el = el.parentElement;
      }
      // every text label, to see collapse and overlap in the geometry
      const texts = [...svg.querySelectorAll('text')].slice(0, 60).map((t) => {
        const tr = t.getBoundingClientRect();
        return {s: (t.textContent || '').trim().slice(0, 40),
                x: Math.round(tr.x), y: Math.round(tr.y),
                w: Math.round(tr.width), h: Math.round(tr.height)};
      });
      let overlaps = 0;
      for (let i = 0; i < texts.length; i++)
        for (let j = i + 1; j < texts.length; j++) {
          const a = texts[i], b = texts[j];
          if (a.w && b.w && a.x < b.x + b.w && b.x < a.x + a.w &&
              a.y < b.y + b.h && b.y < a.y + a.h) overlaps++;
        }
      out.svgs.push({
        card: title,
        widthAttr: svg.getAttribute('width'), heightAttr: svg.getAttribute('height'),
        viewBox: svg.getAttribute('viewBox'),
        preserveAspectRatio: svg.getAttribute('preserveAspectRatio'),
        rendered: r, bbox: bb, clipper, overlaps,
        // how much of the drawing's width the marks actually occupy
        inkFraction: (bb && r.w && svg.viewBox && svg.viewBox.baseVal && svg.viewBox.baseVal.width)
          ? +(bb.w / svg.viewBox.baseVal.width).toFixed(4) : null,
        texts: texts.slice(0, 24),
      });
    }
  }

  for (const f of document.querySelectorAll('iframe')) {
    const r = box(f);
    out.frames.push({title: f.title || '', sandbox: f.getAttribute('sandbox'),
                     referrerPolicy: f.getAttribute('referrerpolicy'),
                     hasSrcdoc: f.hasAttribute('srcdoc'), rendered: r});
  }
  out.docScrollW = document.documentElement.scrollWidth;
  out.docClientW = document.documentElement.clientWidth;
  return out;
}
"""


def _wire(page, obs):
    page.on("pageerror", lambda e: obs["page_errors"].append(str(e)))
    page.on("console", lambda m: obs["page_errors"].append(f"console:{m.type}:{m.text}")
            if m.type == "error" else None)
    page.on("request", lambda r: obs["requests_attempted"].append(r.url)
            if "/beacon/" in r.url else None)


def _shoot(page, shots, name, locator=None):
    path = shots / f"{name}.png"
    try:
        if locator is not None:
            locator.screenshot(path=str(path))
        else:
            page.screenshot(path=str(path), full_page=True)
        return path.name
    except Exception as e:  # a surface that would not render is evidence too
        return f"FAILED: {e}"


def drive(base, cid, posts, shots: pathlib.Path, obs: dict, headed=False):
    from playwright.sync_api import sync_playwright

    shots = pathlib.Path(shots)
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=not headed)

        # ---------------- 1 and 2: the conversation, wide then narrow -------
        for label, vp in (("full-width-column", WIDE), ("narrow", NARROW)):
            page = browser.new_page(viewport=vp, device_scale_factor=2)
            _wire(page, obs)
            rec = {"viewport": vp, "url": f"{base}/?c={cid}", "shots": {}}
            page.goto(rec["url"], wait_until="domcontentloaded")
            try:
                page.locator(".rb-card, img").first.wait_for(timeout=30000)
            except Exception as e:
                rec["wait_error"] = str(e)
            page.wait_for_timeout(3500)
            rec["shots"]["page"] = _shoot(page, shots, f"{label}-page")
            # one shot per posted example, by its own post anchor
            for key in posts:
                try:
                    node = page.locator(f"[data-post='{posts[key]}'], #qc-post-{posts[key]}").first
                    if node.count() == 0:
                        node = page.get_by_text(key.replace("_", " "), exact=False).first
                    node.scroll_into_view_if_needed(timeout=4000)
                    page.wait_for_timeout(350)
                    rec["shots"][key] = _shoot(page, shots, f"{label}-{key}", node)
                except Exception as e:
                    rec["shots"][key] = f"FAILED: {e}"
            rec["measure"] = page.evaluate(MEASURE)

            # Category 3 is opt-in: `HtmlBlock` defaults to the Source tab, so
            # the sandboxed frame does not exist until Preview is chosen. The
            # control is `role="tab"`, not a button, and in Quiet 2 it carries
            # no styling at all (`.pr-html-bar` is written only for `.turn-body`
            # and `.qc-body`), so it reads as the bare word "SourcePreview".
            previews = page.locator('.pr-html-bar button[role="tab"]',
                                    has_text="Preview")
            rec["preview_tabs"] = previews.count()
            rec["html_bar_styling"] = page.evaluate(
                """() => { const b = document.querySelector('.pr-html-bar');
                    if (!b) return 'no .pr-html-bar';
                    const cs = getComputedStyle(b);
                    const btn = b.querySelector('button');
                    const bs = btn ? getComputedStyle(btn) : null;
                    return {bar: {display: cs.display, gap: cs.gap},
                            button: bs ? {border: bs.borderStyle, padding: bs.padding,
                                          background: bs.backgroundColor,
                                          cursor: bs.cursor} : null}; }""")
            for i in range(previews.count()):
                try:
                    previews.nth(i).click(timeout=5000)
                    page.wait_for_timeout(600)
                except Exception as e:
                    rec.setdefault("preview_errors", []).append(str(e))
            page.wait_for_timeout(2500)
            rec["measure_preview"] = page.evaluate(MEASURE)
            for key in ("cat3_control", "cat3_hostile"):
                try:
                    node = page.locator(f"[data-post='{posts[key]}'], #qc-post-{posts[key]}").first
                    node.scroll_into_view_if_needed(timeout=4000)
                    page.wait_for_timeout(400)
                    rec["shots"][key + "_preview"] = _shoot(
                        page, shots, f"{label}-{key}-preview", node)
                except Exception as e:
                    rec["shots"][key + "_preview"] = f"FAILED: {e}"
            # what the sandboxed frames actually drew
            rec["frame_probe"] = []
            for fr in page.frames:
                if fr == page.main_frame:
                    continue
                try:
                    rec["frame_probe"].append(fr.evaluate(r"""
                      () => {
                        const svg = document.querySelector('svg');
                        const r = svg ? svg.getBoundingClientRect() : null;
                        return {
                          executed: document.documentElement.getAttribute('data-executed'),
                          svgCount: document.querySelectorAll('svg').length,
                          svgBox: r ? {w: Math.round(r.width), h: Math.round(r.height)} : null,
                          texts: [...document.querySelectorAll('text')].length,
                        };
                      }"""))
                except Exception as e:
                    rec["frame_probe"].append({"error": str(e)})
            obs["surfaces"][label] = rec
            page.close()

        # ---------------- 3: full-width maximised viewer --------------------
        page = browser.new_page(viewport=WIDE, device_scale_factor=2)
        _wire(page, obs)
        rec = {"viewport": WIDE, "url": f"{base}/?c={cid}&arr=one", "shots": {}}
        page.goto(rec["url"], wait_until="domcontentloaded")
        try:
            page.locator(".rb-card").first.wait_for(timeout=30000)
            page.wait_for_timeout(2500)
            card = page.locator(".rb-card").first
            card.scroll_into_view_if_needed()
            card.hover()
            page.wait_for_timeout(400)
            spot = page.locator(".q2-open-spot, .q2-open-beside").first
            spot.click(timeout=8000)
            page.locator(".q2-max-layer, section.q2v").first.wait_for(timeout=15000)
            page.wait_for_timeout(1500)
            rec["reached"] = True
            rec["shots"]["maximised"] = _shoot(
                page, shots, "maximised-viewer",
                page.locator(".q2-max-layer, section.q2v").first)
            rec["measure"] = page.evaluate(MEASURE)
        except Exception as e:
            rec["reached"] = False
            rec["error"] = str(e)
            rec["shots"]["page"] = _shoot(page, shots, "maximised-attempt")
        obs["surfaces"]["maximised"] = rec
        page.close()

        # ---------------- 4 and 5: Fluid float, then a docked zone ----------
        page = browser.new_page(viewport=WIDE, device_scale_factor=2)
        _wire(page, obs)
        # Open at the diagram post: Fluid lands on the newest post, which is a
        # Category 3 code fence and carries no rendered block to float.
        rec = {"viewport": WIDE,
               "url": f"{base}/fluid?c={cid}&t={posts['cat2_diagram']}", "shots": {}}
        page.goto(rec["url"], wait_until="domcontentloaded")
        try:
            page.locator(".rb-card").first.wait_for(timeout=40000)
            page.wait_for_timeout(3500)
            rec["shots"]["fluid-page"] = _shoot(page, shots, "fluid-page")
            # the card in the reading column, not a rail thumbnail
            card = page.locator(
                ".fx-post .rb-card, .fx-stream .rb-card, article .rb-card, .rb-card").first
            card.scroll_into_view_if_needed()
            try:
                card.hover(timeout=8000)
            except Exception:
                b = card.bounding_box()
                if b:
                    page.mouse.move(b["x"] + b["width"] / 2, b["y"] + 12)
            page.wait_for_timeout(900)
            acts = page.locator("button.ob-act")
            rec["actions_found"] = acts.count()
            rec["action_names"] = [
                acts.nth(i).get_attribute("data-act") for i in range(min(acts.count(), 12))]
            rec["aria_sample"] = [
                acts.nth(i).get_attribute("aria-label") for i in range(min(acts.count(), 6))]
            if acts.count() == 0:
                rec["buttons_on_card"] = page.evaluate(
                    """() => { const c = document.querySelector('.rb-card');
                        if (!c) return 'no rb-card';
                        const p = c.closest('[class]');
                        return [...(p || c).querySelectorAll('button')]
                          .slice(0, 25)
                          .map(b => (b.getAttribute('data-act') || '') + '|' +
                                    (b.getAttribute('aria-label') || b.textContent || '').slice(0, 40)); }""")
            # There is no `data-act="float"` button on the card. Floating is
            # reached through the Keep chooser, whose FLOAT group offers
            # "In a floating surface" (fluid/workspace/keep.tsx).
            page.locator('button.ob-act[data-act="keep"]').first.click(timeout=8000)
            page.wait_for_timeout(1200)
            page.get_by_text("In a floating surface", exact=False).first.click(timeout=8000)
            page.locator("section.wk-float[data-float-id]").first.wait_for(timeout=15000)
            page.wait_for_timeout(1500)
            rec["float_reached"] = True
            rec["shots"]["floating"] = _shoot(
                page, shots, "floating",
                page.locator("section.wk-float[data-float-id]").first)
            rec["measure_float"] = page.evaluate(MEASURE)
            # narrow, with the float already open: it becomes a narrow card
            page.set_viewport_size(NARROW)
            page.wait_for_timeout(2000)
            rec["shots"]["narrow-float"] = _shoot(page, shots, "narrow-float")
            rec["measure_narrow_float"] = page.evaluate(MEASURE)
        except Exception as e:
            rec["float_reached"] = False
            rec["float_error"] = str(e)
            rec["shots"]["fluid-attempt"] = _shoot(page, shots, "floating-attempt")
        obs["surfaces"]["floating"] = rec
        page.close()

        # docked: the keep action, into a workspace zone
        page = browser.new_page(viewport=WIDE, device_scale_factor=2)
        _wire(page, obs)
        rec = {"viewport": WIDE,
               "url": f"{base}/fluid?c={cid}&t={posts['cat2_diagram']}", "shots": {}}
        page.goto(rec["url"], wait_until="domcontentloaded")
        try:
            page.locator(".rb-card").first.wait_for(timeout=40000)
            page.wait_for_timeout(3500)
            card = page.locator(
                ".fx-post .rb-card, .fx-stream .rb-card, article .rb-card, .rb-card").first
            card.scroll_into_view_if_needed()
            try:
                card.hover(timeout=8000)
            except Exception:
                b = card.bounding_box()
                if b:
                    page.mouse.move(b["x"] + b["width"] / 2, b["y"] + 12)
            page.wait_for_timeout(900)
            page.locator('button.ob-act[data-act="keep"]').first.click(timeout=8000)
            page.wait_for_timeout(1200)
            rec["shots"]["keep-sheet"] = _shoot(page, shots, "docked-keep-sheet")
            for words in ("In a new zone", "Here, in", "In a section", "zone"):
                opt = page.get_by_text(words, exact=False).first
                if opt.count():
                    opt.click(timeout=5000)
                    break
            page.locator('[aria-label="workspace"] .wk-zone').first.wait_for(timeout=15000)
            page.wait_for_timeout(1500)
            rec["docked_reached"] = True
            rec["shots"]["docked"] = _shoot(
                page, shots, "docked",
                page.locator('[aria-label="workspace"] .wk-zone').first)
            rec["measure"] = page.evaluate(MEASURE)
        except Exception as e:
            rec["docked_reached"] = False
            rec["docked_error"] = str(e)
            rec["shots"]["docked-attempt"] = _shoot(page, shots, "docked-attempt")
        obs["surfaces"]["docked"] = rec
        page.close()

        browser.close()
    return obs
