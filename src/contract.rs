//! A recording is the contract shared by the original and its independently built port.
//! The caller passes the digest between jobs. Never trust a digest supplied by the port.

use crate::{bridge, harness, recording};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

/// A digest can be shared by the contracts of one evidence snapshot. Never
/// keep the input bytes (recordings and include_bytes! assets can be large).
pub(crate) type FileDigests = std::collections::HashMap<PathBuf, [u8; 32]>;

/// Stream one file to one or both hashers, preserving the port's historical
/// path + raw bytes format alongside the per-file contract digest.
pub(crate) fn hash_file(
    path: &Path,
    hash: &mut Sha256,
    mut extra: Option<&mut Sha256>,
) -> Result<()> {
    #[cfg(test)]
    crate::state::note_file_read();
    let mut file =
        std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut buf = [0u8; 16384];
    loop {
        let n = match file.read(&mut buf) {
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            read => read.with_context(|| format!("reading {}", path.display()))?,
        };
        if n == 0 {
            return Ok(());
        }
        hash.update(&buf[..n]);
        if let Some(second) = extra.as_deref_mut() {
            second.update(&buf[..n]);
        }
    }
}

/// Fixed-size digests, file names and presence markers distinguish missing files from empty ones.
/// Keep the byte identity of the manifest (including the comparison rules) across machines.
pub(crate) fn fingerprint(dir: &Path, files: &[&str]) -> Result<String> {
    fingerprint_with(dir, files, &mut FileDigests::new())
}

pub(crate) fn fingerprint_with(
    dir: &Path,
    files: &[&str],
    digests: &mut FileDigests,
) -> Result<String> {
    let mut h = Sha256::new();
    h.update(b"blood-anything/contract@1\0");
    for name in files {
        h.update(name.as_bytes());
        h.update([0]);
        let path = dir.join(name);
        match std::fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
                h.update([0])
            }
            metadata => {
                ensure!(
                    metadata
                        .with_context(|| format!("reading {}", path.display()))?
                        .is_file(),
                    "{} is not a regular file",
                    path.display()
                );
                let content = match digests.entry(path) {
                    std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let mut content = Sha256::new();
                        hash_file(entry.key(), &mut content, None)?;
                        *entry.insert(content.finalize().into())
                    }
                };
                h.update([1]);
                h.update(content);
            }
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) const FILES: &[&str] = &[
    bridge::MANIFEST,
    harness::CASES,
    recording::RECORDED_FROM,
    crate::pin::FILE,
];

/// Snapshot verification inputs while `go` still holds the recording lock.
pub(crate) fn agent_inputs(dir: &Path) -> Result<String> {
    agent_inputs_with(dir, &mut FileDigests::new())
}

pub(crate) fn agent_inputs_with(dir: &Path, digests: &mut FileDigests) -> Result<String> {
    let mut files = FILES.to_vec();
    files.extend([
        recording::KNOWN_DIFFS,
        crate::known_failures::FILE,
        crate::gate_settings::FILE,
    ]);
    fingerprint_with(dir, &files, digests)
}

#[derive(Serialize)]
pub struct Contract {
    pub schema: String,
    pub side: &'static str,
    pub sha256: String,
    pub language: &'static str,
    pub bridge: &'static str,
    pub functions: Vec<String>,
    pub classes: Vec<String>,
    pub cases: usize,
    pub matched: Option<usize>,
    pub missing: Vec<String>,
    pub notes: Vec<String>,
    pub passed: bool,
}

/// With no expected digest, validate the recorded side and issue a receipt. With a
/// receipt, run the built bridge directly. No known-diff allowances or trend writes.
pub fn check(dir: &Path, expected: Option<&str>) -> Result<Contract> {
    let _lock = crate::fuzz::RecordingLock::take_recovered(dir)?;
    let digest = fingerprint(dir, FILES)?;
    if let Some(expected) = expected {
        ensure!(
            digest == expected,
            "contract digest mismatch. Review the original recording and bridge manifest before replay"
        );
    }
    let m = bridge::Manifest::load(dir)?;
    ensure!(
        !m.exports.is_empty() || !m.classes.is_empty(),
        "contract has no exports"
    );
    let mut report = Contract {
        schema: crate::state::schema("contract"),
        side: if expected.is_some() {
            "blood"
        } else {
            "original"
        },
        sha256: digest,
        language: m.language.name(),
        bridge: m.kind.label_for(m.language),
        functions: m.exports.iter().map(|f| f.name.clone()).collect(),
        classes: m.classes.iter().map(|c| c.name.clone()).collect(),
        cases: 0,
        matched: None,
        missing: vec![],
        notes: vec![],
        passed: false,
    };
    if expected.is_none() {
        ensure!(
            m.root.join(&m.unit).try_exists()?,
            "original unit {} is missing",
            m.unit
        );
        let verified = recording::verify(
            dir,
            &m,
            recording::VerifyOptions {
                per_export: true,
                ..Default::default()
            },
        );
        ensure!(verified.ok(), "{}", verified.refusal());
        ensure!(
            !verified.legacy && verified.cases > 0,
            "record the original with fingerprints and at least one case"
        );
        report.cases = verified.cases;
        report.notes = verified.notes;
        report.passed = true;
    } else {
        let opts = harness::DiffOptions {
            crate_dir: dir,
            module: None,
            ignore_key_order: false,
            node_args: &[],
            float_tolerance: None,
        };
        let diff = harness::settle_replay(&opts, harness::diff_exact(&opts)?, &[], None)?;
        report.cases = diff.available();
        report.matched = Some(diff.passed.saturating_sub(diff.not_rerun));
        report.passed = diff.all_replayed();
        report.missing = diff.missing;
        report.notes = diff.notes;
        if diff.not_rerun != 0 || !diff.left_out.is_empty() {
            report
                .notes
                .push("Some cases were not executed. A boundary check requires all cases.".into());
        }
    }
    ensure!(
        fingerprint(dir, FILES)? == report.sha256,
        "the contract changed during verification"
    );
    Ok(report)
}
