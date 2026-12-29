use std::time::Instant;

/// 120 Hz Damped Spring Physics Engine for Apple-Minimalist Dynamic Island transitions (#633)
#[derive(Debug, Clone, Copy)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32, // Higher = snappier Apple spring (~280-360)
    pub damping: f32,   // Critical/slightly underdamped (~26-32)
}

impl Spring1D {
    pub fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
        }
    }

    pub fn step(&mut self, dt_secs: f32) -> f32 {
        let dt = dt_secs.clamp(0.0005, 0.05);
        let force = -self.stiffness * (self.value - self.target);
        let damp = -self.damping * self.velocity;
        let accel = force + damp;
        self.velocity += accel * dt;
        self.value += self.velocity * dt;
        self.value
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.05 && self.velocity.abs() < 0.1
    }
}

#[derive(Debug, Clone)]
pub struct UiFrameBenchmark {
    pub frames_simulated: usize,
    pub avg_frame_us: f64,
    pub max_frame_us: f64,
    pub target_120hz_budget_us: f64,
    pub passes_120hz: bool,
    pub final_width: f32,
}

/// Benchmarks 120 Hz Dynamic Island spring physics + ambient orb wave + click ripple math
pub fn benchmark_120hz_ui_pacing(frames: usize) -> UiFrameBenchmark {
    let mut pill_w = Spring1D::new(168.0, 320.0, 28.0);
    let mut pill_h = Spring1D::new(38.0, 320.0, 28.0);
    let mut ripple_r = Spring1D::new(0.0, 240.0, 22.0);
    pill_w.target = 420.0;
    pill_h.target = 210.0;
    ripple_r.target = 34.0;

    let dt = 1.0 / 120.0;
    let mut total_us = 0.0_f64;
    let mut max_us = 0.0_f64;

    for i in 0..frames {
        let t0 = Instant::now();
        let w = pill_w.step(dt);
        let h = pill_h.step(dt);
        let r = ripple_r.step(dt);
        // Simulate 16-ring fluid orb radial gradient vertices + frosted alpha calculation
        let phase = i as f32 * dt * 2.4;
        let mut accum = 0.0_f32;
        for k in 0..32 {
            let a = (k as f32 / 32.0) * std::f32::consts::TAU;
            accum += (a + phase).sin() * (w * 0.001) + (h * 0.001) + r * 0.001;
        }
        std::hint::black_box(accum);
        let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        total_us += us;
        if us > max_us {
            max_us = us;
        }
    }

    let avg_us = total_us / frames.max(1) as f64;
    let budget = 8333.33; // 1000/120 ms = 8.33 ms = 8333 us
    UiFrameBenchmark {
        frames_simulated: frames,
        avg_frame_us: avg_us,
        max_frame_us: max_us,
        target_120hz_budget_us: budget,
        passes_120hz: avg_us < budget && max_us < budget,
        final_width: pill_w.value,
    }
}
