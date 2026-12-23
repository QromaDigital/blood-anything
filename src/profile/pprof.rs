//! Offline CPU profiles exported by Pyroscope or another pprof producer.
//! Wire numbers follow https://github.com/google/pprof/blob/main/proto/profile.proto.
//! Decode only the tables needed for symbolized stacks. No remote symbol lookup.
use super::{Acc, Key, Lang, Report, go_name, report, sampled_callers};
use crate::walk::Canonical;
use anyhow::{Context, Result, bail, ensure};
use prost::Message;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path};

const LIMIT: u64 = 16 * 1024 * 1024;
const MAX_STACK: usize = 1024;
const MAX_ROWS: usize = 500_000;
const MAX_NUMBERS: usize = 8 * 1024 * 1024;
const MAX_FRAMES: usize = 16 * 1024 * 1024;

#[derive(Message)]
struct Profile {
    #[prost(message, repeated, tag = "1")]
    types: Vec<ValueType>,
    #[prost(message, repeated, tag = "2")]
    samples: Vec<Sample>,
    #[prost(message, repeated, tag = "4")]
    locations: Vec<Location>,
    #[prost(message, repeated, tag = "5")]
    functions: Vec<Function>,
    #[prost(string, repeated, tag = "6")]
    strings: Vec<String>,
    #[prost(int64, tag = "10")]
    duration_nanos: i64,
}

#[derive(Message)]
struct ValueType {
    #[prost(int64, tag = "1")]
    kind: i64,
    #[prost(int64, tag = "2")]
    unit: i64,
}

#[derive(Message)]
struct Sample {
    #[prost(uint64, repeated, tag = "1")]
    locations: Vec<u64>,
    #[prost(int64, repeated, tag = "2")]
    values: Vec<i64>,
}

#[derive(Message)]
struct Location {
    #[prost(uint64, tag = "1")]
    id: u64,
    #[prost(message, repeated, tag = "4")]
    lines: Vec<Line>,
}

#[derive(Message)]
struct Line {
    #[prost(uint64, tag = "1")]
    function: u64,
    #[prost(int64, tag = "2")]
    line: i64,
}

#[derive(Message)]
struct Function {
    #[prost(uint64, tag = "1")]
    id: u64,
    #[prost(int64, tag = "2")]
    name: i64,
    #[prost(int64, tag = "4")]
    filename: i64,
    #[prost(int64, tag = "5")]
    start: i64,
}

fn delimited<'a>(buf: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = prost::decode_length_delimiter(&mut *buf)?;
    buf.split_off(..len).context("truncated pprof field")
}

// A repeated empty message costs two wire bytes, and a packed integer
// can cost just one. Bound both before prost allocates any repeated fields.
fn preflight(mut buf: &[u8]) -> Result<()> {
    use prost::encoding::{WireType, decode_key, decode_varint, skip_field};
    let (mut rows, mut lines, mut numbers) = (0, 0, 0);
    while !buf.is_empty() {
        let (table, wire) = decode_key(&mut buf)?;
        rows += 1;
        ensure!(rows <= MAX_ROWS, "too many pprof rows");
        if !matches!(table, 2 | 4) || wire != WireType::LengthDelimited {
            skip_field(wire, table, &mut buf, Default::default())?;
            continue;
        }
        let mut row = delimited(&mut buf)?;
        let (mut depth, mut values) = (0, 0);
        while !row.is_empty() {
            let (tag, wire) = decode_key(&mut row)?;
            match (table, tag) {
                (2, 1 | 2) => {
                    // Sample.location_id and Sample.value can mix packed
                    // and unpacked runs, including several runs of one field.
                    let count = match wire {
                        WireType::Varint => {
                            decode_varint(&mut row)?;
                            1
                        }
                        WireType::LengthDelimited => {
                            let mut packed = delimited(&mut row)?;
                            let mut n = 0;
                            while !packed.is_empty() {
                                decode_varint(&mut packed)?;
                                n += 1;
                            }
                            n
                        }
                        _ => bail!("invalid pprof sample field"),
                    };
                    numbers += count;
                    ensure!(numbers <= MAX_NUMBERS, "too many pprof sample entries");
                    if tag == 1 {
                        depth += count;
                    } else {
                        values += count;
                        // Each value must have its own top-level ValueType.
                        ensure!(values <= MAX_ROWS, "too many pprof sample values");
                    }
                }
                (4, 4) => {
                    lines += 1;
                    ensure!(lines <= MAX_ROWS, "too many pprof lines");
                    depth += 1;
                    skip_field(wire, tag, &mut row, Default::default())?;
                }
                _ => skip_field(wire, tag, &mut row, Default::default())?,
            }
            ensure!(depth <= MAX_STACK, "pprof stack exceeds {MAX_STACK} frames");
        }
    }
    Ok(())
}

fn read(reader: impl Read) -> Result<Profile> {
    let mut bytes = Vec::new();
    reader.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "pprof input exceeds 16 MiB");
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut decoded = Vec::new();
        flate2::read::MultiGzDecoder::new(&bytes[..])
            .take(LIMIT + 1)
            .read_to_end(&mut decoded)?;
        ensure!(
            decoded.len() as u64 <= LIMIT,
            "pprof exceeds 16 MiB after decompression"
        );
        bytes = decoded;
    }
    preflight(&bytes)?;
    Profile::decode(&bytes[..]).context("decoding pprof protobuf")
}

fn safe_label(label: &str) -> bool {
    !label.contains(['`', '|']) && !label.chars().any(char::is_control)
}

// Do not guess by basename. Mapping /app/src/a.go to a checkout requires an
// explicit /app prefix. Unmatched frames still contribute to total sample time.
fn local(root: &Path, file: &str, prefix: Option<&Path>, lang: Lang) -> Option<String> {
    // Accept only local file URLs. A remote authority must not become a
    // relative directory, or trigger an outbound network filesystem lookup.
    if crate::walk::is_file_url(file) && !crate::walk::is_local_file_url(file) {
        return None;
    }
    let decoded = crate::walk::file_url_path(file, prefix.unwrap_or(root));
    let raw = decoded.as_deref().unwrap_or(file);
    // A drive prefix identifies Windows separators even on a Unix checkout.
    // Without one, a backslash may be a literal byte in a Unix filename.
    if raw.starts_with("//") || raw.starts_with(r"\\") || !safe_label(raw) {
        return None;
    }
    // Reject other URL schemes before the filesystem can collapse "://"
    // into ":/". A colon elsewhere is a valid Unix filename character.
    if raw
        .split_once("://")
        .is_some_and(|(scheme, _)| !scheme.contains('/'))
        && !crate::walk::has_drive(raw)
    {
        return None;
    }
    let normalize = |s: &str| {
        if cfg!(windows) || crate::walk::has_drive(s) {
            s.replace('\\', "/")
        } else {
            s.to_owned()
        }
    };
    let clean = normalize(raw);
    let path = Path::new(&clean);
    let relative = match prefix {
        Some(base) => path.strip_prefix(normalize(base.to_str()?)).ok()?,
        None if cfg!(unix) && crate::walk::has_drive(raw) => return None,
        None => path,
    };
    if relative
        .components()
        .any(|part| part == Component::ParentDir)
        || !lang.extensions().contains(&relative.extension()?.to_str()?)
    {
        return None;
    }
    // Canonicalize before testing containment, including absolute paths
    // through an alias of the checkout (e.g. /tmp vs /private/tmp).
    let target = root.join(relative).canonical().ok()?;
    if !target.starts_with(root)
        || !target.is_file()
        || !lang.extensions().contains(&target.extension()?.to_str()?)
    {
        return None;
    }
    let key = target.strip_prefix(root).ok()?.to_str()?;
    #[cfg(windows)]
    let key = key.replace('\\', "/");
    #[cfg(windows)]
    let key = key.as_str();
    if !safe_label(key)
        || key.starts_with(['<', '~'])
        || (cfg!(windows) && key.contains(':'))
        || crate::walk::has_drive(key)
        || key.split('/').any(|p| {
            matches!(
                p,
                "node_modules"
                    | "site-packages"
                    | "dist-packages"
                    | ".venv"
                    | "venv"
                    | "vendor"
                    | "gems"
            )
        })
    {
        return None;
    }
    Some(key.to_owned())
}

fn imported(root: &Path, p: Profile, lang: Lang, prefix: Option<&Path>) -> Result<Report> {
    ensure!(
        p.strings.first().is_some_and(String::is_empty),
        "invalid pprof string table"
    );
    let string = |i: i64| -> Result<&str> {
        p.strings
            .get(usize::try_from(i)?)
            .map(String::as_str)
            .context("invalid pprof string index")
    };
    let mut cpu = None;
    for (index, ty) in p.types.iter().enumerate() {
        if string(ty.kind)? == "cpu" && string(ty.unit)? == "nanoseconds" {
            ensure!(cpu.replace(index).is_none(), "ambiguous CPU sample columns");
        }
    }
    let cpu = cpu.context("expected a pprof CPU profile with cpu/nanoseconds samples")?;
    // One sampled PC is not a function definition. If the producer omits
    // start_line, group the function's PCs at its earliest known line.
    let mut first = HashMap::<u64, u32>::new();
    let mut locations = HashMap::new();
    for location in &p.locations {
        for line in &location.lines {
            if let Ok(at) = u32::try_from(line.line)
                && at != 0
            {
                first
                    .entry(line.function)
                    .and_modify(|n| *n = (*n).min(at))
                    .or_insert(at);
            }
        }
        ensure!(
            location.id != 0 && locations.insert(location.id, &location.lines).is_none(),
            "invalid or duplicate pprof location id"
        );
    }
    // Distinct function IDs can name the same source location. Intern that
    // key once, so even a long name costs one integer per frame in a stack.
    let mut remaining = 128 * 1024 * 1024usize;
    let mut symbols = HashMap::new();
    let mut files = HashMap::new();
    let mut intern = HashMap::new();
    for func in &p.functions {
        ensure!(
            func.id != 0 && !symbols.contains_key(&func.id),
            "invalid or duplicate pprof function id"
        );
        let name = string(func.name)?;
        let filename = string(func.filename)?;
        ensure!(
            name.len() <= 16384
                && filename.len() <= 4096
                && safe_label(name)
                && safe_label(filename),
            "invalid pprof symbol or path"
        );
        let file = files
            .entry(func.filename)
            .or_insert_with(|| local(root, filename, prefix, lang));
        // A short symlink may resolve to a much longer repository key.
        let path_len = filename.len().max(file.as_ref().map_or(0, String::len));
        remaining = remaining
            .checked_sub(name.len() + path_len + 64)
            .context("pprof symbol table too large")?;
        let frame = file.as_ref().filter(|_| !name.is_empty()).map(|file| {
            let name = if lang == Lang::Go {
                go_name(name)
            } else {
                name.to_owned()
            };
            let at = u32::try_from(func.start)
                .ok()
                .filter(|n| *n != 0)
                .or_else(|| first.get(&func.id).copied())
                .unwrap_or_default();
            let next = intern.len();
            *intern.entry((file.clone(), name, at)).or_insert(next)
        });
        symbols.insert(func.id, frame);
    }
    let mut keys = vec![Key::default(); intern.len()];
    for (key, index) in intern {
        keys[index] = key;
    }
    let mut functions = HashMap::<usize, Acc>::new();
    let mut callers = HashMap::<(usize, usize), f64>::new();
    let mut frames_left = MAX_FRAMES;
    let mut stack = Vec::new();
    let mut total = 0.0;
    for sample in p.samples {
        ensure!(
            sample.values.len() == p.types.len(),
            "wrong number of pprof sample values"
        );
        let ns = sample.values[cpu];
        ensure!(ns >= 0, "negative CPU samples cannot be ranked");
        stack.clear();
        // pprof puts the leaf and the innermost inlined frame first. Keep
        // unresolved leaves so callers don't inherit time spent in libraries.
        for id in sample.locations {
            let lines = locations.get(&id).context("unknown pprof location")?;
            let depth = lines.len().max(1);
            ensure!(
                stack.len() + depth <= MAX_STACK,
                "pprof stack exceeds {MAX_STACK} frames"
            );
            frames_left = frames_left
                .checked_sub(depth)
                .context("too many expanded pprof frames")?;
            if lines.is_empty() {
                stack.push(None);
            }
            for line in *lines {
                stack.push(
                    *symbols
                        .get(&line.function)
                        .context("unknown pprof function")?,
                );
            }
        }
        if ns == 0 {
            continue;
        }
        let ms = ns as f64 / 1_000_000.0;
        total += ms;
        let frames = stack.iter().rev().flatten().copied();
        for (id, caller) in sampled_callers(frames, |id| keys[id].1.starts_with("(anonymous)")) {
            functions.entry(id).or_default().total_ms += ms;
            if let Some(caller) = caller {
                // Charge for the retained edge only once, even when millions
                // of samples have exactly the same pair of functions.
                let edge = callers.entry((id, caller));
                if matches!(edge, std::collections::hash_map::Entry::Vacant(_)) {
                    let (file, name, _) = &keys[caller];
                    remaining = remaining
                        .checked_sub(file.len() + name.len() + 128)
                        .context("pprof caller table too large")?;
                }
                *edge.or_default() += ms;
            }
        }
        if let Some(&Some(leaf)) = stack.first() {
            functions.entry(leaf).or_default().self_ms += ms;
        }
    }
    ensure!(total > 0.0, "pprof contains no positive CPU samples");
    if functions.is_empty() {
        bail!(
            "no sampled functions matched files in this repository. Check --lang and --strip-prefix and export a symbolized CPU profile"
        );
    }
    for ((id, caller), ms) in callers {
        functions
            .entry(id)
            .or_default()
            .callers
            .insert(keys[caller].clone(), (ms, None));
    }
    let functions = functions
        .into_iter()
        .map(|(id, acc)| (std::mem::take(&mut keys[id]), acc))
        .collect();
    let mut result = report(root, lang, &[], functions, 0.0, total);
    let duration_ms = (p.duration_nanos > 0).then_some(p.duration_nanos as f64 / 1_000_000.0);
    let mut warnings = vec![
        "Percentages use sampled CPU time. Wait time and call counts are unavailable in CPU samples.",
    ];
    match duration_ms {
        None => warnings.push("The export has no wall duration. Check the recording interval before trusting the ranking."),
        Some(ms) if ms < super::SHORT_RUN_MS => warnings.push("The wall duration is short. Profile a longer workload before trusting the ranking."),
        Some(_) => (),
    }
    result.pprof = Some(super::PprofInfo {
        duration_ms,
        sample_type: "cpu/nanoseconds",
        warnings,
    });
    Ok(result)
}

/// Read a local CPU profile without executing a workload or contacting the producer.
pub fn import(
    root: &Path,
    path: &Path,
    lang: Option<Lang>,
    prefix: Option<&Path>,
) -> Result<Report> {
    let root = crate::walk::resolve_workload_root(root, "profile")?;
    let lang = lang
        .or_else(|| Lang::detect_optional(&root))
        .context("could not detect project language for pprof. Specify --lang")?;
    let profile = if path == Path::new("-") {
        read(std::io::stdin().lock())?
    } else {
        read(std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?)?
    };
    imported(&root, profile, lang, prefix)
}

#[cfg(test)]
pub(crate) fn fixture_bytes() -> Vec<u8> {
    tests::fixture().encode_to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    pub(super) fn fixture() -> Profile {
        Profile {
            types: vec![
                ValueType { kind: 1, unit: 2 },
                ValueType { kind: 3, unit: 4 },
            ],
            strings: [
                "",
                "samples",
                "count",
                "cpu",
                "nanoseconds",
                "run",
                "step",
                "/app/calc.py",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            functions: vec![
                Function {
                    id: 1,
                    name: 5,
                    filename: 7,
                    start: 1,
                },
                Function {
                    id: 2,
                    name: 6,
                    filename: 7,
                    start: 3,
                },
            ],
            locations: vec![
                Location {
                    id: 1,
                    lines: vec![
                        Line {
                            function: 2,
                            line: 4,
                        },
                        Line {
                            function: 1,
                            line: 2,
                        },
                    ],
                },
                Location {
                    id: 2,
                    lines: vec![],
                },
            ],
            samples: vec![
                Sample {
                    locations: vec![1],
                    values: vec![200, 3_000_000],
                },
                Sample {
                    locations: vec![2, 1],
                    values: vec![400, 1_000_000],
                },
                Sample {
                    locations: vec![2],
                    values: vec![10, 1_000_000],
                },
            ],
            duration_nanos: 9_000_000,
        }
    }

    fn analyze(p: Profile, prefix: &str) -> Result<Report> {
        let temp = super::super::work_dir()?;
        let root = temp.path().canonical()?;
        std::fs::write(
            root.join("calc.py"),
            "def run(x):\n    return step(x)\ndef step(x):\n    return x + 1\n",
        )?;
        imported(&root, p, Lang::Python, Some(Path::new(prefix)))
    }

    #[test]
    fn gzip_and_raw_cpu_profiles_agree_on_times_and_inlined_callers() {
        let raw = fixture().encode_to_vec();
        let mut gzip = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        gzip.write_all(&raw).unwrap();
        let compressed = gzip.finish().unwrap();
        let input = read(&raw[..]).unwrap();
        let temp = super::super::work_dir().unwrap();
        let root = temp.path().canonical().unwrap();
        std::fs::write(
            root.join("calc.py"),
            "def run(x):\n    return step(x)\ndef step(x):\n    return x + 1\n",
        )
        .unwrap();
        let import =
            |profile| imported(&root, profile, Lang::Python, Some(Path::new("/app"))).unwrap();
        let a = import(input);
        let b = import(read(&compressed[..]).unwrap());
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!((a.total_ms, a.repo_pct), (5., 60.));
        assert_eq!(a.pprof.as_ref().unwrap().duration_ms, Some(9.));
        let step = &a.hot[0];
        assert_eq!(
            (step.name.as_str(), step.line, step.total_ms, step.self_ms),
            ("step", 3, 4., 3.)
        );
        assert_eq!(step.callers[0].name, "run");
        assert!(!super::super::markdown(&a).contains("cProfile"));
        assert!(read(&compressed[..compressed.len() - 1]).is_err());
    }

    #[test]
    fn warn_about_missing_waits_and_use_only_recorded_wall_duration_for_short_runs() {
        for (duration, missing, short) in [
            (0, true, false),
            (9_000_000, false, true),
            (1_000_000_000, false, false),
        ] {
            let mut p = fixture();
            p.duration_nanos = duration;
            let result = analyze(p, "/app").unwrap();
            let json = serde_json::to_value(&result).unwrap();
            let warnings = json["pprof"]["warnings"].to_string();
            let text = super::super::markdown(&result);
            for output in [&warnings, &text] {
                assert!(output.contains("Wait time and call counts are unavailable"));
                assert_eq!(output.contains("no wall duration"), missing);
                assert_eq!(output.contains("wall duration is short"), short);
            }
            assert_eq!(json["pprof"]["duration_ms"].is_null(), missing);
            assert_eq!(text.contains("Recorded wall duration"), !missing);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_colons_are_valid_without_accepting_foreign_locations() {
        let temp = super::super::work_dir().unwrap();
        let root = temp.path().canonical().unwrap();
        let file = "src/a:b.py";
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join(file), "def step(x): return x").unwrap();
        let mut p = fixture();
        p.strings[7] = file.into();
        let result = imported(&root, p, Lang::Python, None).unwrap();
        assert_eq!(result.hot[0].file, file);
        assert_eq!(result.repo_pct, 60.);
        for url in [
            "file:///app/src/a%3Ab.py",
            "FILE:///app/src/a%3Ab.py",
            "File:///app/src/a%3Ab.py",
            "fIlE:///app/src/a%3Ab.py",
        ] {
            assert_eq!(
                local(&root, url, Some(Path::new("/app")), Lang::Python).as_deref(),
                Some(file)
            );
        }
        // Canonicalization collapses duplicate slashes. Even if a matching
        // directory exists, a foreign URL or drive must not count as local.
        for other in [
            "https://host/a.py",
            "C:/a.py",
            "file://host/a.py",
            "FILE://host/a.py",
            "File://host/a.py",
            "fIlE://host/a.py",
        ] {
            assert_eq!(local(&root, other, None, Lang::Python), None);
        }
        for other in ["https://host/a.py", "C:/a.py"] {
            let path = root.join(other);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
            assert_eq!(local(&root, other, None, Lang::Python), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_backslashes_are_not_directory_separators() {
        let temp = super::super::work_dir().unwrap();
        let root = temp.path().canonical().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/calc.py"), "def wrong(): pass").unwrap();
        let lookup = |s: &str, prefix: &str| local(&root, s, Some(Path::new(prefix)), Lang::Python);
        let literal = r"src\calc.py";
        assert_eq!(lookup(r"/app/src\calc.py", "/app"), None);
        std::fs::write(root.join(literal), "def step(x): return x").unwrap();
        std::os::unix::fs::symlink(root.join(literal), root.join("alias.py")).unwrap();
        for path in [
            r"/app/src\calc.py",
            "file:///app/src%5Ccalc.py",
            "/app/alias.py",
        ] {
            assert_eq!(lookup(path, "/app").as_deref(), Some(literal));
        }
        assert_eq!(
            lookup(r"C:\app\src\calc.py", r"C:\app").as_deref(),
            Some("src/calc.py")
        );
        assert_eq!(
            lookup(r"/my\app/src\calc.py", r"/my\app").as_deref(),
            Some(literal)
        );
        assert_eq!(lookup(r"/my\app/src\calc.py", "/my/app"), None);
        let mut p = fixture();
        p.strings[7] = r"/app/src\calc.py".into();
        let result = imported(&root, p, Lang::Python, Some(Path::new("/app"))).unwrap();
        assert_eq!(result.hot[0].file, literal);
    }

    #[test]
    fn fractional_cpu_shares_are_reproducible_across_map_seeds_and_encodings() {
        let mut p = fixture();
        p.samples.clear();
        p.functions.clear();
        p.locations.clear();
        for id in 1..=3 {
            p.functions.push(Function {
                id,
                name: 5,
                filename: 7,
                start: id as i64,
            });
            p.locations.push(Location {
                id,
                lines: vec![Line {
                    function: id,
                    line: id as i64,
                }],
            });
            p.samples.push(Sample {
                locations: vec![id],
                values: vec![1, id as i64 * 100_000],
            });
        }
        // Keep 0.4 ms outside the repo so clamping to 100% cannot hide a rounding error.
        p.locations.push(Location {
            id: 4,
            lines: Vec::new(),
        });
        p.samples.push(Sample {
            locations: vec![4],
            values: vec![1, 400_000],
        });
        let raw = p.encode_to_vec();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&raw).unwrap();
        let gzip = encoder.finish().unwrap();
        let temp = super::super::work_dir().unwrap();
        let root = temp.path().canonical().unwrap();
        std::fs::write(root.join("calc.py"), "def run(): pass").unwrap();
        let json = |data: &[u8]| {
            let r = imported(
                &root,
                read(data).unwrap(),
                Lang::Python,
                Some(Path::new("/app")),
            )
            .unwrap();
            assert!((r.repo_pct - 60.).abs() < 1e-10);
            serde_json::to_string(&r).unwrap()
        };
        let first = json(&raw);
        for _ in 0..12 {
            assert_eq!(json(&gzip), first);
        }
    }

    #[test]
    fn map_windows_paths_and_merge_pcs_without_start_line() {
        let mut p = fixture();
        p.strings[7] = r"C:\app\calc.py".into();
        p.functions[1].start = 0;
        p.locations.push(Location {
            id: 3,
            lines: vec![Line {
                function: 2,
                line: 9,
            }],
        });
        p.samples.push(Sample {
            locations: vec![3],
            values: vec![1, 2_000_000],
        });
        let result = analyze(p, r"C:\app").unwrap();
        let rows: Vec<_> = result.hot.iter().filter(|row| row.name == "step").collect();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].line, rows[0].total_ms), (4, 6.));
    }

    #[test]
    fn repeated_recursive_stacks_charge_each_retained_caller_once() {
        let mut p = fixture();
        // Charging the full symbol on every visit used to exhaust 128 MiB.
        p.strings[5] = "f".repeat(16_384);
        p.samples = (0..5_000)
            .map(|_| Sample {
                locations: vec![1, 1],
                values: vec![1, 1_000_000],
            })
            .collect();
        let report = analyze(read(&p.encode_to_vec()[..]).unwrap(), "/app").unwrap();
        let step = report.hot.iter().find(|row| row.name == "step").unwrap();
        assert_eq!(
            (report.total_ms, step.total_ms, step.self_ms),
            (5_000., 5_000., 5_000.)
        );
        assert_eq!(step.callers.len(), 1);
        assert_eq!(step.callers[0].ms, 5_000.);
        assert_eq!(step.callers[0].name.len(), 16_384);
    }

    #[test]
    fn reject_unsafe_report_fields_and_unknown_project_language() {
        for bad in ["bad|cell", "bad`span", "bad\u{1b}[31m", "bad\nline"] {
            let mut p = fixture();
            p.strings[6] = bad.into();
            assert!(
                analyze(p, "/app")
                    .unwrap_err()
                    .to_string()
                    .contains("symbol")
            );
        }
        let temp = super::super::work_dir().unwrap();
        let error = import(temp.path(), Path::new("missing.pb"), None, None).unwrap_err();
        assert!(error.to_string().contains("Specify --lang"));
    }

    #[test]
    fn resolve_local_file_urls_and_check_the_canonical_target() {
        let mut p = fixture();
        p.strings[7] = "file:///app/calc%2Epy".into();
        assert_eq!(analyze(p, "/app").unwrap().repo_pct, 60.);
        let temp = super::super::work_dir().unwrap();
        let root = temp.path().canonical().unwrap();
        std::fs::write(root.join("calc.py"), "").unwrap();
        assert!(local(&root, "file://host/calc.py", None, Lang::Python).is_none());
        #[cfg(unix)]
        {
            let other = super::super::work_dir().unwrap();
            let alias = other.path().join("alias");
            std::os::unix::fs::symlink(&root, &alias).unwrap();
            let url = format!("file://{}/calc.py", alias.display());
            assert_eq!(
                local(&root, &url, None, Lang::Python).as_deref(),
                Some("calc.py")
            );
            let outside = other.path().join("outside.py");
            std::fs::write(&outside, "").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("escape.py")).unwrap();
            assert!(local(&root, "escape.py", None, Lang::Python).is_none());
        }
    }

    #[test]
    fn preflight_bounds_nested_fields_including_split_and_unpacked_runs() {
        fn field(tag: u32, payload: &[u8]) -> Vec<u8> {
            let mut b = Vec::new();
            prost::encoding::encode_key(tag, prost::encoding::WireType::LengthDelimited, &mut b);
            prost::encode_length_delimiter(payload.len(), &mut b).unwrap();
            b.extend_from_slice(payload);
            b
        }
        let mut row = field(1, &[0xac, 2].repeat(MAX_STACK - 1));
        row.extend([0x08, 1, 0x10, 1]);
        row.extend(field(2, &[42]));
        let p = read(&field(2, &row)[..]).unwrap();
        assert_eq!(p.samples[0].locations.len(), MAX_STACK);
        assert_eq!(p.samples[0].values, [1, 42]);
        row.extend(field(1, &[1]));
        assert!(preflight(&field(2, &row)).is_err());
        assert!(preflight(&field(2, &field(2, &vec![0; MAX_ROWS + 1]))).is_err());
        let lines = [0x22, 0].repeat(MAX_STACK);
        assert!(preflight(&field(4, &lines).repeat(MAX_ROWS / MAX_STACK + 1)).is_err());
        assert!(preflight(&field(2, &field(1, &[0x80]))).is_err());
        assert!(preflight(&[0x12, 0x7f]).is_err());

        // Each location fits, but the combined inlined stack does not.
        // A partial import would silently change both time and attribution.
        let mut p = fixture();
        p.samples[1].locations = vec![1; MAX_STACK / 2 + 1];
        assert!(
            analyze(p, "/app")
                .unwrap_err()
                .to_string()
                .contains("stack exceeds")
        );
    }

    #[test]
    fn omit_installed_libraries_and_reject_excess_rows_and_bytes() {
        let temp = super::super::work_dir().unwrap();
        let root = temp.path().canonical().unwrap();
        std::fs::create_dir(root.join("vendor")).unwrap();
        std::fs::write(root.join("vendor/local.py"), "").unwrap();
        assert!(local(&root, "vendor/local.py", None, Lang::Python).is_none());
        assert!(
            read(std::io::repeat(0))
                .unwrap_err()
                .to_string()
                .contains("16 MiB")
        );
        let rows = [0x12u8, 0].repeat(500_001);
        assert!(
            read(&rows[..])
                .unwrap_err()
                .to_string()
                .contains("too many")
        );
    }

    #[test]
    fn reject_unmatched_ambiguous_and_inconsistent_profiles() {
        assert!(analyze(fixture(), "/apps").is_err());
        let mut p = fixture();
        p.strings[7] = "/app/../calc.py".into();
        assert!(analyze(p, "/app").is_err());
        let mut p = fixture();
        p.strings[3] = "alloc_space".into();
        assert!(analyze(p, "/app").is_err());
        let mut p = fixture();
        p.types[0] = ValueType { kind: 3, unit: 4 };
        assert!(analyze(p, "/app").is_err());
        let mut p = fixture();
        p.samples[0].values.pop();
        assert!(analyze(p, "/app").is_err());
        let mut p = fixture();
        p.samples[0].locations.push(13);
        assert!(analyze(p, "/app").is_err());
        let mut p = fixture();
        p.samples[0].values[1] = -1;
        assert!(analyze(p, "/app").is_err());
    }
}
