//! Dynamic-Island-style floating OSD (On-Screen Display) alert pill state.
//! Triggers cleanly on Volume, Mute, Brightness, Charging, Caps Lock, Energy Saver, Night Light, and DND
//! changes, springing above the dock for ~1.6s and freeing its pixel buffer immediately on hide (0 MB idle).

use std::time::Instant;

use crate::spring::Spring;

#[derive(Clone, Debug, PartialEq)]
pub enum OsdKind {
    Volume { pct: u32, muted: bool },
    Brightness { pct: u32 },
    Charging { plugged: bool, pct: u32 },
    CapsLock { on: bool },
    NumLock { on: bool },
    Dnd { on: bool },
    EnergySaver { on: bool },
    NightLight { on: bool },
    KeepAwake { label: String },
    AiQuota { label: String, low: bool },
}

pub struct OsdState {
    pub active: bool,
    pub kind: Option<OsdKind>,
    pub spring: Spring, // 0.0 = hidden below/transparent, 1.0 = fully revealed
    pub expires_at: Instant,
    pub last_charging: bool,
    pub last_vol: (u32, bool),
    pub initialized: bool,
}

impl OsdState {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            active: false,
            kind: None,
            spring: Spring::osd(0.0),
            expires_at: now,
            last_charging: false,
            last_vol: (50, false),
            initialized: false,
        }
    }

    pub fn show(&mut self, kind: OsdKind, duration_ms: u64) {
        self.kind = Some(kind);
        self.active = true;
        self.spring.set_target(1.0);
        self.expires_at = Instant::now() + std::time::Duration::from_millis(duration_ms);
    }

    /// Advances OSD visibility timer and spring physics.
    /// Returns `(is_active, spring_moved, just_finished_hiding)`.
    pub fn step(&mut self, dt: f32) -> (bool, bool, bool) {
        if !self.active {
            return (false, false, false);
        }
        if self.spring.target > 0.5 && Instant::now() >= self.expires_at {
            self.spring.set_target(0.0);
        }
        let moved = self.spring.step(dt);
        if self.spring.target < 0.5 && (self.spring.pos <= 0.005 || self.spring.is_settled()) {
            self.active = false;
            self.kind = None;
            self.spring.snap(0.0);
            return (false, false, true);
        }
        (true, moved, false)
    }
}
