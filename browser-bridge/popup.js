(async () => {
  const dot = document.getElementById('dot');
  const status = document.getElementById('status');
  try {
    const resp = await fetch('http://127.0.0.1:47621/state', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: '{}',
    });
    if (resp.ok) {
      dot.classList.add('ok');
      status.textContent = 'Connected to Lucent Rust';
      return;
    }
  } catch (_) {}
  status.textContent = 'Lucent Rust not running';
})();
