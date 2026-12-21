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

/// C `xsystem`: run `cmd` in the shell (`sh -c`, `cmd /C` on Windows), or an
/// interactive shell (`$SHELL`, `%COMSPEC%`) when it is empty. Returns the exit code.
/// ponytail: C returns the raw wait status for a non-empty command; we return the exit code.
pub fn system(cmd: &str) -> std::io::Result<i32> {
    let _ = std::io::Write::flush(&mut std::io::stdout());
    Ok(shell(cmd)?.status()?.code().unwrap_or(-1))
}

/// The shell command for SYSTEM and POPEN.
fn shell(cmd: &str) -> std::io::Result<std::process::Command> {
    use std::process::Command;
    Ok(if cmd.is_empty() {
        let var = if cfg!(windows) { "COMSPEC" } else { "SHELL" };
        let sh = std::env::var_os(var).ok_or(std::io::ErrorKind::NotFound)?;
        Command::new(sh)
    } else if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", cmd]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd]);
        c
    })
}

/// C `popen`: run `cmd` in the shell with a pipe to its stdin (`write`) or from its stdout.
pub fn popen(cmd: &str, write: bool) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    let mut c = shell(cmd)?;
    if write {
        c.stdin(Stdio::piped());
    } else {
        c.stdout(Stdio::piped());
    }
    c.spawn()
}
