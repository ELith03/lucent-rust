const BRIDGE_URL = 'http://127.0.0.1:47621/state';

let activeTabId = null;
let activeWindowId = null;
let inFlight = false;

async function syncWithLucent(tabId, windowId, payload) {
  if (inFlight) return;
  inFlight = true;
  try {
    const resp = await fetch(BRIDGE_URL, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    if (!resp.ok) return;
    const data = await resp.json();
    if (data && Array.isArray(data.commands)) {
      for (const cmd of data.commands) {
        if (!cmd || !cmd.cmd) continue;
        if (cmd.cmd === 'focus_tab') {
          if (activeTabId !== null) {
            try {
              await chrome.tabs.update(activeTabId, { active: true });
            } catch (_) {}
          }
          if (activeWindowId !== null) {
            try {
              await chrome.windows.update(activeWindowId, { focused: true });
            } catch (_) {}
          }
          if (activeTabId !== null) {
            chrome.tabs.sendMessage(activeTabId, { type: 'LUCENT_CMD', cmd: { cmd: 'focus_page' } }, () => {
              void chrome.runtime.lastError;
            });
          }
        } else if (activeTabId !== null) {
          chrome.tabs.sendMessage(activeTabId, { type: 'LUCENT_CMD', cmd }, () => {
            void chrome.runtime.lastError;
          });
        }
      }
    }
  } catch (_) {
    // Lucent Rust isn't running or bridge disabled — stay silent
  } finally {
    inFlight = false;
  }
}

chrome.runtime.onMessage.addListener((msg, sender) => {
  if (!msg || msg.type !== 'MEDIA_STATE' || !sender.tab) return;
  const tabId = sender.tab.id;
  const winId = sender.tab.windowId;
  if (msg.payload && (msg.payload.playing || activeTabId === null || activeTabId === tabId)) {
    activeTabId = tabId;
    activeWindowId = winId;
    syncWithLucent(tabId, winId, msg.payload);
  }
});

chrome.tabs.onRemoved.addListener((tabId) => {
  if (tabId === activeTabId) {
    activeTabId = null;
    activeWindowId = null;
  }
});
