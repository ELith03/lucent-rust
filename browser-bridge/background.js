const BRIDGE_URL = 'http://127.0.0.1:47621/state';

let activeTabId = null;
let activeWindowId = null;
let prevTabId = null;
let lastAutoPip = null;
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
    if (data && typeof data.autoPip === 'boolean' && activeTabId !== null && data.autoPip !== lastAutoPip) {
      lastAutoPip = data.autoPip;
      chrome.tabs.sendMessage(
        activeTabId,
        { type: 'LUCENT_CMD', cmd: { cmd: 'set_auto_pip', value: data.autoPip } },
        () => { void chrome.runtime.lastError; }
      );
    }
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
        } else if (cmd.cmd === 'activate_tab_only') {
          if (activeTabId !== null) {
            try {
              if (activeWindowId !== null) {
                const cur = await chrome.tabs.query({ active: true, windowId: activeWindowId });
                if (cur && cur[0] && cur[0].id !== activeTabId) {
                  prevTabId = cur[0].id;
                }
              }
            } catch (_) {}
            try {
              await chrome.tabs.update(activeTabId, { active: true });
            } catch (_) {}
            chrome.tabs.sendMessage(activeTabId, { type: 'LUCENT_CMD', cmd: { cmd: 'focus_page' } }, () => {
              void chrome.runtime.lastError;
            });
          }
        } else if (cmd.cmd === 'restore_prev_tab') {
          if (prevTabId !== null && prevTabId !== activeTabId) {
            const backId = prevTabId;
            prevTabId = null;
            try {
              await chrome.tabs.update(backId, { active: true });
            } catch (_) {}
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
    lastAutoPip = null;
  }
  if (tabId === prevTabId) {
    prevTabId = null;
  }
});
