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

/// C `xgetc` (GET-KEY): one key from the terminal, without echo or waiting for
/// Enter. Cursor keys (`ESC [ x`) give `x + 256` and `ESC [ n x` give
/// `x + 256 * (n + 2)`, as in C. Meanwhile `poll` is asked for a key from
/// elsewhere (the graphics window). None when there is no terminal.
/// ponytail: `stty` instead of termios calls (no unsafe, no libc); an ESC
/// followed by a non-`[` key returns ESC and drops that key (C keeps it as typeahead).
#[cfg(unix)]
pub fn get_key(poll: &mut dyn FnMut() -> Option<i64>) -> Option<i64> {
    use std::fs::File;
    use std::io::Read;
    use std::process::{Command, Stdio};
    let stty = |args: &[&str]| {
        let tty = File::open("/dev/tty").ok()?;
        let out = Command::new("stty")
            .args(args)
            .stdin(tty)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let (Ok(mut tty), Some(saved)) = (File::open("/dev/tty"), stty(&["-g"])) else {
        return None;
    };
    // `time 1`: a read gives up after 0.1 s, so an ESC alone can be told apart.
    stty(&["-icanon", "-echo", "min", "0", "time", "1"]);
    let mut next = || {
        let mut b = [0u8; 1];
        matches!(tty.read(&mut b), Ok(1)).then_some(b[0] as i64)
    };
    let c = loop {
        if let Some(c) = next() {
            break c;
        }
        if let Some(k) = poll() {
            stty(&[&saved]);
            return Some(k);
        }
    };
    let c = match (c, next()) {
        (27, Some(0x5B)) => match next() {
            Some(n @ 0x30..=0x39) => next().unwrap_or(0) + 256 * (n - 0x30 + 2),
            Some(x) => x + 256,
            None => 27,
        },
        (c, _) => c,
    };
    stty(&[&saved]);
    Some(c)
}

/// C `xgetc` (GET-KEY) on Windows: `_getch`; extended keys give their code + 256.
/// Meanwhile `poll` is asked for a key from elsewhere (the graphics window).
#[cfg(windows)]
pub fn get_key(poll: &mut dyn FnMut() -> Option<i64>) -> Option<i64> {
    unsafe extern "C" {
        fn _getch() -> i32;
        fn _kbhit() -> i32;
    }
    // SAFETY: `_kbhit`/`_getch` are the C runtime's console reads; no arguments.
    while unsafe { _kbhit() } == 0 {
        if let Some(k) = poll() {
            return Some(k);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // SAFETY: as above.
    let c = unsafe { _getch() };
    Some(if c == 0 || c == 0xE0 {
        // SAFETY: as above.
        256 + unsafe { _getch() } as i64
    } else {
        c as i64
    })
}
