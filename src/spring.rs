//! Clean-room damped harmonic oscillator spring physics for silky 60+ FPS UI transitions.
//! Zero heap allocation, zero dependencies, and automatic rest detection (`is_settled`) so idle CPU stays 0%.

#[derive(Copy, Clone, Debug)]
pub struct Spring {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    pub const fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            pos: initial,
            vel: 0.0,
            target: initial,
            stiffness,
            damping,
        }
    }

    /// Snappy spring for popups (slight organic spring settle in ~180 ms).
    pub const fn popup(initial: f32) -> Self {
        Self::new(initial, 430.0, 29.0)
    }

    /// Silky spring for dock auto-hide reveal / hide slide.
    pub const fn dock_slide(initial: f32) -> Self {
        Self::new(initial, 340.0, 31.0)
    }

    /// Crisp Dynamic-Island-style spring for floating OSD alert pills.
    pub const fn osd(initial: f32) -> Self {
        Self::new(initial, 480.0, 31.0)
    }

    /// Liquid magnification wave spring for dock app icons.
    pub const fn icon_mag(initial: f32) -> Self {
        Self::new(initial, 390.0, 27.0)
    }

    pub fn snap(&mut self, value: f32) {
        self.pos = value;
        self.target = value;
        self.vel = 0.0;
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn is_settled(&self) -> bool {
        (self.pos - self.target).abs() < 0.0012 && self.vel.abs() < 0.004
    }

    /// Advances the spring by `dt` seconds using clamped semi-implicit Euler substeps
    /// (guaranteed unconditionally stable even if Windows stalls a frame).
    /// Returns `true` if the position changed.
    pub fn step(&mut self, dt: f32) -> bool {
        if !dt.is_finite() {
            return false;
        }
        if !self.pos.is_finite() || !self.vel.is_finite() || !self.target.is_finite() {
            let safe = if self.target.is_finite() {
                self.target
            } else {
                0.0
            };
            self.snap(safe);
            return true;
        }
        if self.is_settled() {
            let changed = (self.pos - self.target).abs() > 0.0;
            self.pos = self.target;
            self.vel = 0.0;
            return changed;
        }

        let clamped_dt = dt.clamp(0.001, 0.05);
        // Split into <= 8ms substeps for rock-solid accuracy at any stiffness
        let substeps = ((clamped_dt / 0.008).ceil() as usize).clamp(1, 8);
        let h = clamped_dt / substeps as f32;
        for _ in 0..substeps {
            let force = -self.stiffness * (self.pos - self.target) - self.damping * self.vel;
            self.vel += force * h;
            self.pos += self.vel * h;
        }

        if !self.pos.is_finite() || !self.vel.is_finite() {
            self.snap(self.target);
            return true;
        }
        if self.is_settled() {
            self.pos = self.target;
            self.vel = 0.0;
        }
        true
    }
}
