//! Lightweight VI2 frame presentation telemetry for Switch 2 native titles (`applet.000.402.4`, `cmd == 11`).

use core::sync::atomic::{AtomicU32, Ordering};

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq};
use crate::prof::SpinLock;

static SW2_PRESENTS: AtomicU32 = AtomicU32::new(0);
static STATE: SpinLock<WindowState> = SpinLock::new(WindowState::new());

struct WindowState {
    started: bool,
    last_tick: u64,
    win_start_tick: u64,
    win_frames: u32,
    dt_max_us: u32,
    over50: u32,
}

enum TelemetryEvent {
    FirstPresent(u64),
    WindowReport { total: u32, fps: f64, dt_max_us: u32, over50: u32 },
}

impl WindowState {
    const fn new() -> Self {
        Self { started: false, last_tick: 0, win_start_tick: 0, win_frames: 0, dt_max_us: 0, over50: 0 }
    }

    fn record_tick(&mut self, now: u64, freq: u64) -> Option<TelemetryEvent> {
        let freq = freq.max(1);
        if !self.started {
            self.started = true;
            self.last_tick = now;
            self.win_start_tick = now;
            let total = SW2_PRESENTS.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = total;
            return Some(TelemetryEvent::FirstPresent(now.saturating_mul(1000) / freq));
        }

        let dt_us = now.saturating_sub(self.last_tick).saturating_mul(1_000_000) / freq;
        if dt_us < 5_000 {
            return None;
        }

        self.last_tick = now;
        let total = SW2_PRESENTS.fetch_add(1, Ordering::Relaxed) + 1;
        let dt_us_u32 = u32::try_from(dt_us).unwrap_or(u32::MAX);
        self.win_frames = self.win_frames.saturating_add(1);
        if dt_us_u32 > self.dt_max_us {
            self.dt_max_us = dt_us_u32;
        }
        if dt_us > 50_000 {
            self.over50 = self.over50.saturating_add(1);
        }

        let win_us = now.saturating_sub(self.win_start_tick).saturating_mul(1_000_000) / freq;
        if win_us >= 5_000_000 && self.win_frames > 0 {
            let fps = (self.win_frames as f64) * 1_000_000.0 / (win_us as f64);
            let event = TelemetryEvent::WindowReport { total, fps, dt_max_us: self.dt_max_us, over50: self.over50 };
            self.win_start_tick = now;
            self.win_frames = 0;
            self.dt_max_us = 0;
            self.over50 = 0;
            return Some(event);
        }
        None
    }
}

/// Returns the total collapsed Switch 2 VI2 frame presentations observed so far.
#[allow(dead_code)]
pub(crate) fn total_presents() -> u32 {
    SW2_PRESENTS.load(Ordering::Relaxed)
}

/// Records one Switch 2 native IPC response and logs 5-second FPS/frame-pacing summaries for VI2 QueueBuffer.
pub(crate) fn note_ipc(is_switch2: bool, who: &str, cmd: u32, rc: u32, result: u32) {
    if !is_switch2 || rc != 0 || result != 0 || who != "applet.000.402.4" || cmd != 11 {
        return;
    }
    let now = arm_get_system_tick();
    let freq = arm_get_system_tick_freq().max(1);
    let event = STATE.lock().record_tick(now, freq);

    match event {
        Some(TelemetryEvent::FirstPresent(ms)) => {
            crate::shims::core::log_rust(format_args!("[sw2-vi2] first present at {ms}ms"));
        }
        Some(TelemetryEvent::WindowReport { total, fps, dt_max_us, over50 }) => {
            crate::shims::core::log_rust(format_args!(
                "[sw2-vi2] presents={} fps={:.1} dt_max={:.1}ms over50ms={}",
                total,
                fps,
                f64::from(dt_max_us) / 1000.0,
                over50
            ));
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_5ms_bursts_collapse_to_true_frame_rate() {
        let mut st = WindowState::new();
        let freq = 1_000_000u64;
        assert!(matches!(st.record_tick(1_000_000, freq), Some(TelemetryEvent::FirstPresent(1000))));
        let mut report = None;
        for frame in 1..=300u64 {
            let base = 1_000_000 + frame * 16_667;
            // Simulate 23 rapid sub-5ms IPC polls per frame: only the first >=5ms advances frame count.
            for sub in 0..23u64 {
                if let Some(ev) = st.record_tick(base + sub * 50, freq) {
                    report = Some(ev);
                }
            }
        }
        match report {
            Some(TelemetryEvent::WindowReport { fps, dt_max_us, over50, .. }) => {
                assert!((fps - 60.0).abs() < 0.2, "expected ~60 fps, got {fps}");
                assert_eq!(dt_max_us, 16_667);
                assert_eq!(over50, 0);
            }
            _ => panic!("expected 5-second window report"),
        }
    }
}
