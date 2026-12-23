// One day at a time, and the counted / not counted filter. Without this
// script the page simply lists every day.
(() => {
  const main = document.querySelector("main");
  const days = [...document.querySelectorAll("section")];
  const tabs = [...document.querySelectorAll("nav a")];
  const bar = document.getElementById("show");
  main.classList.add("js");
  bar.hidden = false;
  function show() {
    const id = location.hash.slice(1).split("r")[0];
    const at = days.findIndex((d) => d.id === id);
    const n = at < 0 ? days.length - 1 : at;
    days.forEach((d, i) => { d.hidden = i !== n; });
    tabs.forEach((t, i) => (i === n ? t.setAttribute("aria-current", "true") : t.removeAttribute("aria-current")));
    const nav = tabs[n].parentElement;
    nav.scrollLeft = tabs[n].offsetLeft - nav.offsetLeft - nav.clientWidth + tabs[n].offsetWidth;
    const row = location.hash.includes("r") && document.getElementById(location.hash.slice(1));
    if (row) {
      if (!row.offsetParent) only("all");
      row.scrollIntoView({ block: "center" });
    }
  }
  function only(which) {
    main.dataset.only = which;
    for (const b of bar.children) b.setAttribute("aria-pressed", String(b.dataset.show === which));
  }
  bar.onclick = (e) => { if (e.target.dataset.show) only(e.target.dataset.show); };
  // Switching days must not jump down the page.
  tabs.forEach((t) => t.addEventListener("click", (e) => {
    e.preventDefault();
    history.replaceState(null, "", t.getAttribute("href"));
    show();
  }));
  addEventListener("hashchange", show);
  show();
})();
