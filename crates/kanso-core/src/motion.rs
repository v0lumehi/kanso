//! Analytic animation primitives (EaseOut + damped Spring) without std dependencies.

#[derive(Copy, Clone, Debug)]
pub struct AnimValue {
    pub current: f32,
    pub target: f32,
    start: f32,
    elapsed: f32,
    duration: f32,
}

impl AnimValue {
    pub const fn new(initial: f32, duration: f32) -> Self {
        Self {
            current: initial,
            target: initial,
            start: initial,
            elapsed: duration,
            duration,
        }
    }

    pub fn set_immediate(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.start = value;
        self.elapsed = self.duration;
    }

    pub fn set_target(&mut self, target: f32, duration: f32) {
        if (target - self.target).abs() < 1e-4 {
            return;
        }
        self.start = self.current;
        self.target = target;
        self.elapsed = 0.0;
        self.duration = if duration > 0.001 { duration } else { 0.001 };
    }

    pub fn step(&mut self, dt: f32) -> bool {
        if self.elapsed >= self.duration {
            if (self.current - self.target).abs() > 1e-4 {
                self.current = self.target;
                return true;
            }
            return false;
        }
        self.elapsed = (self.elapsed + dt.max(0.0)).min(self.duration);
        let t = (self.elapsed / self.duration).clamp(0.0, 1.0);
        // Smooth cubic ease-out
        let inv = 1.0 - t;
        let eased = 1.0 - inv * inv * inv;
        self.current = self.start + (self.target - self.start) * eased;
        true
    }

    pub fn is_animating(&self) -> bool {
        self.elapsed < self.duration || (self.current - self.target).abs() > 1e-4
    }
}

#[derive(Copy, Clone, Debug)]
pub struct SpringValue {
    pub value: f32,
    pub target: f32,
    velocity: f32,
    omega: f32,
    zeta: f32,
}

impl SpringValue {
    pub fn new(initial: f32, duration: f32, bounce: f32) -> Self {
        let d = duration.max(0.05);
        let omega = core::f32::consts::TAU / d;
        let zeta = (1.0 - bounce).clamp(0.15, 1.2);
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            omega,
            zeta,
        }
    }

    pub fn set_immediate(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let disp = self.value - self.target;
        if disp.abs() < 1e-3 && self.velocity.abs() < 1e-2 {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        // Semi-implicit Euler in small substeps for unconditional 120Hz/60Hz stability
        let dt = dt.clamp(0.0, 0.05);
        let steps = if dt > 0.01 { 2 } else { 1 };
        let h = dt / steps as f32;
        for _ in 0..steps {
            let x = self.value - self.target;
            let accel = -self.omega * self.omega * x - 2.0 * self.zeta * self.omega * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
        true
    }
}
