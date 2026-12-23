// Loaded in <head> of every page so a saved light or dark choice applies
// before the page draws. Without a saved choice the page follows the system.
document.documentElement.classList.add('js');
try {
  var t = localStorage.getItem('ember-theme');
  if (t === 'light' || t === 'dark') document.documentElement.dataset.theme = t;
} catch (e) {}
