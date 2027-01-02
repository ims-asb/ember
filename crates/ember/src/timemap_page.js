// Draws the boxes from the list below them, which has everything without this
// script, for a keyboard and a screen reader too.
(() => {
  const map = document.getElementById("map");
  const files = [...document.querySelectorAll(".file")].map((el) => ({
    el, secs: Number(el.dataset.secs), name: el.querySelector(".name").textContent,
    time: el.querySelector(".time").textContent, left: el.querySelector(".left").textContent,
  })).filter((f) => f.secs > 0);

  // Boxes as square as they come, biggest first.
  function lay(items, x, y, w, h, put) {
    if (!items.length) return;
    const scale = (w * h) / items.reduce((s, f) => s + f.secs, 0);
    const side = Math.min(w, h);
    const thick = (row) => row.reduce((s, f) => s + f.secs * scale, 0) / side;
    const worst = (row) => {
      const t = thick(row);
      return Math.max(...row.map((f) => { const l = (f.secs * scale) / t; return Math.max(l / t, t / l); }));
    };
    let n = 1;
    while (n < items.length && worst(items.slice(0, n + 1)) <= worst(items.slice(0, n))) n++;
    const row = items.slice(0, n);
    const t = thick(row);
    let at = 0;
    for (const f of row) {
      const l = (f.secs * scale) / t;
      if (w >= h) put(f, x, y + at, t, l); else put(f, x + at, y, l, t);
      at += l;
    }
    if (w >= h) lay(items.slice(n), x + t, y, w - t, h, put); else lay(items.slice(n), x, y + t, w, h - t, put);
  }
  function draw() {
    map.textContent = "";
    lay(files, 0, 0, map.clientWidth, map.clientHeight, (f, x, y, w, h) => {
      const a = document.createElement("a");
      a.href = `#${f.el.id}`;
      a.tabIndex = -1;
      a.title = `${f.name}, ${f.time}, ${f.left}`;
      a.style.cssText = `left:${x}px;top:${y}px;width:${w}px;height:${h}px;--kept:${f.el.dataset.kept}%`;
      if (w < 76 || h < 52) a.style.padding = 0;
      else {
        const b = document.createElement("b");
        b.textContent = f.name.split("/").pop();
        a.append(b, f.time);
      }
      map.append(a);
    });
  }
  function show() {
    const el = location.hash && document.getElementById(location.hash.slice(1));
    if (el && el.matches(".file")) {
      el.open = true;
      el.scrollIntoView({ block: "start" });
      el.querySelector("summary").focus({ preventScroll: true });
    }
  }
  if (files.length) {
    map.hidden = false;
    draw();
    addEventListener("resize", draw);
  }
  // Picking the same box twice doesn't change the address.
  map.addEventListener("click", () => setTimeout(show));
  addEventListener("hashchange", show);
  show();
})();
