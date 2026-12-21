(() => {
  if (window.__lucentMediaHooked) return;
  window.__lucentMediaHooked = true;

  let forcedRate = null;
  let autoPipEnabled = false;
  let lastPostTs = 0;
  let customPip = null;

  function pickPrimaryMedia() {
    if (customPip && customPip.video) {
      return { el: customPip.video, isVideo: true };
    }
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

  function isPipActive() {
    return Boolean((customPip && customPip.win && !customPip.win.closed) || document.pictureInPictureElement);
  }

  function getQualityInfo() {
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
              if (qualities.length >= 12) break;
            }
          }
        }
        if (qualities.length === 0) {
          const lvls = mp.getAvailableQualityLevels ? mp.getAvailableQualityLevels() : [];
          if (Array.isArray(lvls)) {
            qualities = lvls.filter((q) => typeof q === 'string' && q.length > 0).slice(0, 12);
            qualityLabels = qualities.slice();
          }
        }
        if (qualities.length > 0 && !qualities.includes('auto')) {
          qualities.push('auto');
          qualityLabels.push('Auto');
        }
      } catch (_) {}
    }
    return { quality, qualityLabel, qualities, qualityLabels };
  }

  function parseResAndFps(label, rawTok) {
    const low = String(label || '').trim().toLowerCase();
    const m = low.match(/(\d{3,4})p(?:\s*\/?\s*(\d{2,3}))?/);
    if (m) {
      const res = Number(m[1]);
      const fps = m[2] ? Number(m[2]) : null;
      return {
        res: res >= 144 && res <= 8640 ? res : 0,
        fps: fps && fps >= 24 && fps <= 240 ? fps : null,
      };
    }
    const fallback = {
      highres: 4320,
      hd2160: 2160,
      hd1440: 1440,
      hd1080: 1080,
      hd720: 720,
      large: 480,
      medium: 360,
      small: 240,
      tiny: 144,
    }[rawTok] || 0;
    return { res: fallback, fps: null };
  }

  function qualityButtonParts(rawTok, exactLabel) {
    const { res, fps } = parseResAndFps(exactLabel, rawTok);
    if (!res) return { top: '', main: 'Auto' };
    const topStr = fps ? `${res}p/${fps}` : `${res}p`;
    if (res >= 4320) return { top: topStr, main: '8K' };
    if (res >= 2160) return { top: topStr, main: '4K' };
    if (res >= 1440) return { top: topStr, main: '2K' };
    if (res >= 720) return { top: topStr, main: 'HD' };
    return { top: '', main: topStr };
  }

  function qualityOptionDisplay(rawTok, exactLabel) {
    if (rawTok === 'auto') return 'Auto';
    const { res, fps } = parseResAndFps(exactLabel, rawTok);
    if (res) return fps ? `${res}p/${fps}` : `${res}p`;
    const clean = String(exactLabel || '').trim();
    if (clean && clean !== rawTok) return clean;
    return !rawTok ? 'Auto' : rawTok;
  }

  function speedPresetsForMax(maxSpeed) {
    if (maxSpeed <= 2.05) return [0.75, 1, 1.25, 1.5, 2];
    if (maxSpeed <= 3.05) return [1, 1.25, 1.5, 2, 3];
    if (maxSpeed <= 4.05) return [1, 1.5, 2, 3, 4];
    return [1, 1.5, 2, 3.5, 5];
  }

  function detectCcState(videoEl) {
    const ytBtn = document.querySelector('.ytp-subtitles-button');
    let ccAvailable = false;
    let ccOn = false;
    let ccLines = [];

    if (ytBtn) {
      const style = window.getComputedStyle(ytBtn);
      ccAvailable = style.display !== 'none' && !ytBtn.disabled;
      ccOn = ytBtn.getAttribute('aria-pressed') === 'true';
      if (ccOn) {
        const lineEls = Array.from(document.querySelectorAll('.ytp-caption-window-container .caption-visual-line'));
        if (lineEls.length > 0) {
          ccLines = lineEls
            .map((ln) =>
              Array.from(ln.querySelectorAll('.ytp-caption-segment'))
                .map((s) => (s.textContent || '').trim())
                .filter(Boolean)
                .join(' ')
                .trim()
            )
            .filter(Boolean);
        }
        if (ccLines.length === 0) {
          const segs = Array.from(document.querySelectorAll('.ytp-caption-segment'))
            .map((s) => (s.textContent || '').trim())
            .filter(Boolean);
          if (segs.length > 0) ccLines = [segs.join(' ')];
        }
      }
    } else if (videoEl && videoEl.textTracks && videoEl.textTracks.length > 0) {
      ccAvailable = true;
      for (let i = 0; i < videoEl.textTracks.length; i++) {
        const tr = videoEl.textTracks[i];
        if (tr.mode === 'showing') {
          ccOn = true;
          if (tr.activeCues && tr.activeCues.length > 0) {
            for (let j = 0; j < tr.activeCues.length; j++) {
              if (tr.activeCues[j].text) {
                const cleaned = tr.activeCues[j].text.replace(/<[^>]+>/g, '').trim();
                if (cleaned) ccLines.push(cleaned);
              }
            }
          }
          break;
        }
      }
    }
    const ccText = ccLines.join('\n').trim();
    return { ccAvailable, ccOn, ccText: ccText.slice(0, 220), ccLines };
  }

  function toggleCaptions(videoEl) {
    const ytBtn = document.querySelector('.ytp-subtitles-button');
    if (ytBtn) {
      ytBtn.click();
    } else if (videoEl && videoEl.textTracks) {
      let anyShowing = false;
      for (let i = 0; i < videoEl.textTracks.length; i++) {
        if (videoEl.textTracks[i].mode === 'showing') {
          anyShowing = true;
          videoEl.textTracks[i].mode = 'hidden';
        }
      }
      if (!anyShowing && videoEl.textTracks.length > 0) {
        videoEl.textTracks[0].mode = 'showing';
      }
    }
    setTimeout(() => {
      updateCustomPipUi(true);
      emitState(true);
    }, 120);
  }

  function applyQuality(q) {
    const mp = ytPlayer();
    if (!mp) return;
    if (customPip) {
      customPip.switchingUntil = Date.now() + 2200;
      customPip.cachedQ = null;
      setPipMenu(customPip, null);
      updateCustomPipUi(true);
    }
    try {
      if (q === 'auto') {
        if (typeof mp.setPlaybackQualityRange === 'function') {
          mp.setPlaybackQualityRange('tiny', 'highres');
        }
        if (typeof mp.setPlaybackQuality === 'function') {
          mp.setPlaybackQuality('auto');
        }
      } else {
        if (typeof mp.setPlaybackQualityRange === 'function') {
          mp.setPlaybackQualityRange(q, q);
        }
        if (typeof mp.setPlaybackQuality === 'function') {
          mp.setPlaybackQuality(q);
        }
      }
    } catch (_) {}
    setTimeout(() => {
      if (customPip) customPip.cachedQ = null;
      updateCustomPipUi(true);
      emitState(true);
    }, 320);
  }

  function setPlaybackSpeedFast(rate) {
    const clamped = Math.max(0.5, Math.min(5.0, Math.round((Number(rate) || 1.0) * 20) / 20));
    forcedRate = Math.abs(clamped - 1.0) < 0.01 ? null : clamped;
    if (customPip && customPip.video) {
      try {
        customPip.video.playbackRate = clamped;
      } catch (_) {}
    } else {
      document.querySelectorAll('video, audio').forEach((m) => {
        try {
          m.playbackRate = clamped;
        } catch (_) {}
      });
    }
    return clamped;
  }

  function setPlaybackSpeed(rate) {
    const clamped = setPlaybackSpeedFast(rate);
    document.querySelectorAll('video, audio').forEach((m) => {
      try {
        m.playbackRate = clamped;
      } catch (_) {}
    });
    if (customPip && clamped > customPip.speedMax + 0.01) {
      customPip.speedMax = clamped <= 3.0 ? 3 : clamped <= 4.0 ? 4 : 5;
    }
    updateCustomPipUi(false);
    emitState(true);
  }

  function applyForcedRate() {
    if (forcedRate === null) return;
    if (customPip && customPip.video) {
      if (Math.abs(customPip.video.playbackRate - forcedRate) > 0.01) {
        try {
          customPip.video.playbackRate = forcedRate;
        } catch (_) {}
      }
      return;
    }
    document.querySelectorAll('video, audio').forEach((m) => {
      if (Math.abs(m.playbackRate - forcedRate) > 0.01) {
        try {
          m.playbackRate = forcedRate;
        } catch (_) {}
      }
    });
  }

  function fmtTime(sec) {
    if (!Number.isFinite(sec) || sec < 0) return '0:00';
    const s = Math.floor(sec);
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const r = s % 60;
    const pad = (n) => (n < 10 ? `0${n}` : `${n}`);
    return h > 0 ? `${h}:${pad(m)}:${pad(r)}` : `${m}:${pad(r)}`;
  }

  function fmtRate(r) {
    const v = Math.round((Number(r) || 1) * 100) / 100;
    return `${v % 1 === 0 ? v.toFixed(0) : v}x`;
  }

  function fmtRate2(r) {
    return `${(Number(r) || 1).toFixed(2)}x`;
  }

  // 100% Trusted-Types-CSP-safe DOM helpers (NO raw HTML string assignment anywhere!)
  function mkEl(doc, tag, opts, ...children) {
    const node = doc.createElement(tag);
    if (opts) {
      if (opts.id) node.id = opts.id;
      if (opts.cls) node.className = opts.cls;
      if (opts.text !== undefined) node.textContent = opts.text;
      if (opts.title) node.title = opts.title;
      if (opts.type) node.type = opts.type;
      if (opts.hidden) node.hidden = true;
    }
    for (const c of children) {
      if (c) node.appendChild(c);
    }
    return node;
  }

  function mkSvg(doc, mode, size = 14) {
    const NS = 'http://www.w3.org/2000/svg';
    const svg = doc.createElementNS(NS, 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('width', String(size));
    svg.setAttribute('height', String(size));
    const add = (tag, attrs) => {
      const n = doc.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
      svg.appendChild(n);
    };
    if (mode === 'pause') {
      svg.setAttribute('fill', 'currentColor');
      add('rect', { x: '6', y: '4', width: '4', height: '16', rx: '1.2' });
      add('rect', { x: '14', y: '4', width: '4', height: '16', rx: '1.2' });
    } else if (mode === 'play') {
      svg.setAttribute('fill', 'currentColor');
      add('path', { d: 'M7.5 4.8v14.4L19.5 12z' });
    } else if (mode === 'back10') {
      svg.setAttribute('fill', 'none');
      svg.setAttribute('stroke', 'currentColor');
      svg.setAttribute('stroke-width', '1.9');
      svg.setAttribute('stroke-linecap', 'round');
      svg.setAttribute('stroke-linejoin', 'round');
      add('path', { d: 'M12 3.8a8.2 8.2 0 1 1-7.4 4.7' });
      add('polyline', { points: '4.4 3.6 4.4 8.6 9.3 8.2' });
      const t = doc.createElementNS(NS, 'text');
      t.setAttribute('x', '12');
      t.setAttribute('y', '15.0');
      t.setAttribute('text-anchor', 'middle');
      t.setAttribute('fill', 'currentColor');
      t.setAttribute('stroke', 'none');
      t.setAttribute('font-size', '7.2');
      t.setAttribute('font-weight', '700');
      t.setAttribute('font-family', 'Segoe UI, system-ui, sans-serif');
      t.textContent = '10';
      svg.appendChild(t);
    } else if (mode === 'fwd10') {
      svg.setAttribute('fill', 'none');
      svg.setAttribute('stroke', 'currentColor');
      svg.setAttribute('stroke-width', '1.9');
      svg.setAttribute('stroke-linecap', 'round');
      svg.setAttribute('stroke-linejoin', 'round');
      add('path', { d: 'M12 3.8a8.2 8.2 0 1 0 7.4 4.7' });
      add('polyline', { points: '19.6 3.6 19.6 8.6 14.7 8.2' });
      const t = doc.createElementNS(NS, 'text');
      t.setAttribute('x', '12');
      t.setAttribute('y', '15.0');
      t.setAttribute('text-anchor', 'middle');
      t.setAttribute('fill', 'currentColor');
      t.setAttribute('stroke', 'none');
      t.setAttribute('font-size', '7.2');
      t.setAttribute('font-weight', '700');
      t.setAttribute('font-family', 'Segoe UI, system-ui, sans-serif');
      t.textContent = '10';
      svg.appendChild(t);
    } else if (mode === 'muted') {
      svg.setAttribute('fill', 'none');
      svg.setAttribute('stroke', 'currentColor');
      svg.setAttribute('stroke-width', '2');
      svg.setAttribute('stroke-linecap', 'round');
      add('path', { d: 'M11 5L6 9H2v6h4l5 4V5z' });
      add('line', { x1: '23', y1: '9', x2: '17', y2: '15' });
      add('line', { x1: '17', y1: '9', x2: '23', y2: '15' });
    } else {
      svg.setAttribute('fill', 'none');
      svg.setAttribute('stroke', 'currentColor');
      svg.setAttribute('stroke-width', '2');
      svg.setAttribute('stroke-linecap', 'round');
      add('path', { d: 'M11 5L6 9H2v6h4l5 4V5z' });
      add('path', { d: 'M15.5 8.5a5 5 0 0 1 0 7' });
      add('path', { d: 'M18.5 5.5a9 9 0 0 1 0 13' });
    }
    return svg;
  }

  // Smartly positions [CC] subtitles:
  // - Vertical/tall PiP (black space >= 44px below video): docks subtitles CLEANLY BELOW the video frame
  //   so 0% of the video is covered!
  // - Standard / wide PiP: anchors inside the bottom of the actual rendered video rect (never overflows pillarbox bars!).
  function syncVideoOverlayBounds(ctx) {
    if (!ctx || !ctx.win || ctx.win.closed) return;
    const stage = ctx.ui.stage;
    const sw = stage.clientWidth || ctx.win.innerWidth || 520;
    const sh = stage.clientHeight || ctx.win.innerHeight || 293;
    const vw = ctx.video.videoWidth || 16;
    const vh = ctx.video.videoHeight || 9;
    const aspect = Math.max(0.4, Math.min(3.0, vw / vh));

    let rw = sw;
    let rh = sh;
    if (sw / Math.max(1, sh) > aspect) {
      rw = sh * aspect;
    } else {
      rh = sw / aspect;
    }
    const bottomLetterbox = Math.max(0, (sh - rh) * 0.5);

    if (bottomLetterbox >= 44) {
      // Vertical / letterboxed PiP: dock captions neatly in the black space RIGHT BELOW the video!
      const videoBottomFromBottom = bottomLetterbox;
      const ccBottom = Math.max(10, Math.round(videoBottomFromBottom * 0.5 - 16));
      const liftPx = Math.max(0, Math.round(56 - ccBottom));
      const fontPx = Math.max(11, Math.min(22, Math.min(sw * 0.038, bottomLetterbox * 0.24)));
      const maxW = Math.max(130, Math.round(sw * 0.92));

      ctx.ui.ccBox.style.top = '';
      ctx.ui.ccBox.style.bottom = `${ccBottom}px`;
      ctx.ui.ccBox.style.setProperty('--cc-lift', `${-liftPx}px`);
      ctx.ui.ccText.style.fontSize = `${fontPx.toFixed(1)}px`;
      ctx.ui.ccText.style.maxWidth = `${maxW}px`;
    } else {
      // Standard 16:9 or wide PiP: fit strictly inside the actual rendered video rectangle!
      const baseBottom = Math.round(bottomLetterbox + Math.max(7, rh * 0.04));
      const liftPx = Math.max(0, Math.round(56 - baseBottom));
      const fontPx = Math.max(10, Math.min(25, Math.min(rw * 0.035, rh * 0.062)));
      const maxW = Math.max(120, Math.round(rw * 0.90));

      ctx.ui.ccBox.style.top = '';
      ctx.ui.ccBox.style.bottom = `${baseBottom}px`;
      ctx.ui.ccBox.style.setProperty('--cc-lift', `${-liftPx}px`);
      ctx.ui.ccText.style.fontSize = `${fontPx.toFixed(1)}px`;
      ctx.ui.ccText.style.maxWidth = `${maxW}px`;
    }

    // Center the floating -10s / Play / +10s cluster right over the rendered video center
    const centerHud = ctx.ui.centerHud;
    if (centerHud) {
      const compact = rw < 280 || rh < 155;
      centerHud.classList.toggle('compact', compact);
    }

    // Keep GPU WebGL2 mipmap supersampling canvas sized to exact rendered video pixels
    if (ctx.hq) {
      ctx.hq.syncSize(rw, rh);
    }
  }

  // Hardware-accelerated WebGL2 Trilinear Mipmap + 4-tap supersampling downscaler.
  // Eliminates Chromium's 1-tap bilinear scanline dropping when shrinking 720p/1080p/4K into a small PiP!
  // Automatically idles (0% GPU/CPU) when paused via requestVideoFrameCallback, and falls back to raw
  // <video> automatically on DRM streams or when video doesn't need >1.5x downscaling.
  function createHqScaler(pipWin, videoEl, canvasEl) {
    let gl = null;
    try {
      gl = canvasEl.getContext('webgl2', {
        alpha: false,
        antialias: false,
        depth: false,
        stencil: false,
        desynchronized: true,
        powerPreference: 'low-power',
      });
    } catch (_) {}
    if (!gl) return null;

    const vsSrc = `#version 300 es
      const vec2 p[3] = vec2[3](vec2(-1.0,-1.0), vec2(3.0,-1.0), vec2(-1.0,3.0));
      out vec2 vUv;
      void main() {
        gl_Position = vec4(p[gl_VertexID], 0.0, 1.0);
        vUv = vec2((p[gl_VertexID].x + 1.0) * 0.5, 1.0 - (p[gl_VertexID].y + 1.0) * 0.5);
      }`;
    const fsSrc = `#version 300 es
      precision mediump float;
      uniform sampler2D uTex;
      uniform vec2 uTexel;
      in vec2 vUv;
      out vec4 fragColor;
      void main() {
        // Crisp trilinear mipmap sample + subtle Contrast-Adaptive Sharpening (CAS-style unsharp mask)
        // Eliminates both scanline shattering AND bilinear softness on 720p/1080p/4K inside small PiP!
        vec3 c  = texture(uTex, vUv, -0.35).rgb;
        vec3 n  = texture(uTex, vUv + vec2(0.0, -uTexel.y), -0.35).rgb;
        vec3 s  = texture(uTex, vUv + vec2(0.0,  uTexel.y), -0.35).rgb;
        vec3 e  = texture(uTex, vUv + vec2( uTexel.x, 0.0), -0.35).rgb;
        vec3 w  = texture(uTex, vUv + vec2(-uTexel.x, 0.0), -0.35).rgb;
        vec3 blur = (n + s + e + w) * 0.25;
        vec3 sharp = clamp(c + (c - blur) * 0.38, 0.0, 1.0);
        fragColor = vec4(sharp, 1.0);
      }`;

    const compile = (type, src) => {
      const s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) {
        gl.deleteShader(s);
        return null;
      }
      return s;
    };
    const vs = compile(gl.VERTEX_SHADER, vsSrc);
    const fs = compile(gl.FRAGMENT_SHADER, fsSrc);
    if (!vs || !fs) return null;

    const prog = gl.createProgram();
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) return null;
    gl.useProgram(prog);

    const uTexel = gl.getUniformLocation(prog, 'uTexel');
    const tex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);

    let destroyed = false;
    let active = false;
    let failed = false;
    let cssW = 520;
    let cssH = 293;
    let rafHandle = null;
    let lastDrawnTime = -1;
    let lastDrawnW = 0;
    let lastDrawnH = 0;

    const setActive = (on) => {
      if (active === on) return;
      active = on;
      canvasEl.hidden = !on;
      videoEl.classList.toggle('hq-under', on);
    };

    const drawOneFrame = (force) => {
      if (destroyed || failed) return;
      const vw = videoEl.videoWidth || 0;
      const vh = videoEl.videoHeight || 0;
      if (vw < 16 || vh < 16 || videoEl.readyState < 2) return;

      const dpr = Math.min(2, pipWin.devicePixelRatio || 1);
      const pw = Math.max(64, Math.round(cssW * dpr));
      const ph = Math.max(36, Math.round(cssH * dpr));
      // Only engage GPU mipmap downscaler when shrinking >= 1.45x (e.g. 720p/1080p/4K into PiP)
      if (vw <= pw * 1.45 && vh <= ph * 1.45) {
        setActive(false);
        return;
      }

      const curT = videoEl.currentTime;
      if (!force && active && curT === lastDrawnTime && pw === lastDrawnW && ph === lastDrawnH) {
        return;
      }
      lastDrawnTime = curT;
      lastDrawnW = pw;
      lastDrawnH = ph;

      if (canvasEl.width !== pw || canvasEl.height !== ph) {
        canvasEl.width = pw;
        canvasEl.height = ph;
        gl.viewport(0, 0, pw, ph);
      }
      try {
        gl.bindTexture(gl.TEXTURE_2D, tex);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, videoEl);
        gl.generateMipmap(gl.TEXTURE_2D);
        gl.uniform2f(uTexel, 1.0 / pw, 1.0 / ph);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        setActive(true);
      } catch (_) {
        // DRM-protected stream or context error -> fall back cleanly to raw <video>
        failed = true;
        setActive(false);
      }
    };

    // Drive from the VISIBLE PiP window's requestAnimationFrame (NEVER freezes when Chrome is
    // minimized or switched to another tab! Skips GPU upload whenever paused / currentTime unchanged).
    const tick = () => {
      if (destroyed || failed || pipWin.closed) return;
      drawOneFrame(false);
      rafHandle = pipWin.requestAnimationFrame(tick);
    };

    const syncSize = (rw, rh) => {
      cssW = Math.max(64, rw);
      cssH = Math.max(36, rh);
      canvasEl.style.width = `${Math.round(cssW)}px`;
      canvasEl.style.height = `${Math.round(cssH)}px`;
      drawOneFrame(true);
    };

    const onForceRedraw = () => drawOneFrame(true);
    videoEl.addEventListener('seeked', onForceRedraw);
    videoEl.addEventListener('loadeddata', onForceRedraw);
    videoEl.addEventListener('play', onForceRedraw);
    rafHandle = pipWin.requestAnimationFrame(tick);

    return {
      syncSize,
      redraw: onForceRedraw,
      destroy: () => {
        destroyed = true;
        if (rafHandle !== null) {
          try { pipWin.cancelAnimationFrame(rafHandle); } catch (_) {}
        }
        videoEl.removeEventListener('seeked', onForceRedraw);
        videoEl.removeEventListener('loadeddata', onForceRedraw);
        videoEl.removeEventListener('play', onForceRedraw);
        videoEl.classList.remove('hq-under');
        try {
          gl.deleteTexture(tex);
          gl.deleteProgram(prog);
          gl.deleteShader(vs);
          gl.deleteShader(fs);
        } catch (_) {}
      },
    };
  }

  function restoreFromCustomPip() {
    const ctx = customPip;
    if (!ctx) return;
    customPip = null;
    try {
      if (ctx.timer) ctx.win.clearInterval(ctx.timer);
    } catch (_) {}
    try {
      if (ctx.obs) ctx.obs.disconnect();
    } catch (_) {}
    try {
      if (ctx.resizeObs) ctx.resizeObs.disconnect();
    } catch (_) {}
    try {
      if (ctx.video && ctx.onVideoResize) {
        ctx.video.removeEventListener('resize', ctx.onVideoResize);
      }
    } catch (_) {}
    try {
      if (ctx.hq) ctx.hq.destroy();
    } catch (_) {}
    try {
      const wasPlaying = ctx.video && !ctx.video.paused && !ctx.video.ended;
      if (ctx.video) {
        ctx.video.style.cssText = ctx.savedCss;
        if (ctx.parent && ctx.parent.isConnected) {
          if (ctx.placeholder && ctx.placeholder.parentNode === ctx.parent) {
            ctx.parent.insertBefore(ctx.video, ctx.placeholder);
            ctx.placeholder.remove();
          } else if (ctx.nextSibling && ctx.nextSibling.parentNode === ctx.parent) {
            ctx.parent.insertBefore(ctx.video, ctx.nextSibling);
          } else {
            ctx.parent.appendChild(ctx.video);
          }
        }
        if (wasPlaying && ctx.video.paused) {
          ctx.video.play().catch(() => {});
        }
      } else if (ctx.placeholder && ctx.placeholder.parentNode) {
        ctx.placeholder.remove();
      }
    } catch (_) {}
    try {
      if (ctx.win && !ctx.win.closed) ctx.win.close();
    } catch (_) {}
    setTimeout(() => emitState(true), 80);
  }

  function setPipMenu(ctx, nextMenu) {
    if (!ctx) return;
    ctx.menu = nextMenu;
    ctx.lastMenuSig = '';
    const qInfo = nextMenu === 'quality' ? getQualityInfo() : (ctx.cachedQ || getQualityInfo());
    ctx.cachedQ = qInfo;
    renderPipMenu(ctx, qInfo);
  }

  function renderPipMenu(ctx, qInfo) {
    const doc = ctx.win.document;
    const { menuPop } = ctx.ui;
    if (!ctx.menu) {
      if (!menuPop.hidden) {
        menuPop.hidden = true;
        menuPop.replaceChildren();
        ctx.ui.root.classList.remove('menu-open');
      }
      ctx.lastMenuSig = '';
      return;
    }

    const rate = Number((ctx.video.playbackRate || 1).toFixed(2));
    const sig = ctx.menu === 'quality'
      ? `q|${qInfo.quality}|${qInfo.qualities.join(',')}`
      : `s|${ctx.speedMax}|${rate}`;
    if (sig === ctx.lastMenuSig && !menuPop.hidden) {
      return;
    }
    ctx.lastMenuSig = sig;
    ctx.ui.root.classList.add('menu-open');
    menuPop.hidden = false;
    menuPop.className = ctx.menu === 'speed' ? 'speed-pop' : 'qual-pop';
    menuPop.replaceChildren();

    if (ctx.menu === 'quality') {
      menuPop.appendChild(mkEl(doc, 'div', { cls: 'pop-hdr', text: 'Video Quality' }));
      const grid = mkEl(doc, 'div', { cls: 'qual-grid' });
      const opts = qInfo.qualities.length > 0 ? qInfo.qualities : ['auto'];
      opts.forEach((rawTok, idx) => {
        const lbl = qualityOptionDisplay(rawTok, qInfo.qualityLabels[idx]);
        const active = rawTok === qInfo.quality || (rawTok === 'auto' && !qInfo.quality);
        const btn = mkEl(doc, 'button', {
          type: 'button',
          cls: 'pop-opt' + (active ? ' active' : ''),
          text: lbl,
        });
        btn.onclick = (e) => {
          e.stopPropagation();
          applyQuality(rawTok);
        };
        grid.appendChild(btn);
      });
      menuPop.appendChild(grid);
    } else if (ctx.menu === 'speed') {
      const topRow = mkEl(doc, 'div', { cls: 'spd-hdr-row' });
      const titleEl = mkEl(doc, 'span', { cls: 'spd-title', text: 'Playback Speed' });
      const valEl = mkEl(doc, 'span', { cls: 'spd-val', text: fmtRate2(rate) });
      const maxBtn = mkEl(doc, 'button', {
        type: 'button',
        cls: 'spd-max',
        text: `Max ${ctx.speedMax}x`,
        title: 'Cycle max speed limit (2x / 3x / 4x / 5x)',
      });
      maxBtn.onclick = (e) => {
        e.stopPropagation();
        const nextMax = ctx.speedMax < 3 ? 3 : ctx.speedMax < 4 ? 4 : ctx.speedMax < 5 ? 5 : 2;
        ctx.speedMax = nextMax;
        if ((ctx.video.playbackRate || 1) > nextMax) {
          setPlaybackSpeed(nextMax);
        } else {
          ctx.lastMenuSig = '';
          renderPipMenu(ctx, qInfo);
        }
      };
      const rightHdr = mkEl(doc, 'div', { cls: 'spd-hdr-right' }, valEl, maxBtn);
      topRow.append(titleEl, rightHdr);
      menuPop.appendChild(topRow);

      // Silky 60fps `− [ slider ] +` row (zero DOM rebuilds or network fetches while sliding!)
      const sliderRow = mkEl(doc, 'div', { cls: 'spd-slider-row' });
      const minus = mkEl(doc, 'button', { type: 'button', cls: 'spd-step', text: '−' });
      minus.onclick = (e) => {
        e.stopPropagation();
        setPlaybackSpeed(Math.max(0.5, (ctx.video.playbackRate || 1) - 0.25));
      };

      const range = doc.createElement('input');
      range.type = 'range';
      range.className = 'spd-range';
      range.min = '0.5';
      range.max = String(ctx.speedMax);
      range.step = '0.05';
      range.value = String(Math.min(ctx.speedMax, Math.max(0.5, rate)));
      const syncSliderFill = (v) => {
        const pct = ((v - 0.5) / Math.max(0.5, ctx.speedMax - 0.5)) * 100;
        range.style.setProperty('--pct', `${Math.max(0, Math.min(100, pct)).toFixed(1)}%`);
      };
      syncSliderFill(Number(range.value));

      const presetButtons = [];
      const syncPresetActive = (v) => {
        presetButtons.forEach(({ btn, val }) => {
          btn.classList.toggle('active', Math.abs(v - val) < 0.04);
        });
      };

      range.addEventListener('pointerdown', (e) => {
        e.stopPropagation();
        ctx.slidingSpeed = true;
      });
      range.oninput = (e) => {
        e.stopPropagation();
        const v = setPlaybackSpeedFast(Number(range.value));
        syncSliderFill(v);
        valEl.textContent = fmtRate2(v);
        ctx.ui.spdBtn.textContent = fmtRate(v);
        ctx.ui.spdBtn.classList.toggle('active', true);
        ctx.lastMenuSig = `s|${ctx.speedMax}|${v.toFixed(2)}`;
        syncPresetActive(v);
      };
      const finishSpeedSlide = () => {
        if (!ctx.slidingSpeed) return;
        ctx.slidingSpeed = false;
        setPlaybackSpeed(Number(range.value));
      };
      range.onchange = finishSpeedSlide;
      range.addEventListener('pointerup', finishSpeedSlide);

      const plus = mkEl(doc, 'button', { type: 'button', cls: 'spd-step', text: '+' });
      plus.onclick = (e) => {
        e.stopPropagation();
        setPlaybackSpeed(Math.min(ctx.speedMax, (ctx.video.playbackRate || 1) + 0.25));
      };
      sliderRow.append(minus, range, plus);
      menuPop.appendChild(sliderRow);

      const presetRow = mkEl(doc, 'div', { cls: 'spd-presets' });
      speedPresetsForMax(ctx.speedMax).forEach((p) => {
        const btn = mkEl(doc, 'button', {
          type: 'button',
          cls: 'pop-opt' + (Math.abs(rate - p) < 0.04 ? ' active' : ''),
          text: fmtRate(p),
        });
        btn.onclick = (e) => {
          e.stopPropagation();
          setPlaybackSpeed(p);
        };
        presetButtons.push({ btn, val: p });
        presetRow.appendChild(btn);
      });
      menuPop.appendChild(presetRow);
    }
  }

  function updateCustomPipUi(forceQualityRefresh) {
    const ctx = customPip;
    if (!ctx || !ctx.win || ctx.win.closed) return;
    const doc = ctx.win.document;
    const v = ctx.video;
    const { ui } = ctx;

    // 1. Live Auto-Fit [CC] Subtitles
    const cc = detectCcState(v);
    if (cc.ccOn && cc.ccLines.length > 0) {
      const joined = cc.ccLines.join('\n');
      if (ui.ccText.textContent !== joined) {
        ui.ccText.textContent = joined;
      }
      ui.ccBox.hidden = false;
    } else {
      ui.ccBox.hidden = true;
    }

    // 2. Play/Pause & Mute icons (only touch DOM when state actually changes!)
    const playing = !v.paused && !v.ended;
    const playMode = playing ? 'pause' : 'play';
    if (ui.playMode !== playMode) {
      ui.playMode = playMode;
      ui.playBtn.replaceChildren(mkSvg(doc, playMode, 14));
      ui.centerPlay.replaceChildren(mkSvg(doc, playMode, 22));
    }
    const muteMode = v.muted || v.volume === 0 ? 'muted' : 'vol';
    if (ui.muteMode !== muteMode) {
      ui.muteMode = muteMode;
      ui.muteBtn.replaceChildren(mkSvg(doc, muteMode, 14));
    }

    // 3. Progress bar (don't fight user while actively dragging the scrubber!)
    if (!ctx.scrubbing) {
      const dur = Number.isFinite(v.duration) && v.duration > 0 ? v.duration : 0;
      const cur = Number.isFinite(v.currentTime) ? v.currentTime : 0;
      const pct = dur > 0 ? Math.max(0, Math.min(100, (cur / dur) * 100)) : 0;
      ui.fill.style.width = `${pct.toFixed(2)}%`;
      const tStr = dur > 0 ? `${fmtTime(cur)} / ${fmtTime(dur)}` : fmtTime(cur);
      if (ui.time.textContent !== tStr) ui.time.textContent = tStr;
    }

    // 4. CC button state
    ui.ccBtn.hidden = !cc.ccAvailable;
    ui.ccBtn.classList.toggle('active', cc.ccOn);

    // 5. Dynamic Stacked Quality button (cached 600ms so we don't hammer YouTube's player API!)
    const now = Date.now();
    if (forceQualityRefresh || !ctx.cachedQ || now - ctx.lastQPoll > 600) {
      ctx.cachedQ = getQualityInfo();
      ctx.lastQPoll = now;
    }
    const qInfo = ctx.cachedQ;
    const hasQuality = Boolean(ytPlayer()) && (qInfo.qualities.length > 0 || qInfo.quality);
    ui.qBtn.hidden = !hasQuality;
    if (hasQuality) {
      const switching = ctx.switchingUntil && now < ctx.switchingUntil;
      ui.qBtn.disabled = Boolean(switching);
      ui.qBtn.classList.toggle('switching', Boolean(switching));
      if (switching) {
        ui.qTop.textContent = '';
        ui.qTop.hidden = true;
        ui.qMain.textContent = '...';
      } else {
        const parts = qualityButtonParts(qInfo.quality, qInfo.qualityLabel);
        ui.qTop.textContent = parts.top;
        ui.qTop.hidden = !parts.top;
        ui.qMain.textContent = parts.main;
      }
      ui.qBtn.classList.toggle('active', ctx.menu === 'quality' && !switching);
    }

    // 6. Speed button + Popover sync (skip rebuilding while actively sliding speed!)
    if (!ctx.slidingSpeed) {
      ui.spdBtn.textContent = fmtRate(v.playbackRate);
      ui.spdBtn.classList.toggle('active', ctx.menu === 'speed' || Math.abs((v.playbackRate || 1) - 1) > 0.02);
      renderPipMenu(ctx, qInfo);
    }
  }

  function setupCustomPipWindow(pipWin, videoEl) {
    const doc = pipWin.document;
    doc.title = (document.title || 'Lucent PiP').replace(/ - YouTube$/, '');

    const style = doc.createElement('style');
    style.textContent = `
      * { box-sizing: border-box; user-select: none; -webkit-user-select: none; }
      html, body {
        margin: 0; padding: 0; width: 100%; height: 100%;
        overflow: hidden; background: #000;
        font-family: "Segoe UI", system-ui, -apple-system, sans-serif;
        color: #f3f7ff;
      }
      #root {
        position: relative; width: 100%; height: 100%;
        container-type: inline-size;
        background: #000; overflow: hidden;
      }
      #stage {
        position: absolute; inset: 0;
        display: flex; align-items: center; justify-content: center;
        background: #000;
      }
      #stage video {
        position: static !important; inset: auto !important;
        width: 100% !important; height: 100% !important;
        max-width: 100% !important; max-height: 100% !important;
        min-width: 0 !important; min-height: 0 !important;
        margin: 0 !important; padding: 0 !important;
        object-fit: contain !important; display: block !important;
        background: #000 !important;
      }
      #stage video.hq-under {
        opacity: 0.001 !important;
      }
      #hq-canvas {
        position: absolute;
        left: 50%; top: 50%;
        transform: translate(-50%, -50%);
        pointer-events: none;
        display: block;
        z-index: 2;
      }
      #hq-canvas[hidden] { display: none !important; }
      /* Zero grey screen wash! High-contrast double-ringed dark glass controls readable on ANY video color */
      #center-hud {
        position: absolute; left: 50%; top: 50%;
        transform: translate(-50%, -50%) scale(0.94);
        display: flex; align-items: center; gap: 18px;
        opacity: 0; pointer-events: none;
        transition: opacity 150ms ease, transform 150ms ease;
        z-index: 8;
      }
      #root:hover:not(.menu-open) #center-hud {
        opacity: 1; pointer-events: auto;
        transform: translate(-50%, -50%) scale(1);
      }
      #center-hud.compact { gap: 10px; }
      .c-btn {
        width: 42px; height: 42px; border-radius: 50%;
        border: 1.5px solid rgba(255, 255, 255, 0.44);
        background: rgba(10, 14, 22, 0.72);
        backdrop-filter: blur(12px);
        color: #ffffff;
        display: inline-flex; align-items: center; justify-content: center;
        cursor: pointer; padding: 0;
        box-shadow: 0 4px 16px rgba(0, 0, 0, 0.65), 0 0 0 1px rgba(0, 0, 0, 0.55);
        transition: transform 110ms ease, background 110ms ease, border-color 110ms ease;
      }
      .c-btn.main {
        width: 54px; height: 54px;
        background: rgba(12, 18, 30, 0.78);
        border: 1.8px solid rgba(255, 255, 255, 0.56);
      }
      #center-hud.compact .c-btn { width: 34px; height: 34px; }
      #center-hud.compact .c-btn.main { width: 42px; height: 42px; }
      .c-btn:hover {
        transform: scale(1.08);
        background: rgba(20, 28, 44, 0.88);
        border-color: rgba(255, 255, 255, 0.85);
      }
      .c-btn:active { transform: scale(0.95); }
      #cc-box {
        position: absolute; left: 0; right: 0; bottom: 10px;
        display: flex; justify-content: center; pointer-events: none;
        transition: transform 160ms cubic-bezier(.22,1,.36,1);
        z-index: 6;
      }
      #cc-box[hidden] { display: none !important; }
      #root:hover #cc-box, #root.menu-open #cc-box {
        transform: translateY(var(--cc-lift, -52px));
      }
      #cc-text {
        display: inline-block; max-width: 90%;
        padding: 0.20em 0.58em;
        border-radius: 7px;
        background: rgba(8, 12, 20, 0.82);
        backdrop-filter: blur(8px);
        color: #ffffff;
        font-size: 16px;
        font-weight: 500;
        line-height: 1.32;
        text-align: center;
        white-space: pre-wrap;
        word-break: break-word;
        text-shadow: 0 1px 2px rgba(0, 0, 0, 0.9);
        box-shadow: 0 2px 10px rgba(0, 0, 0, 0.38);
      }
      #hud {
        position: absolute; left: 0; right: 0; bottom: 0;
        padding: 12px 10px 8px;
        background: linear-gradient(to top, rgba(6, 10, 18, 0.86) 0%, rgba(6, 10, 18, 0.42) 65%, rgba(6, 10, 18, 0) 100%);
        opacity: 0; pointer-events: none;
        transition: opacity 150ms ease;
        z-index: 10;
      }
      #root:hover #hud, #root.menu-open #hud {
        opacity: 1; pointer-events: auto;
      }
      #scrub-wrap {
        position: relative; height: 14px; display: flex; align-items: center;
        cursor: pointer; margin-bottom: 4px; touch-action: none;
      }
      #scrub-track {
        width: 100%; height: 4px; border-radius: 99px;
        background: rgba(255, 255, 255, 0.28); overflow: hidden;
        box-shadow: 0 1px 4px rgba(0, 0, 0, 0.5);
        transition: height 110ms ease;
      }
      #scrub-wrap:hover #scrub-track { height: 6px; }
      #scrub-fill {
        height: 100%; width: 0%;
        background: linear-gradient(90deg, #2589ff, #5cb8ff);
        border-radius: 99px;
        will-change: width;
      }
      #bar {
        display: flex; align-items: center; justify-content: space-between;
        gap: 4px; min-height: 28px;
      }
      .grp { display: flex; align-items: center; gap: 4px; min-width: 0; }
      .btn {
        height: 26px; min-width: 26px; padding: 0 7px;
        border: 1px solid rgba(255, 255, 255, 0.18);
        border-radius: 8px;
        background: rgba(16, 22, 36, 0.78);
        backdrop-filter: blur(10px);
        color: #eef4ff; font-size: 11px; font-weight: 600;
        display: inline-flex; align-items: center; justify-content: center;
        cursor: pointer; transition: background 110ms ease, border-color 110ms ease, opacity 110ms ease;
      }
      .btn:hover { background: rgba(34, 48, 74, 0.92); border-color: rgba(255, 255, 255, 0.34); }
      .btn.primary {
        background: #1a82ff; border-color: rgba(130, 196, 255, 0.5); color: #fff;
        min-width: 32px;
      }
      .btn.primary:hover { background: #2d8fff; }
      .btn.active {
        background: #1a82ff; border-color: rgba(130, 196, 255, 0.55); color: #fff;
      }
      .btn.switching, .btn:disabled {
        opacity: 0.48; cursor: default; background: rgba(45, 52, 66, 0.65);
      }
      .q-btn {
        flex-direction: column; line-height: 1; padding: 2px 7px; min-width: 36px;
      }
      .q-top {
        font-size: 8px; font-weight: 600; opacity: 0.88; letter-spacing: 0.1px; margin-bottom: 1px;
      }
      .q-main { font-size: 10.5px; font-weight: 700; }
      #time {
        font-size: 10.5px; color: #f2f7ff;
        text-shadow: 0 1px 3px rgba(0, 0, 0, 0.85);
        font-variant-numeric: tabular-nums; margin-left: 3px; white-space: nowrap;
      }
      #menu-pop {
        position: absolute; right: 10px; bottom: 52px;
        max-width: calc(100% - 20px); max-height: calc(100% - 62px); overflow-y: auto;
        padding: 9px 10px; border-radius: 13px;
        background: rgba(13, 19, 32, 0.94);
        backdrop-filter: blur(18px);
        border: 1px solid rgba(255, 255, 255, 0.18);
        box-shadow: 0 12px 30px rgba(0, 0, 0, 0.58);
        display: flex; flex-direction: column; gap: 7px;
        z-index: 20;
      }
      #menu-pop.qual-pop { width: min(246px, calc(100% - 20px)); }
      #menu-pop.speed-pop { width: min(296px, calc(100% - 20px)); }
      #menu-pop[hidden] { display: none !important; }
      .pop-hdr {
        font-size: 11px; font-weight: 600; color: #dbe7ff; padding: 0 2px;
      }
      .qual-grid {
        display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 5px;
      }
      .pop-opt {
        border: 1px solid rgba(255, 255, 255, 0.08); border-radius: 8px;
        background: rgba(255, 255, 255, 0.06); color: #eef4ff;
        font-size: 11px; font-weight: 600; padding: 5px 6px;
        cursor: pointer; text-align: center; white-space: nowrap;
        overflow: hidden; text-overflow: ellipsis;
      }
      .pop-opt:hover { background: rgba(255, 255, 255, 0.14); }
      .pop-opt.active { background: #1a82ff; border-color: rgba(130, 196, 255, 0.45); color: #fff; }
      .spd-hdr-row {
        display: flex; align-items: center; justify-content: space-between; gap: 6px;
      }
      .spd-title { font-size: 11.5px; font-weight: 600; color: #eef4ff; }
      .spd-hdr-right { display: flex; align-items: center; gap: 6px; }
      .spd-val {
        font-size: 11.5px; font-weight: 700; color: #5eb8ff; font-variant-numeric: tabular-nums;
      }
      .spd-max {
        border: 1px solid rgba(255, 255, 255, 0.14); border-radius: 7px;
        background: rgba(255, 255, 255, 0.08); color: #dbe7ff;
        font-size: 10.5px; font-weight: 600; padding: 3px 8px; cursor: pointer;
      }
      .spd-max:hover { background: rgba(255, 255, 255, 0.16); }
      .spd-slider-row { display: flex; align-items: center; gap: 7px; }
      .spd-step {
        width: 24px; height: 22px; border-radius: 7px;
        border: 1px solid rgba(255, 255, 255, 0.12);
        background: rgba(255, 255, 255, 0.08); color: #eef4ff;
        font-size: 13px; font-weight: 600; line-height: 1;
        display: inline-flex; align-items: center; justify-content: center;
        cursor: pointer; flex-shrink: 0;
      }
      .spd-step:hover { background: rgba(255, 255, 255, 0.18); }
      .spd-range {
        -webkit-appearance: none; appearance: none; flex: 1; min-width: 0;
        height: 5px; border-radius: 99px; outline: none; cursor: pointer;
        background: linear-gradient(90deg, #1a82ff 0%, #58b4ff var(--pct, 20%), rgba(255,255,255,0.22) var(--pct, 20%));
      }
      .spd-range::-webkit-slider-thumb {
        -webkit-appearance: none; appearance: none;
        width: 13px; height: 13px; border-radius: 50%;
        background: #ffffff; box-shadow: 0 1px 4px rgba(0, 0, 0, 0.45); cursor: pointer;
      }
      .spd-presets {
        display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); gap: 4px;
      }
      @container (max-width: 310px) {
        #time { display: none; }
      }
    `;
    doc.head.appendChild(style);

    const stage = mkEl(doc, 'div', { id: 'stage' });
    const hqCanvas = mkEl(doc, 'canvas', { id: 'hq-canvas', hidden: true });
    stage.appendChild(hqCanvas);

    // Floating high-contrast center controls (-10s | Play/Pause | +10s) with ZERO grey screen overlay!
    const centerBack = mkEl(doc, 'button', { cls: 'c-btn', type: 'button', title: 'Back 10s' }, mkSvg(doc, 'back10', 20));
    const centerPlay = mkEl(doc, 'button', { cls: 'c-btn main', type: 'button', title: 'Play / Pause' });
    const centerFwd = mkEl(doc, 'button', { cls: 'c-btn', type: 'button', title: 'Forward 10s' }, mkSvg(doc, 'fwd10', 20));
    const centerHud = mkEl(doc, 'div', { id: 'center-hud' }, centerBack, centerPlay, centerFwd);

    const ccText = mkEl(doc, 'span', { id: 'cc-text' });
    const ccBox = mkEl(doc, 'div', { id: 'cc-box', hidden: true }, ccText);
    const menuPop = mkEl(doc, 'div', { id: 'menu-pop', hidden: true });

    const fill = mkEl(doc, 'div', { id: 'scrub-fill' });
    const scrubTrack = mkEl(doc, 'div', { id: 'scrub-track' }, fill);
    const scrubWrap = mkEl(doc, 'div', { id: 'scrub-wrap' }, scrubTrack);

    const playBtn = mkEl(doc, 'button', { id: 'play', cls: 'btn primary', type: 'button', title: 'Play / Pause' });
    const muteBtn = mkEl(doc, 'button', { id: 'mute', cls: 'btn', type: 'button', title: 'Mute / Unmute' });
    const time = mkEl(doc, 'span', { id: 'time', text: '0:00' });
    const leftGrp = mkEl(doc, 'div', { cls: 'grp' }, playBtn, muteBtn, time);

    const ccBtn = mkEl(doc, 'button', { id: 'cc', cls: 'btn', type: 'button', title: 'Subtitles [CC]', text: 'CC' });
    const qTop = mkEl(doc, 'span', { id: 'qtop', cls: 'q-top' });
    const qMain = mkEl(doc, 'span', { id: 'qmain', cls: 'q-main', text: 'Auto' });
    const qBtn = mkEl(doc, 'button', { id: 'qual', cls: 'btn q-btn', type: 'button', title: 'Video Quality' }, qTop, qMain);
    const spdBtn = mkEl(doc, 'button', { id: 'spd', cls: 'btn', type: 'button', title: 'Playback Speed', text: '1x' });
    const backTab = mkEl(doc, 'button', { id: 'backtab', cls: 'btn', type: 'button', title: 'Return to tab', text: '⤢' });
    const rightGrp = mkEl(doc, 'div', { cls: 'grp' }, ccBtn, qBtn, spdBtn, backTab);

    const bar = mkEl(doc, 'div', { id: 'bar' }, leftGrp, rightGrp);
    const hud = mkEl(doc, 'div', { id: 'hud' }, scrubWrap, bar);
    const root = mkEl(doc, 'div', { id: 'root' }, stage, centerHud, ccBox, menuPop, hud);
    doc.body.replaceChildren(root);

    const parent = videoEl.parentNode;
    const nextSibling = videoEl.nextSibling;
    const savedCss = videoEl.style.cssText;
    const wasPlaying = !videoEl.paused && !videoEl.ended;

    const placeholder = document.createElement('div');
    placeholder.style.cssText =
      'width:100%;height:100%;min-height:180px;display:flex;align-items:center;justify-content:center;' +
      'background:radial-gradient(circle at 50% 45%,#151e30,#090d16);color:#dce8ff;' +
      'font:600 14px/1.4 "Segoe UI",system-ui,sans-serif;cursor:pointer;text-align:center;padding:16px;';
    placeholder.textContent = 'Playing in Lucent PiP · Click to return here';
    placeholder.addEventListener('click', () => restoreFromCustomPip());
    if (parent) {
      parent.insertBefore(placeholder, videoEl);
    }

    stage.appendChild(videoEl);
    if (wasPlaying && videoEl.paused) {
      videoEl.play().catch(() => {});
    }

    const ui = {
      root,
      stage,
      centerHud,
      centerBack,
      centerPlay,
      centerFwd,
      ccBox,
      ccText,
      menuPop,
      scrubWrap,
      fill,
      playBtn,
      muteBtn,
      time,
      ccBtn,
      qBtn,
      qTop,
      qMain,
      spdBtn,
      backTab,
      playMode: '',
      muteMode: '',
    };

    const initRate = videoEl.playbackRate || 1;
    const ctx = {
      win: pipWin,
      video: videoEl,
      parent,
      nextSibling,
      savedCss,
      placeholder,
      timer: null,
      obs: null,
      resizeObs: null,
      onVideoResize: null,
      hq: null,
      menu: null,
      lastMenuSig: '',
      cachedQ: null,
      lastQPoll: 0,
      scrubbing: false,
      slidingSpeed: false,
      speedMax: initRate > 4 ? 5 : initRate > 3 ? 4 : 3,
      switchingUntil: 0,
      ui,
    };
    customPip = ctx;

    // Click-outside + window blur auto-close for Quality / Speed popovers
    doc.addEventListener(
      'pointerdown',
      (ev) => {
        if (!ctx.menu) return;
        const t = ev.target;
        if (ui.menuPop.contains(t) || ui.qBtn.contains(t) || ui.spdBtn.contains(t)) {
          return;
        }
        setPipMenu(ctx, null);
        updateCustomPipUi(false);
      },
      true
    );
    pipWin.addEventListener('blur', () => {
      if (ctx.menu) {
        setPipMenu(ctx, null);
        updateCustomPipUi(false);
      }
    });

    const togglePlay = (e) => {
      if (e) e.stopPropagation();
      if (videoEl.paused) videoEl.play().catch(() => {});
      else videoEl.pause();
      updateCustomPipUi(false);
      emitState(true);
    };
    const seekBy = (delta, e) => {
      if (e) e.stopPropagation();
      const dur = Number.isFinite(videoEl.duration) ? videoEl.duration : (videoEl.currentTime || 0) + Math.max(0, delta);
      videoEl.currentTime = Math.max(0, Math.min(dur, (videoEl.currentTime || 0) + delta));
      updateCustomPipUi(false);
    };

    ui.playBtn.onclick = togglePlay;
    ui.centerPlay.onclick = togglePlay;
    ui.centerBack.onclick = (e) => seekBy(-10, e);
    ui.centerFwd.onclick = (e) => seekBy(10, e);
    stage.onclick = () => {
      if (ctx.menu) {
        setPipMenu(ctx, null);
        updateCustomPipUi(false);
        return;
      }
      togglePlay();
    };
    ui.muteBtn.onclick = (e) => {
      e.stopPropagation();
      videoEl.muted = !videoEl.muted;
      updateCustomPipUi(false);
    };
    ui.ccBtn.onclick = (e) => {
      e.stopPropagation();
      toggleCaptions(videoEl);
    };
    ui.qBtn.onclick = (e) => {
      e.stopPropagation();
      if (ui.qBtn.disabled) return;
      setPipMenu(ctx, ctx.menu === 'quality' ? null : 'quality');
      updateCustomPipUi(false);
    };
    ui.spdBtn.onclick = (e) => {
      e.stopPropagation();
      setPipMenu(ctx, ctx.menu === 'speed' ? null : 'speed');
      updateCustomPipUi(false);
    };
    ui.backTab.onclick = (e) => {
      e.stopPropagation();
      restoreFromCustomPip();
    };

    // Ultra-smooth 60fps scrubber: instant visual fill + throttled video seek (zero lag!)
    let lastSeekCommitTs = 0;
    let pendingSeekSec = 0;
    const updateScrubVisual = (clientX, forceCommit) => {
      const rect = ui.scrubWrap.getBoundingClientRect();
      if (rect.width <= 0 || !Number.isFinite(videoEl.duration) || videoEl.duration <= 0) return;
      const frac = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
      pendingSeekSec = frac * videoEl.duration;
      ui.fill.style.width = `${(frac * 100).toFixed(2)}%`;
      ui.time.textContent = `${fmtTime(pendingSeekSec)} / ${fmtTime(videoEl.duration)}`;
      const now = performance.now();
      if (forceCommit || now - lastSeekCommitTs >= 85) {
        lastSeekCommitTs = now;
        videoEl.currentTime = pendingSeekSec;
      }
    };
    ui.scrubWrap.addEventListener('pointerdown', (e) => {
      e.stopPropagation();
      ctx.scrubbing = true;
      ui.scrubWrap.setPointerCapture(e.pointerId);
      updateScrubVisual(e.clientX, true);
    });
    ui.scrubWrap.addEventListener('pointermove', (e) => {
      if (ctx.scrubbing) updateScrubVisual(e.clientX, false);
    });
    const endScrub = (e) => {
      if (!ctx.scrubbing) return;
      ctx.scrubbing = false;
      updateScrubVisual(e.clientX, true);
    };
    ui.scrubWrap.addEventListener('pointerup', endScrub);
    ui.scrubWrap.addEventListener('pointercancel', () => {
      ctx.scrubbing = false;
    });

    // Keyboard shortcuts inside the PiP window
    pipWin.addEventListener('keydown', (ev) => {
      if (ev.key === 'Escape' && ctx.menu) {
        setPipMenu(ctx, null);
        updateCustomPipUi(false);
      } else if (ev.code === 'Space' || ev.key.toLowerCase() === 'k') {
        ev.preventDefault();
        togglePlay();
      } else if (ev.key === 'ArrowLeft') {
        ev.preventDefault();
        seekBy(-5);
      } else if (ev.key === 'ArrowRight') {
        ev.preventDefault();
        seekBy(5);
      } else if (ev.key.toLowerCase() === 'c') {
        ev.preventDefault();
        toggleCaptions(videoEl);
      } else if (ev.key.toLowerCase() === 'm') {
        ev.preventDefault();
        videoEl.muted = !videoEl.muted;
        updateCustomPipUi(false);
      }
    });

    // Fit subtitles only on actual resize / aspect changes (cleaned up on PiP close!)
    ctx.onVideoResize = () => syncVideoOverlayBounds(ctx);
    if (typeof pipWin.ResizeObserver === 'function') {
      try {
        ctx.resizeObs = new pipWin.ResizeObserver(() => syncVideoOverlayBounds(ctx));
        ctx.resizeObs.observe(stage);
      } catch (_) {}
    }
    pipWin.addEventListener('resize', ctx.onVideoResize);
    videoEl.addEventListener('resize', ctx.onVideoResize);

    // Observe YouTube captions in real time + lightweight 180ms timer inside visible pipWin
    const capHost = document.querySelector('.ytp-caption-window-container') || document.getElementById('movie_player');
    if (capHost && typeof MutationObserver === 'function') {
      try {
        ctx.obs = new MutationObserver(() => {
          if (!ctx.scrubbing && !ctx.slidingSpeed) updateCustomPipUi(false);
        });
        ctx.obs.observe(capHost, { childList: true, subtree: true, characterData: true });
      } catch (_) {}
    }
    ctx.timer = pipWin.setInterval(() => {
      applyForcedRate();
      if (!ctx.scrubbing && !ctx.slidingSpeed) {
        updateCustomPipUi(false);
      }
    }, 180);

    pipWin.addEventListener('pagehide', () => restoreFromCustomPip(), { once: true });

    ctx.hq = createHqScaler(pipWin, videoEl, hqCanvas);
    syncVideoOverlayBounds(ctx);
    updateCustomPipUi(true);
    emitState(true);
  }

  function enterPipSynchronously(videoEl) {
    if (!videoEl) return;
    if (window.documentPictureInPicture && typeof window.documentPictureInPicture.requestWindow === 'function') {
      const vw = videoEl.videoWidth || 16;
      const vh = videoEl.videoHeight || 9;
      const aspect = Math.max(0.55, Math.min(2.4, vw / vh));
      const w = 520;
      const h = Math.round(w / aspect);
      window.documentPictureInPicture
        .requestWindow({ width: w, height: h })
        .then((pipWin) => {
          try {
            setupCustomPipWindow(pipWin, videoEl);
          } catch (_) {
            try { pipWin.close(); } catch (__) {}
          }
        })
        .catch(() => {
          try {
            videoEl.disablePictureInPicture = false;
            videoEl.removeAttribute('disablepictureinpicture');
          } catch (_) {}
          videoEl.requestPictureInPicture().then(() => emitState(true)).catch(() => {});
        });
      return;
    }
    try {
      videoEl.disablePictureInPicture = false;
      videoEl.removeAttribute('disablepictureinpicture');
    } catch (_) {}
    videoEl.requestPictureInPicture().then(() => emitState(true)).catch(() => {});
  }

  function exitPipSilently() {
    if (customPip) {
      restoreFromCustomPip();
      return;
    }
    if (document.pictureInPictureElement) {
      document.exitPictureInPicture().then(() => emitState(true)).catch(() => {});
    }
  }

  function syncAutoPipHandler() {
    if (!('mediaSession' in navigator)) return;
    try {
      if (autoPipEnabled) {
        navigator.mediaSession.setActionHandler('enterpictureinpicture', () => {
          const picked = pickPrimaryMedia();
          if (picked && picked.isVideo && !picked.el.paused && !isPipActive()) {
            enterPipSynchronously(picked.el);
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
    window.postMessage(
      {
        __lucentMedia: 'STATE',
        payload: {
          isVideo: picked.isVideo,
          playing: !el.paused && !el.ended,
          title: (document.title || '').slice(0, 160),
          playbackRate: Number((el.playbackRate || 1.0).toFixed(2)),
          pipActive: isPipActive(),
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
        setPlaybackSpeed(cmd.value);
        break;
      }
      case 'set_quality': {
        applyQuality(String(cmd.value || 'auto'));
        break;
      }
      case 'toggle_cc': {
        toggleCaptions(picked && picked.isVideo ? picked.el : null);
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
        exitPipSilently();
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
  // user activation so Document Picture-in-Picture opens with zero Chrome shortcut conflicts!
  window.addEventListener(
    'keydown',
    (ev) => {
      if (!ev.isTrusted) return;
      if (ev.key === 'F20' || ev.code === 'F20' || ev.keyCode === 131) {
        ev.preventDefault();
        ev.stopPropagation();
        if (isPipActive()) {
          exitPipSilently();
          return;
        }
        const picked = pickPrimaryMedia();
        if (picked && picked.isVideo) {
          enterPipSynchronously(picked.el);
        }
      }
    },
    true
  );

  window.addEventListener('beforeunload', () => restoreFromCustomPip());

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
  document.addEventListener('loadedmetadata', () => {
    applyForcedRate();
    if (customPip && customPip.win && !customPip.win.closed) {
      customPip.win.document.title = (document.title || 'Lucent PiP').replace(/ - YouTube$/, '');
      customPip.cachedQ = null;
      syncVideoOverlayBounds(customPip);
      if (customPip.hq) customPip.hq.redraw();
      updateCustomPipUi(true);
    }
  }, true);
  document.addEventListener('enterpictureinpicture', () => emitState(true), true);
  document.addEventListener('leavepictureinpicture', () => emitState(true), true);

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
