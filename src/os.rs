//! OS layer (C: osxstuff.c, linuxstuff.c, ...). The only place for
//! platform-specific code.

use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// C `ticks_per_second` (INTERNAL-TIME-UNITS-PER-SECOND).
pub const TICKS_PER_SECOND: i64 = 1000;

fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Start the run-time clock (call once at startup).
pub fn init_clock() {
    start();
}

/// C `run_tick_count`. ponytail: elapsed time since startup, not CPU time
/// (std has no portable CPU clock); add getrusage/GetProcessTimes if it matters.
pub fn run_ticks() -> i64 {
    start().elapsed().as_millis() as i64
}

/// C `real_tick_count`: wall-clock time.
pub fn real_ticks() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
