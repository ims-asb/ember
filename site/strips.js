// Sample week for the hero card and the drip under the header.
// Each session: [start hour, length in hours, tool]
(() => {
  const COLOR = { cc: 'var(--orange)', cu: 'var(--red)', cx: 'var(--yellow)', git: 'var(--blue)' };
  const week = [
    ['Mon', [[16.0, 1.2, 'cc'], [20.5, 0.9, 'cu']]],
    ['Tue', [[15.5, 1.6, 'cc'], [19.0, 1.0, 'cu'], [22.0, 0.8, 'cx']]],
    ['Wed', [[17.0, 0.7, 'cc'], [21.0, 0.5, 'git']]],
    ['Thu', [[9.0, 0.6, 'cc'], [15.0, 1.9, 'cc'], [20.0, 1.5, 'cu']]],
    ['Fri', [[16.5, 0.6, 'git']]],
    ['Sat', [[10.0, 1.4, 'cc'], [13.0, 0.7, 'cx'], [19.5, 1.4, 'cu']]],
    ['Sun', [[11.0, 1.7, 'cc'], [15.0, 0.7, 'cx'], [20.0, 1.0, 'cu'], [22.5, 0.2, 'git']]],
  ];
  const row = (d, ss) =>
    `<div class="strip"><span>${d}</span><div class="track">${ss
      .map(([a, l, t]) => `<i style="left:${(a / 24) * 100}%;width:${(l / 24) * 100}%;background:${COLOR[t]}"></i>`)
      .join('')}</div></div>`;
  const fp = document.getElementById('fp');
  if (fp) fp.innerHTML = week.map(([d, ss]) => row(d, ss)).join('');

  // Drip: solid bar that breaks up into session-like dashes going down.
  const dr = document.getElementById('drip');
  if (dr) {
    let seed = 11;
    const rnd = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
    let h = '<div><i style="left:0;width:100%;border-radius:0"></i></div>';
    for (let r = 1; r < 6; r++) {
      const cov = 0.9 - r * 0.16;
      let x = 0, line = '';
      while (x < 100) {
        const len = 1 + rnd() * 9;
        const on = rnd() < cov;
        if (on) line += `<i style="left:${x}%;width:${Math.min(len, 100 - x)}%"></i>`;
        x += len + (on ? 0.35 : 0);
      }
      h += `<div>${line}</div>`;
    }
    dr.innerHTML = h;
  }
})();
