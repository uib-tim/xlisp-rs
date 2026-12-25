// Runs xlisp.wasm (built for wasm32-wasip1) with the program text as stdin,
// like `xlisp < program.lsp`. A minimal WASI: stdin from a buffer, stdout and
// stderr to the page, no files (no preopened directories, so OPEN fails and
// LOAD uses the copies of req/lsp embedded in the binary).

let module;
const enc = new TextEncoder();

class Exit {
  constructor(code) {
    this.code = code;
  }
}

onmessage = async ({ data: source }) => {
  module ??= await WebAssembly.compileStreaming(fetch("xlisp.wasm"));
  const stdin = enc.encode(source);
  const dec = new TextDecoder();
  let pos = 0;
  let out = "";
  let last = performance.now();
  let mem;
  const flush = () => {
    if (out) postMessage({ out });
    out = "";
    last = performance.now();
  };
  const view = () => new DataView(mem.buffer);
  const bytes = (p, n) => new Uint8Array(mem.buffer, p, n);
  const iovecs = (iovs, n) =>
    Array.from({ length: n }, (_, i) =>
      bytes(view().getUint32(iovs + 8 * i, true), view().getUint32(iovs + 8 * i + 4, true)),
    );
  const u32 = (p, v) => (view().setUint32(p, v, true), 0);
  const EBADF = 8;
  const ENOSYS = 52;
  const wasi = {
    args_sizes_get: (argc, size) => (u32(argc, 1), u32(size, 6)),
    args_get: (argv, buf) => (bytes(buf, 6).set(enc.encode("xlisp\0")), u32(argv, buf)),
    environ_sizes_get: (count, size) => (u32(count, 0), u32(size, 0)),
    environ_get: () => 0,
    clock_time_get: (id, _precision, t) => {
      const ms = id === 0 ? performance.timeOrigin + performance.now() : performance.now();
      view().setBigUint64(t, BigInt(Math.round(ms * 1e6)), true);
      return 0;
    },
    random_get: (p, n) => {
      for (let i = 0; i < n; i += 65536) crypto.getRandomValues(bytes(p + i, Math.min(65536, n - i)));
      return 0;
    },
    fd_read: (fd, iovs, n, nread) => {
      if (fd !== 0) return EBADF;
      let total = 0;
      for (const b of iovecs(iovs, n)) {
        const k = Math.min(b.length, stdin.length - pos);
        b.set(stdin.subarray(pos, pos + k));
        pos += k;
        total += k;
      }
      return u32(nread, total);
    },
    fd_write: (fd, iovs, n, nwritten) => {
      if (fd !== 1 && fd !== 2) return EBADF;
      let total = 0;
      for (const b of iovecs(iovs, n)) {
        out += dec.decode(b, { stream: true });
        total += b.length;
      }
      // Not one message per write: a printing loop would flood the page.
      if (out.length > 8192 || performance.now() - last > 50) flush();
      return u32(nwritten, total);
    },
    // No preopened directories: wasi-libc stops looking at the first EBADF.
    fd_prestat_get: () => EBADF,
    // Not a terminal: no line editor, no banner, as with `xlisp < file`.
    fd_fdstat_get: () => EBADF,
    proc_exit: (code) => {
      throw new Exit(code);
    },
  };
  const imports = { wasi_snapshot_preview1: new Proxy(wasi, { get: (w, k) => w[k] ?? (() => ENOSYS) }) };
  let code = 0;
  try {
    const instance = await WebAssembly.instantiate(module, imports);
    mem = instance.exports.memory;
    instance.exports._start();
  } catch (e) {
    if (e instanceof Exit) code = e.code;
    else {
      // The engine's own stack ran out before eval::MAX_DEPTH (see eval.rs).
      out += e instanceof RangeError ? "\nerror: browser stack overflow\n" : `\nerror: ${e}\n`;
      code = 1;
    }
  }
  flush();
  postMessage({ done: code });
};
