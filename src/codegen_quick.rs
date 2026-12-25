//! The quick route of a small call from Node. Leaving JavaScript for a native module costs more
//! than a small function does, and a call into WebAssembly costs a fraction of that. So a Blood port
//! is also compiled to WebAssembly, the native module embeds it, and `index.cjs` sends it the calls
//! whose arguments are numbers, booleans, short ASCII text and short lists of numbers.
//!
//! The native library answers everything else: longer arguments, a call that fails or traps (so the
//! error is the native one), and a function whose calls take long, which machine code runs faster.

use std::fmt::Write as _;

use crate::bridge::{Kind, Manifest};
use crate::codegen::{PortApi, PortFn};

/// The export of the native module that returns the WebAssembly, empty when there is none.
const EXPORT: &str = "bloodAnythingQuick";

#[derive(Clone, Copy)]
enum Value {
    Num,
    Bool,
    Text,
    Nums,
}

fn value(rust: &str) -> Option<Value> {
    match rust {
        "f64" => Some(Value::Num),
        "bool" => Some(Value::Bool),
        "String" => Some(Value::Text),
        "Vec<f64>" => Some(Value::Nums),
        _ => None,
    }
}

fn values(f: &PortFn) -> Option<(Vec<Value>, Value)> {
    // The argument block of `RUNTIME_CJS` holds 16 of the longest arguments.
    if f.is_async || f.params.len() > 16 {
        return None;
    }
    let params: Option<Vec<Value>> = f.params.iter().map(|(_, ty)| value(ty)).collect();
    Some((params?, value(&f.ret)?))
}

/// Whether the crate embeds the WebAssembly: a Blood port for Node with a function that can use it.
pub fn uses(m: &Manifest, api: &PortApi) -> bool {
    m.kind == Kind::Napi
        && api.blood
        && api.functions.iter().any(|f| values(f).is_some())
        && !api.functions.iter().any(|f| f.js_name == EXPORT)
        && !api.classes.iter().any(|c| c.js_name == EXPORT)
}

/// Whether the port's own source keeps to computing. The clock, files, output and C code may answer
/// differently in WebAssembly, or not at all, and a port has to name them to reach them.
pub fn only_computes(blood: &str) -> bool {
    [
        "pinned",
        "std.os",
        "std.sys",
        "std.tasks",
        "std.cpu",
        "std.perf",
        "std.ffi",
        "extern",
        "provide",
        "dbg(",
    ]
    .iter()
    .all(|word| !blood.contains(word))
}

/// For `lib.rs`.
pub fn napi_rs(m: &Manifest, api: &PortApi) -> String {
    if !uses(m, api) {
        return String::new();
    }
    format!(
        "\n/// The port as WebAssembly, which `index.cjs` runs small calls in; empty when it has none.\n\
         #[napi(js_name = \"{EXPORT}\")]\npub fn blood_anything_quick() -> napi::bindgen_prelude::Buffer {{\n    \
         port::blood::quick!().to_vec().into()\n}}\n"
    )
}

/// For `src/port/blood.rs`, which embeds what `build` compiled. A macro, because a unit that
/// `app lift` made standalone keeps that file and has neither `lib.rs`'s bindings nor the module.
pub fn runtime_rs(m: &Manifest, api: &PortApi) -> String {
    if !uses(m, api) {
        return String::new();
    }
    format!(
        "\n/// The port as WebAssembly, for small calls from Node.\n#[allow(unused_macros)]\nmacro_rules! quick {{\n    \
         () => {{\n        include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{}\"))\n    }};\n}}\n\
         #[allow(unused_imports)]\npub(crate) use quick;\n",
        crate::blood::WASM
    )
}

/// For `index.cjs`, before the wrappers.
pub fn runtime_cjs(m: &Manifest, api: &PortApi) -> &'static str {
    if uses(m, api) { RUNTIME_CJS } else { "" }
}

/// The parts of one function's wrapper: what stands before it, and what its body begins with.
pub fn wrapper_cjs(m: &Manifest, api: &PortApi, f: &PortFn) -> (String, String) {
    let Some((params, ret)) = uses(m, api).then(|| values(f)).flatten() else {
        return (String::new(), String::new());
    };
    let args: Vec<String> = (0..params.len()).map(|i| format!("a{i}")).collect();
    let mut checks = String::new();
    for (arg, param) in args.iter().zip(&params) {
        let put = match param {
            Value::Num => "qNum",
            Value::Bool => "qBool",
            Value::Text => "qText",
            Value::Nums => "qNums",
        };
        let _ = write!(checks, " && {put}({arg})");
    }
    let take = match ret {
        Value::Num => "qv.getFloat64(qOut + 1, true)",
        Value::Bool => "qb[qOut + 1] !== 0",
        Value::Text => "qTakeText()",
        Value::Nums => "qTakeNums()",
    };
    let symbol = format!(
        "ba_{}__{}",
        crate::blood::namespace(m),
        f.rust_name.trim_start_matches("r#")
    );
    (
        // A call of its own per function: Node makes one that always calls the same export fast.
        format!(
            "const quick = {{ calls: 0, slow: 0 }}\nlet port, run\nconst quickCall = () => {{\n  \
             if (port !== qPort) {{\n    port = qPort\n    run = port.{symbol}\n  }}\n  \
             return run(0n, qIn, qAt - qIn, qOut, Q_ROOM)\n}}\n"
        ),
        format!(
            "  if (quick.slow < 3 && arguments.length === {} && !busy) {{\n    busy = true\n    try {{\n      \
             if (qOpen(){checks} && qRun(quick, quickCall)) return {take}\n    }} finally {{\n      busy = false\n    }}\n  }}\n",
            params.len()
        ),
    )
}

const RUNTIME_CJS: &str = r#"
// Small calls run in WebAssembly, inside JavaScript: leaving it for the native module costs more
// than they do. `qRun` says no when the native module has to answer.
let qModule, qPort = null, qv, qb, qIn = 0, qOut = 0, qAt = 0
const Q_ROOM = 4096
const qOpen = () => {
  if (qPort === null) {
    if (qModule === null) return false
    try {
      if (qModule === undefined) {
        const bytes = native.bloodAnythingQuick()
        qModule = bytes.length > 0 ? new WebAssembly.Module(bytes) : null
        if (qModule === null) return false
      }
      const port = new WebAssembly.Instance(qModule, {}).exports
      port.__wasm_call_ctors?.()
      qIn = port.blood_alloc(Q_ROOM, 16) >>> 0
      qOut = port.blood_alloc(Q_ROOM, 16) >>> 0
      if (qIn === 0 || qOut === 0) throw new Error('out of memory')
      qPort = port
      qViews()
    } catch {
      qModule = null
      return false
    }
  }
  qAt = qIn
  return true
}
const qViews = () => { qv = new DataView(qPort.memory.buffer); qb = new Uint8Array(qPort.memory.buffer) }
const qNum = v => {
  if (typeof v !== 'number') return false
  qv.setFloat64(qAt, v, true)
  qAt += 8
  return true
}
const qBool = v => {
  if (typeof v !== 'boolean') return false
  qb[qAt++] = v ? 1 : 0
  return true
}
const qText = v => {
  if (typeof v !== 'string' || v.length > 32) return false
  qb[qAt++] = v.length
  for (let i = 0; i < v.length; i++) {
    const c = v.charCodeAt(i)
    if (c > 127) return false
    qb[qAt++] = c
  }
  return true
}
const qNums = v => {
  if (!Array.isArray(v) || v.length > 16) return false
  const n = v.length
  qb[qAt++] = n
  for (let i = 0; i < n; i++) if (!qNum(v[i])) return false
  return true
}
const qRun = (quick, call) => {
  // Node still warms up in the first calls, so only a really long one says something then.
  const calls = quick.calls++, early = calls < 8, timed = early || calls % 64 === 63
  const start = timed ? performance.now() : 0
  let length
  try {
    length = call()
  } catch {
    // A trap leaves the instance half way through a call: the next one gets a new instance.
    qPort = null
    quick.slow++
    return false
  }
  if (qb.length === 0) qViews()
  if (timed) {
    // Three in a row, because anything else on the machine can hold up a single one.
    quick.slow = performance.now() - start > (early ? 0.1 : 0.003) ? quick.slow + 1 : 0
  }
  // A longer reply stays behind in the port's memory: this function answers with too much.
  if (length > Q_ROOM) {
    quick.slow = 3
    return false
  }
  return qb[qOut] === 0
}
let qp = 0
const qLength = () => {
  let value = 0, shift = 0, byte
  qp = qOut + 1
  do {
    byte = qb[qp++]
    value |= (byte & 127) << shift
    shift += 7
  } while (byte > 127)
  return value
}
const qTakeText = () => {
  const n = qLength()
  let text = ''
  if (n < 48) {
    for (let i = 0; i < n; i++) {
      const c = qb[qp + i]
      if (c > 127) return Buffer.from(qb.buffer, qp, n).toString()
      text += String.fromCharCode(c)
    }
    return text
  }
  return Buffer.from(qb.buffer, qp, n).toString()
}
const qTakeNums = () => {
  const n = qLength(), out = []
  for (let i = 0; i < n; i++) out.push(qv.getFloat64(qp + 8 * i, true))
  return out
}
"#;
