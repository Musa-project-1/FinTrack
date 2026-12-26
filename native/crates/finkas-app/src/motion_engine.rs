use std::collections::VecDeque;

// ── Easing & Formatting Helpers ───────────────────────────────────────────────

/// Web `hybrid-motion.ts` ease-out cubic: `1 - (1 - t)^3`.
pub fn ease_out_cubic(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    let inv = 1.0 - c;
    1.0 - inv * inv * inv
}

/// Fast-out decel approximating `cubic-bezier(0.16, 1, 0.3, 1)` for KPI odometer.
pub fn ease_out_expo_like(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    if c >= 1.0 {
        1.0
    } else {
        1.0 - (1.0 - c).powf(4.2)
    }
}

/// Format an integer Rupiah amount with Indonesian dot separators.
/// Negative values ALWAYS use the true minus sign `−` (U+2212).
pub fn format_rupiah(amount: i64) -> String {
    let neg = amount < 0;
    let abs = amount.unsigned_abs();
    let digits = abs.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 5);
    if neg {
        out.push('−');
    }
    out.push_str("Rp ");
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

// ── KPI Count-Up Roll State ───────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct KpiRollState {
    pub start: i64,
    pub target: i64,
    pub current: i64,
    pub elapsed_ms: f32,
    pub duration_ms: f32,
    pub active: bool,
}

impl KpiRollState {
    pub fn new(initial: i64) -> Self {
        Self {
            start: initial,
            target: initial,
            current: initial,
            elapsed_ms: 0.0,
            duration_ms: 520.0,
            active: false,
        }
    }

    pub fn roll_from_zero(&mut self, target: i64) {
        self.start = (target as f32 * 0.22) as i64;
        self.target = target;
        self.current = self.start;
        self.elapsed_ms = 0.0;
        self.active = true;
    }

    pub fn set_immediate(&mut self, target: i64) {
        self.start = target;
        self.target = target;
        self.current = target;
        self.elapsed_ms = self.duration_ms;
        self.active = false;
    }

    pub fn roll_to(&mut self, target: i64) {
        if self.target == target {
            return;
        }
        self.start = self.current;
        self.target = target;
        self.elapsed_ms = 0.0;
        self.active = self.start != target;
    }

    /// Returns normalized roll impulse (1.0 -> 0.0) for vertical drum motion.
    pub fn tick(&mut self, dt_ms: f32, reduced_motion: bool) -> f32 {
        if !self.active {
            return 0.0;
        }
        if reduced_motion {
            self.set_immediate(self.target);
            return 0.0;
        }
        self.elapsed_ms += dt_ms;
        let t = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        let e = ease_out_cubic(t);
        let delta = (self.target - self.start) as f32;
        self.current = self.start + (delta * e).round() as i64;
        if t >= 1.0 {
            self.current = self.target;
            self.active = false;
            0.0
        } else {
            1.0 - e
        }
    }
}

// ── Liquid Save (Keel) State Machine ──────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiquidSavePhase {
    Idle = 0,
    Saving = 1,
    Done = 2,
    Error = 3,
}

#[derive(Debug, Clone)]
pub struct LiquidSaveMachine {
    pub phase: LiquidSavePhase,
    pub timer_ms: f32,
    pub will_fail: bool,
}

impl Default for LiquidSaveMachine {
    fn default() -> Self {
        Self {
            phase: LiquidSavePhase::Idle,
            timer_ms: 0.0,
            will_fail: false,
        }
    }
}

impl LiquidSaveMachine {
    pub const MIN_SAVING_MS: f32 = 420.0;
    pub const SETTLE_DONE_MS: f32 = 900.0;
    pub const HOLD_ERROR_MS: f32 = 900.0;

    pub fn trigger(&mut self, will_fail: bool) {
        if self.phase != LiquidSavePhase::Idle {
            return;
        }
        self.phase = LiquidSavePhase::Saving;
        self.timer_ms = 0.0;
        self.will_fail = will_fail;
    }

    /// Returns `true` if phase transitioned this tick.
    pub fn tick(&mut self, dt_ms: f32) -> bool {
        if self.phase == LiquidSavePhase::Idle {
            return false;
        }
        self.timer_ms += dt_ms;
        match self.phase {
            LiquidSavePhase::Saving if self.timer_ms >= Self::MIN_SAVING_MS => {
                self.phase = if self.will_fail {
                    LiquidSavePhase::Error
                } else {
                    LiquidSavePhase::Done
                };
                self.timer_ms = 0.0;
                true
            }
            LiquidSavePhase::Done if self.timer_ms >= Self::SETTLE_DONE_MS => {
                self.phase = LiquidSavePhase::Idle;
                self.timer_ms = 0.0;
                true
            }
            LiquidSavePhase::Error if self.timer_ms >= Self::HOLD_ERROR_MS => {
                self.phase = LiquidSavePhase::Idle;
                self.timer_ms = 0.0;
                true
            }
            _ => false,
        }
    }
}

// ── Toast Lifecycle Queue ─────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ToastEntry {
    pub id: i32,
    pub kind: i32, // 0=info, 1=success, 2=warning, 3=error
    pub title: String,
    pub message: String,
    pub action_label: String,
    pub remaining_ms: f32,
    pub total_ms: f32,
    pub hovered: bool,
}

impl ToastEntry {
    pub fn progress(&self) -> f32 {
        if self.total_ms <= 0.0 {
            0.0
        } else {
            (self.remaining_ms / self.total_ms).clamp(0.0, 1.0)
        }
    }
}

#[derive(Debug, Default)]
pub struct ToastQueue {
    next_id: i32,
    pub items: VecDeque<ToastEntry>,
}

impl ToastQueue {
    pub const DEFAULT_MS: f32 = 3500.0;
    pub const ACTION_MS: f32 = 8000.0;
    pub const MIN_REMAINING_AFTER_HOVER_MS: f32 = 120.0;
    pub const MAX_VISIBLE: usize = 3;

    pub fn push(&mut self, kind: i32, title: impl Into<String>, message: impl Into<String>, action: impl Into<String>) -> i32 {
        self.next_id += 1;
        let id = self.next_id;
        let action_label = action.into();
        let total_ms = if action_label.is_empty() {
            Self::DEFAULT_MS
        } else {
            Self::ACTION_MS
        };
        while self.items.len() >= Self::MAX_VISIBLE {
            self.items.pop_front();
        }
        self.items.push_back(ToastEntry {
            id,
            kind,
            title: title.into(),
            message: message.into(),
            action_label,
            remaining_ms: total_ms,
            total_ms,
            hovered: false,
        });
        id
    }

    pub fn dismiss(&mut self, id: i32) {
        self.items.retain(|t| t.id != id);
    }

    pub fn set_hovered(&mut self, id: i32, hovered: bool) {
        if let Some(t) = self.items.iter_mut().find(|t| t.id == id) {
            if t.hovered && !hovered && t.remaining_ms < Self::MIN_REMAINING_AFTER_HOVER_MS {
                t.remaining_ms = Self::MIN_REMAINING_AFTER_HOVER_MS;
            }
            t.hovered = hovered;
        }
    }

    pub fn tick(&mut self, dt_ms: f32) {
        for t in &mut self.items {
            if !t.hovered {
                t.remaining_ms -= dt_ms;
            }
        }
        self.items.retain(|t| t.remaining_ms > 0.0);
    }
}

// ── Kasi Mascot Engine ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KasiMood {
    Idle = 0,
    Curious = 1,
    Explain = 2,
    Petting = 3,
    Happy = 4,
    Celebrate = 5, // coin / celebrate star eyes
    Sleepy = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticleKind {
    Heart = 0,
    Coin = 1,
    Fish = 2,
    Star = 3,
    Note = 4,
}

#[derive(Debug, Clone)]
pub struct ParticleState {
    pub active: bool,
    pub kind: ParticleKind,
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub age_ms: f32,
    pub life_ms: f32,
    pub rot: f32,
    pub vrot: f32,
}

impl Default for ParticleState {
    fn default() -> Self {
        Self {
            active: false,
            kind: ParticleKind::Star,
            x: 0.0,
            y: 0.0,
            vx: 0.0,
            vy: 0.0,
            age_ms: 0.0,
            life_ms: 820.0,
            rot: 0.0,
            vrot: 0.0,
        }
    }
}

impl ParticleState {
    pub fn opacity(&self) -> f32 {
        if !self.active {
            return 0.0;
        }
        let t = (self.age_ms / self.life_ms).clamp(0.0, 1.0);
        if t < 0.2 {
            t / 0.2
        } else {
            (1.0 - (t - 0.2) / 0.8).max(0.0)
        }
    }
}

#[derive(Debug, Clone)]
pub struct KasiPose {
    pub body_y: f32,
    pub body_rot: f32,
    pub body_scale_x: f32,
    pub body_scale_y: f32,
    pub head_rot: f32,
    pub tail_rot: f32,
    pub ear_left_rot: f32,
    pub ear_right_rot: f32,
    pub bell_rot: f32,
    pub paw_left_y: f32,
    pub paw_right_y: f32,
    pub paw_right_rot: f32,
    pub zzz_phase: f32,
    pub blinking: bool,
    pub mouth_open: bool,
}

const QUIPS_BOOP: &[&str] = &[
    "Meow! Siap bantu cek kas!",
    "Boop! Ada iuran yang perlu dicatat?",
    "Halo bendahara! Semua aman terkendali.",
    "Hihi, jangan di-boop terus nanti pusing!",
];

const QUIPS_PET: &[&str] = &[
    "Purrr… nyaman sekali!",
    "Terima kasih elusannya!",
    "Makin semangat jaga buku kas!",
];

const QUIPS_COIN: &[&str] = &[
    "Kling! Rezeki kas bertambah!",
    "Mantap! Koin langsung masuk celengan!",
    "Berlian finansial untuk kas kita!",
];

const QUIPS_FISH: &[&str] = &[
    "Nyam nyam! Ikan favorit Kasi!",
    "Segar banget, terima kasih ya!",
];

const QUIPS_TRICK: &[&str] = &[
    "Mode detektif aktif! Audit siap!",
    "Kacamata terpasang — mari cek saldo!",
];

pub struct KasiEngine {
    pub mood: KasiMood,
    pub mood_timer_ms: f32,
    pub idle_ms: f32,
    pub affection: i32,
    pub visible: bool,
    pub halo_open: bool,
    pub hovered: bool,
    pub show_glasses: bool,
    pub speech_text: String,
    pub speech_timer_ms: f32,
    pub pupil_x: f32,
    pub pupil_y: f32,
    pub boop_timestamps_ms: VecDeque<f32>,
    pub clock_ms: f32,
    // One-shot action timers
    pub boop_ms: f32,
    pub dizzy_ms: f32,
    pub flip_ms: f32,
    pub hop_ms: f32,
    pub celebrate_reset_ms: f32,
    // Autonomous roaming
    pub roam_enabled: bool,
    pub roam_x: f32,
    pub roam_target_x: f32,
    pub roam_wait_ms: f32,
    pub walking: bool,
    // Parabolic treat throw (0 = coin, 1 = fish)
    pub treat_active: bool,
    pub treat_kind: i32,
    pub treat_progress: f32,
    pub treat_ms: f32,
    pub particles: Vec<ParticleState>,
    quip_counter: usize,
}

impl Default for KasiEngine {
    fn default() -> Self {
        Self {
            mood: KasiMood::Idle,
            mood_timer_ms: 0.0,
            idle_ms: 0.0,
            affection: 35,
            visible: true,
            halo_open: false,
            hovered: false,
            show_glasses: false,
            speech_text: String::new(),
            speech_timer_ms: 0.0,
            pupil_x: 0.0,
            pupil_y: 0.0,
            boop_timestamps_ms: VecDeque::new(),
            clock_ms: 0.0,
            boop_ms: 0.0,
            dizzy_ms: 0.0,
            flip_ms: 0.0,
            hop_ms: 0.0,
            celebrate_reset_ms: 0.0,
            roam_enabled: false,
            roam_x: 0.0,
            roam_target_x: 0.0,
            roam_wait_ms: 3600.0,
            walking: false,
            treat_active: false,
            treat_kind: 0,
            treat_progress: 0.0,
            treat_ms: 0.0,
            particles: vec![ParticleState::default(); 6],
            quip_counter: 0,
        }
    }
}

impl KasiEngine {
    pub const SLEEP_AFTER_MS: f32 = 24_000.0;
    pub const DIZZY_WINDOW_MS: f32 = 1_600.0;
    pub const DIZZY_THRESHOLD: usize = 4;
    pub const FLIP_DURATION_MS: f32 = 780.0;
    pub const BOOP_DURATION_MS: f32 = 480.0;
    pub const DIZZY_DURATION_MS: f32 = 620.0;
    pub const HOP_DURATION_MS: f32 = 640.0;
    pub const TREAT_DURATION_MS: f32 = 620.0;

    pub fn has_high_freq_motion(&self) -> bool {
        self.boop_ms > 0.0
            || self.dizzy_ms > 0.0
            || self.flip_ms > 0.0
            || self.hop_ms > 0.0
            || self.treat_active
            || self.walking
            || self.particles.iter().any(|p| p.active)
    }

    pub fn has_active_animation(&self) -> bool {
        self.has_high_freq_motion()
            || self.speech_timer_ms > 0.0
            || self.mood_timer_ms > 0.0
            || self.celebrate_reset_ms > 0.0
            || self.hovered
    }

    /// Clean settled neutral pose used once when transitioning from active motion into 0% CPU rest.
    pub fn resting_pose(&self) -> KasiPose {
        KasiPose {
            body_y: 0.0,
            body_rot: 0.0,
            body_scale_x: 1.0,
            body_scale_y: 1.0,
            head_rot: 0.0,
            tail_rot: if self.mood == KasiMood::Sleepy { 18.0 } else { 2.5 },
            ear_left_rot: 0.0,
            ear_right_rot: 0.0,
            bell_rot: 0.0,
            paw_left_y: 0.0,
            paw_right_y: 0.0,
            paw_right_rot: 0.0,
            zzz_phase: 0.0,
            blinking: false,
            mouth_open: false,
        }
    }

    pub fn slow_idle(&self, reduced_motion: bool) -> bool {
        reduced_motion || self.is_sleeping_idle()
    }

    pub fn is_sleeping_idle(&self) -> bool {
        self.mood == KasiMood::Sleepy
            && !self.has_high_freq_motion()
            && self.speech_timer_ms <= 0.0
            && !self.hovered
    }

    pub fn launch_treat(&mut self, kind: i32) {
        self.treat_active = true;
        self.treat_kind = kind;
        self.treat_ms = 0.0;
        self.treat_progress = 0.0;
    }

    fn pick_quip(&mut self, list: &[&str]) -> String {
        let idx = self.quip_counter % list.len();
        self.quip_counter = self.quip_counter.wrapping_add(1);
        list[idx].to_string()
    }

    pub fn say(&mut self, text: impl Into<String>, duration_ms: f32) {
        self.speech_text = text.into();
        self.speech_timer_ms = duration_ms;
    }

    pub fn wake(&mut self) {
        self.idle_ms = 0.0;
        if self.mood == KasiMood::Sleepy {
            self.mood = KasiMood::Idle;
        }
    }

    pub fn set_pupil_toward(&mut self, mouse_x: f32, mouse_y: f32, kasi_cx: f32, kasi_cy: f32) {
        let dx = mouse_x - kasi_cx;
        let dy = mouse_y - kasi_cy;
        let dist = (dx * dx + dy * dy).sqrt().max(1.0);
        self.pupil_x = ((dx / dist) * 1.5).clamp(-1.5, 1.5);
        self.pupil_y = ((dy / dist) * 1.5).clamp(-1.5, 1.5);
    }

    pub fn spawn_burst(&mut self, kind: ParticleKind, count: usize) {
        let n = count.min(self.particles.len());
        for i in 0..n {
            let spread = (i as f32 - (n as f32 - 1.0) * 0.5) * 18.0;
            self.particles[i] = ParticleState {
                active: true,
                kind,
                x: spread * 0.35,
                y: -12.0,
                vx: spread * 1.4,
                vy: -56.0 - (i as f32) * 8.0,
                age_ms: 0.0,
                life_ms: 760.0 + (i as f32) * 60.0,
                rot: (i as f32 - 1.5) * 8.0,
                vrot: if i % 2 == 0 { 26.0 } else { -26.0 },
            };
        }
    }

    fn add_affection(&mut self, delta: i32) {
        self.affection = (self.affection + delta).clamp(0, 100);
        if self.affection >= 100 {
            self.mood = KasiMood::Celebrate;
            self.mood_timer_ms = 2200.0;
            self.flip_ms = Self::FLIP_DURATION_MS;
            self.celebrate_reset_ms = 960.0;
            self.spawn_burst(ParticleKind::Star, 5);
            self.say("100% Sayang! Salto kebahagiaan!", 2600.0);
        }
    }

    pub fn on_boop(&mut self) {
        self.wake();
        self.boop_ms = Self::BOOP_DURATION_MS;
        self.boop_timestamps_ms.push_back(self.clock_ms);
        while let Some(&ts) = self.boop_timestamps_ms.front() {
            if self.clock_ms - ts > Self::DIZZY_WINDOW_MS {
                self.boop_timestamps_ms.pop_front();
            } else {
                break;
            }
        }
        if self.boop_timestamps_ms.len() >= Self::DIZZY_THRESHOLD {
            self.dizzy_ms = Self::DIZZY_DURATION_MS;
            self.boop_timestamps_ms.clear();
            self.mood = KasiMood::Curious;
            self.mood_timer_ms = 1400.0;
            self.say("Aduh… Kasi jadi pusing nih!", 2200.0);
        } else {
            self.mood = KasiMood::Happy;
            self.mood_timer_ms = 1600.0;
            self.spawn_burst(ParticleKind::Note, 3);
            let q = self.pick_quip(QUIPS_BOOP);
            self.say(q, 2200.0);
        }
    }

    pub fn action_pet(&mut self) {
        self.wake();
        self.mood = KasiMood::Petting;
        self.mood_timer_ms = 2000.0;
        self.spawn_burst(ParticleKind::Heart, 4);
        let q = self.pick_quip(QUIPS_PET);
        self.say(q, 2300.0);
        self.add_affection(20);
    }

    pub fn action_coin(&mut self) {
        self.wake();
        self.mood = KasiMood::Celebrate;
        self.mood_timer_ms = 2000.0;
        self.hop_ms = Self::HOP_DURATION_MS;
        self.launch_treat(0);
        self.spawn_burst(ParticleKind::Coin, 4);
        let q = self.pick_quip(QUIPS_COIN);
        self.say(q, 2300.0);
        self.add_affection(25);
    }

    pub fn action_fish(&mut self) {
        self.wake();
        self.mood = KasiMood::Happy;
        self.mood_timer_ms = 1900.0;
        self.hop_ms = 540.0;
        self.launch_treat(1);
        self.spawn_burst(ParticleKind::Fish, 3);
        let q = self.pick_quip(QUIPS_FISH);
        self.say(q, 2200.0);
        self.add_affection(25);
    }

    pub fn action_flip(&mut self) {
        self.wake();
        self.mood = KasiMood::Celebrate;
        self.mood_timer_ms = 1400.0;
        self.flip_ms = Self::FLIP_DURATION_MS;
        self.spawn_burst(ParticleKind::Star, 5);
        self.say("Wuuush! Salto 360°!", 2000.0);
    }

    pub fn action_trick(&mut self) {
        self.wake();
        self.show_glasses = !self.show_glasses;
        if self.show_glasses {
            self.mood = KasiMood::Explain;
            self.mood_timer_ms = 5000.0;
            let q = self.pick_quip(QUIPS_TRICK);
            self.say(q, 2600.0);
        } else {
            self.mood = KasiMood::Idle;
            self.mood_timer_ms = 0.0;
            self.say("Kacamata disimpan dulu.", 1800.0);
        }
    }

    pub fn trigger_dues_settled(&mut self) {
        self.wake();
        self.mood = KasiMood::Celebrate;
        self.mood_timer_ms = 2200.0;
        self.flip_ms = Self::FLIP_DURATION_MS;
        self.launch_treat(0);
        self.spawn_burst(ParticleKind::Star, 5);
        self.say("Lunas! Stempel tercatat rapi!", 2500.0);
    }

    pub fn set_hovered(&mut self, hovered: bool) {
        self.hovered = hovered;
        if hovered {
            self.wake();
            if self.mood == KasiMood::Idle {
                self.mood = KasiMood::Curious;
            }
        } else if self.mood == KasiMood::Curious && self.mood_timer_ms <= 0.0 {
            self.mood = KasiMood::Idle;
        }
    }

    pub fn tick(&mut self, dt_ms: f32, reduced_motion: bool) -> KasiPose {
        self.clock_ms += dt_ms;

        // Timers
        if self.speech_timer_ms > 0.0 {
            self.speech_timer_ms = (self.speech_timer_ms - dt_ms).max(0.0);
        }
        if self.mood_timer_ms > 0.0 {
            self.mood_timer_ms = (self.mood_timer_ms - dt_ms).max(0.0);
            if self.mood_timer_ms <= 0.0 && !self.hovered {
                self.mood = if self.show_glasses {
                    KasiMood::Explain
                } else {
                    KasiMood::Idle
                };
            }
        }
        if self.celebrate_reset_ms > 0.0 {
            self.celebrate_reset_ms = (self.celebrate_reset_ms - dt_ms).max(0.0);
            if self.celebrate_reset_ms <= 0.0 && self.affection >= 100 {
                self.affection = 0;
            }
        }

        // Idle -> Sleepy after 24s
        if self.mood == KasiMood::Idle && !self.hovered && !self.halo_open {
            self.idle_ms += dt_ms;
            if self.idle_ms >= Self::SLEEP_AFTER_MS {
                self.mood = KasiMood::Sleepy;
            }
        } else if self.mood != KasiMood::Sleepy {
            self.idle_ms = 0.0;
        }

        self.boop_ms = (self.boop_ms - dt_ms).max(0.0);
        self.dizzy_ms = (self.dizzy_ms - dt_ms).max(0.0);
        self.flip_ms = (self.flip_ms - dt_ms).max(0.0);
        self.hop_ms = (self.hop_ms - dt_ms).max(0.0);

        // Parabolic treat throw lifecycle
        if self.treat_active {
            if reduced_motion {
                self.treat_active = false;
                self.treat_ms = 0.0;
                self.treat_progress = 0.0;
            } else {
                self.treat_ms += dt_ms;
                if self.treat_ms >= Self::TREAT_DURATION_MS {
                    let impact_kind = if self.treat_kind == 1 {
                        ParticleKind::Heart
                    } else {
                        ParticleKind::Star
                    };
                    self.treat_active = false;
                    self.treat_ms = 0.0;
                    self.treat_progress = 0.0;
                    self.spawn_burst(impact_kind, 4);
                } else {
                    self.treat_progress = (self.treat_ms / Self::TREAT_DURATION_MS).clamp(0.0, 1.0);
                }
            }
        }

        // Particle physics
        for p in &mut self.particles {
            if !p.active {
                continue;
            }
            p.age_ms += dt_ms;
            if p.age_ms >= p.life_ms || reduced_motion {
                p.active = false;
                continue;
            }
            let dt_s = dt_ms / 1000.0;
            p.x += p.vx * dt_s;
            p.y += p.vy * dt_s;
            p.vy += 45.0 * dt_s;
            p.rot += p.vrot * dt_s;
        }

        // Autonomous gentle roaming across bottom dock
        if self.roam_enabled && !reduced_motion && !self.halo_open && !self.hovered && self.mood == KasiMood::Idle {
            if self.walking {
                let dir = (self.roam_target_x - self.roam_x).signum();
                let step = 88.0 * (dt_ms / 1000.0);
                if (self.roam_target_x - self.roam_x).abs() <= step {
                    self.roam_x = self.roam_target_x;
                    self.walking = false;
                    self.roam_wait_ms = 3400.0 + ((self.clock_ms as u32 % 2000) as f32);
                } else {
                    self.roam_x += dir * step;
                }
            } else {
                self.roam_wait_ms -= dt_ms;
                if self.roam_wait_ms <= 0.0 {
                    // Gently stroll between 0 and -120px from right dock
                    let cycle = ((self.clock_ms / 1000.0).sin() * 0.5 + 0.5) * -120.0;
                    self.roam_target_x = cycle.clamp(-140.0, 0.0);
                    self.walking = (self.roam_target_x - self.roam_x).abs() > 8.0;
                }
            }
        } else {
            self.walking = false;
        }

        if reduced_motion {
            return KasiPose {
                body_y: 0.0,
                body_rot: 0.0,
                body_scale_x: 1.0,
                body_scale_y: 1.0,
                head_rot: 0.0,
                tail_rot: if self.mood == KasiMood::Sleepy { 18.0 } else { 0.0 },
                ear_left_rot: 0.0,
                ear_right_rot: 0.0,
                bell_rot: 0.0,
                paw_left_y: 0.0,
                paw_right_y: 0.0,
                paw_right_rot: 0.0,
                zzz_phase: 0.0,
                blinking: false,
                mouth_open: self.mood == KasiMood::Celebrate,
            };
        }

        let t = self.clock_ms / 1000.0;
        let fast_wag = matches!(self.mood, KasiMood::Petting | KasiMood::Happy | KasiMood::Celebrate);
        let tail_rot = if self.mood == KasiMood::Sleepy {
            18.0
        } else if fast_wag {
            (t * 14.96).sin() * 14.0 + 2.0
        } else {
            (t * 1.96).sin() * 6.5 + 2.5
        };

        // Blink cycle every 4.6s
        let blink_mod = self.clock_ms % 4600.0;
        let blinking = blink_mod > 4232.0 && blink_mod < 4370.0;

        // Right ear twitch every 6.4s
        let ear_mod = self.clock_ms % 6400.0;
        let ear_right_twitch = if ear_mod > 5900.0 && ear_mod < 6120.0 {
            -9.0
        } else {
            0.0
        };

        let mut body_y = (t * 1.74).sin() * -2.5;
        let mut body_rot = 0.0;
        let mut body_scale_x = 1.0;
        let mut body_scale_y = 1.0;
        let mut head_rot = match self.mood {
            KasiMood::Curious => -8.0,
            KasiMood::Petting => 4.0,
            _ => 0.0,
        };
        let mut bell_rot = 0.0;
        let mut paw_left_y = 0.0;
        let mut paw_right_y = 0.0;
        let mut paw_right_rot = 0.0;
        let mut mouth_open = self.mood == KasiMood::Celebrate;

        if self.mood == KasiMood::Petting {
            body_scale_x = 1.005 + (t * 28.5).sin() * 0.015;
            body_scale_y = 1.0 - (t * 28.5).sin() * 0.02;
        }

        if self.hovered && self.mood != KasiMood::Sleepy {
            paw_right_y = -6.0 + (t * 11.2).sin() * 2.0;
            paw_right_rot = (t * 11.2).sin() * 16.0 - 2.0;
        }

        if self.walking {
            let step = (t * 18.5).sin();
            paw_left_y = step.max(0.0) * -4.0;
            paw_right_y = (-step).max(0.0) * -4.0;
            body_y -= step.abs() * 2.8;
            body_rot += step * 1.5;
        }

        if self.boop_ms > 0.0 {
            let p = 1.0 - (self.boop_ms / Self::BOOP_DURATION_MS);
            mouth_open = true;
            if p < 0.25 {
                body_scale_x = 1.12;
                body_scale_y = 0.86;
            } else if p < 0.6 {
                body_scale_x = 0.92;
                body_scale_y = 1.10;
                body_y -= 7.0;
            } else {
                body_scale_x = 1.04;
                body_scale_y = 0.96;
            }
        }

        if self.dizzy_ms > 0.0 {
            let p = 1.0 - (self.dizzy_ms / Self::DIZZY_DURATION_MS);
            head_rot = (p * std::f32::consts::PI * 5.0).sin() * (1.0 - p) * 16.0;
        }

        if self.hop_ms > 0.0 {
            let p = 1.0 - (self.hop_ms / Self::HOP_DURATION_MS);
            body_y -= (p * std::f32::consts::PI).sin() * 10.0;
            bell_rot = (p * std::f32::consts::PI * 4.0).sin() * 18.0;
            mouth_open = true;
        }

        if self.flip_ms > 0.0 {
            let p = 1.0 - (self.flip_ms / Self::FLIP_DURATION_MS);
            body_rot = p * 360.0;
            body_y -= (p * std::f32::consts::PI).sin() * 18.0;
            bell_rot = (p * std::f32::consts::PI * 4.0).sin() * 18.0;
            mouth_open = true;
        }

        let (ear_left_rot, ear_right_rot) = if self.mood == KasiMood::Petting {
            (-15.0, 15.0)
        } else {
            (0.0, ear_right_twitch)
        };

        KasiPose {
            body_y,
            body_rot,
            body_scale_x,
            body_scale_y,
            head_rot,
            tail_rot,
            ear_left_rot,
            ear_right_rot,
            bell_rot,
            paw_left_y,
            paw_right_y,
            paw_right_rot,
            zzz_phase: (self.clock_ms % 2600.0) / 2600.0,
            blinking,
            mouth_open,
        }
    }
}

// ── Unit Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rupiah_formatting_uses_true_minus_for_outflow() {
        assert_eq!(format_rupiah(0), "Rp 0");
        assert_eq!(format_rupiah(14_850_000), "Rp 14.850.000");
        assert_eq!(format_rupiah(-1_350_000), "−Rp 1.350.000");
        assert!(!format_rupiah(-500).starts_with('-'));
        assert!(format_rupiah(-500).starts_with('\u{2212}'));
    }

    #[test]
    fn easing_curves_are_bounded_and_monotonic() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5);
        assert!(ease_out_expo_like(0.25) > 0.25);
        assert_eq!(ease_out_expo_like(1.5), 1.0);
    }

    #[test]
    fn kpi_roll_interpolates_and_settles() {
        let mut r = KpiRollState::new(0);
        assert_eq!(r.duration_ms, 520.0);
        r.roll_from_zero(1_000_000);
        assert!(r.active);
        let imp = r.tick(260.0, false);
        assert!(imp > 0.0 && imp < 1.0);
        // At t=0.5, ease_out_cubic(0.5) = 0.875
        let expected_mid = r.start + (((1_000_000 - r.start) as f32) * ease_out_cubic(0.5)).round() as i64;
        assert_eq!(r.current, expected_mid);
        let end_imp = r.tick(260.0, false);
        assert_eq!(end_imp, 0.0);
        assert!(!r.active);
        assert_eq!(r.current, 1_000_000);

        // Reduced motion settles immediately
        r.roll_to(2_500_000);
        assert!(r.active);
        // Calling roll_to with the same target mid-roll is a no-op (keeps elapsed_ms)
        r.tick(100.0, false);
        assert!(r.active);
        let mid_elapsed = r.elapsed_ms;
        r.roll_to(2_500_000);
        assert!(r.active);
        assert_eq!(r.elapsed_ms, mid_elapsed);
        assert_eq!(r.tick(16.0, true), 0.0);
        assert!(!r.active);
        assert_eq!(r.current, 2_500_000);

        // Calling roll_to with the same target while inactive is a complete no-op
        r.elapsed_ms = 123.0;
        r.roll_to(2_500_000);
        assert!(!r.active);
        assert_eq!(r.elapsed_ms, 123.0);
        assert_eq!(r.current, 2_500_000);
    }

    #[test]
    fn liquid_save_transitions_through_done_and_error() {
        let mut m = LiquidSaveMachine::default();
        assert_eq!(m.phase, LiquidSavePhase::Idle);
        m.trigger(false);
        assert_eq!(m.phase, LiquidSavePhase::Saving);
        assert!(!m.tick(200.0));
        assert!(m.tick(300.0));
        assert_eq!(m.phase, LiquidSavePhase::Done);
        assert!(m.tick(1000.0));
        assert_eq!(m.phase, LiquidSavePhase::Idle);

        m.trigger(true);
        m.tick(500.0);
        assert_eq!(m.phase, LiquidSavePhase::Error);
        m.tick(1000.0);
        assert_eq!(m.phase, LiquidSavePhase::Idle);
    }

    #[test]
    fn toast_queue_pauses_on_hover_and_enforces_min_remaining() {
        let mut q = ToastQueue::default();
        let id = q.push(1, "Tersimpan", "File dibuat", "Buka Folder");
        assert_eq!(q.items[0].total_ms, ToastQueue::ACTION_MS);
        q.set_hovered(id, true);
        q.tick(5000.0);
        assert_eq!(q.items.len(), 1);
        assert!((q.items[0].remaining_ms - ToastQueue::ACTION_MS).abs() < 0.1);
        q.items[0].remaining_ms = 20.0;
        q.set_hovered(id, false);
        assert!(q.items[0].remaining_ms >= ToastQueue::MIN_REMAINING_AFTER_HOVER_MS);
        q.dismiss(id);
        assert!(q.items.is_empty());
    }

    #[test]
    fn kasi_affection_triggers_celebration_and_resets() {
        let mut k = KasiEngine::default();
        k.affection = 80;
        k.action_coin();
        assert_eq!(k.mood, KasiMood::Celebrate);
        assert_eq!(k.affection, 100);
        assert!(k.flip_ms > 0.0);
        assert!(k.particles.iter().filter(|p| p.active).count() == 5);
        k.tick(1000.0, false);
        assert_eq!(k.affection, 0);
    }

    #[test]
    fn kasi_becomes_dizzy_after_four_boops_and_sleeps_when_idle() {
        let mut k = KasiEngine::default();
        for _ in 0..4 {
            k.on_boop();
            k.tick(150.0, false);
        }
        assert!(k.dizzy_ms > 0.0);

        let mut sleeper = KasiEngine::default();
        sleeper.tick(KasiEngine::SLEEP_AFTER_MS + 100.0, false);
        assert_eq!(sleeper.mood, KasiMood::Sleepy);
        sleeper.wake();
        assert_eq!(sleeper.mood, KasiMood::Idle);
    }

    #[test]
    fn kasi_pupil_tracking_is_clamped() {
        let mut k = KasiEngine::default();
        k.set_pupil_toward(9999.0, -9999.0, 100.0, 100.0);
        assert!(k.pupil_x <= 1.5 && k.pupil_x >= -1.5);
        assert!(k.pupil_y <= 1.5 && k.pupil_y >= -1.5);
    }

    #[test]
    fn kasi_treat_throw_arcs_and_spawns_impact_particles() {
        let mut k = KasiEngine::default();
        k.action_coin();
        assert!(k.treat_active);
        assert_eq!(k.treat_kind, 0);
        assert_eq!(k.treat_progress, 0.0);

        k.tick(KasiEngine::TREAT_DURATION_MS * 0.5, false);
        assert!(k.treat_active);
        assert!((k.treat_progress - 0.5).abs() < 0.02);

        k.tick(KasiEngine::TREAT_DURATION_MS * 0.5 + 10.0, false);
        assert!(!k.treat_active);
        assert_eq!(k.treat_progress, 0.0);
        assert!(k.particles.iter().any(|p| p.active && p.kind == ParticleKind::Star));

        k.action_fish();
        assert!(k.treat_active);
        assert_eq!(k.treat_kind, 1);
        k.tick(KasiEngine::TREAT_DURATION_MS + 10.0, false);
        assert!(!k.treat_active);
        assert!(k.particles.iter().any(|p| p.active && p.kind == ParticleKind::Heart));

        // Reduced motion cancels treat immediately
        k.trigger_dues_settled();
        assert!(k.treat_active);
        k.tick(16.0, true);
        assert!(!k.treat_active);
        assert_eq!(k.treat_progress, 0.0);
    }

    #[test]
    fn kasi_motion_frequency_helpers_reflect_activity_state() {
        let mut k = KasiEngine::default();
        assert!(!k.has_high_freq_motion());
        assert!(!k.is_sleeping_idle());

        // Each high-frequency trigger sets has_high_freq_motion
        k.boop_ms = 100.0;
        assert!(k.has_high_freq_motion());
        k.boop_ms = 0.0;

        k.dizzy_ms = 100.0;
        assert!(k.has_high_freq_motion());
        k.dizzy_ms = 0.0;

        k.flip_ms = 100.0;
        assert!(k.has_high_freq_motion());
        k.flip_ms = 0.0;

        k.hop_ms = 100.0;
        assert!(k.has_high_freq_motion());
        k.hop_ms = 0.0;

        k.treat_active = true;
        assert!(k.has_high_freq_motion());
        k.treat_active = false;

        k.walking = true;
        assert!(k.has_high_freq_motion());
        k.walking = false;

        k.particles[0].active = true;
        assert!(k.has_high_freq_motion());
        k.particles[0].active = false;

        // Sleepy idle detection
        k.mood = KasiMood::Idle;
        assert!(!k.slow_idle(false));
        assert!(k.slow_idle(true));
        k.mood = KasiMood::Sleepy;
        assert!(k.slow_idle(false));
        assert!(k.is_sleeping_idle());

        k.speech_timer_ms = 500.0;
        assert!(!k.is_sleeping_idle());
        k.speech_timer_ms = 0.0;

        k.hovered = true;
        assert!(!k.is_sleeping_idle());
        k.hovered = false;

        k.particles[1].active = true;
        assert!(!k.is_sleeping_idle());
    }
}
