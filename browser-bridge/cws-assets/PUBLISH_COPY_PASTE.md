# Chrome Web Store Publishing Kit — Lucent Media Bridge

Everything is pre-built and ready. Just pay the one-time $5 Google developer fee, upload the `.zip` + images, and paste the fields below!

---

## Step 1 — Register & Pay ($5 one-time)
1. Open: https://chrome.google.com/webstore/devconsole
2. Sign in with your Google account and pay the **$5 USD one-time registration fee**.
3. Under **Account** tab:
   - **Publisher / Developer Name:** `ELith`
   - **Contact Email:** *(your email — click Verify)*

---

## Step 2 — Upload Package
1. Click **Items** → **+ New Item**.
2. Upload:
   `lucent-media-bridge-v1.0.0.zip` *(in this exact folder)*

---

## Step 3 — Store Listing (Copy & Paste)

- **Title:** `Lucent Media Bridge`
- **Summary (≤132 chars):**
  `Connects browser media tabs to Lucent Rust on Windows 11 for exact tab jump, 0.5x–5x speed, HD quality, [CC] captions, and PiP.`
- **Description:**
```
Lucent Media Bridge is the official ultra-lightweight companion extension for Lucent Rust (a pure-Rust Liquid-Glass floating dock & Dynamic-Island media pill for Windows 11).

What it unlocks in Lucent Rust's Floating Media Pill:
• Exact Tab Jump — Click the floating media pill from anywhere in Windows to restore your browser and jump straight to the exact playing tab.
• 0.5x–5.0x Playback Speed — Smooth speed slider, ±0.25x steppers, quick presets, and configurable max speed limit (up to 5.0x) that stays locked seamlessly across ads and seeks.
• Video Quality Picker — View and switch YouTube resolutions (Auto, 4K, 1440p, 1080p, 720p, 480p) directly from the floating pill.
• [CC] Subtitles Detection & Toggle — Live caption status badge, 1-click CC toggle, and optional live caption mirroring.
• Picture-in-Picture (PiP) — 1-click PiP toggle plus automatic PiP support when switching away from a playing video.

Privacy & Performance:
• 100% local communication only (http://127.0.0.1:47621) with your local lucent-rust.exe desktop app.
• Zero remote network requests, zero tracking, zero analytics, zero stored user data.
• Open source under MIT license: https://github.com/ELith03/lucent-rust
```
- **Category:** `Tools` (or `Productivity`)
- **Language:** `English`
- **Store Icon (`128×128`):** Upload `../icons/icon128.png`
- **Screenshots (`1280×800`):**
  1. Upload `cws-screenshot-1-1280x800.png`
  2. Upload `cws-screenshot-2-1280x800.png`
- **Small Promo Tile (`440×280`):** Upload `cws-promo-small-440x280.png`
- **Homepage URL:** `https://github.com/ELith03/lucent-rust`
- **Support URL:** `https://github.com/ELith03/lucent-rust/issues`

---

## Step 4 — Privacy Tab (Important for Fast Approval!)

- **Single Purpose Description:**
  `Connects active HTML5 audio/video browser tabs to the user's local Lucent Rust Windows desktop media pill over 127.0.0.1 to control playback speed, video quality, closed captions, Picture-in-Picture, and tab focus.`
- **`tabs` Permission Justification:**
  `Used solely to activate and focus the exact browser tab currently playing media when the user clicks the Floating Media Pill in the local Lucent Rust desktop app.`
- **Host Permissions (`http://127.0.0.1:47621/*` and `<all_urls>` content scripts) Justification:**
  `http://127.0.0.1:47621/* is used exclusively to communicate with the user's local Lucent Rust desktop app on loopback (no external servers). Content scripts match <all_urls> because users watch HTML5 videos/audio on any website and need speed, [CC], and PiP control universally; the script stays completely idle on pages without <video> or <audio> elements.`
- **Remote Code:** Select **No, I am not using remote code**.
- **Data Usage:** Leave ALL data-collection checkboxes **UNCHECKED** and check all 3 certification boxes (zero data collected or sold).
- **Privacy Policy URL:**
  `https://github.com/ELith03/lucent-rust/blob/main/browser-bridge/PRIVACY.md`

---

## Step 5 — Submit!
Click **Save Draft** → **Submit for Review**. Google normally approves in **1–3 days**. Once approved, send me the live Chrome Web Store URL and I'll wire it right into Lucent Rust's `Setup Extension` button for true 1-click install!
