//! Built-in lightweight event-loop and render profiler with opt-in deep profiling and
//! self-overhead auditing.
//!
//! Design invariants:
//! - **Always-on fast path:** zero heap allocations, fixed-size counters, and monotonic `Instant`
//!   timing per [`Stage`]. Slow spikes are recorded into a fixed 16-slot ring only when elapsed
//!   time breaches the stage's slow threshold.
//! - **Opt-in deep profiler:** defaults to `false`. When off, the deep buffer is `None` (zero extra
//!   heap bytes and one `Relaxed` atomic load on the hot path). Toggleable live at runtime or via
//!   [`LoopProfiler::from_env_var`]; toggling off drops the ring buffer and histograms immediately.
//! - **Profile the profiler itself:** every recording call times its own bookkeeping in `self_ns`,
//!   and [`ProfilerSnapshot`] surfaces `self_us`, `self_pct_of_loop`, `self_avg_ns`,
//!   `memory_bytes`, `recorded_samples`, and `dropped_samples` so profiler overhead stays
//!   continuously auditable.

use std::fmt::Write as _;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

crate::provenance! {
    component: "profiler",
    about: "Always-on zero-allocation event-loop and render profiler with opt-in deep histograms and self-overhead auditing",
    origin: crate::Origin::Private,
    lineage: crate::Lineage::Original,
    since: "0.1",
}

/// Event-loop and render pipeline stages timed by [`LoopProfiler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Stage {
    /// Keyboard event dispatch and handling.
    Keyboard = 0,
    /// Mouse click, drag, and wheel handling.
    Mouse = 1,
    /// Pointer hover hit-testing and hover-state updates.
    Hover = 2,
    /// View, tab, or focus navigation transitions.
    Navigation = 3,
    /// Frame layout, composition, and terminal flush.
    Render = 4,
    /// Periodic housekeeping tick or background diff application.
    Tick = 5,
}

impl Stage {
    /// Total number of tracked stages.
    pub const COUNT: usize = 6;

    /// All stages in canonical order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Keyboard,
        Self::Mouse,
        Self::Hover,
        Self::Navigation,
        Self::Render,
        Self::Tick,
    ];

    /// Short lowercase display label for diagnostics output.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
            Self::Hover => "hover",
            Self::Navigation => "nav",
            Self::Render => "render",
            Self::Tick => "tick",
        }
    }

    /// Default slow-spike threshold in microseconds.
    ///
    /// Interactive inputs budget 8 ms; frames and housekeeping ticks budget 16 ms (60 Hz frame
    /// budget).
    #[must_use]
    pub const fn default_slow_threshold_us(self) -> u64 {
        match self {
            Self::Keyboard | Self::Mouse | Self::Hover | Self::Navigation => 8_000,
            Self::Render | Self::Tick => 16_000,
        }
    }
}

/// Number of recent slow spikes retained in the always-on fixed-size ring.
const SLOW_RING_CAP: usize = 16;

/// Number of log2 microsecond buckets in the opt-in deep histogram:
/// bucket 0 = `<1 us`, bucket `k` = `[2^(k-1) us, 2^k us)`, bucket 23 = `>=4.19 s`.
const HIST_BUCKETS: usize = 24;

/// Default capacity of the opt-in deep sample ring buffer (allocated only when deep mode is on).
const DEEP_RING_CAP: usize = 1024;

/// One slow-threshold breach recorded by the always-on lightweight profiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowEvent {
    /// Stage that breached its threshold.
    pub stage: Stage,
    /// Measured duration in microseconds.
    pub elapsed_us: u64,
    /// Milliseconds elapsed since the profiler was created.
    pub offset_ms: u64,
}

/// Lightweight per-stage aggregate statistics (zero allocations).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StageStats {
    /// Total number of recorded invocations.
    pub count: u64,
    /// Cumulative duration in nanoseconds.
    pub total_ns: u64,
    /// Maximum single-invocation duration in nanoseconds.
    pub max_ns: u64,
    /// Exponential moving average (alpha = 1/8) in nanoseconds.
    pub ema_ns: u64,
    /// Number of invocations that met or exceeded the stage's slow threshold.
    pub slow_count: u64,
}

impl StageStats {
    /// Mean duration in microseconds (`0` when no samples have been recorded).
    #[must_use]
    pub const fn avg_us(&self) -> u64 {
        match self.total_ns.checked_div(self.count) {
            Some(ns) => ns / 1_000,
            None => 0,
        }
    }

    /// Maximum single duration in microseconds.
    #[must_use]
    pub const fn max_us(&self) -> u64 {
        self.max_ns / 1_000
    }

    /// Exponential moving average in microseconds.
    #[must_use]
    pub const fn ema_us(&self) -> u64 {
        self.ema_ns / 1_000
    }

    /// Cumulative duration in microseconds.
    #[must_use]
    pub const fn total_us(&self) -> u64 {
        self.total_ns / 1_000
    }
}

/// One sample in the opt-in deep ring buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeepSample {
    /// Monotonically increasing sequence number assigned when recorded.
    pub seq: u64,
    /// Stage that produced the sample.
    pub stage: Stage,
    /// Measured duration in microseconds.
    pub elapsed_us: u64,
}

/// Log2 latency histogram (microseconds) for a single stage in deep mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageHistogram {
    buckets: [u64; HIST_BUCKETS],
    total: u64,
}

impl Default for StageHistogram {
    fn default() -> Self {
        Self {
            buckets: [0; HIST_BUCKETS],
            total: 0,
        }
    }
}

impl StageHistogram {
    fn record_us(&mut self, elapsed_us: u64) {
        let bucket = Self::bucket_for_us(elapsed_us);
        self.buckets[bucket] = self.buckets[bucket].saturating_add(1);
        self.total = self.total.saturating_add(1);
    }

    fn bucket_for_us(us: u64) -> usize {
        if us == 0 {
            0
        } else {
            let bits = 64 - us.leading_zeros() as usize;
            bits.min(HIST_BUCKETS - 1)
        }
    }

    fn bucket_upper_us(bucket: usize) -> u64 {
        if bucket == 0 {
            1
        } else {
            1u64.checked_shl(bucket as u32).unwrap_or(u64::MAX)
        }
    }

    /// Upper-bound estimate in microseconds for percentile `pct` in `[0.0, 100.0]`.
    #[must_use]
    #[allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]
    pub fn percentile_us(&self, pct: f64) -> u64 {
        if self.total == 0 {
            return 0;
        }
        let clamped = pct.clamp(0.0, 100.0);
        let target = ((self.total as f64) * (clamped / 100.0)).ceil().max(1.0) as u64;
        let mut seen = 0u64;
        for (idx, &count) in self.buckets.iter().enumerate() {
            seen = seen.saturating_add(count);
            if seen >= target {
                return Self::bucket_upper_us(idx);
            }
        }
        Self::bucket_upper_us(HIST_BUCKETS - 1)
    }

    /// Total number of samples accumulated in this histogram.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.total
    }
}

/// Deep profiler state — heap-allocated only while `deep_enabled` is `true`.
#[derive(Debug, Clone)]
struct DeepState {
    histograms: [StageHistogram; Stage::COUNT],
    ring: Vec<DeepSample>,
    ring_cap: usize,
    ring_head: usize,
    recorded_samples: u64,
    dropped_samples: u64,
}

impl DeepState {
    fn new(ring_cap: usize) -> Self {
        let cap = ring_cap.max(1);
        Self {
            histograms: [StageHistogram::default(); Stage::COUNT],
            ring: Vec::with_capacity(cap),
            ring_cap: cap,
            ring_head: 0,
            recorded_samples: 0,
            dropped_samples: 0,
        }
    }

    fn record(&mut self, stage: Stage, elapsed_us: u64) {
        self.histograms[stage as usize].record_us(elapsed_us);
        let sample = DeepSample {
            seq: self.recorded_samples,
            stage,
            elapsed_us,
        };
        self.recorded_samples = self.recorded_samples.saturating_add(1);
        if self.ring.len() < self.ring_cap {
            self.ring.push(sample);
        } else {
            self.ring[self.ring_head] = sample;
            self.ring_head = (self.ring_head + 1) % self.ring_cap;
            self.dropped_samples = self.dropped_samples.saturating_add(1);
        }
    }

    fn recent_samples(&self) -> Vec<DeepSample> {
        let mut out = Vec::with_capacity(self.ring.len());
        if self.ring.len() < self.ring_cap {
            out.extend_from_slice(&self.ring);
        } else {
            out.extend_from_slice(&self.ring[self.ring_head..]);
            out.extend_from_slice(&self.ring[..self.ring_head]);
        }
        out
    }

    fn memory_bytes(&self) -> usize {
        size_of::<Self>() + self.ring.capacity() * size_of::<DeepSample>()
    }
}

/// Auditable self-overhead metrics for the profiler itself.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SelfOverhead {
    /// Cumulative profiler bookkeeping time in microseconds.
    pub self_us: u64,
    /// Profiler bookkeeping time as a percentage of total measured stage time.
    pub self_pct_of_loop: f64,
    /// Mean profiler bookkeeping cost per recorded stage sample, in nanoseconds.
    pub self_avg_ns: u64,
    /// Total memory footprint of the profiler (base struct + deep buffers when enabled).
    pub memory_bytes: usize,
    /// Total samples recorded (always-on records when deep is off; deep ring samples when on).
    pub recorded_samples: u64,
    /// Samples evicted from the bounded ring buffer when deep profiling wraps.
    pub dropped_samples: u64,
}

/// Deep latency percentiles for one stage (present only when deep profiling is enabled).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StagePercentiles {
    /// 50th percentile (median) upper bound in microseconds.
    pub p50_us: u64,
    /// 95th percentile upper bound in microseconds.
    pub p95_us: u64,
    /// 99th percentile upper bound in microseconds.
    pub p99_us: u64,
}

/// Point-in-time snapshot suitable for rendering in diagnostics views or asserting in tests.
#[derive(Debug, Clone)]
pub struct ProfilerSnapshot {
    /// Whether deep profiling was enabled when the snapshot was captured.
    pub deep_enabled: bool,
    /// Aggregate statistics indexed by `Stage as usize`.
    pub stages: [StageStats; Stage::COUNT],
    /// Per-stage percentiles when deep mode is active.
    pub percentiles: Option<[StagePercentiles; Stage::COUNT]>,
    /// Recent slow-threshold breaches in chronological order (oldest first).
    pub slow_events: Vec<SlowEvent>,
    /// Total redundant mouse moves coalesced across input drain batches.
    pub coalesced_mouse_moves: u64,
    /// Total skipped redundant redraws.
    pub skipped_frames: u64,
    /// Total buffered input events drained ahead of frames.
    pub drained_events: u64,
    /// Profiler self-overhead metrics.
    pub overhead: SelfOverhead,
}

impl ProfilerSnapshot {
    /// Compact human-readable lines suitable for a diagnostics panel.
    #[must_use]
    pub fn summary_lines(&self) -> Vec<String> {
        let mode = if self.deep_enabled {
            "deep ON (histograms + ring)"
        } else {
            "lightweight (deep OFF — zero heap)"
        };
        let mut lines = vec![
            format!(" Terminal profiler · {mode}"),
            format!(
                "   Self overhead: {} us ({:.3}% of loop · {} ns/sample) · mem {} B · samples {} recorded / {} dropped",
                self.overhead.self_us,
                self.overhead.self_pct_of_loop,
                self.overhead.self_avg_ns,
                self.overhead.memory_bytes,
                self.overhead.recorded_samples,
                self.overhead.dropped_samples,
            ),
            format!(
                "   Event loop savings: {} mouse moves coalesced · {} redundant frames skipped · {} events drained",
                self.coalesced_mouse_moves, self.skipped_frames, self.drained_events,
            ),
        ];
        for stage in Stage::ALL {
            let s = self.stages[stage as usize];
            if let Some(pcts) = &self.percentiles {
                let p = pcts[stage as usize];
                lines.push(format!(
                    "   {:<8} n={:<6} avg={:>5}us  ema={:>5}us  p50={:>5}us  p95={:>5}us  p99={:>5}us  max={:>6}us  slow={}",
                    stage.label(),
                    s.count,
                    s.avg_us(),
                    s.ema_us(),
                    p.p50_us,
                    p.p95_us,
                    p.p99_us,
                    s.max_us(),
                    s.slow_count,
                ));
            } else {
                lines.push(format!(
                    "   {:<8} n={:<6} avg={:>5}us  ema={:>5}us  max={:>6}us  slow={}",
                    stage.label(),
                    s.count,
                    s.avg_us(),
                    s.ema_us(),
                    s.max_us(),
                    s.slow_count,
                ));
            }
        }
        if !self.slow_events.is_empty() {
            let mut recent = String::from("   Recent slow spikes: ");
            for (idx, ev) in self.slow_events.iter().rev().take(4).enumerate() {
                if idx > 0 {
                    recent.push_str(", ");
                }
                let _ = write!(recent, "{}={}ms", ev.stage.label(), ev.elapsed_us / 1_000);
            }
            lines.push(recent);
        }
        lines
    }
}

/// Always-on lightweight profiler with opt-in deep histograms/ring and self-overhead auditing.
#[derive(Debug)]
pub struct LoopProfiler {
    started_at: Instant,
    stages: [StageStats; Stage::COUNT],
    thresholds_ns: [u64; Stage::COUNT],
    slow_ring: [Option<SlowEvent>; SLOW_RING_CAP],
    slow_head: usize,
    deep_enabled: AtomicBool,
    deep_ring_cap: usize,
    deep: Option<Box<DeepState>>,
    self_ns: u64,
    total_records: u64,
    coalesced_mouse_moves: u64,
    skipped_frames: u64,
    drained_events: u64,
}

impl Default for LoopProfiler {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopProfiler {
    /// Create a new profiler with deep mode off (`false`, zero extra heap allocation).
    #[must_use]
    pub fn new() -> Self {
        let mut thresholds_ns = [0u64; Stage::COUNT];
        for stage in Stage::ALL {
            thresholds_ns[stage as usize] = stage.default_slow_threshold_us() * 1_000;
        }
        Self {
            started_at: Instant::now(),
            stages: [StageStats::default(); Stage::COUNT],
            thresholds_ns,
            slow_ring: [None; SLOW_RING_CAP],
            slow_head: 0,
            deep_enabled: AtomicBool::new(false),
            deep_ring_cap: DEEP_RING_CAP,
            deep: None,
            self_ns: 0,
            total_records: 0,
            coalesced_mouse_moves: 0,
            skipped_frames: 0,
            drained_events: 0,
        }
    }

    /// Create a new profiler with deep mode explicitly set.
    #[must_use]
    pub fn with_deep(enabled: bool) -> Self {
        let mut profiler = Self::new();
        profiler.set_deep_enabled(enabled);
        profiler
    }

    /// Create a profiler honoring an environment variable (`1`, `true`, or `on`, case-insensitive).
    ///
    /// Still defaults to `false` when the variable is unset or has any other value.
    #[must_use]
    pub fn from_env_var(var_name: &str) -> Self {
        let enabled = std::env::var(var_name).ok().is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "on"
            )
        });
        Self::with_deep(enabled)
    }

    /// Override the slow-spike threshold for a stage, in microseconds.
    pub const fn set_slow_threshold_us(&mut self, stage: Stage, threshold_us: u64) {
        self.thresholds_ns[stage as usize] = threshold_us.saturating_mul(1_000);
    }

    /// Configure the deep sample ring capacity (takes effect next time deep mode is enabled).
    pub fn set_deep_ring_capacity(&mut self, cap: usize) {
        self.deep_ring_cap = cap.max(1);
    }

    /// Whether deep profiling is currently active.
    #[inline]
    #[must_use]
    pub fn is_deep_enabled(&self) -> bool {
        self.deep_enabled.load(Ordering::Relaxed)
    }

    /// Live-toggle deep profiling. Disabling frees all deep heap memory immediately.
    pub fn set_deep_enabled(&mut self, enabled: bool) {
        self.deep_enabled.store(enabled, Ordering::Relaxed);
        if enabled {
            if self.deep.is_none() {
                self.deep = Some(Box::new(DeepState::new(self.deep_ring_cap)));
            }
        } else {
            self.deep = None;
        }
    }

    /// Flip deep profiling on or off and return the new state.
    pub fn toggle_deep(&mut self) -> bool {
        let next = !self.is_deep_enabled();
        self.set_deep_enabled(next);
        next
    }

    /// Record the duration of one stage in nanoseconds, timing the profiler's own bookkeeping cost.
    #[inline]
    pub fn record_ns(&mut self, stage: Stage, elapsed_ns: u64) {
        let self_start = Instant::now();
        let idx = stage as usize;
        let stats = &mut self.stages[idx];
        stats.count = stats.count.saturating_add(1);
        stats.total_ns = stats.total_ns.saturating_add(elapsed_ns);
        if elapsed_ns > stats.max_ns {
            stats.max_ns = elapsed_ns;
        }
        // Integer EMA with alpha = 1/8 (fast, deterministic, no floats on the hot path).
        stats.ema_ns = if stats.count == 1 {
            elapsed_ns
        } else {
            stats.ema_ns - (stats.ema_ns >> 3) + (elapsed_ns >> 3)
        };
        if elapsed_ns >= self.thresholds_ns[idx] {
            stats.slow_count = stats.slow_count.saturating_add(1);
            let offset_ms = self.started_at.elapsed().as_millis() as u64;
            self.slow_ring[self.slow_head] = Some(SlowEvent {
                stage,
                elapsed_us: elapsed_ns / 1_000,
                offset_ms,
            });
            self.slow_head = (self.slow_head + 1) % SLOW_RING_CAP;
        }
        if self.deep_enabled.load(Ordering::Relaxed)
            && let Some(deep) = self.deep.as_mut()
        {
            deep.record(stage, elapsed_ns / 1_000);
        }
        self.total_records = self.total_records.saturating_add(1);
        self.self_ns = self
            .self_ns
            .saturating_add(self_start.elapsed().as_nanos() as u64);
    }

    /// Measure a stage elapsed since a monotonic `Instant`.
    #[inline]
    pub fn record_since(&mut self, stage: Stage, start: Instant) {
        self.record_ns(stage, start.elapsed().as_nanos() as u64);
    }

    /// Record how many redundant mouse moves were coalesced in an input drain batch.
    #[inline]
    pub const fn note_coalesced_mouse_moves(&mut self, count: u64) {
        self.coalesced_mouse_moves = self.coalesced_mouse_moves.saturating_add(count);
    }

    /// Record a skipped redundant redraw (for example, pointer moved without changing hover).
    #[inline]
    pub const fn note_skipped_frame(&mut self) {
        self.skipped_frames = self.skipped_frames.saturating_add(1);
    }

    /// Record how many buffered input events were drained ahead of a frame.
    #[inline]
    pub const fn note_drained_events(&mut self, count: u64) {
        self.drained_events = self.drained_events.saturating_add(count);
    }

    /// Total memory currently held by the profiler (base struct + deep buffers if enabled).
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        let base = size_of::<Self>();
        let deep = self.deep.as_ref().map_or(0, |d| d.memory_bytes());
        base + deep
    }

    /// Return recent deep samples in chronological order (empty when deep mode is off).
    #[must_use]
    pub fn recent_deep_samples(&self) -> Vec<DeepSample> {
        self.deep
            .as_ref()
            .map_or_else(Vec::new, |d| d.recent_samples())
    }

    /// Capture an auditable snapshot of all stages, deep percentiles (if on), and self-overhead.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn snapshot(&self) -> ProfilerSnapshot {
        let total_loop_ns: u64 = self.stages.iter().map(|s| s.total_ns).sum();
        let self_pct_of_loop = if total_loop_ns == 0 {
            0.0
        } else {
            (self.self_ns as f64 / total_loop_ns as f64) * 100.0
        };
        let self_avg_ns = self.self_ns.checked_div(self.total_records).unwrap_or(0);
        let (percentiles, recorded_samples, dropped_samples) = match &self.deep {
            Some(deep) => {
                let mut pcts = [StagePercentiles::default(); Stage::COUNT];
                for stage in Stage::ALL {
                    let h = &deep.histograms[stage as usize];
                    pcts[stage as usize] = StagePercentiles {
                        p50_us: h.percentile_us(50.0),
                        p95_us: h.percentile_us(95.0),
                        p99_us: h.percentile_us(99.0),
                    };
                }
                (Some(pcts), deep.recorded_samples, deep.dropped_samples)
            }
            None => (None, self.total_records, 0),
        };
        let mut slow_events = Vec::with_capacity(SLOW_RING_CAP);
        for i in 0..SLOW_RING_CAP {
            let idx = (self.slow_head + i) % SLOW_RING_CAP;
            if let Some(ev) = self.slow_ring[idx] {
                slow_events.push(ev);
            }
        }
        ProfilerSnapshot {
            deep_enabled: self.is_deep_enabled(),
            stages: self.stages,
            percentiles,
            slow_events,
            coalesced_mouse_moves: self.coalesced_mouse_moves,
            skipped_frames: self.skipped_frames,
            drained_events: self.drained_events,
            overhead: SelfOverhead {
                self_us: self.self_ns / 1_000,
                self_pct_of_loop,
                self_avg_ns,
                memory_bytes: self.memory_bytes(),
                recorded_samples,
                dropped_samples,
            },
        }
    }

    /// Clear all counters, slow spikes, and deep samples while keeping the current deep toggle.
    pub fn reset(&mut self) {
        self.started_at = Instant::now();
        self.stages = [StageStats::default(); Stage::COUNT];
        self.slow_ring = [None; SLOW_RING_CAP];
        self.slow_head = 0;
        self.self_ns = 0;
        self.total_records = 0;
        self.coalesced_mouse_moves = 0;
        self.skipped_frames = 0;
        self.drained_events = 0;
        if self.is_deep_enabled() {
            self.deep = Some(Box::new(DeepState::new(self.deep_ring_cap)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_mode_defaults_off_and_frees_memory_on_disable() {
        let mut profiler = LoopProfiler::new();
        assert!(!profiler.is_deep_enabled());
        let base_bytes = profiler.memory_bytes();
        assert_eq!(base_bytes, size_of::<LoopProfiler>());

        profiler.set_deep_ring_capacity(128);
        assert!(profiler.toggle_deep());
        assert!(profiler.memory_bytes() > base_bytes);

        profiler.record_ns(Stage::Keyboard, 500_000);
        assert_eq!(profiler.recent_deep_samples().len(), 1);

        assert!(!profiler.toggle_deep());
        assert_eq!(profiler.memory_bytes(), base_bytes);
        assert!(profiler.recent_deep_samples().is_empty());
    }

    #[test]
    fn slow_events_wrap_in_chronological_order() {
        let mut profiler = LoopProfiler::new();
        profiler.set_slow_threshold_us(Stage::Render, 100);
        for i in 0..20u64 {
            profiler.record_ns(Stage::Render, (i + 1) * 100_000);
        }
        let snap = profiler.snapshot();
        assert_eq!(snap.stages[Stage::Render as usize].slow_count, 20);
        assert_eq!(snap.slow_events.len(), SLOW_RING_CAP);
        let values: Vec<u64> = snap.slow_events.iter().map(|e| e.elapsed_us).collect();
        let expected: Vec<u64> = (5..=20).map(|i| i * 100).collect();
        assert_eq!(values, expected);
    }

    #[test]
    fn deep_percentiles_and_eviction_counts() {
        let mut profiler = LoopProfiler::with_deep(false);
        profiler.set_deep_ring_capacity(4);
        profiler.set_deep_enabled(true);
        for us in [10, 20, 40, 80, 160, 320] {
            profiler.record_ns(Stage::Keyboard, us * 1_000);
        }
        let snap = profiler.snapshot();
        assert_eq!(snap.overhead.recorded_samples, 6);
        assert_eq!(snap.overhead.dropped_samples, 2);
        let p = snap.percentiles.expect("deep percentiles present")[Stage::Keyboard as usize];
        assert!(p.p50_us <= p.p95_us && p.p95_us <= p.p99_us);
        assert!(p.p99_us >= 320);

        let recent: Vec<u64> = profiler
            .recent_deep_samples()
            .into_iter()
            .map(|s| s.elapsed_us)
            .collect();
        assert_eq!(recent, vec![40, 80, 160, 320]);
    }

    #[test]
    fn summary_lines_include_header_and_stage_rows() {
        let mut profiler = LoopProfiler::new();
        profiler.record_ns(Stage::Hover, 250_000);
        profiler.note_coalesced_mouse_moves(3);
        profiler.note_skipped_frame();
        profiler.note_drained_events(5);
        let lines = profiler.snapshot().summary_lines();
        assert!(lines[0].contains("Terminal profiler"));
        assert!(lines[0].contains("lightweight"));
        assert!(lines[2].contains("3 mouse moves coalesced"));
        assert!(lines.iter().any(|l| l.contains("hover")));
    }

    #[test]
    fn reset_clears_stats_but_preserves_deep_toggle() {
        let mut profiler = LoopProfiler::with_deep(true);
        profiler.record_ns(Stage::Tick, 20_000_000);
        profiler.reset();
        assert!(profiler.is_deep_enabled());
        let snap = profiler.snapshot();
        assert_eq!(snap.stages[Stage::Tick as usize].count, 0);
        assert!(snap.slow_events.is_empty());
        assert_eq!(snap.overhead.recorded_samples, 0);
    }
}
