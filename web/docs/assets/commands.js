// Filter the command reference as you type. Without this script the box stays
// hidden and every command is shown.
{
  const box = document.getElementById('find-cmd');
  if (box) {
    const input = box.querySelector('input'), none = document.getElementById('no-cmd');
    const docs = [...document.querySelectorAll('.cmd-doc')];
    const heads = [...document.querySelectorAll('article h2[id^="g-"]')];
    box.hidden = false;
    input.addEventListener('input', () => {
      const q = input.value.trim().toLowerCase();
      let shown = 0;
      for (const d of docs) {
        // The name, usage lines and flags, not the prose, so "sync" finds sync.
        const hay = [...d.querySelectorAll('h3, pre, td:first-child')].map((n) => n.textContent).join(' ').toLowerCase();
        d.hidden = !!q && !hay.includes(q);
        if (!d.hidden) shown++;
      }
      for (const h of heads) {
        let n = h.nextElementSibling, any = false;
        while (n && n.tagName !== 'H2') { if (n.classList.contains('cmd-doc') && !n.hidden) any = true; n = n.nextElementSibling; }
        h.hidden = !any;
      }
      none.textContent = q && !shown ? `No command matches "${input.value.trim()}".` : '';
    });
  }
}
