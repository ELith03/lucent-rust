(() => {
  window.addEventListener('message', (ev) => {
    if (ev.source !== window || !ev.data || ev.data.__lucentMedia !== 'STATE') return;
    try {
      chrome.runtime.sendMessage({ type: 'MEDIA_STATE', payload: ev.data.payload }, () => {
        void chrome.runtime.lastError;
      });
    } catch (_) {}
  });

  chrome.runtime.onMessage.addListener((msg) => {
    if (msg && msg.type === 'LUCENT_CMD' && msg.cmd) {
      window.postMessage({ __lucentMedia: 'CMD', cmd: msg.cmd }, '*');
    }
  });
})();
