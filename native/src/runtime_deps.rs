use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const CA_BUNDLE_URL: &str = "https://curl.se/ca/cacert.pem";
const FFMPEG_PRIMARY_URL: &str =
    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const FFMPEG_FALLBACK_URL: &str =
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

const MIN_CA_BUNDLE_BYTES: usize = 10_000;
const MAX_CA_BUNDLE_BYTES: usize = 10 * 1024 * 1024;
const MAX_FFMPEG_ZIP_BYTES: u64 = 512 * 1024 * 1024;

const RUNTIME_DIR_NAME: &str = "GoyMusic-Native";
const RUNTIME_SUBDIR: &str = "runtime";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// External runtime component used for audio decoding and TLS verification.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Dependency {
    Ffmpeg,
    CaBundle,
}

/// Discovery snapshot for optional runtime dependencies.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuntimeStatus {
    pub ffmpeg: Option<PathBuf>,
    pub ca_bundle: Option<PathBuf>,
}

impl RuntimeStatus {
    pub fn all_ready(&self) -> bool {
        self.ffmpeg.is_some() && self.ca_bundle.is_some()
    }

    pub fn missing_list(&self) -> Vec<Dependency> {
        let mut missing = Vec::with_capacity(2);
        if self.ffmpeg.is_none() {
            missing.push(Dependency::Ffmpeg);
        }
        if self.ca_bundle.is_none() {
            missing.push(Dependency::CaBundle);
        }
        missing
    }
}

/// Returns `%LOCALAPPDATA%\GoyMusic-Native\runtime` on Windows
/// (or `$XDG_DATA_HOME/GoyMusic-Native/runtime` on Unix-like systems).
pub fn runtime_root() -> PathBuf {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join("AppData").join("Local"))
        });

    #[cfg(not(windows))]
    let base = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".local").join("share"))
        });

    base.unwrap_or_else(env::temp_dir)
        .join(RUNTIME_DIR_NAME)
        .join(RUNTIME_SUBDIR)
}

/// Resolves FFmpeg in priority order:
/// `GOYMUSIC_FFMPEG` -> `{exe_dir}/tools/ffmpeg.exe` -> `{exe_dir}/ffmpeg.exe`
/// -> `{runtime_root}/ffmpeg/ffmpeg.exe` -> `PATH` (`ffmpeg.exe` / `ffmpeg`).
pub fn find_ffmpeg() -> Option<PathBuf> {
    let ffmpeg_env = env_path("GOYMUSIC_FFMPEG");
    let root = runtime_root();
    let cur_exe = env::current_exe().ok();
    let path_env = env::var_os("PATH");
    find_ffmpeg_with(
        ffmpeg_env.as_deref(),
        &root,
        cur_exe.as_deref(),
        path_env.as_deref(),
    )
}

/// Resolves the CA certificate bundle in priority order:
/// `GOYMUSIC_CA_BUNDLE` -> `{exe_dir}/cacert.pem` -> `{runtime_root}/cacert.pem`.
pub fn find_ca_bundle() -> Option<PathBuf> {
    native_ca_bundle(
        env_path("GOYMUSIC_CA_BUNDLE"),
        env::current_exe().ok().as_deref(),
        &runtime_root(),
    )
}

fn native_ca_bundle(explicit: Option<PathBuf>, exe: Option<&Path>, root: &Path) -> Option<PathBuf> {
    explicit
        .filter(|p| p.is_file())
        .or_else(|| exe?.parent().map(|dir| dir.join("cacert.pem")).filter(|p| p.is_file()))
        .or_else(|| Some(root.join("cacert.pem")).filter(|p| p.is_file()))
        .or_else(|| {
            #[cfg(not(feature = "standalone"))]
            {
                bundled_nsis_ca(exe?)
            }
            #[cfg(feature = "standalone")]
            {
                let _ = exe;
                None
            }
        })
}

#[cfg(not(feature = "standalone"))]
fn bundled_nsis_ca(exe: &Path) -> Option<PathBuf> {
    let candidate = exe
        .parent()?
        .parent()?
        .join("python")
        .join("bin")
        .join("Lib")
        .join("site-packages")
        .join("certifi")
        .join("cacert.pem");
    candidate.is_file().then_some(candidate)
}

#[cfg(not(feature = "standalone"))]
fn bundled_nsis_ffmpeg(exe: &Path) -> Option<PathBuf> {
    let dir = exe
        .parent()?
        .parent()?
        .join("python")
        .join("bin")
        .join("Lib")
        .join("site-packages")
        .join("imageio_ffmpeg")
        .join("binaries");
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(OsStr::to_str).unwrap_or("");
        if name.starts_with("ffmpeg-win-x86_64-") && name.ends_with(".exe") && path.is_file() {
            return Some(path);
        }
    }
    None
}

/// Inspects the current machine for FFmpeg and the CA bundle.
pub fn inspect() -> RuntimeStatus {
    RuntimeStatus {
        ffmpeg: find_ffmpeg(),
        ca_bundle: find_ca_bundle(),
    }
}

/// Downloads and installs each missing dependency into `runtime_root()`.
pub fn download_missing(missing: Vec<Dependency>) -> Result<RuntimeStatus, String> {
    let plan = normalize_download_plan(missing);
    if plan.is_empty() {
        return Ok(inspect());
    }

    let root = runtime_root();
    fs::create_dir_all(&root)
        .map_err(|e| format!("Cannot create runtime directory {}: {e}", root.display()))?;

    let agent = build_http_agent();
    let mut errors = Vec::new();

    for dep in plan {
        let result = match dep {
            Dependency::CaBundle => download_ca_bundle(&agent, &root),
            Dependency::Ffmpeg => download_ffmpeg(&agent, &root),
        };
        if let Err(err) = result {
            errors.push(format!("{dep:?}: {err}"));
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("; "));
    }

    Ok(inspect())
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn find_ffmpeg_with(
    ffmpeg_env: Option<&Path>,
    runtime_root: &Path,
    cur_exe: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(path) = ffmpeg_env.filter(|p| p.is_file()) {
        return Some(path.to_path_buf());
    }

    let bin_exe = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };

    if let Some(exe_dir) = cur_exe.and_then(Path::parent) {
        let bundled = exe_dir.join("tools").join(bin_exe);
        if bundled.is_file() {
            return Some(bundled);
        }
        let sibling = exe_dir.join(bin_exe);
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    let managed = runtime_root.join("ffmpeg").join(bin_exe);
    if managed.is_file() {
        return Some(managed);
    }

    #[cfg(not(feature = "standalone"))]
    if let Some(nsis_ff) = cur_exe.and_then(bundled_nsis_ffmpeg) {
        return Some(nsis_ff);
    }

    let path_names: &[&str] = if cfg!(windows) {
        &["ffmpeg.exe", "ffmpeg"]
    } else {
        &["ffmpeg"]
    };
    for name in path_names {
        if let Some(found) = find_in_path_all(name, path_env).into_iter().next() {
            return Some(found);
        }
    }

    None
}

fn find_in_path_all(name: &str, path_env: Option<&OsStr>) -> Vec<PathBuf> {
    let Some(path_env) = path_env else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for dir in env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if candidate.is_file() {
            results.push(candidate);
        }
    }
    results
}

fn normalize_download_plan(missing: Vec<Dependency>) -> Vec<Dependency> {
    let mut has_ca = false;
    let mut has_ffmpeg = false;
    for dep in missing {
        match dep {
            Dependency::CaBundle => has_ca = true,
            Dependency::Ffmpeg => has_ffmpeg = true,
        }
    }
    let mut plan = Vec::with_capacity(2);
    if has_ca {
        plan.push(Dependency::CaBundle);
    }
    if has_ffmpeg {
        plan.push(Dependency::Ffmpeg);
    }
    plan
}

fn build_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(8)
        .timeout_global(Some(Duration::from_secs(300)))
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .build()
        .new_agent()
}

fn download_bytes(agent: &ureq::Agent, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut resp = agent
        .get(url)
        .header("User-Agent", "GoyMusic-Native/runtime-deps")
        .call()
        .map_err(|e| format!("Request failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} for {url}", resp.status()));
    }
    resp.body_mut()
        .with_config()
        .limit(max_bytes)
        .read_to_vec()
        .map_err(|e| format!("Failed reading {url}: {e}"))
}

fn download_to_file(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<(), String> {
    let mut resp = agent
        .get(url)
        .header("User-Agent", "GoyMusic-Native/runtime-deps")
        .call()
        .map_err(|e| format!("Request failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} for {url}", resp.status()));
    }
    let mut reader = resp.body_mut().with_config().limit(max_bytes).reader();
    let mut out = File::create(dest)
        .map_err(|e| format!("Cannot create {}: {e}", dest.display()))?;
    io::copy(&mut reader, &mut out)
        .map_err(|e| format!("Download stream error ({url}): {e}"))?;
    out.flush()
        .map_err(|e| format!("Cannot flush {}: {e}", dest.display()))?;
    Ok(())
}

fn validate_ca_bundle(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < MIN_CA_BUNDLE_BYTES {
        return Err(format!(
            "CA bundle too small ({} bytes, expected >= {MIN_CA_BUNDLE_BYTES})",
            bytes.len()
        ));
    }
    if bytes.len() > MAX_CA_BUNDLE_BYTES {
        return Err(format!("CA bundle too large ({} bytes)", bytes.len()));
    }
    if !contains_bytes(bytes, b"-----BEGIN CERTIFICATE-----")
        || !contains_bytes(bytes, b"-----END CERTIFICATE-----")
    {
        return Err("CA bundle does not contain valid PEM certificates".into());
    }
    Ok(())
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn write_ca_bundle_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    validate_ca_bundle(bytes)?;
    let parent = dest
        .parent()
        .ok_or_else(|| format!("Invalid CA bundle path: {}", dest.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;

    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("Cannot create temp file in {}: {e}", parent.display()))?;
    temp.write_all(bytes)
        .and_then(|()| temp.flush())
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|e| format!("Cannot write temp CA bundle: {e}"))?;
    temp.persist(dest)
        .map_err(|e| format!("Cannot install {}: {}", dest.display(), e.error))?;
    Ok(())
}

fn download_ca_bundle(agent: &ureq::Agent, root: &Path) -> Result<(), String> {
    let bytes = download_bytes(agent, CA_BUNDLE_URL, MAX_CA_BUNDLE_BYTES as u64)?;
    write_ca_bundle_atomic(&root.join("cacert.pem"), &bytes)
}

fn download_ffmpeg(agent: &ureq::Agent, root: &Path) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Automatic FFmpeg download is currently supported on Windows only".into());
    }
    let primary = install_ffmpeg_from_url(agent, root, FFMPEG_PRIMARY_URL);
    match primary {
        Ok(()) => Ok(()),
        Err(first_err) => {
            install_ffmpeg_from_url(agent, root, FFMPEG_FALLBACK_URL)
                .map_err(|second_err| format!("{first_err}; fallback failed: {second_err}"))
        }
    }
}

fn install_ffmpeg_from_url(agent: &ureq::Agent, root: &Path, url: &str) -> Result<(), String> {
    let work = tempfile::Builder::new()
        .prefix("ffmpeg-dl-")
        .tempdir_in(root)
        .map_err(|e| format!("Cannot create temp directory: {e}"))?;
    let zip_path = work.path().join("ffmpeg.zip");
    download_to_file(agent, url, &zip_path, MAX_FFMPEG_ZIP_BYTES)?;

    let extracted = work.path().join("extracted");
    fs::create_dir_all(&extracted)
        .map_err(|e| format!("Cannot create extract directory: {e}"))?;
    extract_zip(&zip_path, &extracted)?;

    let found = find_ffmpeg_in_extracted(&extracted)
        .ok_or_else(|| "FFmpeg archive did not contain ffmpeg.exe".to_owned())?;
    let target_dir = root.join("ffmpeg");
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Cannot create {}: {e}", target_dir.display()))?;
    let staged = target_dir.join(format!("ffmpeg.{}.tmp", std::process::id()));
    fs::copy(&found, &staged)
        .map_err(|e| format!("Cannot copy ffmpeg.exe to {}: {e}", staged.display()))?;
    verify_ffmpeg(&staged).inspect_err(|_| {
        let _ = fs::remove_file(&staged);
    })?;
    let final_exe = target_dir.join("ffmpeg.exe");
    fs::rename(&staged, &final_exe).map_err(|e| {
        let _ = fs::remove_file(&staged);
        format!("Cannot install {}: {e}", final_exe.display())
    })?;
    Ok(())
}

fn find_ffmpeg_in_extracted(root: &Path) -> Option<PathBuf> {
    let mut loose = None;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe"))
            {
                if path
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(OsStr::to_str)
                    .is_some_and(|d| d.eq_ignore_ascii_case("bin"))
                {
                    return Some(path);
                }
                loose.get_or_insert(path);
            }
        }
    }
    loose
}

fn verify_ffmpeg(exe: &Path) -> Result<(), String> {
    let mut cmd = hidden_command(exe);
    cmd.arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = cmd
        .status()
        .map_err(|e| format!("Cannot execute {}: {e}", exe.display()))?;
    if !status.success() {
        return Err(format!("ffmpeg -version exited with status {status}"));
    }
    Ok(())
}

fn truncate_text(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let tar_err = match extract_with_tar(zip_path, dest_dir) {
        Ok(()) if dir_is_non_empty(dest_dir) => return Ok(()),
        Ok(()) => "tar succeeded but extracted no files".to_owned(),
        Err(err) => err,
    };
    extract_with_powershell(zip_path, dest_dir)
        .map_err(|ps_err| format!("tar failed ({tar_err}); PowerShell failed ({ps_err})"))
}

fn dir_is_non_empty(dir: &Path) -> bool {
    fs::read_dir(dir)
        .ok()
        .and_then(|mut it| it.next())
        .is_some()
}

fn extract_with_tar(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let mut cmd = hidden_command("tar");
    cmd.arg("-xf")
        .arg(zip_path)
        .arg("-C")
        .arg(dest_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let out = cmd
        .output()
        .map_err(|e| format!("Cannot invoke tar: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "tar exited {}: {}",
            out.status,
            truncate_text(stderr.trim(), 200)
        ));
    }
    Ok(())
}

fn extract_with_powershell(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let mut cmd = hidden_command("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Expand-Archive -LiteralPath $env:GM_ZIP -DestinationPath $env:GM_DEST -Force",
    ])
    .env("GM_ZIP", zip_path)
    .env("GM_DEST", dest_dir)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let out = cmd
        .output()
        .map_err(|e| format!("Cannot invoke powershell: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "powershell exited {}: {}",
            out.status,
            truncate_text(stderr.trim(), 200)
        ));
    }
    Ok(())
}

fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"x").unwrap();
    }

    fn make_valid_ca_bundle() -> Vec<u8> {
        let mut buf = Vec::from(b"-----BEGIN CERTIFICATE-----\n".as_slice());
        buf.extend(std::iter::repeat_n(b'A', MIN_CA_BUNDLE_BYTES + 128));
        buf.extend_from_slice(b"\n-----END CERTIFICATE-----\n");
        buf
    }

    #[test]
    fn runtime_needs_only_decoder_and_certificates() {
        let base = tempfile::tempdir().unwrap();
        let exe = base.path().join("player/goymusic-native.exe");
        let decoder = exe
            .parent()
            .unwrap()
            .join(if cfg!(windows) {
                "tools/ffmpeg.exe"
            } else {
                "tools/ffmpeg"
            });
        let ca = exe.parent().unwrap().join("cacert.pem");
        let managed = base.path().join("runtime");
        let configured = base.path().join("configured.pem");
        assert!(native_ca_bundle(None, Some(&exe), &managed).is_none());
        let plan = normalize_download_plan(RuntimeStatus::default().missing_list());
        assert_eq!(plan, vec![Dependency::CaBundle, Dependency::Ffmpeg]);
        touch(&managed.join("cacert.pem"));
        touch(&decoder);
        touch(&ca);
        let status = RuntimeStatus {
            ffmpeg: find_ffmpeg_with(None, &managed, Some(&exe), None),
            ca_bundle: native_ca_bundle(None, Some(&exe), &managed),
        };
        assert_eq!(status.ca_bundle, Some(ca));
        assert_eq!(status.ffmpeg, Some(decoder));
        assert!(status.all_ready() && status.missing_list().is_empty());
        touch(&configured);
        assert_eq!(
            native_ca_bundle(Some(configured.clone()), Some(&exe), &managed),
            Some(configured)
        );
    }

    #[test]
    fn runtime_root_ends_with_expected_suffix() {
        let root = runtime_root();
        let parts: Vec<String> = root
            .components()
            .rev()
            .take(2)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        assert_eq!(parts, vec!["runtime", "GoyMusic-Native"]);
    }

    #[test]
    fn find_ffmpeg_priority_order() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();

        let bin = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        let env_ff = base.join("env").join(bin);
        let exe_path = base.join("app").join("goymusic-native.exe");
        let tools_ff = base.join("app").join("tools").join(bin);
        let sibling_ff = base.join("app").join(bin);
        let rt_root = base.join("runtime");
        let rt_ff = rt_root.join("ffmpeg").join(bin);
        let path_dir = base.join("path_bin");
        let path_ff = path_dir.join(bin);
        let path_env = env::join_paths([&path_dir]).unwrap();

        touch(&path_ff);
        assert_eq!(
            find_ffmpeg_with(None, &rt_root, Some(&exe_path), Some(&path_env)),
            Some(path_ff.clone())
        );

        let missing_env = base.join("does-not-exist").join(bin);
        assert_eq!(
            find_ffmpeg_with(
                Some(&missing_env),
                &rt_root,
                Some(&exe_path),
                Some(&path_env)
            ),
            Some(path_ff.clone())
        );

        touch(&rt_ff);
        assert_eq!(
            find_ffmpeg_with(None, &rt_root, Some(&exe_path), Some(&path_env)),
            Some(rt_ff.clone())
        );

        touch(&sibling_ff);
        assert_eq!(
            find_ffmpeg_with(None, &rt_root, Some(&exe_path), Some(&path_env)),
            Some(sibling_ff.clone())
        );

        touch(&tools_ff);
        assert_eq!(
            find_ffmpeg_with(None, &rt_root, Some(&exe_path), Some(&path_env)),
            Some(tools_ff.clone())
        );

        touch(&env_ff);
        assert_eq!(
            find_ffmpeg_with(Some(&env_ff), &rt_root, Some(&exe_path), Some(&path_env)),
            Some(env_ff)
        );
    }

    #[test]
    fn ca_bundle_validation_and_atomic_write() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("cacert.pem");

        assert!(validate_ca_bundle(b"").is_err());
        assert!(validate_ca_bundle(b"BEGIN CERTIFICATE\nEND CERTIFICATE").is_err());

        let no_marker = vec![b'X'; MIN_CA_BUNDLE_BYTES + 100];
        assert!(validate_ca_bundle(&no_marker).is_err());

        let mut missing_end = Vec::from(b"-----BEGIN CERTIFICATE-----\n".as_slice());
        missing_end.extend(std::iter::repeat_n(b'A', MIN_CA_BUNDLE_BYTES + 100));
        assert!(validate_ca_bundle(&missing_end).is_err());

        let valid = make_valid_ca_bundle();
        write_ca_bundle_atomic(&dest, &valid).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), valid);

        assert!(write_ca_bundle_atomic(&dest, b"bad").is_err());
        assert_eq!(fs::read(&dest).unwrap(), valid);

        let entries: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("cacert.pem")]);
    }

    #[test]
    fn find_ffmpeg_in_extracted_prefers_bin_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let loose = tmp.path().join("ffmpeg.exe");
        let nested = tmp
            .path()
            .join("ffmpeg-7.1-essentials_build")
            .join("bin")
            .join("ffmpeg.exe");
        touch(&loose);
        touch(&nested);
        assert_eq!(find_ffmpeg_in_extracted(tmp.path()), Some(nested));
    }

    #[cfg(all(windows, not(feature = "standalone")))]
    #[test]
    fn finds_nsis_bundled_ca_and_ffmpeg_in_default_build() {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("resources");
        let exe = resources.join("native").join("goymusic-native.exe");
        let ca = resources
            .join("python")
            .join("bin")
            .join("Lib")
            .join("site-packages")
            .join("certifi")
            .join("cacert.pem");
        let ff = resources
            .join("python")
            .join("bin")
            .join("Lib")
            .join("site-packages")
            .join("imageio_ffmpeg")
            .join("binaries")
            .join("ffmpeg-win-x86_64-v9.0.2.exe");
        touch(&exe);
        touch(&ca);
        touch(&ff);
        let rt_root = tmp.path().join("empty-runtime");
        assert_eq!(native_ca_bundle(None, Some(&exe), &rt_root), Some(ca));
        assert_eq!(find_ffmpeg_with(None, &rt_root, Some(&exe), None), Some(ff));
    }
}
