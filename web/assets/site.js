// The Ember website, every page: theme switch, search, copy buttons, OS tabs,
// table labels and the "On this page" highlight. Pages without one of these
// simply skip it.
{
  const root = document.documentElement.dataset.root || '';
  const $ = (s, el = document) => el.querySelector(s);
  const $$ = (s, el = document) => [...el.querySelectorAll(s)];
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));


  // On a phone the row of a section's pages scrolls sideways: show the current one.
  const subNow = $('.site-sub a[aria-current]');
  if (subNow) { const row = subNow.parentElement; row.scrollLeft = subNow.offsetLeft - (row.clientWidth - subNow.offsetWidth) / 2; }

  // Light and dark. With no choice saved the page follows the system; the
  // small assets/theme.js in <head> applies a saved choice before the page draws.
  const themeBtn = $('.site-theme');
  const isDark = () => (document.documentElement.dataset.theme || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')) === 'dark';
  const syncTheme = () => { if (themeBtn) themeBtn.setAttribute('aria-pressed', String(isDark())); };
  if (themeBtn) {
    syncTheme();
    themeBtn.addEventListener('click', () => {
      const next = isDark() ? 'light' : 'dark';
      document.documentElement.dataset.theme = next;
      try { localStorage.setItem('ember-theme', next); } catch {}
      syncTheme();
      document.dispatchEvent(new CustomEvent('ember-theme', { detail: next }));
    });
    matchMedia('(prefers-color-scheme: dark)').addEventListener?.('change', syncTheme);
  }

  // Copy buttons on command rows.
  for (const row of $$('.cmd')) {
    const btn = row.querySelector('button');
    if (!btn || !row.querySelector('pre')) continue;
    const text = row.querySelector('pre').innerText.trim();
    btn.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(text);
        btn.textContent = 'Copied';
      } catch {
        // Clipboard refused (some viewers block it): select the text instead.
        const r = document.createRange();
        r.selectNodeContents(row.querySelector('pre'));
        const s = getSelection(); s.removeAllRanges(); s.addRange(r);
        btn.textContent = 'Selected';
      }
      setTimeout(() => (btn.textContent = 'Copy'), 1600);
    });
  }

  // Mac / Windows / Linux tabs. Remembers the choice where storage works.
  const plat = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || '';
  const guess = /win/i.test(plat) ? 'win' : /mac|iphone|ipad|ios/i.test(plat) ? 'mac' : 'linux';
  let saved = null;
  try { saved = localStorage.getItem('ember-os'); } catch {}
  for (const group of $$('[data-os-group]')) {
    const tabs = $$('[role=tab]', group);
    const show = (os, focus) => {
      for (const t of tabs) {
        const on = t.dataset.os === os;
        t.setAttribute('aria-selected', on);
        t.tabIndex = on ? 0 : -1;
        $('#' + t.getAttribute('aria-controls')).hidden = !on;
        if (on && focus) t.focus();
      }
    };
    tabs.forEach((t, i) => {
      t.addEventListener('click', () => { show(t.dataset.os); try { localStorage.setItem('ember-os', t.dataset.os); } catch {} });
      t.addEventListener('keydown', (e) => {
        const d = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
        if (d) {
          e.preventDefault();
          const os = tabs[(i + d + tabs.length) % tabs.length].dataset.os;
          show(os, true);
          try { localStorage.setItem('ember-os', os); } catch {}
        }
      });
    });
    show(saved || guess);
  }

  // Phone tables: label each cell with its column name.
  for (const t of $$('table.stack')) {
    const heads = [...t.rows[0].cells].map((c) => c.textContent);
    for (const r of [...t.rows].slice(1)) [...r.cells].forEach((c, i) => (c.dataset.l = heads[i] || ''));
  }

  // "On this page" highlight.
  const links = $$('.toc a');
  if (links.length && 'IntersectionObserver' in window) {
    const map = new Map(links.map((a) => [a.getAttribute('href').slice(1), a]));
    const io = new IntersectionObserver((ents) => {
      for (const en of ents) if (en.isIntersecting) { links.forEach((a) => a.classList.remove('on')); map.get(en.target.id)?.classList.add('on'); }
    }, { rootMargin: '-20% 0px -70% 0px' });
    for (const id of map.keys()) { const h = document.getElementById(id); if (h) io.observe(h); }
  }

  // Search across every page. The index is built from the pages themselves.
  const box = $('#site-q'), list = $('#site-hits');
  // The index is about 100 KB, so it loads only once someone uses the box.
  let sel = -1, shown = [], prepared = null, loading = false;
  const norm = (s) => s.toLowerCase().normalize('NFKD').replace(/[\u0300-\u036f]/g, '');
  function loadIndex() {
    if (prepared || loading || !box) return;
    loading = true;
    const sc = document.createElement('script');
    sc.src = root + 'assets/search-index.js';
    sc.onload = () => {
      prepared = (window.EMBER_INDEX || []).map((d) => ({ ...d, T: norm(d.title), H: norm(d.head || ''), X: norm(d.text) }));
      if (box.value.trim()) render();
    };
    sc.onerror = () => { loading = false; if (box.value.trim()) render(); };
    document.head.append(sc);
  }
  // Little words like "my" or "how" are skipped, unless they are all you typed.
  const STOP = new Set('a an and are as at be can do does for from how i in is it me my of on or so that the this to what when where which who why with you your'.split(' '));
  function search(q) {
    let words = norm(q).split(/[^a-z0-9_.\-]+/).filter(Boolean);
    if (words.some((w) => !STOP.has(w))) words = words.filter((w) => !STOP.has(w));
    if (!words.length) return [];
    const out = [];
    for (const d of prepared || []) {
      let score = 0, ok = true;
      for (const w of words) {
        const inT = d.T.includes(w), inH = d.H.includes(w), inX = d.X.includes(w);
        if (!inT && !inH && !inX) { ok = false; break; }
        score += (inH ? 6 : 0) + (inT ? 4 : 0) + (inX ? 1 : 0) + (new RegExp('\\b' + w.replace(/[.\-]/g, '\\$&')).test(d.H + ' ' + d.X) ? 2 : 0);
      }
      if (ok) out.push({ d, score });
    }
    return out.sort((a, b) => b.score - a.score).slice(0, 12).map((x) => x.d);
  }
  function snippet(text, q) {
    const words = norm(q).split(/[^a-z0-9_.\-]+/).filter(Boolean);
    const n = norm(text);
    let at = words.length ? n.indexOf(words[0]) : 0;
    if (at < 0) at = 0;
    const start = Math.max(0, at - 50);
    let s = (start ? '…' : '') + text.slice(start, start + 150) + (start + 150 < text.length ? '…' : '');
    s = esc(s);
    for (const w of words) if (w.length > 1) s = s.replace(new RegExp('(' + w.replace(/[.\-]/g, '\\$&') + ')', 'gi'), '<mark>$1</mark>');
    return s;
  }
  function render() {
    const q = box.value.trim();
    shown = q ? search(q) : [];
    sel = shown.length ? 0 : -1;
    if (!q) { list.classList.remove('open'); box.setAttribute('aria-expanded', 'false'); return; }
    list.innerHTML = !prepared
      ? `<p>${loading ? 'Loading the search…' : 'Search could not load. Check your connection and try again.'}</p>`
      : shown.length
      ? shown.map((d, i) => `<a role="option" id="site-hit${i}" href="${esc(root + d.url)}" aria-selected="${i === sel}"><b>${esc(d.head ? d.head : d.title)}</b><span>${esc(d.head ? d.title + ' · ' : '')}${snippet(d.text, q)}</span></a>`).join('')
      : `<p>Nothing found for “${esc(q)}”. Try one word, like <b>install</b> or <b>receipt</b>.</p>`;
    list.classList.add('open');
    box.setAttribute('aria-expanded', 'true');
    box.setAttribute('aria-activedescendant', sel >= 0 ? 'site-hit0' : '');
  }
  function move(d) {
    if (!shown.length) return;
    sel = (sel + d + shown.length) % shown.length;
    $$('a', list).forEach((a, i) => a.setAttribute('aria-selected', i === sel));
    box.setAttribute('aria-activedescendant', 'site-hit' + sel);
    $('#site-hit' + sel)?.scrollIntoView({ block: 'nearest' });
  }
  if (box) {
    box.addEventListener('input', () => { loadIndex(); render(); });
    box.addEventListener('focus', () => { loadIndex(); if (box.value.trim()) render(); });
    box.addEventListener('pointerenter', loadIndex, { once: true });
    box.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowDown') { e.preventDefault(); move(1); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
      else if (e.key === 'Enter' && sel >= 0) { e.preventDefault(); location.href = $('#site-hit' + sel).href; }
      else if (e.key === 'Escape') { box.value = ''; render(); }
    });
    document.addEventListener('keydown', (e) => {
      if (e.key === '/' && !/INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName)) { e.preventDefault(); box.focus(); }
    });
    document.addEventListener('click', (e) => { if (!e.target.closest('.site-find')) { list.classList.remove('open'); box.setAttribute('aria-expanded', 'false'); } });
    // Arriving from search with ?q= is not possible in every viewer, so the hash is used for headings only.
  }
}
