/* Runs before the first paint so a dark workspace never flashes light while the app downloads.
 * A file rather than an inline script because the desktop CSP allows only same-origin scripts.
 * Mirrors THEME_PREF_KEY and src/lib/theme.ts; main.tsx remains the authority once it loads. */
(function () {
  try {
    var theme = window.localStorage.getItem('opensui.theme');
    if (theme !== 'onsen' && theme !== 'clean') return;
    document.documentElement.setAttribute('data-theme', theme);
    var meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute('content', theme === 'onsen' ? '#111621' : '#fafafa');
  } catch (error) {
    /* Storage can be blocked; the app then applies the default theme. */
  }
})();
