# Privacy Policy — Lucent Media Bridge

**Developer:** ELith  
**Project:** [Lucent Rust](https://github.com/ELith03/lucent-rust)  
**Last updated:** December 21, 2026

## Zero Data Collection

**Lucent Media Bridge does not collect, store, log, sell, or transmit any user data to any external server or third party.**

## How the Extension Works

1. **Localhost-only communication (`127.0.0.1:47621`):**  
   When a browser tab is playing HTML5 `<video>` or `<audio>`, the extension sends the active media player's playback metadata (playing state, tab title, playback speed, video quality level, closed-caption status/active caption text, and Picture-in-Picture state) **strictly to the user's own local Windows desktop application (`lucent-rust.exe`) on `http://127.0.0.1:47621`**.
2. **No remote network requests:**  
   The extension never makes requests to any internet host, analytics service, crash reporter, or third-party API.
3. **No persistent storage:**  
   The extension does not store browsing history, cookies, form data, or personal information locally or remotely.
4. **Permissions used:**
   - `tabs`: Used strictly to focus/activate the exact tab playing media when the user clicks the Floating Media Pill in Lucent Rust.
   - `host_permissions` (`http://127.0.0.1:47621/*`): Used strictly to communicate with the local Lucent Rust desktop app on the user's own machine.
   - Content scripts (`<all_urls>`): Used strictly to interact with HTML5 `<video>` / `<audio>` elements (playback rate, quality, `[CC]` subtitles, and Picture-in-Picture) when media is present on the page.

## Contact

Questions or privacy inquiries can be opened at:  
https://github.com/ELith03/lucent-rust/issues
