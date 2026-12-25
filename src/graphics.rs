//! Graphics (C: the `GRAPHICS` part of osxstuff.c/linuxstuff.c and the Qt
//! `Grapher`): MODE COLOR MOVE DRAW MOVEREL DRAWREL DRAWRECT DRAWELLIPSE FONT
//! BRUSH draw into our own pixel buffer, shown in a `minifb` window that lives
//! on the main thread; CLS GOTO-XY CLEOL send ANSI sequences in text mode.
//!
//! Keys pressed in the window are read by GET-KEY and, in graphics mode, by
//! console input (READ-LINE...), as in the Qt build where the window is the console.
//!
//! As in C, the window is refreshed (a copy of the buffer is sent to the main
//! thread) on MODE, on keyboard input and at an error, not after every
//! primitive; also, unlike C, at most 25 times a second while drawing (`tick`). In graphics mode console output is drawn in the window.

use std::io::Write;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::builtins::{Args, fixnum_arg};
use crate::interp::Interp;
use crate::value::{LResult, Value, error};

/// A refreshed window: pixels (0RGB), width, height.
pub type Frame = (Vec<u32>, usize, usize);

/// The 16 PC colours (C `colorMap`).
const PALETTE: [u32; 16] = [
    0x000000, 0x0000aa, 0x00aa00, 0x00aaaa, 0xaa0000, 0xaa00aa, 0xaa5500, 0xaaaaaa, 0x555555,
    0x5555ff, 0x55ff55, 0x55ffff, 0xff5555, 0xff55ff, 0xffff55, 0xffffff,
];

/// C/Grapher state. Coordinates are the window's (y down); the Lisp
/// functions flip y (C `FLIPY`).
pub struct Graphics {
    /// Where frames go: the main thread's window loop (None in tests).
    pub tx: Option<Sender<Frame>>,
    /// Keys pressed in the window (codes as GET-KEY; -1: the window was closed).
    pub keys: Option<Receiver<i64>>,
    /// The window is open (a frame was sent and it was not closed since).
    open: bool,
    /// Drawn since the last frame was sent, and when that was.
    pub dirty: bool,
    shown: Instant,
    /// C `gModeOut`: console output goes to the window.
    pub out: bool,
    /// C `gModeInit`: the window has been opened.
    init: bool,
    w: usize,
    h: usize,
    buf: Vec<u32>,
    /// C `xpos`/`ypos`, also the Grapher pen position.
    x: i64,
    y: i64,
    fg: u32,
    xor: bool,
    bg: u32,
    brush: u32,
    style: i64,
    /// FONT: the 8x8 glyphs are drawn `scale` times larger; bold strikes twice.
    scale: i64,
    bold: bool,
    /// C `gcharbuf`: console text not yet drawn.
    text: Vec<u8>,
}

impl Default for Graphics {
    fn default() -> Self {
        Graphics {
            tx: None,
            keys: None,
            open: false,
            dirty: false,
            shown: Instant::now(),
            out: false,
            init: false,
            w: 0,
            h: 0,
            buf: Vec::new(),
            x: 0,
            y: 15,
            fg: 0xffffff,
            xor: false,
            bg: 0,
            brush: 0xffffff,
            style: 0,
            scale: 1,
            bold: false,
            text: Vec::new(),
        }
    }
}

impl Graphics {
    /// C `get_metrics`: character cell width and line height.
    fn metrics(&self) -> (i64, i64) {
        // Qt Courier 10 (Grapher.cpp) on Linux: 8 x 15, so 640x375 is 80x25.
        (8 * self.scale, 15 * self.scale)
    }

    /// C `update`: show the buffer.
    fn update(&mut self) {
        (self.dirty, self.shown) = (false, Instant::now());
        if let Some(tx) = &self.tx {
            self.open |= tx.send((self.buf.clone(), self.w, self.h)).is_ok();
        }
    }

    /// Called at every safe point while `dirty`: show the drawing at most
    /// 25 times a second, so a program that never reads input is animated.
    pub fn tick(&mut self) {
        if self.shown.elapsed() >= Duration::from_millis(40) {
            self.flush_text();
            self.update();
        }
    }

    /// The next key pressed in the window, waiting for it if `wait`;
    /// None when the window is not open (or, without `wait`, no key is pending).
    pub fn key(&mut self, wait: bool) -> Option<i64> {
        while self.open {
            let rx = self.keys.as_ref()?;
            let k = if wait {
                // Wake up now and then to see whether Ctrl+C was pressed.
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(k) => k,
                    Err(RecvTimeoutError::Timeout) => {
                        if crate::os::INTERRUPT.load(std::sync::atomic::Ordering::Relaxed) {
                            return Some(10);
                        }
                        continue;
                    }
                    Err(_) => return None,
                }
            } else {
                rx.try_recv().ok()?
            };
            if k >= 0 {
                return Some(k);
            }
            self.open = false;
        }
        None
    }

    /// Forget the keys pressed in the window and not read.
    pub fn drain_keys(&mut self) {
        while self.key(false).is_some() {}
    }

    /// Console input in graphics mode: a line typed in the window, echoed there,
    /// with Backspace; None if the window is not open.
    pub fn read_line(&mut self) -> Option<Vec<u8>> {
        self.flush();
        let mut line = Vec::new();
        loop {
            match self.key(true)? {
                10 => {
                    self.putc(b'\n');
                    self.update();
                    line.push(b'\n');
                    return Some(line);
                }
                8 | 127 if line.pop().is_some() => {
                    self.putc(8);
                    self.write_text(b" ");
                }
                c @ 32..=255 if c != 127 => {
                    line.push(c as u8);
                    self.putc(c as u8);
                    self.flush_text();
                }
                _ => continue,
            }
            self.update();
        }
    }

    /// C `set_size`: a new, blank picture.
    fn set_size(&mut self, w: usize, h: usize) {
        (self.w, self.h) = (w, h);
        self.buf = vec![self.bg; w * h];
        self.init = true;
        self.update();
    }

    /// C `modeCheck`. Unlike C, a drawing command opens the window when MODE
    /// has not (at the C default size, 1024x768).
    fn mode_check(&mut self) {
        if !self.init {
            self.set_size(1024, 768);
        }
        self.flush_text();
        self.out = true;
        self.dirty = true;
    }

    /// C `xrevertToText`: refresh the window, console output back to the terminal.
    pub fn revert(&mut self) {
        if self.out {
            self.flush_text();
            self.update();
            self.out = false;
        }
    }

    /// C `osflush` in graphics mode.
    pub fn flush(&mut self) {
        if self.out {
            self.flush_text();
            self.update();
        }
    }

    fn plot(&mut self, x: i64, y: i64, c: u32) {
        if (0..self.w as i64).contains(&x) && (0..self.h as i64).contains(&y) {
            let p = &mut self.buf[y as usize * self.w + x as usize];
            *p = if self.xor { *p ^ c } else { c };
        }
    }

    /// Qt `drawLine` with a 1-pixel pen: both ends included (Bresenham).
    fn line(&mut self, (mut x0, mut y0): (i64, i64), (x1, y1): (i64, i64)) {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = ((x1 - x0).signum(), (y1 - y0).signum());
        let mut err = dx + dy;
        loop {
            self.plot(x0, y0, self.fg);
            if (x0, y0) == (x1, y1) {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    /// C `draw_to`: a line from the pen, which moves to its end.
    fn draw_to(&mut self, x: i64, y: i64) {
        self.line((self.x, self.y), (x, y));
        (self.x, self.y) = (x, y);
    }

    /// Does the brush paint pixel (x, y)? (Qt brush styles, 8-pixel hatching.)
    fn brush_at(&self, x: i64, y: i64) -> bool {
        const BAYER: [[i64; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        let (hor, ver) = (y.rem_euclid(8) == 0, x.rem_euclid(8) == 0);
        let (bdiag, fdiag) = ((x + y).rem_euclid(8) == 0, (x - y).rem_euclid(8) == 0);
        match self.style {
            1 => true,
            // Dense1 (94%) .. Dense7 (6%), out of 16.
            2..=8 => {
                BAYER[y.rem_euclid(4) as usize][x.rem_euclid(4) as usize]
                    < [15, 14, 10, 8, 6, 2, 1][self.style as usize - 2]
            }
            9 => hor,
            10 => ver,
            11 => hor || ver,
            12 => bdiag,
            13 => fdiag,
            14 => bdiag || fdiag,
            _ => false,
        }
    }

    fn fill_span(&mut self, y: i64, x0: i64, x1: i64) {
        for x in x0..=x1 {
            if self.brush_at(x, y) {
                self.plot(x, y, self.brush);
            }
        }
    }

    /// Qt `drawRect`: filled with the brush, outlined with the pen.
    fn rect(&mut self, x0: i64, y0: i64, x1: i64, y1: i64) {
        let (x0, x1, y0, y1) = (x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1));
        for y in y0..=y1 {
            self.fill_span(y, x0, x1);
        }
        self.line((x0, y0), (x1, y0));
        self.line((x1, y0), (x1, y1));
        self.line((x1, y1), (x0, y1));
        self.line((x0, y1), (x0, y0));
    }

    /// Qt `drawEllipse(x, y, w, h)`: the ellipse in that bounding box.
    // ponytail: outline sampled by angle and fill by scanline, not a midpoint algorithm.
    fn ellipse(&mut self, x: i64, y: i64, w: i64, h: i64) {
        let (x0, y0) = (x.min(x + w) as f64, y.min(y + h) as f64);
        let (a, b) = (w.abs() as f64 / 2.0, h.abs() as f64 / 2.0);
        let (cx, cy) = (x0 + a, y0 + b);
        if self.style != 0 && b > 0.0 {
            for row in y0 as i64..=(y0 + 2.0 * b) as i64 {
                let d = (row as f64 - cy) / b;
                if d.abs() <= 1.0 {
                    let half = a * (1.0 - d * d).sqrt();
                    self.fill_span(row, (cx - half).round() as i64, (cx + half).round() as i64);
                }
            }
        }
        let steps = (8.0 * a.max(b)).max(8.0) as i64;
        let mut last = None;
        for i in 0..steps {
            let t = i as f64 * std::f64::consts::TAU / steps as f64;
            let p = (
                (cx + a * t.cos()).round() as i64,
                (cy + b * t.sin()).round() as i64,
            );
            if last != Some(p) {
                self.plot(p.0, p.1, self.fg);
                last = Some(p);
            }
        }
    }

    /// C `write_text` at the pen (baseline) in the pen colour, on the
    /// background colour as in the Windows build (Qt draws no background), so
    /// printing spaces erases text.
    fn write_text(&mut self, s: &[u8]) {
        let (cw, ch) = self.metrics();
        let k = self.scale;
        for (i, &c) in s.iter().enumerate() {
            if !self.xor {
                let left = self.x + i as i64 * cw;
                for py in self.y - 12 * k..self.y - 12 * k + ch {
                    for px in left..left + cw {
                        self.plot(px, py, self.bg);
                    }
                }
            }
            let glyph = match c {
                32..=126 => FONT[c as usize - 32],
                _ => [0x7e; 8], // ponytail: a box for characters outside ASCII
            };
            let left = self.x + i as i64 * cw;
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        for dy in 0..k {
                            for dx in 0..k + self.bold as i64 {
                                let py = self.y - 8 * k + row as i64 * k + dy;
                                self.plot(left + col * k + dx, py, self.fg);
                            }
                        }
                    }
                }
            }
        }
    }

    /// C `flushgcbuf`.
    fn flush_text(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        self.write_text(&text);
        let (cw, ch) = self.metrics();
        self.x += cw * text.len() as i64;
        if self.x >= self.w as i64 {
            // C: a "complementary carriage return" (x is left as it is).
            self.y = (self.y + ch).min(self.h as i64 - 1);
        }
    }

    /// C `pushgcbuf`: console output in graphics mode.
    pub fn putc(&mut self, c: u8) {
        self.dirty = true;
        match c {
            8 => {
                self.flush_text();
                self.x = (self.x - self.metrics().0).max(0);
            }
            7 => {
                self.flush_text();
                let _ = std::io::stderr().write_all(&[7]);
            }
            b'\n' => {
                self.flush_text();
                self.x = 0;
                self.y += self.metrics().1;
                if self.y > self.h as i64 {
                    // C stays on the last line, writing over it; we scroll the
                    // picture up, as the Windows console does, so all text shows.
                    let up = ((self.y - self.h as i64) as usize).min(self.h) * self.w;
                    self.buf.copy_within(up.., 0);
                    let n = self.buf.len();
                    self.buf[n - up..].fill(self.bg);
                    self.y = self.h as i64;
                }
            }
            _ => self.text.push(c),
        }
    }
}

/// The main thread: show the frames the interpreter sends until it ends.
/// No window is opened until the first frame; one closed by the user comes
/// back with the next.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub fn window_loop(rx: Receiver<Frame>, keys: Sender<i64>) {
    /// Keys pressed in the window: typed characters, and the keys that are
    /// no characters with the codes GET-KEY gives for them on a terminal
    /// (cursor keys: ESC [ x is x + 256).
    struct Keys(Sender<i64>);
    impl minifb::InputCallback for Keys {
        fn add_char(&mut self, c: u32) {
            if (32..=255).contains(&c) && c != 127 {
                let _ = self.0.send(c as i64);
            }
        }
        fn set_key_state(&mut self, k: minifb::Key, down: bool) {
            use minifb::Key;
            let code = match k {
                Key::Enter | Key::NumPadEnter => 10,
                Key::Backspace => 8,
                Key::Tab => 9,
                Key::Escape => 27,
                Key::Up => 256 + 65,
                Key::Down => 256 + 66,
                Key::Right => 256 + 67,
                Key::Left => 256 + 68,
                _ => return,
            };
            if down {
                let _ = self.0.send(code);
            }
        }
    }
    let mut win: Option<minifb::Window> = None;
    let mut last: Option<Frame> = None;
    loop {
        let msg = match &win {
            Some(_) => rx.recv_timeout(Duration::from_millis(16)),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match msg {
            // Only the newest frame matters.
            Ok(f) => {
                let f = rx.try_iter().last().unwrap_or(f);
                if last.as_ref().is_none_or(|l| (l.1, l.2) != (f.1, f.2)) {
                    drop(win.take()); // close the old window before opening one of the new size
                    let opts = minifb::WindowOptions::default();
                    win = minifb::Window::new("XLISP-PLUS Graphics", f.1, f.2, opts).ok();
                    if let Some(wi) = &mut win {
                        wi.set_input_callback(Box::new(Keys(keys.clone())));
                    }
                }
                last = Some(f);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // The whole buffer every tick: macOS may drop the first one sent to a new window.
        if let (Some(wi), Some((buf, w, h))) = (&mut win, &last) {
            let _ = wi.update_with_buffer(buf, *w, *h);
        }
        if win.as_ref().is_some_and(|wi| !wi.is_open()) {
            (win, last) = (None, None);
            let _ = keys.send(-1);
        }
    }
}

fn fix(a: &mut Args) -> LResult<i64> {
    fixnum_arg(a.next()?)
}

fn fixnums(it: &mut Interp, v: &[i64]) -> Value {
    let v: Vec<Value> = v.iter().map(|&n| Value::Fixnum(n)).collect();
    it.list(&v)
}

/// `(goto-xy x y)`: position the cursor (1-based), returns the old position
/// in graphics mode, else the new one (the terminal's is not known).
pub fn goto_xy(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (mut cx, mut cy) = (fix(&mut a)?, fix(&mut a)?);
    a.done()?;
    let g = &mut it.gfx;
    g.flush_text();
    let (mut lx, mut ly) = (cx, cy);
    if g.out {
        let (cw, ch) = g.metrics();
        (lx, ly) = (g.x / cw + 1, g.y / ch + 1);
        cx = cx.clamp(1, (g.w as i64 / cw).max(1));
        cy = cy.clamp(1, (g.h as i64 / ch).max(1));
        (g.x, g.y) = ((cx - 1) * cw, cy * ch);
    } else {
        let _ = write!(std::io::stderr(), "\x1b[{cy};{cx}H");
    }
    Ok(fixnums(it, &[lx, ly]))
}

/// `(cls)`: clear the window, and the terminal in text mode.
pub fn cls(it: &mut Interp, args: &[Value]) -> LResult {
    Args::new(args).done()?;
    let g = &mut it.gfx;
    if !g.out {
        let _ = std::io::stderr().write_all(b"\x1b[2J\x1b[1;1H");
    }
    if g.init {
        g.buf.fill(g.bg);
        g.text.clear();
        g.dirty = true;
    }
    Ok(Value::Nil)
}

/// `(cleol)`: clear to the end of the line, in text mode only.
pub fn cleol(it: &mut Interp, args: &[Value]) -> LResult {
    Args::new(args).done()?;
    if !it.gfx.out {
        let _ = std::io::stderr().write_all(b"\x1b[K");
    }
    Ok(Value::Nil)
}

/// `(mode m [ignored [xsize ysize]])`: 0-3 text, else a graphics window of
/// the old PC size for `m`, or of the given size. Returns (columns rows
/// xsize ysize). The same size again just refreshes the window.
pub fn mode(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let m = fix(&mut a)?;
    if a.more() {
        fix(&mut a)?;
    }
    let size = if a.more() {
        let (w, h) = (fix(&mut a)?, fix(&mut a)?);
        Some((w.max(320), h.max(200)))
    } else {
        match m {
            0..=3 => None,
            4 | 5 | 13 | 19 => Some((320, 200)),
            6 | 14 => Some((640, 200)),
            16 => Some((640, 350)),
            18 => Some((640, 480)),
            _ => Some((1024, 768)),
        }
    };
    a.done()?;
    let g = &mut it.gfx;
    if g.init {
        g.flush_text();
    }
    let Some((w, h)) = size else {
        g.out = false;
        if g.init {
            g.update();
        }
        return Ok(fixnums(it, &[if m > 1 { 80 } else { 40 }, 25, -1, -1]));
    };
    if g.init && (g.w, g.h) == (w as usize, h as usize) {
        g.update();
    } else {
        g.set_size(w as usize, h as usize);
    }
    g.out = true;
    let (cw, ch) = g.metrics();
    Ok(fixnums(it, &[w / cw, h / ch, w, h]))
}

/// `(color v)` (PC colour: foreground v&15, background bits 4-6 and 8, XOR
/// bit 7), `(color r g b)` or `(color r g b r2 g2 b2)` (with background);
/// r+256 draws in XOR.
/// Before MODE it only sets the colours (C fails), so MODE opens the window once.
pub fn color(it: &mut Interp, args: &[Value]) -> LResult {
    if it.gfx.init {
        it.gfx.mode_check();
    }
    let mut a = Args::new(args);
    let first = a.next()?;
    let v = fixnum_arg(first)?;
    let rgb = |r: i64, g: i64, b: i64| {
        (r.clamp(0, 255) as u32) << 16 | (g.clamp(0, 255) as u32) << 8 | b.clamp(0, 255) as u32
    };
    let (fg, bg, xor, result) = if a.more() {
        let (g, b) = (fix(&mut a)?, fix(&mut a)?);
        let bg = if a.more() {
            Some(rgb(fix(&mut a)?, fix(&mut a)?, fix(&mut a)?))
        } else {
            None
        };
        a.done()?;
        (rgb(v & 255, g, b), bg, v & 256 != 0, it.s.t)
    } else {
        let bg = ((v >> 4) & 7) + ((v >> 5) & 8);
        let pal = |i: i64| PALETTE[i as usize & 15];
        (pal(v), Some(pal(bg)), v & 128 != 0, first)
    };
    let g = &mut it.gfx;
    if let Some(bg) = bg {
        g.bg = bg;
    }
    (g.fg, g.xor) = (fg, xor);
    Ok(result)
}

/// `(brush color style)`: the fill of DRAWRECT and DRAWELLIPSE; colour is a
/// PC colour or an (r g b) list, style 0 none, 1 solid, 2-8 dense, 9-14 hatched.
pub fn brush(it: &mut Interp, args: &[Value]) -> LResult {
    it.gfx.mode_check();
    let mut a = Args::new(args);
    let c = a.next()?;
    let color = match c {
        Value::Fixnum(v) => PALETTE[v as usize & 15],
        _ if it.is_cons(c) => {
            let items = it.list_items(c);
            match items[..] {
                [Value::Fixnum(r), Value::Fixnum(g), Value::Fixnum(b)] => {
                    ((r & 255) << 16 | (g & 255) << 8 | (b & 255)) as u32
                }
                _ => return error("Triplet color expected", c),
            }
        }
        _ => return error("Color value expected", c),
    };
    let style = fix(&mut a)?;
    a.done()?;
    (it.gfx.brush, it.gfx.style) = (color, style);
    Ok(it.s.t)
}

/// `(font size type style)`: size in points (10 is the default), style 1 or 3 bold.
// ponytail: one 8x8 font scaled by size/10; type (family) and italic are ignored.
pub fn font(it: &mut Interp, args: &[Value]) -> LResult {
    it.gfx.mode_check();
    let mut a = Args::new(args);
    let (size, _type, style) = (fix(&mut a)?, fix(&mut a)?, fix(&mut a)?);
    it.gfx.scale = ((size + 5) / 10).max(1);
    it.gfx.bold = style & 1 != 0;
    Ok(it.s.t)
}

fn flip(g: &Graphics, y: i64) -> i64 {
    g.h as i64 - y - 1
}

/// `(drawrect x y w h)`.
pub fn drawrect(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (x, y, w, h) = (fix(&mut a)?, fix(&mut a)?, fix(&mut a)?, fix(&mut a)?);
    a.done()?;
    let g = &mut it.gfx;
    g.mode_check();
    g.rect(x, flip(g, y), x + w, flip(g, y + h));
    Ok(it.s.t)
}

/// `(drawellipse x y w [h])`: in the box from (x y), w wide and h (w) high.
pub fn drawellipse(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (x, y, w) = (fix(&mut a)?, fix(&mut a)?, fix(&mut a)?);
    let h = if a.more() { fix(&mut a)? } else { w };
    a.done()?;
    let g = &mut it.gfx;
    g.mode_check();
    g.ellipse(x, flip(g, y), w, -h);
    Ok(it.s.t)
}

/// Draw lines to each (x y) pair, absolute or relative to the pen.
fn draw_pairs(it: &mut Interp, a: &mut Args, rel: bool) -> LResult {
    while a.more() {
        let (dx, dy) = (fix(a)?, fix(a)?);
        let g = &mut it.gfx;
        let (x, y) = if rel {
            (g.x + dx, g.y - dy)
        } else {
            (dx, flip(g, dy))
        };
        g.draw_to(x, y);
    }
    Ok(it.s.t)
}

/// `(draw x y ...)`.
pub fn draw(it: &mut Interp, args: &[Value]) -> LResult {
    it.gfx.mode_check();
    draw_pairs(it, &mut Args::new(args), false)
}

/// `(drawrel dx dy ...)`.
pub fn drawrel(it: &mut Interp, args: &[Value]) -> LResult {
    it.gfx.mode_check();
    draw_pairs(it, &mut Args::new(args), true)
}

/// `(move x y [x y ...])`: move the pen, then draw to the other pairs.
pub fn move_(it: &mut Interp, args: &[Value]) -> LResult {
    it.gfx.mode_check();
    let mut a = Args::new(args);
    let (x, y) = (fix(&mut a)?, fix(&mut a)?);
    let g = &mut it.gfx;
    (g.x, g.y) = (x, flip(g, y));
    draw_pairs(it, &mut a, false)
}

/// `(moverel dx dy [dx dy ...])`.
pub fn moverel(it: &mut Interp, args: &[Value]) -> LResult {
    it.gfx.mode_check();
    let mut a = Args::new(args);
    let (dx, dy) = (fix(&mut a)?, fix(&mut a)?);
    let g = &mut it.gfx;
    (g.x, g.y) = (g.x + dx, g.y - dy);
    draw_pairs(it, &mut a, true)
}

/// ASCII 32-126, 8x8, bit 0 leftmost, row 7 for descenders
/// (font8x8_basic by Daniel Hepper, public domain, from the IBM PC BIOS font).
#[rustfmt::skip]
const FONT: [[u8; 8]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], [0x18, 0x3C, 0x3C, 0x18, 0x18, 0x00, 0x18, 0x00],
    [0x36, 0x36, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], [0x36, 0x36, 0x7F, 0x36, 0x7F, 0x36, 0x36, 0x00],
    [0x0C, 0x3E, 0x03, 0x1E, 0x30, 0x1F, 0x0C, 0x00], [0x00, 0x63, 0x33, 0x18, 0x0C, 0x66, 0x63, 0x00],
    [0x1C, 0x36, 0x1C, 0x6E, 0x3B, 0x33, 0x6E, 0x00], [0x06, 0x06, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00],
    [0x18, 0x0C, 0x06, 0x06, 0x06, 0x0C, 0x18, 0x00], [0x06, 0x0C, 0x18, 0x18, 0x18, 0x0C, 0x06, 0x00],
    [0x00, 0x66, 0x3C, 0xFF, 0x3C, 0x66, 0x00, 0x00], [0x00, 0x0C, 0x0C, 0x3F, 0x0C, 0x0C, 0x00, 0x00],
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C, 0x06], [0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C, 0x00], [0x60, 0x30, 0x18, 0x0C, 0x06, 0x03, 0x01, 0x00],
    [0x3E, 0x63, 0x73, 0x7B, 0x6F, 0x67, 0x3E, 0x00], [0x0C, 0x0E, 0x0C, 0x0C, 0x0C, 0x0C, 0x3F, 0x00],
    [0x1E, 0x33, 0x30, 0x1C, 0x06, 0x33, 0x3F, 0x00], [0x1E, 0x33, 0x30, 0x1C, 0x30, 0x33, 0x1E, 0x00],
    [0x38, 0x3C, 0x36, 0x33, 0x7F, 0x30, 0x78, 0x00], [0x3F, 0x03, 0x1F, 0x30, 0x30, 0x33, 0x1E, 0x00],
    [0x1C, 0x06, 0x03, 0x1F, 0x33, 0x33, 0x1E, 0x00], [0x3F, 0x33, 0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x00],
    [0x1E, 0x33, 0x33, 0x1E, 0x33, 0x33, 0x1E, 0x00], [0x1E, 0x33, 0x33, 0x3E, 0x30, 0x18, 0x0E, 0x00],
    [0x00, 0x0C, 0x0C, 0x00, 0x00, 0x0C, 0x0C, 0x00], [0x00, 0x0C, 0x0C, 0x00, 0x00, 0x0C, 0x0C, 0x06],
    [0x18, 0x0C, 0x06, 0x03, 0x06, 0x0C, 0x18, 0x00], [0x00, 0x00, 0x3F, 0x00, 0x00, 0x3F, 0x00, 0x00],
    [0x06, 0x0C, 0x18, 0x30, 0x18, 0x0C, 0x06, 0x00], [0x1E, 0x33, 0x30, 0x18, 0x0C, 0x00, 0x0C, 0x00],
    [0x3E, 0x63, 0x7B, 0x7B, 0x7B, 0x03, 0x1E, 0x00], [0x0C, 0x1E, 0x33, 0x33, 0x3F, 0x33, 0x33, 0x00],
    [0x3F, 0x66, 0x66, 0x3E, 0x66, 0x66, 0x3F, 0x00], [0x3C, 0x66, 0x03, 0x03, 0x03, 0x66, 0x3C, 0x00],
    [0x1F, 0x36, 0x66, 0x66, 0x66, 0x36, 0x1F, 0x00], [0x7F, 0x46, 0x16, 0x1E, 0x16, 0x46, 0x7F, 0x00],
    [0x7F, 0x46, 0x16, 0x1E, 0x16, 0x06, 0x0F, 0x00], [0x3C, 0x66, 0x03, 0x03, 0x73, 0x66, 0x7C, 0x00],
    [0x33, 0x33, 0x33, 0x3F, 0x33, 0x33, 0x33, 0x00], [0x1E, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x1E, 0x00],
    [0x78, 0x30, 0x30, 0x30, 0x33, 0x33, 0x1E, 0x00], [0x67, 0x66, 0x36, 0x1E, 0x36, 0x66, 0x67, 0x00],
    [0x0F, 0x06, 0x06, 0x06, 0x46, 0x66, 0x7F, 0x00], [0x63, 0x77, 0x7F, 0x7F, 0x6B, 0x63, 0x63, 0x00],
    [0x63, 0x67, 0x6F, 0x7B, 0x73, 0x63, 0x63, 0x00], [0x1C, 0x36, 0x63, 0x63, 0x63, 0x36, 0x1C, 0x00],
    [0x3F, 0x66, 0x66, 0x3E, 0x06, 0x06, 0x0F, 0x00], [0x1E, 0x33, 0x33, 0x33, 0x3B, 0x1E, 0x38, 0x00],
    [0x3F, 0x66, 0x66, 0x3E, 0x36, 0x66, 0x67, 0x00], [0x1E, 0x33, 0x07, 0x0E, 0x38, 0x33, 0x1E, 0x00],
    [0x3F, 0x2D, 0x0C, 0x0C, 0x0C, 0x0C, 0x1E, 0x00], [0x33, 0x33, 0x33, 0x33, 0x33, 0x33, 0x3F, 0x00],
    [0x33, 0x33, 0x33, 0x33, 0x33, 0x1E, 0x0C, 0x00], [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00],
    [0x63, 0x63, 0x36, 0x1C, 0x1C, 0x36, 0x63, 0x00], [0x33, 0x33, 0x33, 0x1E, 0x0C, 0x0C, 0x1E, 0x00],
    [0x7F, 0x63, 0x31, 0x18, 0x4C, 0x66, 0x7F, 0x00], [0x1E, 0x06, 0x06, 0x06, 0x06, 0x06, 0x1E, 0x00],
    [0x03, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x40, 0x00], [0x1E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x1E, 0x00],
    [0x08, 0x1C, 0x36, 0x63, 0x00, 0x00, 0x00, 0x00], [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF],
    [0x0C, 0x0C, 0x18, 0x00, 0x00, 0x00, 0x00, 0x00], [0x00, 0x00, 0x1E, 0x30, 0x3E, 0x33, 0x6E, 0x00],
    [0x07, 0x06, 0x06, 0x3E, 0x66, 0x66, 0x3B, 0x00], [0x00, 0x00, 0x1E, 0x33, 0x03, 0x33, 0x1E, 0x00],
    [0x38, 0x30, 0x30, 0x3E, 0x33, 0x33, 0x6E, 0x00], [0x00, 0x00, 0x1E, 0x33, 0x3F, 0x03, 0x1E, 0x00],
    [0x1C, 0x36, 0x06, 0x0F, 0x06, 0x06, 0x0F, 0x00], [0x00, 0x00, 0x6E, 0x33, 0x33, 0x3E, 0x30, 0x1F],
    [0x07, 0x06, 0x36, 0x6E, 0x66, 0x66, 0x67, 0x00], [0x0C, 0x00, 0x0E, 0x0C, 0x0C, 0x0C, 0x1E, 0x00],
    [0x30, 0x00, 0x30, 0x30, 0x30, 0x33, 0x33, 0x1E], [0x07, 0x06, 0x66, 0x36, 0x1E, 0x36, 0x67, 0x00],
    [0x0E, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x1E, 0x00], [0x00, 0x00, 0x33, 0x7F, 0x7F, 0x6B, 0x63, 0x00],
    [0x00, 0x00, 0x1F, 0x33, 0x33, 0x33, 0x33, 0x00], [0x00, 0x00, 0x1E, 0x33, 0x33, 0x33, 0x1E, 0x00],
    [0x00, 0x00, 0x3B, 0x66, 0x66, 0x3E, 0x06, 0x0F], [0x00, 0x00, 0x6E, 0x33, 0x33, 0x3E, 0x30, 0x78],
    [0x00, 0x00, 0x3B, 0x6E, 0x66, 0x06, 0x0F, 0x00], [0x00, 0x00, 0x3E, 0x03, 0x1E, 0x30, 0x1F, 0x00],
    [0x08, 0x0C, 0x3E, 0x0C, 0x0C, 0x2C, 0x18, 0x00], [0x00, 0x00, 0x33, 0x33, 0x33, 0x33, 0x6E, 0x00],
    [0x00, 0x00, 0x33, 0x33, 0x33, 0x1E, 0x0C, 0x00], [0x00, 0x00, 0x63, 0x6B, 0x7F, 0x7F, 0x36, 0x00],
    [0x00, 0x00, 0x63, 0x36, 0x1C, 0x36, 0x63, 0x00], [0x00, 0x00, 0x33, 0x33, 0x33, 0x3E, 0x30, 0x1F],
    [0x00, 0x00, 0x3F, 0x19, 0x0C, 0x26, 0x3F, 0x00], [0x38, 0x0C, 0x0C, 0x07, 0x0C, 0x0C, 0x38, 0x00],
    [0x18, 0x18, 0x18, 0x00, 0x18, 0x18, 0x18, 0x00], [0x07, 0x0C, 0x0C, 0x38, 0x0C, 0x0C, 0x07, 0x00],
    [0x6E, 0x3B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_into_the_buffer() {
        let mut g = Graphics::default();
        g.set_size(320, 200);
        g.out = true;
        g.line((0, 0), (9, 3));
        assert_eq!(g.buf[0], 0xffffff);
        assert_eq!(g.buf[3 * 320 + 9], 0xffffff);
        g.style = 1;
        g.brush = PALETTE[4];
        g.rect(20, 20, 30, 30);
        assert_eq!(g.buf[25 * 320 + 25], PALETTE[4]); // filled
        assert_eq!(g.buf[20 * 320 + 25], 0xffffff); // outline
        g.ellipse(100, 100, 20, 10);
        assert_eq!(g.buf[105 * 320 + 110], PALETTE[4]);
        assert_eq!(g.buf[105 * 320 + 100], 0xffffff);
        (g.x, g.y) = (200, 50);
        for &c in b"Hi\n" {
            g.putc(c);
        }
        assert!(g.buf[43 * 320 + 200..51 * 320].contains(&0xffffff));
        assert_eq!((g.x, g.y), (0, 65));
        // A new line past the bottom scrolls the picture up one line.
        g.y = 200;
        g.buf[199 * 320] = PALETTE[4];
        g.putc(b'\n');
        assert_eq!(g.y, 200);
        assert_eq!(g.buf[184 * 320], PALETTE[4]);
        assert_eq!(g.buf[199 * 320], g.bg);
    }
}
