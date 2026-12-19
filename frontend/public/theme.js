// Paints the right theme before first render, so the console never flashes the wrong ground.
//
// A file rather than an inline <script>: the console's Content-Security-Policy is `script-src
// 'self'` with no `unsafe-inline` and no nonce, so an inline block would be blocked in production.
// The stored choice wins; with none, or with "system", the operating system decides.
try {
  var stored = localStorage.getItem('janus.theme');
  var dark =
    stored === 'dark' || (stored !== 'light' && window.matchMedia('(prefers-color-scheme: dark)').matches);
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  document.querySelector('meta[name="theme-color"]').setAttribute('content', dark ? '#0e0f12' : '#f7f8fa');
} catch (e) {
  /* storage blocked: the light default in the markup already applies */
}
