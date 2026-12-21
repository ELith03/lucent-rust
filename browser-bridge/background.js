const BRIDGE_URL = 'http://127.0.0.1:47621/state';

let activeTabId = null;
let activeWindowId = null;
let inFlight = false;

function togglePipInPage() {
  if (document.pictureInPictureElement) {
    document.exitPictureInPicture().catch(() => {});
    return true;
  }
  const videos = Array.from(document.querySelectorAll('video')).filter(
    (v) => v.readyState >= 1 || v.currentSrc || v.src
  );
  if (videos.length === 0) return false;
  const target =
    videos.find((v) => !v.paused && !v.ended) ||
    videos.sort((a, b) => b.clientWidth * b.clientHeight - a.clientWidth * a.clientHeight)[0];
  if (!target) return false;
  try {
    target.disablePictureInPicture = false;
    target.removeAttribute('disablepictureinpicture');
  } catch (_) {}
  target.requestPictureInPicture().catch(() => {});
  return true;
}

function executePipOnTab(tabId) {
  if (tabId === null || tabId === undefined) return;
  try {
    chrome.scripting.executeScript(
      {
        target: { tabId },
        func: togglePipInPage,
      },
      () => {
        void chrome.runtime.lastError;
      }
    );
  } catch (_) {}
}

// Global shortcut (Ctrl+Shift+9) carries a REAL Chrome trusted user gesture even when minimized!
// Do NOT await anything before executeScript when activeTabId is already known so gesture stays valid.
chrome.commands.onCommand.addListener((command) => {
  if (command !== 'toggle-pip') return;
  if (activeTabId !== null) {
    executePipOnTab(activeTabId);
    return;
  }
  chrome.tabs.query({ audible: true }, (audibleTabs) => {
    if (audibleTabs && audibleTabs.length > 0 && audibleTabs[0].id !== undefined) {
      activeTabId = audibleTabs[0].id;
      activeWindowId = audibleTabs[0].windowId;
      executePipOnTab(activeTabId);
      return;
    }
    chrome.tabs.query({ active: true, lastFocusedWindow: true }, (tabs) => {
      if (tabs && tabs.length > 0 && tabs[0].id !== undefined) {
        executePipOnTab(tabs[0].id);
      }
    });
  });
});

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
          if (activeWindowId !== null) {
            try {
              await chrome.windows.update(activeWindowId, { focused: true });
            } catch (_) {}
          }
          if (activeTabId !== null) {
            try {
              await chrome.tabs.update(activeTabId, { active: true });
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
  if (!msg) return;
  if (msg.type === 'POPUP_TOGGLE_PIP') {
    if (activeTabId !== null) {
      executePipOnTab(activeTabId);
    } else {
      chrome.tabs.query({ audible: true }, (tabs) => {
        if (tabs && tabs.length > 0 && tabs[0].id !== undefined) {
          executePipOnTab(tabs[0].id);
        }
      });
    }
    return;
  }
  if (msg.type !== 'MEDIA_STATE' || !sender.tab) return;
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
