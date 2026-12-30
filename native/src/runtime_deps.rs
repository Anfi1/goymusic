use std::collections::HashSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const CA_BUNDLE_URL: &str = "https://curl.se/ca/cacert.pem";
const FFMPEG_PRIMARY_URL: &str =
    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const FFMPEG_FALLBACK_URL: &str =
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";
const PYTHON_EMBED_URL: &str =
    "https://www.python.org/ftp/python/3.13.2/python-3.13.2-embed-amd64.zip";
const GET_PIP_URL: &str = "https://bootstrap.pypa.io/get-pip.py";

const MIN_CA_BUNDLE_BYTES: usize = 10_000;
const MAX_CA_BUNDLE_BYTES: usize = 10 * 1024 * 1024;
const MAX_FFMPEG_ZIP_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PYTHON_ZIP_BYTES: u64 = 96 * 1024 * 1024;
const MAX_GET_PIP_BYTES: u64 = 16 * 1024 * 1024;

const RUNTIME_DIR_NAME: &str = "GoyMusic-Native";
const RUNTIME_SUBDIR: &str = "runtime";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// External runtime component required for full playback and catalog support.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Dependency {
    Ffmpeg,
    CaBundle,
    Python,
}

/// Discovery snapshot for all optional runtime dependencies.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuntimeStatus {
    pub ffmpeg: Option<PathBuf>,
    pub ca_bundle: Option<PathBuf>,
    pub python: Option<PathBuf>,
}

impl RuntimeStatus {
    pub fn all_ready(&self) -> bool {
        self.ffmpeg.is_some() && self.ca_bundle.is_some() && self.python.is_some()
    }

    pub fn missing_list(&self) -> Vec<Dependency> {
        let mut missing = Vec::with_capacity(3);
        if self.ffmpeg.is_none() {
            missing.push(Dependency::Ffmpeg);
        }
        if self.ca_bundle.is_none() {
            missing.push(Dependency::CaBundle);
        }
        if self.python.is_none() {
            missing.push(Dependency::Python);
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
/// `GOYMUSIC_CA_BUNDLE` -> `{runtime_root}/cacert.pem` -> ancestors of
/// `current_exe()` / `current_dir()` for certifi / `cacert.pem`
/// -> `{python_dir}/Lib/site-packages/certifi/cacert.pem`.
pub fn find_ca_bundle() -> Option<PathBuf> {
    let ca_env = env_path("GOYMUSIC_CA_BUNDLE");
    let root = runtime_root();
    let cur_exe = env::current_exe().ok();
    let cwd = env::current_dir().ok();
    let python_exe = find_python();
    let path_env = env::var_os("PATH");
    find_ca_bundle_with(
        ca_env.as_deref(),
        &root,
        cur_exe.as_deref(),
        cwd.as_deref(),
        python_exe.as_deref(),
        path_env.as_deref(),
    )
}

/// Resolves the Python interpreter in priority order:
/// `GOYMUSIC_PYTHON` -> ancestors of `current_exe()` / `current_dir()` for
/// `python/bin/python.exe` or `venv/Scripts/python.exe`
/// -> `{runtime_root}/python/python.exe` -> `PATH` (`python.exe` / `python3.exe`).
pub fn find_python() -> Option<PathBuf> {
    let python_env = env_path("GOYMUSIC_PYTHON");
    let root = runtime_root();
    let cur_exe = env::current_exe().ok();
    let cwd = env::current_dir().ok();
    let path_env = env::var_os("PATH");
    find_python_with(
        python_env.as_deref(),
        &root,
        cur_exe.as_deref(),
        cwd.as_deref(),
        path_env.as_deref(),
    )
}

/// Inspects the current machine for all runtime dependencies.
pub fn inspect() -> RuntimeStatus {
    RuntimeStatus {
        ffmpeg: find_ffmpeg(),
        ca_bundle: find_ca_bundle(),
        python: find_python(),
    }
}

/// Downloads and installs each missing dependency into `runtime_root()`.
/// Uses `ureq` with `rustls` WebPKI roots, so HTTPS works without a local `cacert.pem`.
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
            Dependency::Python => download_python(&agent, &root),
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

fn find_ca_bundle_with(
    ca_env: Option<&Path>,
    runtime_root: &Path,
    cur_exe: Option<&Path>,
    cwd: Option<&Path>,
    python_exe: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(path) = ca_env.filter(|p| p.is_file()) {
        return Some(path.to_path_buf());
    }

    let managed = runtime_root.join("cacert.pem");
    if managed.is_file() {
        return Some(managed);
    }

    const RELATIVES: &[&str] = &[
        "python/bin/Lib/site-packages/certifi/cacert.pem",
        "python/fork/certifi/cacert.pem",
        "cacert.pem",
    ];
    for root in ancestor_roots(cur_exe, cwd) {
        for rel in RELATIVES {
            let candidate = root.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut python_candidates = Vec::new();
    if let Some(py) = python_exe.filter(|p| p.is_file()) {
        python_candidates.push(py.to_path_buf());
    }
    let path_names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    for name in path_names {
        for found in find_in_path_all(name, path_env) {
            if !is_windows_apps_stub(&found) {
                python_candidates.push(found);
            }
        }
    }

    for py in python_candidates {
        if let Some(py_dir) = py.parent() {
            let candidate = py_dir.join("Lib/site-packages/certifi/cacert.pem");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

fn find_python_with(
    python_env: Option<&Path>,
    runtime_root: &Path,
    cur_exe: Option<&Path>,
    cwd: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(path) = python_env.filter(|p| p.is_file()) {
        return Some(path.to_path_buf());
    }

    const RELATIVES: &[&str] = if cfg!(windows) {
        &["python/bin/python.exe", "venv/Scripts/python.exe"]
    } else {
        &["python/bin/python3", "venv/bin/python"]
    };
    for root in ancestor_roots(cur_exe, cwd) {
        for rel in RELATIVES {
            let candidate = root.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let managed_bin = if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    };
    let managed = runtime_root.join("python").join(managed_bin);
    if managed.is_file() {
        return Some(managed);
    }

    let path_names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    for name in path_names {
        if let Some(found) = find_in_path_all(name, path_env)
            .into_iter()
            .find(|p| !is_windows_apps_stub(p))
        {
            return Some(found);
        }
    }

    None
}

fn ancestor_roots(cur_exe: Option<&Path>, cwd: Option<&Path>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    if let Some(exe) = cur_exe {
        for ancestor in exe.ancestors().skip(1).take(6) {
            if seen.insert(ancestor.to_path_buf()) {
                roots.push(ancestor.to_path_buf());
            }
        }
    }
    if let Some(dir) = cwd {
        for ancestor in dir.ancestors().take(4) {
            if seen.insert(ancestor.to_path_buf()) {
                roots.push(ancestor.to_path_buf());
            }
        }
    }
    roots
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

/// Skips Windows Store execution aliases (e.g. `...\Microsoft\WindowsApps\python.exe`)
/// which open the Microsoft Store instead of running an installed Python runtime.
fn is_windows_apps_stub(path: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    path.components().any(|comp| {
        matches!(comp, Component::Normal(part) if part.to_string_lossy().eq_ignore_ascii_case("WindowsApps"))
    })
}

fn normalize_download_plan(missing: Vec<Dependency>) -> Vec<Dependency> {
    let mut has_ca = false;
    let mut has_ffmpeg = false;
    let mut has_python = false;
    for dep in missing {
        match dep {
            Dependency::CaBundle => has_ca = true,
            Dependency::Ffmpeg => has_ffmpeg = true,
            Dependency::Python => has_python = true,
        }
    }
    let mut plan = Vec::with_capacity(3);
    // Download CA bundle first so subsequent tools (e.g. pip) can reuse it immediately.
    if has_ca {
        plan.push(Dependency::CaBundle);
    }
    if has_ffmpeg {
        plan.push(Dependency::Ffmpeg);
    }
    if has_python {
        plan.push(Dependency::Python);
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
        .timeout_recv_body(Some(Duration::from_secs(180)))
        .build()
        .into()
}

fn download_bytes(agent: &ureq::Agent, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut response = agent
        .get(url)
        .header("User-Agent", "GoyMusic-Native/runtime-deps")
        .call()
        .map_err(|e| format!("GET {url} failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("GET {url} returned HTTP {}", response.status()));
    }
    response
        .body_mut()
        .with_config()
        .limit(max_bytes)
        .read_to_vec()
        .map_err(|e| format!("Failed reading response body from {url}: {e}"))
}

fn download_to_file(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    let mut response = agent
        .get(url)
        .header("User-Agent", "GoyMusic-Native/runtime-deps")
        .call()
        .map_err(|e| format!("GET {url} failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("GET {url} returned HTTP {}", response.status()));
    }

    let mut file = File::create(dest)
        .map_err(|e| format!("Cannot create temp file {}: {e}", dest.display()))?;
    let mut reader = response.body_mut().with_config().limit(max_bytes).reader();
    let written = io::copy(&mut reader, &mut file)
        .map_err(|e| format!("Failed downloading {url}: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("Failed flushing {}: {e}", dest.display()))?;
    drop(file);

    if written == 0 {
        return Err(format!("Downloaded file from {url} is empty"));
    }
    Ok(written)
}

fn validate_ca_bundle(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < MIN_CA_BUNDLE_BYTES {
        return Err(format!(
            "CA bundle is too small ({} bytes, minimum {MIN_CA_BUNDLE_BYTES})",
            bytes.len()
        ));
    }
    if bytes.len() > MAX_CA_BUNDLE_BYTES {
        return Err(format!(
            "CA bundle is too large ({} bytes, maximum {MAX_CA_BUNDLE_BYTES})",
            bytes.len()
        ));
    }
    if !contains_bytes(bytes, b"BEGIN CERTIFICATE") {
        return Err("CA bundle is missing BEGIN CERTIFICATE marker".into());
    }
    if !contains_bytes(bytes, b"END CERTIFICATE") {
        return Err("CA bundle is missing END CERTIFICATE marker".into());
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
        .ok_or_else(|| format!("Invalid destination path: {}", dest.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Cannot create directory {}: {e}", parent.display()))?;

    let tmp_name = format!(
        "{}.{}.tmp",
        dest.file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("cacert.pem"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> Result<(), String> {
        let mut file = File::create(&tmp_path)
            .map_err(|e| format!("Cannot create temp file {}: {e}", tmp_path.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("Cannot write temp file {}: {e}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|e| format!("Cannot sync temp file {}: {e}", tmp_path.display()))?;
        drop(file);

        fs::rename(&tmp_path, dest).map_err(|e| {
            format!(
                "Cannot move {} to {}: {e}",
                tmp_path.display(),
                dest.display()
            )
        })
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn download_ca_bundle(agent: &ureq::Agent, root: &Path) -> Result<(), String> {
    let bytes = download_bytes(agent, CA_BUNDLE_URL, MAX_CA_BUNDLE_BYTES as u64)?;
    write_ca_bundle_atomic(&root.join("cacert.pem"), &bytes)
}

fn download_ffmpeg(agent: &ureq::Agent, root: &Path) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Automatic FFmpeg download is currently supported on Windows only".into());
    }

    let urls = [FFMPEG_PRIMARY_URL, FFMPEG_FALLBACK_URL];
    let mut last_err = String::new();

    for url in urls {
        match install_ffmpeg_from_url(agent, root, url) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = err,
        }
    }

    Err(format!("Failed to install FFmpeg from all mirrors: {last_err}"))
}

fn install_ffmpeg_from_url(agent: &ureq::Agent, root: &Path, url: &str) -> Result<(), String> {
    let work = tempfile::Builder::new()
        .prefix("ffmpeg-dl-")
        .tempdir_in(root)
        .map_err(|e| format!("Cannot create temp directory: {e}"))?;

    let zip_path = work.path().join("ffmpeg.zip");
    download_to_file(agent, url, &zip_path, MAX_FFMPEG_ZIP_BYTES)?;

    let extract_dir = work.path().join("extract");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Cannot create extract directory: {e}"))?;

    extract_zip(&zip_path, &extract_dir)?;

    let extracted = find_ffmpeg_in_extracted(&extract_dir)
        .ok_or_else(|| "Archive did not contain bin/ffmpeg.exe".to_string())?;

    verify_ffmpeg(&extracted)?;

    let target_dir = root.join("ffmpeg");
    fs::create_dir_all(&target_dir)
        .map_err(|e| format!("Cannot create {}: {e}", target_dir.display()))?;
    let target = target_dir.join("ffmpeg.exe");
    let tmp = target_dir.join(format!("ffmpeg.exe.{}.tmp", std::process::id()));

    let install_res = (|| -> Result<(), String> {
        fs::copy(&extracted, &tmp)
            .map_err(|e| format!("Cannot stage ffmpeg.exe to {}: {e}", tmp.display()))?;
        let file = File::open(&tmp)
            .map_err(|e| format!("Cannot open staged ffmpeg.exe {}: {e}", tmp.display()))?;
        let _ = file.sync_all();
        drop(file);
        fs::rename(&tmp, &target).map_err(|e| {
            format!(
                "Cannot install ffmpeg.exe to {}: {e}",
                target.display()
            )
        })
    })();

    if install_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    install_res
}

fn find_ffmpeg_in_extracted(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    let mut fallback = None;
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_ffmpeg = path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe"));
            if !is_ffmpeg {
                continue;
            }
            let in_bin = path
                .parent()
                .and_then(Path::file_name)
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("bin"));
            if in_bin {
                return Some(path);
            }
            if fallback.is_none() {
                fallback = Some(path);
            }
        }
    }
    fallback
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

fn download_python(agent: &ureq::Agent, root: &Path) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Automatic Python download is currently supported on Windows only".into());
    }

    let work = tempfile::Builder::new()
        .prefix("python-dl-")
        .tempdir_in(root)
        .map_err(|e| format!("Cannot create temp directory: {e}"))?;

    let zip_path = work.path().join("python-embed.zip");
    download_to_file(agent, PYTHON_EMBED_URL, &zip_path, MAX_PYTHON_ZIP_BYTES)?;

    let staging = work.path().join("python");
    fs::create_dir_all(&staging)
        .map_err(|e| format!("Cannot create Python staging directory: {e}"))?;
    extract_zip(&zip_path, &staging)?;

    let staged_exe = staging.join("python.exe");
    if !staged_exe.is_file() {
        return Err("Downloaded Python archive did not contain python.exe".into());
    }

    patch_pth_files(&staging)?;

    let target_dir = root.join("python");
    replace_dir_atomic(&staging, &target_dir)?;

    let python_exe = target_dir.join("python.exe");
    verify_python(&python_exe)?;

    if let Some(repo_root) = find_nearby_python_api_root() {
        let req_path = repo_root.join("python").join("requirements.txt");
        if req_path.is_file() {
            install_pip_and_requirements(agent, &python_exe, &req_path, work.path())?;
        }
    }

    Ok(())
}

fn patch_pth_files(python_dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(python_dir)
        .map_err(|e| format!("Cannot read {}: {e}", python_dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_pth = path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|n| n.starts_with("python") && n.ends_with("._pth"));
        if !is_pth {
            continue;
        }
        let content = fs::read_to_string(&path)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let updated = enable_site_in_pth(&content);
        if updated != content {
            fs::write(&path, updated)
                .map_err(|e| format!("Cannot update {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn enable_site_in_pth(content: &str) -> String {
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut found_site = false;
    let mut lines = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "import site" {
            found_site = true;
            lines.push(line.to_string());
        } else if let Some(rest) = trimmed.strip_prefix('#') {
            if rest.trim() == "import site" {
                found_site = true;
                lines.push("import site".to_string());
            } else {
                lines.push(line.to_string());
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if !found_site {
        lines.push("import site".to_string());
    }
    let mut out = lines.join(newline);
    if content.ends_with('\n') || out.is_empty() || !content.is_empty() {
        out.push_str(newline);
    }
    out
}

fn replace_dir_atomic(staging: &Path, target: &Path) -> Result<(), String> {
    if !target.exists() {
        return fs::rename(staging, target).map_err(|e| {
            format!(
                "Cannot move {} to {}: {e}",
                staging.display(),
                target.display()
            )
        });
    }

    let backup = target.with_file_name(format!(
        "{}.old.{}",
        target
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("python"),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&backup);

    fs::rename(target, &backup).map_err(|e| {
        format!(
            "Cannot back up existing {} to {}: {e}",
            target.display(),
            backup.display()
        )
    })?;

    if let Err(err) = fs::rename(staging, target) {
        let _ = fs::rename(&backup, target);
        return Err(format!(
            "Cannot install {} to {}: {err}",
            staging.display(),
            target.display()
        ));
    }

    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

fn verify_python(exe: &Path) -> Result<(), String> {
    let mut cmd = hidden_command(exe);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = cmd
        .status()
        .map_err(|e| format!("Cannot execute {}: {e}", exe.display()))?;
    if !status.success() {
        return Err(format!("python --version exited with status {status}"));
    }
    Ok(())
}

fn find_nearby_python_api_root() -> Option<PathBuf> {
    let cur_exe = env::current_exe().ok();
    let cwd = env::current_dir().ok();
    ancestor_roots(cur_exe.as_deref(), cwd.as_deref())
        .into_iter()
        .find(|dir| dir.join("python").join("api.py").is_file())
}

fn install_pip_and_requirements(
    agent: &ureq::Agent,
    python_exe: &Path,
    requirements_txt: &Path,
    work_dir: &Path,
) -> Result<(), String> {
    let get_pip_path = work_dir.join("get-pip.py");
    download_to_file(agent, GET_PIP_URL, &get_pip_path, MAX_GET_PIP_BYTES)?;

    let ca_bundle = find_ca_bundle();

    let mut pip_boot = hidden_command(python_exe);
    pip_boot
        .arg(&get_pip_path)
        .arg("--no-warn-script-location")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    apply_ca_env(&mut pip_boot, ca_bundle.as_deref());
    let out = pip_boot
        .output()
        .map_err(|e| format!("Cannot run get-pip.py: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "get-pip.py failed ({}): {}",
            out.status,
            truncate_text(stderr.trim(), 240)
        ));
    }

    let mut pip_req = hidden_command(python_exe);
    pip_req
        .args(["-m", "pip", "install", "--no-warn-script-location", "-r"])
        .arg(requirements_txt)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    apply_ca_env(&mut pip_req, ca_bundle.as_deref());
    let out = pip_req
        .output()
        .map_err(|e| format!("Cannot run pip install: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "pip install failed ({}): {}",
            out.status,
            truncate_text(stderr.trim(), 240)
        ));
    }

    Ok(())
}

fn apply_ca_env(cmd: &mut Command, ca_bundle: Option<&Path>) {
    if let Some(ca) = ca_bundle {
        cmd.env("SSL_CERT_FILE", ca);
        cmd.env("PIP_CERT", ca);
    }
}

fn truncate_text(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in s.chars().take(max_chars) {
        out.push(ch);
    }
    out
}

fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let tar_res = extract_with_tar(zip_path, dest_dir);
    if tar_res.is_ok() && dir_is_non_empty(dest_dir) {
        return Ok(());
    }

    // Reset extract dir before fallback so partial tar output cannot corrupt files.
    let _ = fs::remove_dir_all(dest_dir);
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Cannot recreate {}: {e}", dest_dir.display()))?;

    extract_with_powershell(zip_path, dest_dir).map_err(|ps_err| match tar_res {
        Ok(()) => format!("tar produced empty directory; PowerShell fallback failed: {ps_err}"),
        Err(tar_err) => format!("tar failed ({tar_err}); PowerShell fallback failed: {ps_err}"),
    })
}

fn dir_is_non_empty(dir: &Path) -> bool {
    fs::read_dir(dir)
        .ok()
        .and_then(|mut entries| entries.next())
        .is_some()
}

fn extract_with_tar(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let mut cmd = hidden_command(OsString::from("tar.exe"));
    cmd.arg("-xf")
        .arg(zip_path)
        .arg("-C")
        .arg(dest_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = cmd
        .output()
        .map_err(|e| format!("Cannot start tar.exe: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "tar.exe exited {}: {}",
            output.status,
            truncate_text(stderr.trim(), 200)
        ));
    }
    Ok(())
}

fn extract_with_powershell(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let mut cmd = hidden_command(OsString::from("powershell.exe"));
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        "Expand-Archive -LiteralPath $env:GOYMUSIC_ZIP -DestinationPath $env:GOYMUSIC_DEST -Force",
    ])
    .env("GOYMUSIC_ZIP", zip_path)
    .env("GOYMUSIC_DEST", dest_dir)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let output = cmd
        .output()
        .map_err(|e| format!("Cannot start powershell.exe: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "powershell.exe exited {}: {}",
            output.status,
            truncate_text(stderr.trim(), 200)
        ));
    }
    Ok(())
}

fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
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

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"stub").unwrap();
    }

    fn make_valid_ca_bundle() -> Vec<u8> {
        let mut buf = Vec::from(b"-----BEGIN CERTIFICATE-----\n".as_slice());
        buf.extend(std::iter::repeat_n(b'A', MIN_CA_BUNDLE_BYTES + 128));
        buf.extend_from_slice(b"\n-----END CERTIFICATE-----\n");
        buf
    }

    #[test]
    fn runtime_status_ready_and_missing_list() {
        let empty = RuntimeStatus::default();
        assert!(!empty.all_ready());
        assert_eq!(
            empty.missing_list(),
            vec![Dependency::Ffmpeg, Dependency::CaBundle, Dependency::Python]
        );

        let partial = RuntimeStatus {
            ffmpeg: Some(PathBuf::from("ffmpeg.exe")),
            ca_bundle: None,
            python: Some(PathBuf::from("python.exe")),
        };
        assert!(!partial.all_ready());
        assert_eq!(partial.missing_list(), vec![Dependency::CaBundle]);

        let ready = RuntimeStatus {
            ffmpeg: Some(PathBuf::from("ffmpeg.exe")),
            ca_bundle: Some(PathBuf::from("cacert.pem")),
            python: Some(PathBuf::from("python.exe")),
        };
        assert!(ready.all_ready());
        assert!(ready.missing_list().is_empty());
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

        // Nonexistent explicit env var falls through.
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
    fn find_ca_bundle_priority_order() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();

        let env_ca = base.join("env/cacert.pem");
        let rt_root = base.join("runtime");
        let rt_ca = rt_root.join("cacert.pem");
        let repo = base.join("repo");
        let exe_path = repo.join("native/target/debug/goymusic-native.exe");
        let bundled_ca = repo.join("python/bin/Lib/site-packages/certifi/cacert.pem");
        let fork_ca = repo.join("python/fork/certifi/cacert.pem");
        let root_ca = repo.join("cacert.pem");
        let py_exe = base.join("ext_python/python.exe");
        let py_ca = base.join("ext_python/Lib/site-packages/certifi/cacert.pem");

        touch(&py_ca);
        touch(&py_exe);
        assert_eq!(
            find_ca_bundle_with(
                None,
                &rt_root,
                Some(&exe_path),
                Some(&repo),
                Some(&py_exe),
                None
            ),
            Some(py_ca)
        );

        touch(&root_ca);
        assert_eq!(
            find_ca_bundle_with(
                None,
                &rt_root,
                Some(&exe_path),
                Some(&repo),
                Some(&py_exe),
                None
            ),
            Some(root_ca)
        );

        touch(&fork_ca);
        assert_eq!(
            find_ca_bundle_with(
                None,
                &rt_root,
                Some(&exe_path),
                Some(&repo),
                Some(&py_exe),
                None
            ),
            Some(fork_ca)
        );

        touch(&bundled_ca);
        assert_eq!(
            find_ca_bundle_with(
                None,
                &rt_root,
                Some(&exe_path),
                Some(&repo),
                Some(&py_exe),
                None
            ),
            Some(bundled_ca)
        );

        touch(&rt_ca);
        assert_eq!(
            find_ca_bundle_with(
                None,
                &rt_root,
                Some(&exe_path),
                Some(&repo),
                Some(&py_exe),
                None
            ),
            Some(rt_ca)
        );

        touch(&env_ca);
        assert_eq!(
            find_ca_bundle_with(
                Some(&env_ca),
                &rt_root,
                Some(&exe_path),
                Some(&repo),
                Some(&py_exe),
                None
            ),
            Some(env_ca)
        );
    }

    #[test]
    fn find_python_priority_order() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();

        let (bundled_rel, venv_rel, managed_bin) = if cfg!(windows) {
            ("python/bin/python.exe", "venv/Scripts/python.exe", "python.exe")
        } else {
            ("python/bin/python3", "venv/bin/python", "python3")
        };

        let env_py = base.join("env").join(managed_bin);
        let repo = base.join("repo");
        let exe_path = repo.join("native/target/debug/goymusic-native.exe");
        let bundled_py = repo.join(bundled_rel);
        let venv_py = repo.join(venv_rel);
        let rt_root = base.join("runtime");
        let rt_py = rt_root.join("python").join(managed_bin);
        let path_dir = base.join("path_py");
        let path_py = path_dir.join(managed_bin);
        let path_env = env::join_paths([&path_dir]).unwrap();

        touch(&path_py);
        assert_eq!(
            find_python_with(None, &rt_root, Some(&exe_path), Some(&repo), Some(&path_env)),
            Some(path_py)
        );

        touch(&rt_py);
        assert_eq!(
            find_python_with(None, &rt_root, Some(&exe_path), Some(&repo), Some(&path_env)),
            Some(rt_py)
        );

        touch(&venv_py);
        assert_eq!(
            find_python_with(None, &rt_root, Some(&exe_path), Some(&repo), Some(&path_env)),
            Some(venv_py)
        );

        touch(&bundled_py);
        assert_eq!(
            find_python_with(None, &rt_root, Some(&exe_path), Some(&repo), Some(&path_env)),
            Some(bundled_py)
        );

        touch(&env_py);
        assert_eq!(
            find_python_with(
                Some(&env_py),
                &rt_root,
                Some(&exe_path),
                Some(&repo),
                Some(&path_env)
            ),
            Some(env_py)
        );
    }

    #[test]
    fn windows_apps_stub_is_skipped() {
        let stub = Path::new(r"C:\Users\Test\AppData\Local\Microsoft\WindowsApps\python.exe");
        assert_eq!(is_windows_apps_stub(stub), cfg!(windows));
        let real = Path::new(r"C:\Python313\python.exe");
        assert!(!is_windows_apps_stub(real));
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

        // Invalid overwrite must fail and preserve existing file.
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
    fn enable_site_in_pth_uncomments_and_preserves_newlines() {
        let crlf = "python313.zip\r\n.\r\n#import site\r\n";
        assert_eq!(
            enable_site_in_pth(crlf),
            "python313.zip\r\n.\r\nimport site\r\n"
        );

        let spaced = "python313.zip\n.\n#  import site\n";
        assert_eq!(enable_site_in_pth(spaced), "python313.zip\n.\nimport site\n");

        let already = "python313.zip\n.\nimport site\n";
        assert_eq!(enable_site_in_pth(already), already);

        let missing = "python313.zip\n.\n";
        assert_eq!(enable_site_in_pth(missing), "python313.zip\n.\nimport site\n");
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

    #[test]
    fn normalize_download_plan_deduplicates_and_prioritizes_ca() {
        let plan = normalize_download_plan(vec![
            Dependency::Python,
            Dependency::Ffmpeg,
            Dependency::CaBundle,
            Dependency::Python,
            Dependency::Ffmpeg,
        ]);
        assert_eq!(
            plan,
            vec![Dependency::CaBundle, Dependency::Ffmpeg, Dependency::Python]
        );
    }
}
