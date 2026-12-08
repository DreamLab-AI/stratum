// Starts the page. `stratum_web.js` is written by wasm-bindgen and finds
// `stratum_web_bg.wasm` beside itself. If it cannot start, say so in words:
// `textContent` only, never markup.
import init from './stratum_web.js';

init().catch((error) => {
  const status = document.getElementById('status');
  if (status) {
    const reason = error && error.message ? error.message : String(error);
    status.textContent = `This page could not start: ${reason}`;
  }
});
