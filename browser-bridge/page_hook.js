(() => {
  if (window.__lucentMediaHooked) return;
  window.__lucentMediaHooked = true;

  let forcedRate = null;
  let autoPipEnabled = false;
  let lastPostTs = 0;

  function pickPrimaryMedia() {
    const videos = Array.from(document.querySelectorAll('video')).filter(
      (v) => v.readyState >= 1 || v.currentSrc || v.src
    );
    if (videos.length > 0) {
      const playing = videos.find((v) => !v.paused && !v.ended);
      if (playing) return { el: playing, isVideo: true };
      videos.sort((a, b) => b.clientWidth * b.clientHeight - a.clientWidth * a.clientHeight);
      return { el: videos[0], isVideo: true };
    }
    const audios = Array.from(document.querySelectorAll('audio')).filter(
      (a) => a.readyState >= 1 || a.currentSrc || a.src
    );
    if (audios.length > 0) {
      const playing = audios.find((a) => !a.paused && !a.ended);
      return { el: playing || audios[0], isVideo: false };
    }
    return null;
  }

  function ytPlayer() {
    const mp = document.getElementById('movie_player');
    return mp && typeof mp.getAvailableQualityLevels === 'function' ? mp : null;
  }

  function detectCcState(videoEl) {
    const ytBtn = document.querySelector('.ytp-subtitles-button');
    let ccAvailable = false;
    let ccOn = false;
    let ccText = '';

    if (ytBtn) {
      const style = window.getComputedStyle(ytBtn);
      ccAvailable = style.display !== 'none' && !ytBtn.disabled;
      ccOn = ytBtn.getAttribute('aria-pressed') === 'true';
      if (ccOn) {
        const segs = Array.from(document.querySelectorAll('.ytp-caption-segment'));
        ccText = segs.map((s) => (s.textContent || '').trim()).filter(Boolean).join(' ').trim();
      }
    } else if (videoEl && videoEl.textTracks && videoEl.textTracks.length > 0) {
      ccAvailable = true;
      for (let i = 0; i < videoEl.textTracks.length; i++) {
        const tr = videoEl.textTracks[i];
        if (tr.mode === 'showing') {
          ccOn = true;
          if (tr.activeCues && tr.activeCues.length > 0) {
            const texts = [];
            for (let j = 0; j < tr.activeCues.length; j++) {
              if (tr.activeCues[j].text) {
                texts.push(tr.activeCues[j].text.replace(/<[^>]+>/g, '').trim());
              }
            }
            ccText = texts.join(' ').trim();
          }
          break;
        }
      }
    }
    return { ccAvailable, ccOn, ccText: ccText.slice(0, 140) };
  }

  function applyForcedRate() {
    if (forcedRate === null) return;
    document.querySelectorAll('video, audio').forEach((m) => {
      if (Math.abs(m.playbackRate - forcedRate) > 0.01) {
        try {
          m.playbackRate = forcedRate;
        } catch (_) {}
      }
    });
  }

  function syncAutoPipHandler() {
    if (!('mediaSession' in navigator)) return;
    try {
      if (autoPipEnabled) {
        navigator.mediaSession.setActionHandler('enterpictureinpicture', async () => {
          const picked = pickPrimaryMedia();
          if (picked && picked.isVideo && !picked.el.paused && !document.pictureInPictureElement) {
            try {
              await picked.el.requestPictureInPicture();
            } catch (_) {}
          }
        });
      } else {
        navigator.mediaSession.setActionHandler('enterpictureinpicture', null);
      }
    } catch (_) {}
  }

  function emitState(force) {
    const now = Date.now();
    if (!force && now - lastPostTs < 350) return;
    const picked = pickPrimaryMedia();
    if (!picked) return;
    lastPostTs = now;

    if (forcedRate !== null) {
      applyForcedRate();
    }

    const el = picked.el;
    const mp = ytPlayer();
    let quality = '';
    let qualityLabel = '';
    let qualities = [];
    let qualityLabels = [];
    if (mp) {
      try {
        quality = mp.getPlaybackQuality ? String(mp.getPlaybackQuality() || '') : '';
        if (typeof mp.getPlaybackQualityLabel === 'function') {
          qualityLabel = String(mp.getPlaybackQualityLabel() || '').trim();
        }
        if (typeof mp.getAvailableQualityData === 'function') {
          const qdata = mp.getAvailableQualityData();
          if (Array.isArray(qdata) && qdata.length > 0) {
            const seen = new Set();
            for (const item of qdata) {
              if (!item || typeof item.quality !== 'string' || !item.quality) continue;
              if (item.isPlayable === false) continue;
              if (seen.has(item.quality)) continue;
              seen.add(item.quality);
              qualities.push(item.quality);
              const lbl = typeof item.qualityLabel === 'string' && item.qualityLabel.trim()
                ? item.qualityLabel.trim()
                : item.quality;
              qualityLabels.push(lbl);
              if (qualities.length >= 8) break;
            }
          }
        }
        if (qualities.length === 0) {
          const lvls = mp.getAvailableQualityLevels ? mp.getAvailableQualityLevels() : [];
          if (Array.isArray(lvls)) {
            qualities = lvls.filter((q) => typeof q === 'string' && q.length > 0).slice(0, 8);
          }
        }
      } catch (_) {}
    }

    const cc = detectCcState(picked.isVideo ? el : null);
    window.postMessage(
      {
        __lucentMedia: 'STATE',
        payload: {
          isVideo: picked.isVideo,
          playing: !el.paused && !el.ended,
          title: (document.title || '').slice(0, 160),
          playbackRate: Number((el.playbackRate || 1.0).toFixed(2)),
          ccAvailable: cc.ccAvailable,
          ccOn: cc.ccOn,
          ccText: cc.ccText,
          quality,
          qualityLabel,
          qualities,
          qualityLabels,
          pipActive: Boolean(document.pictureInPictureElement),
        },
      },
      '*'
    );
  }

  async function handleCommand(cmd) {
    if (!cmd || !cmd.cmd) return;
    const picked = pickPrimaryMedia();
    switch (cmd.cmd) {
      case 'set_rate': {
        const rate = Math.max(0.25, Math.min(5.0, Number(cmd.value) || 1.0));
        forcedRate = Math.abs(rate - 1.0) < 0.01 ? null : rate;
        document.querySelectorAll('video, audio').forEach((m) => {
          try {
            m.playbackRate = rate;
          } catch (_) {}
        });
        emitState(true);
        break;
      }
      case 'set_quality': {
        const q = String(cmd.value || 'auto');
        const mp = ytPlayer();
        if (mp) {
          try {
            if (typeof mp.setPlaybackQualityRange === 'function') {
              mp.setPlaybackQualityRange(q, q);
            }
            if (typeof mp.setPlaybackQuality === 'function') {
              mp.setPlaybackQuality(q);
            }
          } catch (_) {}
        }
        setTimeout(() => emitState(true), 250);
        break;
      }
      case 'toggle_cc': {
        const ytBtn = document.querySelector('.ytp-subtitles-button');
        if (ytBtn) {
          ytBtn.click();
        } else if (picked && picked.isVideo && picked.el.textTracks) {
          let anyShowing = false;
          for (let i = 0; i < picked.el.textTracks.length; i++) {
            if (picked.el.textTracks[i].mode === 'showing') {
              anyShowing = true;
              picked.el.textTracks[i].mode = 'hidden';
            }
          }
          if (!anyShowing && picked.el.textTracks.length > 0) {
            picked.el.textTracks[0].mode = 'showing';
          }
        }
        setTimeout(() => emitState(true), 150);
        break;
      }
      case 'toggle_pip': {
        if (document.pictureInPictureElement) {
          try {
            await document.exitPictureInPicture();
          } catch (_) {}
        } else if (picked && picked.isVideo) {
          try {
            await picked.el.requestPictureInPicture();
          } catch (_) {
            const btn = document.querySelector('.ytp-pip-button');
            if (btn) btn.click();
          }
        }
        setTimeout(() => emitState(true), 200);
        break;
      }
      case 'enter_pip': {
        if (!document.pictureInPictureElement && picked && picked.isVideo && !picked.el.paused) {
          try {
            await picked.el.requestPictureInPicture();
          } catch (_) {}
        }
        setTimeout(() => emitState(true), 200);
        break;
      }
      case 'focus_page': {
        try {
          window.focus();
          if (picked && picked.el && typeof picked.el.focus === 'function') {
            picked.el.focus({ preventScroll: true });
          }
        } catch (_) {}
        break;
      }
      case 'exit_pip': {
        if (document.pictureInPictureElement) {
          try {
            await document.exitPictureInPicture();
          } catch (_) {}
        }
        setTimeout(() => emitState(true), 180);
        break;
      }
      case 'set_auto_pip': {
        autoPipEnabled = Boolean(cmd.value);
        syncAutoPipHandler();
        break;
      }
    }
  }

  window.addEventListener('message', (ev) => {
    if (ev.source !== window || !ev.data || ev.data.__lucentMedia !== 'CMD') return;
    handleCommand(ev.data.cmd);
  });

  // Synchronous trusted keydown handler (F20, injected by Lucent Rust) -> carries genuine Blink
  // user activation with ZERO Chrome/Windows/website shortcut conflicts!
  window.addEventListener(
    'keydown',
    (ev) => {
      if (!ev.isTrusted) return;
      if (ev.key === 'F20' || ev.code === 'F20' || ev.keyCode === 131) {
        ev.preventDefault();
        ev.stopPropagation();
        if (document.pictureInPictureElement) {
          document.exitPictureInPicture().catch(() => {});
          setTimeout(() => emitState(true), 160);
          return;
        }
        const picked = pickPrimaryMedia();
        if (picked && picked.isVideo) {
          try {
            picked.el.disablePictureInPicture = false;
            picked.el.removeAttribute('disablepictureinpicture');
          } catch (_) {}
          picked.el.requestPictureInPicture().then(() => emitState(true)).catch(() => {});
        }
      }
    },
    true
  );

  // Enforce custom speed seamlessly across YouTube ads, seeks, and SPA navigations
  document.addEventListener(
    'ratechange',
    (ev) => {
      if (forcedRate !== null && ev.target && (ev.target.tagName === 'VIDEO' || ev.target.tagName === 'AUDIO')) {
        if (Math.abs(ev.target.playbackRate - forcedRate) > 0.01) {
          try {
            ev.target.playbackRate = forcedRate;
          } catch (_) {}
        }
      }
      emitState(false);
    },
    true
  );
  document.addEventListener('play', () => {
    applyForcedRate();
    syncAutoPipHandler();
    emitState(true);
  }, true);
  document.addEventListener('pause', () => emitState(true), true);
  document.addEventListener('loadedmetadata', () => applyForcedRate(), true);
  document.addEventListener('enterpictureinpicture', () => emitState(true), true);
  document.addEventListener('leavepictureinpicture', () => emitState(true), true);

  // Gentle 700ms heartbeat only when a media element exists on this page
  setInterval(() => {
    if (pickPrimaryMedia()) {
      applyForcedRate();
      if (autoPipEnabled) {
        syncAutoPipHandler();
      }
      emitState(false);
    }
  }, 700);
})();
