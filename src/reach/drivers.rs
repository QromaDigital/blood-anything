//! What the `record` drivers need to run the instrumented copies: the functions the copies call,
//! and the hook that loads a copy in place of its original.

pub const ENV: &str = "BLOOD_ANYTHING_REACH";

/// Added to the `record` driver of Node. Each call's outcomes and operands go on its line.
pub const JS: &str = r#"
const reachFiles = process.env.BLOOD_ANYTHING_REACH ? JSON.parse(process.getBuiltinModule('node:fs').readFileSync(process.env.BLOOD_ANYTHING_REACH, 'utf8')) : null
let takeSeen
const seen = () => takeSeen ? { reach: takeSeen() } : {}
if (reachFiles) {
  const { isProxy } = process.getBuiltinModule('node:util').types
  const plain = (x, deep = true) => {
    if (x === null || typeof x === 'boolean') return x
    if (x === undefined) return { $undefined: true }
    if (typeof x === 'number') return Number.isFinite(x) ? x : null
    if (typeof x === 'bigint') return { $bigint: String(x) }
    if (typeof x === 'string') return x.length > 300 ? { $long: x.length } : x.isWellFormed?.() === false ? null : x
    if (!deep) return null
    if (typeof x !== 'object' || isProxy(x)) return null
    const proto = Object.getPrototypeOf(x)
    if (proto === RegExp.prototype) return { $regex: x.source, flags: x.flags }
    if (proto === Array.prototype) return { $items: Array.from({ length: Math.min(x.length, 40) }, (_, i) => plain(Object.getOwnPropertyDescriptor(x, i)?.value, false)) }
    if (proto === Set.prototype) return { $items: [...x].slice(0, 40).map(y => plain(y, false)) }
    if (proto === Map.prototype) return { $items: [...x.keys()].slice(0, 40).map(y => plain(y, false)) }
    if (proto === Object.prototype || proto === null) return { $items: Object.keys(x).slice(0, 40) }
    return null
  }
  const sample = (x) => { try { return plain(x) } catch { return null } }
  const held = []
  let hits = new Set()
  let values = []
  let counts = new Map()
  const loadedFiles = new Set()
  const note = (site, outcome) => {
    const id = site * 2 + (outcome ? 1 : 0)
    hits.add(id)
    const n = counts.get(id) ?? 0
    if (n < 3) {
      counts.set(id, n + 1)
      values.push([id, (held[site] ?? []).map(sample)])
    }
    held[site] = undefined
  }
  globalThis.__ra = {
    v: (site, i, x) => { (held[site] ??= [])[i] = x; return x },
    t: (site, x) => { note(site, !!x); return x },
    n: (site, x) => { note(site, x !== null && x !== undefined); return x },
    h: (site) => { note(site, true) },
    d: (site, x) => {
      held[site] = [x]
      const n = counts.get(site * 2) ?? 0
      if (n < 3) {
        counts.set(site * 2, n + 1)
        values.push([site * 2, [sample(x)]])
      }
      return x
    },
    f: (file) => { loadedFiles.add(file) },
    c: (site, subject, x) => {
      const on = held[subject]?.[0]
      held[site] = [on, x]
      note(site, on === x)
      return x
    },
  }
  takeSeen = () => {
    const out = { files: [...loadedFiles], hits: [...hits].sort((a, b) => a - b), values }
    hits = new Set()
    values = []
    counts = new Map()
    return out
  }
  const { default: Module } = await import('node:module')
  const compile = Module.prototype._compile
  Module.prototype._compile = function (text, filename, ...rest) {
    const copy = reachFiles[filename]
    return compile.call(this, copy && !/\.[mc]?tsx?$/.test(filename) ? copy : text, filename, ...rest)
  }
}
"#;

/// Added to Node's resolve hook: the copy's text for a file that has one.
pub const LOAD_JS: &str = r#"
import { readFileSync } from 'node:fs'
const reachFiles = JSON.parse(readFileSync(process.env.BLOOD_ANYTHING_REACH, 'utf8'))
export async function load(url, context, next) {
  const loaded = await next(url, context)
  const copy = url.startsWith('file:') ? reachFiles[fileURLToPath(url)] : undefined
  return copy !== undefined && loaded.source != null ? { ...loaded, source: copy } : loaded
}
"#;

/// The module the Python driver imports from its own folder when it runs copies.
pub const PY_MODULE: &str = "blood_anything_reach.py";
pub const PY: &str = r#"import builtins
import importlib.machinery
import json
import os
import re


def start(path):
    with open(path, encoding="utf-8") as f:
        copies = json.load(f)
    held = {}
    state = {"hits": set(), "values": [], "counts": {}, "unsure": set()}
    built_in = type(int.__bool__)
    pattern_type = type(re.compile(""))
    parents = type.__dict__["__mro__"].__get__
    names = type.__dict__["__dict__"].__get__

    def plain(x, deep=True):
        if x is None or isinstance(x, bool):
            return x
        if type(x) is int:
            return x if abs(x) < 2**53 else None
        if type(x) is float:
            return {"$float": x} if x == x and abs(x) != float("inf") else None
        if type(x) is str:
            try:
                x.encode("utf-8")
            except UnicodeEncodeError:
                return None
            return x if len(x) <= 300 else {"$long": len(x)}
        if not deep:
            return None
        if type(x) is pattern_type:
            text = plain(x.pattern) if type(x.pattern) is str else None
            return {"$regex": text, "flags": ""} if type(text) is str else None
        if type(x) in (list, tuple):
            return {"$items": [plain(y, False) for y in x[:40]]}
        if type(x) in (set, frozenset):
            return {"$items": sorted((plain(y, False) for y in x), key=repr)[:40]}
        if type(x) is dict:
            return {"$items": [plain(y, False) for y in list(x)[:40]]}
        return None

    def note(site, outcome):
        key = site * 2 + (1 if outcome else 0)
        state["hits"].add(key)
        n = state["counts"].get(key, 0)
        if n < 3:
            state["counts"][key] = n + 1
            given = held.get(site, {})
            state["values"].append([key, [plain(given.get(i)) for i in range(max(given) + 1)] if given else []])
        held.pop(site, None)

    def v(site, i, x):
        held.setdefault(site, {})[i] = x
        return x

    def truth(x):
        if x is None or x is True or x is False:
            return bool(x)
        for name in ("__bool__", "__len__"):
            for base in parents(type(x)):
                if name in names(base):
                    if type(names(base)[name]) is not built_in:
                        return None
                    try:
                        return bool(x)
                    except Exception:
                        return None
        return True

    def t(site, x):
        outcome = truth(x)
        if outcome is None:
            held.pop(site, None)
            state["unsure"].add(site)
        else:
            note(site, outcome)
        return x

    def c(site, x):
        x = bool(x)
        note(site, x)
        return x

    def h(site):
        note(site, True)

    def d(site, x):
        n = state["counts"].get(site * 2, 0)
        if n < 3:
            state["counts"][site * 2] = n + 1
            state["values"].append([site * 2, [plain(x)]])
        return x

    loaded = set()
    builtins._ra_v, builtins._ra_t, builtins._ra_c = v, t, c
    builtins._ra_h, builtins._ra_d, builtins._ra_f = h, d, loaded.add
    loader = importlib.machinery.SourceFileLoader
    get_code = loader.get_code

    def instrumented(self, fullname):
        file = self.get_filename(fullname)
        copy = copies.get(os.path.realpath(file))
        if copy is None:
            return get_code(self, fullname)
        return self.source_to_code(copy.encode("utf-8"), file)

    loader.get_code = instrumented

    def take():
        out = {key: sorted(state[key]) for key in ("hits", "unsure")}
        out.update(files=sorted(loaded), values=state["values"])
        state.update(hits=set(), values=[], counts={}, unsure=set())
        return out

    return take
"#;
