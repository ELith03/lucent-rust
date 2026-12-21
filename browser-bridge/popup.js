(async () => {
  const dot = document.getElementById('dot');
  const status = document.getElementById('status');
  try {
    const resp = await fetch('http://127.0.0.1:47621/ping', { method: 'GET' });
    if (resp.ok) {
      const data = await resp.json().catch(() => ({}));
      dot.classList.add('ok');
      status.textContent = data.tabConnected
        ? 'Connected · Media tab active'
        : 'Connected · Play or refresh (F5) video tab';
      return;
    }
  } catch (_) {}
  status.textContent = 'Lucent Rust not running';
})();
