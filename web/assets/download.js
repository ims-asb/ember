// The download page: guess the visitor's computer, open its tab and point at
// its file. The page works without this; every file is listed either way.
// Nothing is saved or sent, apart from the tab choice site.js already keeps.
(async () => {
  const main = document.querySelector('main[data-release]');
  const note = document.getElementById('dl-detect');
  if (!main || !note) return;
  let rel = { tag: '', have: [] };
  try { rel = JSON.parse(main.dataset.release); } catch {}

  const ua = navigator.userAgent || '';
  const plat = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || '';
  let os = null;
  if (/Android|iPhone|iPad|iPod/.test(ua) || /^(ios|android)$/i.test(plat) || (/mac/i.test(plat) && navigator.maxTouchPoints > 1)) os = 'phone';
  else if (/win/i.test(plat)) os = 'win';
  else if (/mac/i.test(plat)) os = 'mac';
  else if (/Linux|X11|CrOS/.test(plat + ua)) os = 'linux';

  let arch = null;
  try {
    const hi = await navigator.userAgentData?.getHighEntropyValues(['architecture', 'bitness']);
    if (hi && hi.architecture) arch = hi.architecture === 'arm' ? 'arm64' : hi.architecture === 'x86' && hi.bitness !== '32' ? 'x86_64' : null;
  } catch {}
  if (!arch && os === 'linux') arch = /aarch64|arm64/i.test(ua) ? 'arm64' : /x86_64|amd64/i.test(ua) ? 'x86_64' : null;

  // The big button: the desktop app for this computer. A Mac browser doesn't
  // always say which chip it has, so that one gets the Apple file and a link to
  // the other. No file for this computer leaves the plain button.
  let get = os === 'mac' && arch === 'x86_64' ? 'mac-x86_64' : os;
  if (arch === 'arm64' && (os === 'win' || os === 'linux')) get = null;
  const button = get && document.getElementById(`dl-get-${get}`);
  if (button) {
    button.hidden = false;
    document.getElementById('dl-get-any').hidden = true;
    const intel = button.querySelector('.dl-intel');
    if (intel && arch === 'arm64') intel.hidden = true;
  }

  const NAMES = { mac: 'a Mac', win: 'Windows', linux: 'Linux' };
  if (os === 'phone') {
    note.textContent = 'Ember runs on Mac, Windows and Linux computers. Open this page on the computer you build on.';
    document.getElementById('dl-get-any').hidden = true;
    return;
  }
  if (!os) return;

  let saved = null;
  try { saved = localStorage.getItem('ember-os'); } catch {}
  // site.js has already opened this computer's tab, or the one picked before.

  const pane = document.getElementById(`dl-${os}-p`);
  const row = arch && pane ? pane.querySelector(`.dl-files li[data-arch="${arch}"]`) : null;
  const which = os === 'mac' && !arch ? ' Not sure which Mac you have? Apple menu, then About This Mac, says whether it has an Apple chip or Intel.' : '';
  let msg = `It looks like you're on ${NAMES[os]}.`;
  if (saved && saved !== os) msg += ` Showing ${NAMES[saved] || 'your'} tab, which you picked before.`;
  if (row) {
    row.classList.add('dl-best');
    const tag = document.createElement('span');
    tag.className = 'dl-badge';
    tag.textContent = 'Your computer';
    row.prepend(tag);
    if (row.classList.contains('dl-missing')) msg += ` There's no file for it in ${rel.tag}, so build it from source (below), or check back after the next release.`;
  } else {
    msg += which;
  }
  note.textContent = msg;
  // The button says it all, unless there's something about another tab to add.
  note.hidden = !!button && !(saved && saved !== os);
})();
