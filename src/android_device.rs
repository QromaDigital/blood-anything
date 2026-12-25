//! On-device recording and diffing over adb.
//!
//! The cases are generated on the host (same generator as `record`), but the original Kotlin
//! runs under ART and the result comes back as the same `cases.jsonl`. Both sides use the
//! generated `BloodAnythingDriver`: it is compiled to Java classes, dexed with d8 together with
//! the original Kotlin jar (record) or the generated JNI wrappers (diff), and started with
//! `app_process`. This covers logic units; Android UI, lifecycle and SDK-only classes stay
//! outside the profile.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::bridge::Manifest;
use crate::harness::DiffOutcome;
use crate::lang::Lang;

/// A connected device and its scratch directory. The directory is removed on drop, including
/// when a step fails, so a recording does not leave jars and libraries behind on the device.
struct Device {
    serial: String,
    dir: String,
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = adb(
            Some(&self.serial),
            &["shell", "rm", "-rf", &self.dir],
            "device cleanup",
            Duration::from_secs(10),
        );
    }
}

/// A device folder no other run uses: the process id alone is shared by two hosts on one device
/// and by a later run after a crash left its folder behind.
fn scratch_dir() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "/data/local/tmp/blood-anything-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

impl Device {
    fn connect(explicit: Option<&str>) -> Result<Self> {
        let serial = select(explicit)?;
        let dir = scratch_dir();
        adb(
            Some(&serial),
            &["shell", "mkdir", &dir],
            "device scratch directory",
            Duration::from_secs(10),
        )?;
        Ok(Self { serial, dir })
    }

    fn push(&self, local: &Path, name: &str) -> Result<String> {
        let remote = format!("{}/{}", self.dir, name);
        adb(
            Some(&self.serial),
            &["push", &local.to_string_lossy(), &remote],
            &format!("push {name}"),
            Duration::from_secs(60),
        )?;
        Ok(remote)
    }

    fn pull(&self, remote: &str, local: &Path) -> Result<()> {
        adb(
            Some(&self.serial),
            &["pull", remote, &local.to_string_lossy()],
            &format!("pull {remote}"),
            Duration::from_secs(60),
        )?;
        Ok(())
    }

    /// What the file at `remote` holds, when the driver wrote one: a run that reached no case
    /// writes no progress, and `adb pull` then fails on a file that is not there. Only the count of
    /// what the run left out is lost, not the recording.
    fn pull_if_written(&self, remote: &str, local: &Path) -> Result<Option<String>> {
        let pulled = self.pull(remote, local);
        anyhow::ensure!(!crate::mcp::cancelled(), "Android recording was cancelled");
        if pulled.is_err() {
            return Ok(None);
        }
        Ok(Some(std::fs::read_to_string(local)?))
    }

    /// The ABIs the device runs, its own first. An emulator may translate others.
    fn abis(&self) -> Result<Vec<crate::android::Abi>> {
        let abis = adb(
            Some(&self.serial),
            &["shell", "getprop", "ro.product.cpu.abilist"],
            "device ABIs",
            Duration::from_secs(10),
        )?;
        Ok(abis
            .trim()
            .split(',')
            .filter_map(|abi| crate::android::Abi::parse(abi).ok())
            .collect())
    }

    fn abi(&self) -> Result<String> {
        let out = adb(
            Some(&self.serial),
            &["shell", "getprop", "ro.product.cpu.abi"],
            "device ABI",
            Duration::from_secs(10),
        )?;
        let abi = out.trim();
        if abi.is_empty() {
            bail!("the device did not report ro.product.cpu.abi");
        }
        Ok(abi.to_string())
    }

    /// Runs the dexed driver under ART. `RA_EXIT` lets us tell a driver failure (stack trace on
    /// the device) apart from an adb transport failure.
    fn driver(
        &self,
        jar: &str,
        properties: &[(&str, &str)],
        mode: &str,
        args: &[&str],
        progress: Option<&str>,
    ) -> Result<()> {
        let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        // The env assignments must come first: `CLASSPATH=x BLOOD_ANYTHING_PROGRESS=y app_process
        // -D... /system/bin ...`.
        let mut parts = vec![format!("CLASSPATH={}", q(jar))];
        if let Some(progress) = progress {
            // Where the driver writes `N` as it starts input N, and `N invalid` when the arguments
            // do not fit the parameter types the original declares. `record` pulls it back to tell
            // a short recording from a whole one, as the drivers on the host report it.
            parts.push(format!("BLOOD_ANYTHING_PROGRESS={}", q(progress)));
        }
        parts.extend([
            "app_process".to_string(),
            "-Dfile.encoding=UTF-8".to_string(),
        ]);
        parts.extend(
            properties
                .iter()
                .map(|(key, value)| q(&format!("-D{key}={value}"))),
        );
        parts.extend(
            ["/system/bin", "bloodanything.BloodAnythingDriver", mode]
                .iter()
                .map(|s| q(s)),
        );
        parts.extend(args.iter().map(|s| q(s)));
        let script = format!("{} 2>&1; echo RA_EXIT=$?", parts.join(" "));
        let out = adb(
            Some(&self.serial),
            &["shell", &script],
            &format!("driver ({mode})"),
            crate::process::BUILD,
        )?;
        let code = out
            .lines()
            .rev()
            .find_map(|l| l.trim().strip_prefix("RA_EXIT="))
            .unwrap_or("missing");
        if code != "0" {
            bail!("the Android driver failed (exit {code}):\n{}", out.trim());
        }
        Ok(())
    }
}

fn adb(serial: Option<&str>, args: &[&str], what: &str, timeout: Duration) -> Result<String> {
    let mut cmd = Command::new("adb");
    if let Some(serial) = serial {
        cmd.args(["-s", serial]);
    }
    cmd.args(args);
    let out = crate::process::output(&mut cmd, timeout)
        .with_context(|| format!("running adb ({what}); is adb on PATH?"))?;
    if !out.success() {
        let text = if out.stderr_text().trim().is_empty() {
            out.stdout_text()
        } else {
            out.stderr_text()
        };
        bail!("adb {what} failed: {}", text.trim());
    }
    Ok(out.stdout_text())
}

fn select(explicit: Option<&str>) -> Result<String> {
    if let Some(serial) = explicit {
        return Ok(serial.to_string());
    }
    if let Ok(serial) = std::env::var("ANDROID_SERIAL")
        && !serial.trim().is_empty()
    {
        return Ok(serial);
    }
    let list = adb(None, &["devices"], "device list", Duration::from_secs(10))?;
    let devices: Vec<&str> = list
        .lines()
        .filter_map(|l| l.strip_suffix("\tdevice"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    match devices.as_slice() {
        [one] => Ok((*one).to_string()),
        [] => bail!("no connected Android device; connect one or pass --device <serial>"),
        many => bail!(
            "{} Android devices connected ({}); pass --device <serial>",
            many.len(),
            many.join(", ")
        ),
    }
}

/// d8 from the newest installed build-tools and the newest platform's `android.jar`.
pub fn sdk_tools() -> Result<(PathBuf, PathBuf)> {
    let mut candidates: Vec<PathBuf> = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    candidates.extend(crate::android::sdk_folders());
    // ANDROID_HOME often points at an old or deleted SDK: pick the first real one.
    let sdk = candidates
        .into_iter()
        .find(|p| p.join("build-tools").is_dir() && p.join("platforms").is_dir())
        .context("Android SDK not found; set ANDROID_HOME")?;
    let newest = |dir: PathBuf, file: &str| -> Option<PathBuf> {
        let mut versions: Vec<((Vec<u32>, bool), PathBuf)> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join(file).is_file())
            .map(|p| {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (crate::android::version_key(&name), p)
            })
            .collect();
        versions.sort_by(|a, b| a.0.cmp(&b.0));
        versions.pop().map(|(_, p)| p)
    };
    // Windows build-tools ship `d8.bat`, not an executable `d8`.
    let d8_name = if cfg!(windows) { "d8.bat" } else { "d8" };
    let d8_dir = newest(sdk.join("build-tools"), d8_name)
        .or_else(|| newest(sdk.join("build-tools"), "d8"))
        .context("no d8 in the SDK's build-tools; install build-tools with sdkmanager")?;
    let d8 = d8_dir.join(if d8_dir.join(d8_name).is_file() {
        d8_name
    } else {
        "d8"
    });
    let jar = newest(sdk.join("platforms"), "android.jar")
        .context("no android.jar in the SDK's platforms; install a platform with sdkmanager")?
        .join("android.jar");
    Ok((d8, jar))
}

/// Compiles Java classes (and optionally the original Kotlin fat jar) into one dexed jar ART can
/// put on its classpath.
fn package(classes_dir: &Path, input_jars: &[PathBuf], work: &Path) -> Result<PathBuf> {
    let (d8, android_jar) = sdk_tools()?;
    let dex = work.join("dex");
    if dex.exists() {
        std::fs::remove_dir_all(&dex)?;
    }
    std::fs::create_dir_all(&dex)?;
    // Bundle the compiled class tree into one input JAR. Passing every .class path to
    // d8 can exceed cmd.exe's command-line limit on large Windows projects.
    let input_jar = work.join("driver-classes.jar");
    let mut jar = Command::new("jar");
    jar.arg("cf")
        .arg(&input_jar)
        .arg("-C")
        .arg(classes_dir)
        .arg(".");
    tool(&mut jar, "jar (bundle driver classes)")?;

    // Rust's batch-aware command encoding handles .bat paths on Windows, including
    // paths containing spaces and shell metacharacters.
    let mut cmd = Command::new(&d8);
    cmd.arg("--min-api")
        .arg(crate::android::DEFAULT_API.to_string())
        .arg("--lib")
        .arg(&android_jar)
        .arg("--output")
        .arg(&dex)
        .arg(&input_jar)
        .args(input_jars);
    tool(&mut cmd, "d8 (dex driver)")?;
    let jar = work.join("driver.jar");
    let mut cmd = Command::new("jar");
    cmd.arg("cf")
        .arg(&jar)
        .arg("-C")
        .arg(&dex)
        .arg("classes.dex");
    tool(&mut cmd, "jar (package driver)")?;
    Ok(jar)
}

fn tool(cmd: &mut Command, what: &str) -> Result<()> {
    let out = crate::process::output(cmd, crate::process::BUILD)
        .with_context(|| format!("running {what}"))?;
    if !out.success() {
        bail!(
            "{what} failed: {}",
            if out.stderr_text().trim().is_empty() {
                out.stdout_text()
            } else {
                out.stderr_text()
            }
            .trim()
        );
    }
    Ok(())
}

/// A throwaway app around the driver. ART loads a translated library only inside an app, and the
/// two libraries of a Blood port find each other there as they do in the app that ships them.
struct App<'a> {
    device: &'a Device,
    name: String,
}

impl Drop for App<'_> {
    fn drop(&mut self) {
        let _ = adb(
            Some(&self.device.serial),
            &["uninstall", &self.name],
            "uninstall the test app",
            Duration::from_secs(60),
        );
    }
}

impl<'a> App<'a> {
    /// Packages the classes `package` left in `work`, and `libraries`, and installs the app.
    fn install(device: &'a Device, work: &Path, abi: &str, libraries: &[&Path]) -> Result<Self> {
        let (d8, android_jar) = sdk_tools()?;
        let tools = d8.parent().context("d8 has no folder")?;
        let script = |name: &str| {
            tools.join(if cfg!(windows) {
                format!("{name}.bat")
            } else {
                name.to_string()
            })
        };
        // Unique per run, as two hosts may share a device.
        let app = Self {
            device,
            name: format!(
                "bloodanything.run{}",
                device
                    .dir
                    .rsplit("blood-anything-")
                    .next()
                    .unwrap_or("0")
                    .replace('-', "_")
            ),
        };

        let source = work.join("BloodAnythingRunner.java");
        std::fs::write(&source, include_str!("android/BloodAnythingRunner.java"))?;
        let classes = work.join("driver-classes.jar");
        let classpath = std::env::join_paths([&classes, &android_jar])?;
        let runner = work.join("runner");
        std::fs::create_dir_all(&runner)?;
        tool(
            Command::new("javac")
                .args(["--release", "11", "-encoding", "UTF-8", "-cp"])
                .arg(classpath)
                .arg("-d")
                .arg(&runner)
                .arg(&source),
            "javac (test app)",
        )?;
        let runner_jar = work.join("runner.jar");
        tool(
            Command::new("jar")
                .arg("cf")
                .arg(&runner_jar)
                .arg("-C")
                .arg(&runner)
                .arg("."),
            "jar (test app)",
        )?;
        // The driver is dexed already, so the runner goes in as the app's second dex file.
        let runner_dex = work.join("runner-dex");
        std::fs::create_dir_all(&runner_dex)?;
        let min_api = crate::android::DEFAULT_API.to_string();
        tool(
            Command::new(&d8)
                .args(["--min-api", &min_api, "--lib"])
                .arg(&android_jar)
                .arg("--classpath")
                .arg(&classes)
                .arg("--output")
                .arg(&runner_dex)
                .arg(&runner_jar),
            "d8 (test app)",
        )?;

        let files = work.join("app");
        let native = files.join("lib").join(abi);
        std::fs::create_dir_all(&native)?;
        std::fs::copy(work.join("dex/classes.dex"), files.join("classes.dex"))?;
        std::fs::copy(runner_dex.join("classes.dex"), files.join("classes2.dex"))?;
        for library in libraries {
            let name = library.file_name().context("a library without a name")?;
            std::fs::copy(library, native.join(name))
                .with_context(|| format!("reading {}", library.display()))?;
        }
        let manifest = work.join("AndroidManifest.xml");
        std::fs::write(
            &manifest,
            format!(
                r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="{name}">
  <application android:hasCode="true" android:debuggable="true" android:extractNativeLibs="true"/>
  <instrumentation android:name="bloodanything.BloodAnythingRunner" android:targetPackage="{name}"/>
</manifest>
"#,
                name = app.name
            ),
        )?;
        let unaligned = work.join("unaligned.apk");
        tool(
            Command::new(tools.join("aapt2"))
                .arg("link")
                .arg("-I")
                .arg(&android_jar)
                .arg("--manifest")
                .arg(&manifest)
                .args([
                    "--min-sdk-version",
                    &min_api,
                    "--target-sdk-version",
                    "35",
                    "-o",
                ])
                .arg(&unaligned),
            "aapt2 (test app)",
        )?;
        tool(
            Command::new("jar")
                .arg("ufM")
                .arg(&unaligned)
                .arg("-C")
                .arg(&files)
                .arg("."),
            "jar (test app)",
        )?;
        let apk = work.join("driver.apk");
        tool(
            Command::new(tools.join("zipalign"))
                .args(["-f", "4"])
                .arg(&unaligned)
                .arg(&apk),
            "zipalign (test app)",
        )?;
        // Android installs signed apps only. The key signs this one app, and protects nothing.
        let key = work.join("key.p12");
        let password = "blood-anything";
        tool(
            Command::new("keytool")
                .args([
                    "-genkeypair",
                    "-alias",
                    "test",
                    "-keyalg",
                    "RSA",
                    "-dname",
                    "CN=test",
                ])
                .args(["-storetype", "PKCS12", "-storepass", password, "-keystore"])
                .arg(&key),
            "keytool (test app)",
        )?;
        tool(
            Command::new(script("apksigner"))
                .args(["sign", "--ks-pass", &format!("pass:{password}"), "--ks"])
                .arg(&key)
                .arg(&apk),
            "apksigner (test app)",
        )?;
        adb(
            Some(&device.serial),
            &["install", "-t", "--abi", abi, &apk.to_string_lossy()],
            "install the test app",
            Duration::from_secs(180),
        )?;
        Ok(app)
    }

    fn diff(&self, m: &Manifest, targets: &str, cases: &str, local: &Path) -> Result<()> {
        let runner = format!("{}/bloodanything.BloodAnythingRunner", self.name);
        let mut args = vec!["shell", "am", "instrument", "-w"];
        args.extend(["-e", "targets", targets, "-e", "cases", cases]);
        if m.messages {
            args.extend(["-e", "messages", "true"]);
        }
        if m.ignore_key_order {
            args.extend(["-e", "keyorder", "sort"]);
        }
        args.push(&runner);
        let out = adb(
            Some(&self.device.serial),
            &args,
            "driver (diff)",
            crate::process::BUILD,
        )?;
        // `Activity.RESULT_OK`; a crash of the app prints another code, or none.
        if !out.contains("INSTRUMENTATION_CODE: -1") {
            bail!("the Android driver failed:\n{}", out.trim());
        }
        // Only the app reads its own folder, and Android 11 closes the shared one to adb as well.
        let remote = format!("{}/diff.json", self.device.dir);
        let copy = format!("run-as {} cat files/diff.json > {remote}", self.name);
        adb(
            Some(&self.device.serial),
            &["shell", &copy],
            "read the test app's result",
            Duration::from_secs(60),
        )?;
        self.device.pull(&remote, local)
    }
}

fn work_dir(crate_dir: &Path, mode: &str) -> Result<PathBuf> {
    let dir = crate_dir
        .join(crate::harness::WORK_DIR)
        .join("android-device")
        .join(mode);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn check_language(m: &Manifest) -> Result<()> {
    if !matches!(m.language, Lang::Java | Lang::Kotlin) {
        bail!(
            "--profile android needs a JVM crate (Java or Kotlin), not {}",
            m.language.name()
        );
    }
    Ok(())
}

fn targets(m: &Manifest, work: &Path) -> Result<PathBuf> {
    let path = work.join("targets.json");
    std::fs::write(&path, crate::codegen_kotlin::targets(m).to_string())?;
    Ok(path)
}

/// Records the original JVM unit on the device; returns the host's `cases.jsonl`.
pub fn record(
    crate_dir: &Path,
    m: &Manifest,
    cases: &[Value],
    device: Option<&str>,
) -> Result<PathBuf> {
    record_allowing(crate_dir, m, cases, device, 0).map(|(out, _)| out)
}

pub(crate) fn record_allowing(
    crate_dir: &Path,
    m: &Manifest,
    cases: &[Value],
    device: Option<&str>,
    allowed: usize,
) -> Result<(PathBuf, Vec<crate::harness::DroppedCase>)> {
    check_language(m)?;
    let device = Device::connect(device)?;
    let work = work_dir(crate_dir, "record")?;
    let jar = {
        let _lock = crate::harness_c::driver_lock(crate_dir)?;
        let (classes_dir, input_jars) = if m.language == Lang::Java {
            crate::harness_java::android_classes(crate_dir, m, false)?
        } else {
            crate::harness_kotlin::android_classes(crate_dir, m, false)?
        };
        package(&classes_dir, &input_jars, &work)?
    };
    let targets = targets(m, &work)?;
    let inputs = work.join("cases.json");
    // The driver's record mode takes one JSON array, as it does on the host.
    std::fs::write(&inputs, serde_json::to_string(cases)?)?;
    let remote_jar = device.push(&jar, "driver.jar")?;
    let remote_targets = device.push(&targets, "targets.json")?;
    let remote_inputs = device.push(&inputs, "cases.json")?;
    let remote_out = format!("{}/out.jsonl", device.dir);
    let remote_progress = format!("{}/progress", device.dir);
    device.driver(
        &remote_jar,
        &[],
        "record",
        &[&remote_targets, &remote_inputs, &remote_out, "0"],
        Some(&remote_progress),
    )?;
    let local = work.join("out.jsonl");
    device.pull(&remote_out, &local)?;
    let progress = device.pull_if_written(&remote_progress, &work.join("progress"))?;
    let out = crate_dir.join(crate::harness::CASES);
    // The driver exits 0 having written fewer lines than it was given, so the file it wrote is
    // installed only once it accounts for every input: otherwise `cases.jsonl` would come back
    // shorter with no word about it, and the recording that was there would be gone.
    let counted = crate::harness::install_android_recording(
        crate_dir,
        &local,
        progress.as_deref(),
        &out,
        cases,
        allowed,
    )?;
    Ok((out, counted))
}

/// Diffs the Android `.so` built for the connected device's ABI against the recording.
pub fn diff(
    crate_dir: &Path,
    m: &Manifest,
    device: Option<&str>,
    jni_libs: Option<&Path>,
) -> Result<DiffOutcome> {
    crate::harness::with_recording(crate_dir, |input| {
        diff_from(crate_dir, m, device, jni_libs, input)
    })
    .map(|(result, _)| result)
}

pub(crate) fn diff_from(
    crate_dir: &Path,
    m: &Manifest,
    device: Option<&str>,
    jni_libs: Option<&Path>,
    cases: std::path::PathBuf,
) -> Result<DiffOutcome> {
    check_language(m)?;
    if !cases.is_file() {
        bail!(
            "no {} in {} (run `blood-anything record --profile android` first)",
            crate::harness::CASES,
            crate_dir.display()
        );
    }
    let device = Device::connect(device)?;
    let blood = crate::blood::is_blood(crate_dir);
    let lib_name = m.lib_name();
    anyhow::ensure!(
        !lib_name.is_empty()
            && lib_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "invalid library name `{lib_name}`"
    );
    let base = jni_libs
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate_dir.join("jniLibs"));
    let library =
        |abi: crate::android::Abi| base.join(abi.name()).join(format!("lib{lib_name}.so"));
    // Inside an app an emulator also runs the libraries it translates.
    let built = if blood {
        device
            .abis()?
            .into_iter()
            .find(|abi| library(*abi).is_file())
    } else {
        None
    };
    let abi = match built {
        Some(abi) => abi,
        None => crate::android::Abi::parse(&device.abi()?)?,
    };
    let lib = library(abi);
    let abi = abi.name();
    if !lib.is_file() {
        bail!(
            "no {} for the device ABI {abi}; run `blood-anything build {crate} --profile android --abi {abi}` first",
            lib.display(),
            crate = crate::app::cli_path(crate_dir)
        );
    }
    require_current(crate_dir, &lib, abi)?;
    let work = work_dir(crate_dir, "diff")?;
    let jar = {
        let _lock = crate::harness_c::driver_lock(crate_dir)?;
        let (classes_dir, input_jars) = if m.language == Lang::Java {
            crate::harness_java::android_classes(crate_dir, m, true)?
        } else {
            crate::harness_kotlin::android_classes(crate_dir, m, true)?
        };
        package(&classes_dir, &input_jars, &work)?
    };
    let targets = targets(m, &work)?;
    let remote_jar = device.push(&jar, "driver.jar")?;
    let remote_targets = device.push(&targets, "targets.json")?;
    let remote_cases = device.push(&cases, "cases.jsonl")?;
    if blood {
        let port = lib.with_file_name(crate::blood::android_library(m));
        let mut libraries = vec![lib.as_path()];
        if abi == crate::android::Abi::Arm64.name() {
            libraries.push(&port);
        }
        let app = App::install(&device, &work, abi, &libraries)?;
        let local = crate::harness::fresh_result(crate_dir, "diff-android")?;
        app.diff(m, &remote_targets, &remote_cases, &local)?;
        return crate::harness::read_result(crate_dir, &local, "Android driver (diff)");
    }
    let remote_lib = device.push(&lib, "port.so")?;
    let remote_out = format!("{}/diff.json", device.dir);
    let lib_property = format!("blood-anything.lib.{}", m.lib_name());
    let mut properties = vec![(lib_property.as_str(), remote_lib.as_str())];
    if m.messages {
        properties.push(("blood-anything.messages", "true"));
    }
    if m.ignore_key_order {
        properties.push(("blood-anything.keyorder", "sort"));
    }
    device.driver(
        &remote_jar,
        &properties,
        "diff",
        &[&remote_targets, &remote_cases, &remote_out, "0"],
        None,
    )?;
    let local = crate::harness::fresh_result(crate_dir, "diff-android")?;
    device.pull(&remote_out, &local)?;
    crate::harness::read_result(crate_dir, &local, "Android driver (diff)")
}

fn require_current(crate_dir: &Path, lib: &Path, abi: &str) -> Result<()> {
    let krate = crate::app::cli_path(crate_dir);
    if crate::harness::sources_newer_than(crate_dir, lib) {
        bail!(
            "{} is older than the crate's sources, so diff would test the previous port; run \
             `blood-anything build {krate} --profile android --abi {abi}` first",
            lib.display()
        );
    }
    let target = crate::cache::target_for(crate_dir)?.dir;
    if let Some(why) = crate::built_from::Place::android(crate_dir, &target).stale(abi, lib)? {
        bail!(
            "{} {why}, so diff would not test the current port; run `blood-anything build {krate} \
             --profile android --abi {abi}` first",
            lib.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_progress_pull_is_not_an_absent_file() {
        let call = crate::mcp::as_call();
        call.canceller()();
        let device = Device {
            serial: "test".into(),
            dir: scratch_dir(),
        };
        let err = device
            .pull_if_written("progress", Path::new("progress"))
            .unwrap_err();
        assert!(err.to_string().contains("cancelled"));
    }

    #[test]
    fn a_library_is_current_by_what_it_was_built_from_not_by_its_date() {
        let dir = crate::app::temp_dir("android-stale").unwrap();
        let put = |file: &str, text: &str| {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(old).unwrap();
            path
        };
        put(
            "Cargo.toml",
            "[package]\nname = \"android-stale-blood\"\nversion = \"0.1.0\"\n",
        );
        put("src/lib.rs", "pub fn f() {}\n");
        let target = crate::cache::target_for(&dir).unwrap().dir;
        std::fs::create_dir_all(&target).unwrap();
        let place = crate::built_from::Place::android(&dir, &target);
        let build = |abi: &str, text: &str| {
            let lib = dir.join(format!("jniLibs/{abi}/libx.so"));
            std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
            place
                .build(abi, || {
                    std::fs::write(&lib, text).unwrap();
                    Ok(crate::built_from::Built {
                        linked: lib.clone(),
                        installed: lib.clone(),
                    })
                })
                .unwrap()
        };
        let said = |lib: &Path, abi: &str| match require_current(&dir, lib, abi) {
            Ok(()) => "current".to_string(),
            Err(e) => format!("{e:#}"),
        };
        let unrecorded = dir.join("jniLibs/x86_64/libx.so");
        std::fs::create_dir_all(unrecorded.parent().unwrap()).unwrap();
        std::fs::write(&unrecorded, "x").unwrap();
        assert!(said(&unrecorded, "x86_64").contains("has no record"));
        let arm = build("arm64-v8a", "arm");
        let intel = build("x86_64", "intel");
        assert_eq!(said(&arm, "arm64-v8a"), "current");
        assert_eq!(said(&intel, "x86_64"), "current");
        assert!(said(&arm, "x86_64").contains("is not the one the last build made"));

        let aside = put("src/lib.rs.bak", "pub fn f() { panic!() }\n");
        std::fs::rename(aside, dir.join("src/lib.rs")).unwrap();
        assert!(!crate::harness::sources_newer_than(&dir, &arm));
        let refused = said(&arm, "arm64-v8a");
        assert!(
            refused.contains("was built from other contents"),
            "{refused}"
        );
        assert!(refused.contains("--profile android --abi arm64-v8a"));
        let arm = build("arm64-v8a", "arm again");
        assert_eq!(said(&arm, "arm64-v8a"), "current");
        assert!(said(&intel, "x86_64").contains("is not the one the last build made"));
        put("src/note.txt", "note");
        put(
            "src/lib.rs",
            "macro_rules! note {\n    () => {\n        include_str!(\"note.txt\")\n    };\n}\npub const NOTE: &str = note!();\n",
        );
        let arm = build("arm64-v8a", "arm unlisted");
        assert_ne!(said(&arm, "arm64-v8a"), "current");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_runs_get_two_device_folders() {
        let (a, b) = (scratch_dir(), scratch_dir());
        assert_ne!(a, b);
        assert!(a.starts_with("/data/local/tmp/blood-anything-"), "{a}");
    }

    #[test]
    fn chooses_an_explicit_serial_without_adb() {
        assert_eq!(select(Some("emulator-5554")).unwrap(), "emulator-5554");
    }

    #[test]
    fn android_profile_reports_non_jvm_language() {
        let manifest: Manifest = serde_json::from_str(
            r#"{
                "schema": "blood-anything/bridge@1",
                "root": ".",
                "unit": "src/add.ts",
                "language": "ts",
                "kind": "napi",
                "crate_name": "add-blood",
                "exports": []
            }"#,
        )
        .unwrap();

        assert_eq!(
            check_language(&manifest).unwrap_err().to_string(),
            "--profile android needs a JVM crate (Java or Kotlin), not TypeScript/JavaScript"
        );
    }

    /// A crate folder holding what came off the device (`out.jsonl`) and the `cases.jsonl` a
    /// previous record left.
    fn fixture(name: &str, written: &[&str], previous: &[&str]) -> (PathBuf, PathBuf, PathBuf) {
        let crate_dir =
            std::env::temp_dir().join(format!("ra-android-record-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&crate_dir);
        std::fs::create_dir_all(crate_dir.join(crate::harness::WORK_DIR)).unwrap();
        let pulled = crate_dir.join("out.jsonl");
        std::fs::write(&pulled, written.join("\n") + "\n").unwrap();
        let dest = crate_dir.join(crate::harness::CASES);
        std::fs::write(&dest, previous.join("\n") + "\n").unwrap();
        (crate_dir, pulled, dest)
    }

    fn lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_string)
            .collect()
    }

    /// The driver of `codegen_java.rs` exits 0 after writing a line for only the inputs it could
    /// call, so what comes back is installed only when it accounts for every input the run was
    /// given: a shorter recording is refused and the one on disk stays, as on the host.
    #[test]
    fn installs_a_device_recording_only_when_it_accounts_for_every_input() {
        let cases: Vec<Value> = serde_json::from_str(
            r#"[{"fn":"add","args":[1,2]},{"fn":"add","args":[2,3]},{"fn":"add","args":[3,4]}]"#,
        )
        .unwrap();
        let first = r#"{"fn":"add","args":[1,2],"ok":3,"post":true}"#;
        let old = r#"{"fn":"add","args":[9,9],"ok":18}"#;

        // One input recorded, one whose arguments did not fit, one not reached: the two that are
        // missing without a word keep the previous recording.
        let (crate_dir, pulled, dest) = fixture("short", &[first], &[old]);
        let error = crate::harness::install_android_recording(
            &crate_dir,
            &pulled,
            Some("0\n1 invalid\n1\n"),
            &dest,
            &cases,
            0,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("--profile android --allow-dropped 1"),
            "{error}"
        );
        assert_eq!(
            lines(&dest),
            vec![old.to_string()],
            "the previous recording was kept"
        );

        // The same three inputs, all reached, with the one that does not fit listed rather than
        // counted as lost: nothing is missing, so the recording is installed.
        let written = [
            r#"{"fn":"add","args":[1,2],"ok":3,"post":true}"#,
            r#"{"fn":"add","args":[3,4],"ok":7,"post":true}"#,
        ];
        let (crate_dir, pulled, dest) = fixture("whole", &written, &[old]);
        crate::harness::install_android_recording(
            &crate_dir,
            &pulled,
            Some("0\n1 invalid\n2\n"),
            &dest,
            &cases,
            0,
        )
        .unwrap();
        assert_eq!(lines(&dest), written, "the whole recording was installed");

        // No progress file to read back: the count of lines is all there is, and two inputs that
        // wrote nothing are still a short recording.
        let (crate_dir, pulled, dest) = fixture("unread", &[first], &[old]);
        crate::harness::write_dropped(&crate_dir.join(crate::harness::WORK_DIR), 3, &[]).unwrap();
        assert!(
            crate::harness::install_android_recording(&crate_dir, &pulled, None, &dest, &cases, 0)
                .is_err()
        );
        assert_eq!(
            lines(&dest),
            vec![old.to_string()],
            "the previous recording was kept"
        );
        let dropped =
            crate::harness::install_android_recording(&crate_dir, &pulled, None, &dest, &cases, 2)
                .unwrap();
        assert_eq!(dropped.len(), 2);
        assert_eq!(lines(&dest), [first]);
        std::fs::write(&pulled, "{bad json\n").unwrap();
        assert!(
            crate::harness::install_android_recording(&crate_dir, &pulled, None, &dest, &cases, 3)
                .is_err()
        );
        assert_eq!(lines(&dest), [first]);
    }
}
