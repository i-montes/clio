//! What `clio setup` and `clio update` download, and how each is verified (`docs/security.md`,
//! "What the installer downloads"):
//!
//! - Clio's `clio` and `clio-vault`: from the release (a debug build: or `CLIO_RELEASE_BASE`),
//!   checked against that release's `SHA256SUMS`; both are verified before either is replaced.
//! - The private Node: the official tarball of [`NODE_VERSION`], its SHA-256 pinned here.
//! - clio-memory: its release [`MEMORY_VERSION`], whose `SHA256SUMS` is pinned here by its own
//!   SHA-256; the binary is checked against it.
//! - The memory's model: the files and the ONNX runtime clio-memory pins (`clio_memory::setup`).
//! - The judge (Temis): its files as clio-memory pins them (`TEMIS`), on that same runtime, where
//!   one is published.
//! - The page's voice model ([`voice_pin`]), when the person asks for it on the page: its files,
//!   their SHA-256 pinned here. For a device that cannot run it, the same model and its engine for
//!   this machine ([`voice_here_pin`]), the same way.
//! - Clio's Chromium (for the catalog's Playwright server): Playwright's archive of the revision
//!   `mcp/catalog.json` names, its SHA-256 pinned there for each platform.
//!
//! A file that does not match replaces nothing. Downloads use `curl`, https only (TLS 1.2 or newer;
//! plain http only in a debug build, for the tests' local server); a local path in place of a URL
//! is copied (the tests).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Where Clio's releases are.
pub const RELEASES: &str = "https://github.com/i-montes/clio/releases";
/// The private Node: Pi needs 22.19 or newer.
pub const NODE_VERSION: &str = "22.23.5";
/// From <https://nodejs.org/dist/v22.23.5/SHASUMS256.txt>.
const NODE_SUMS: [(&str, &str); 4] = [
    (
        "linux-x64",
        "c54118104acc524633b5abe106bbf44a53126ec8b4e5fa105cb92b5d7de8a1a1",
    ),
    (
        "linux-arm64",
        "8bd3dc69eee8f3f226315a80d7d1d4faccf217a4c8fae500168ac2e38f3bdba3",
    ),
    (
        "darwin-arm64",
        "e7131995759b61a0170b646010d2ad35a5d37b4cb0d471f3e8317eac6f742f3d",
    ),
    (
        "darwin-x64",
        "c53383238206b9ae4db23c5d8a63645e2e753bec8ab51a49cc81939aa64e9422",
    ),
];
/// The clio-memory release Clio installs: the one its library is built with (Cargo.toml).
pub const MEMORY_VERSION: &str = "0.24.0";
/// The SHA-256 of that release's `SHA256SUMS`, which lists each binary's.
const MEMORY_SUMS_SHA256: &str = "8c646e5b0b5e33c9e8f74a1ddb628f0a6add76708694c3c7939786055797ed26";
/// The page's voice model: Cohere Transcribe 2.0 Nano (Apache-2.0) in the 4-bit pack its engine
/// reads (`web/src/vendor/cohere-nano`), at one commit of its Hugging Face repository.
const VOICE_BASE: &str = "https://huggingface.co/vpalmisano/cohere-nano-web/resolve/ef09966f91aba07f3c0e4c0bb5f5165fca77e5ce";
const VOICE_FILES: [(&str, &str, u64); 6] = [
    (
        "manifest.json",
        "ebb71c7e7eddba6cf1dd3835c9a2e06d3089be261eae334140bfa5f874a509e6",
        128_177,
    ),
    (
        "tokenizer.json",
        "e1d0e811976d86979b8d4320d26b52c626b45588b1d9bb39846613bdb054fee5",
        1_816_684,
    ),
    (
        "weights-000.bin",
        "ac1be5d8da4007e26d31d79c07f5eb25e8690b0017c47c8ce1f3850074ac558a",
        67_108_864,
    ),
    (
        "weights-001.bin",
        "ef3eb92f45bfb12a2372ac591217afc2f2ce2b643940895660b63c50b0d569fd",
        67_108_864,
    ),
    (
        "weights-002.bin",
        "d43eceff5d1e012b5b1610862bd16628f74671c34fb5d928b1502a8e9f3c292b",
        67_108_864,
    ),
    (
        "weights-003.bin",
        "c1e923b9b9316d99736b10dba47254fc13011a64cf24be508c87031a7842a9c9",
        42_420_992,
    ),
];
/// The same model for Clio's own machine (GGUF, 8 bits), at one commit too.
const VOICE_HERE_MODEL: (&str, &str, &str, u64) = (
    "https://huggingface.co/cstr/cohere-transcribe-2.0-nano-GGUF/resolve/e6ea048e799a67d0d41085ccb48d72f34a6aaecb",
    "cohere-transcribe-2-nano-q8_0.gguf",
    "190d17c4cc5eb57cea55d4b8dae41ec1c033c6f7e8a7bd1efcd526d0cc4e9037",
    504_498_240,
);
/// Its engine: CrispASR (MIT, on ggml), run in the jail alone.
const CRISPASR: &str = "https://github.com/CrispStrobe/CrispASR/releases/download/v0.8.61";

/// What went wrong, in a form the installer says in the person's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// `what` could not be downloaded.
    Net(String),
    /// `what` did not match its checksum: nothing was installed.
    Sum(String),
    /// A failure the installer words itself: the sentence and what to do.
    Said(super::text::M, super::text::M),
    /// Anything else, as the code said it.
    Other(String),
}

impl From<String> for Fail {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

pub type FRes<T> = Result<T, Fail>;

/// The release's name for this system, `None` where Clio has no build.
pub fn target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        _ => None,
    }
}

/// An archive to unpack: where from, its SHA-256 and the version it carries.
#[derive(Debug, Clone, Deserialize)]
pub struct Archive {
    pub url: String,
    pub sha256: String,
    pub version: String,
    /// Chromium: its program inside the archive's folder, when it is not `chrome` there.
    #[serde(default)]
    pub program: Option<String>,
}

/// clio-memory's release: its folder of files and the SHA-256 of its `SHA256SUMS`.
#[derive(Debug, Clone, Deserialize)]
pub struct MemoryPin {
    pub version: String,
    pub base: String,
    pub sums_sha256: String,
    pub asset: String,
}

/// One file of the model.
#[derive(Debug, Clone, Deserialize)]
pub struct ModelFile {
    pub url: String,
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

/// An archive of the model's runtime, unpacked into `<runtime_dir>/<into>`.
#[derive(Debug, Clone, Deserialize)]
pub struct Runtime {
    pub url: String,
    pub sha256: String,
    pub into: String,
}

/// The model clio-memory and Clio load: its folder (relative to the home), files and runtime.
#[derive(Debug, Clone, Deserialize)]
pub struct ModelPin {
    pub dir: String,
    pub files: Vec<ModelFile>,
    pub runtime_dir: String,
    pub runtime: Vec<Runtime>,
}

/// Everything the installer downloads besides Clio itself, pinned in this binary.
#[derive(Debug, Clone, Deserialize)]
pub struct Pins {
    pub node: Option<Archive>,
    pub memory: Option<MemoryPin>,
    pub model: Option<ModelPin>,
    /// Temis, the judge: on the model's runtime.
    #[serde(default)]
    pub judge: Option<ModelPin>,
    /// The page's voice model: never installed by `clio setup`, only from the page.
    #[serde(default)]
    pub voice: Option<ModelPin>,
    /// It for this machine, with its engine; the same.
    #[serde(default)]
    pub voice_here: Option<ModelPin>,
    /// Chromium: `version` is its revision.
    #[serde(default)]
    pub browser: Option<Archive>,
    /// Tailscale's own installer (Linux), which has no sum to pin: its address over https vouches
    /// for it, as for the package repository it adds.
    #[serde(default)]
    pub tailscale: Option<String>,
}

impl Pins {
    /// What this binary pins for this system.
    pub fn real() -> Self {
        let node_os = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => Some("linux-x64"),
            ("linux", "aarch64") => Some("linux-arm64"),
            ("macos", "aarch64") => Some("darwin-arm64"),
            ("macos", "x86_64") => Some("darwin-x64"),
            _ => None,
        };
        let node = node_os.and_then(|os| {
            let (_, sha) = NODE_SUMS.iter().find(|(p, _)| *p == os)?;
            Some(Archive {
                url: format!(
                    "https://nodejs.org/dist/v{NODE_VERSION}/node-v{NODE_VERSION}-{os}.tar.gz"
                ),
                sha256: (*sha).into(),
                version: NODE_VERSION.into(),
                program: None,
            })
        });
        let memory = target().map(|t| MemoryPin {
            version: MEMORY_VERSION.into(),
            base: format!(
                "https://github.com/i-montes/clio-memory/releases/download/v{MEMORY_VERSION}"
            ),
            sums_sha256: MEMORY_SUMS_SHA256.into(),
            asset: format!("clio-memory-{t}"),
        });
        let c = clio_toolhost::catalog::catalog().browser;
        let browser = node_os.and_then(|os| {
            let f = c.files.get(os)?;
            Some(Archive {
                url: f.url.clone(),
                sha256: f.sha256.clone(),
                version: c.revision.clone(),
                program: f.program.clone(),
            })
        });
        Self {
            node,
            memory,
            model: Some(model_pin()),
            judge: judge_pin(),
            voice: Some(voice_pin()),
            voice_here: voice_here_pin(),
            browser,
            tailscale: Some("https://tailscale.com/install.sh".into()),
        }
    }

    /// The real pins; in a debug build, `CLIO_TEST_PINS` (a JSON file) replaces them, so the
    /// tests of the whole binary use local fakes. Release builds never read it.
    pub fn from_env() -> Self {
        if cfg!(debug_assertions)
            && let Some(p) = std::env::var_os("CLIO_TEST_PINS")
            && let Ok(text) = std::fs::read_to_string(p)
            && let Ok(pins) = serde_json::from_str(&text)
        {
            return pins;
        }
        Self::real()
    }
}

/// The model clio-memory's own installer puts on this system: Granite and its CPU runtime where
/// one is published, the static model elsewhere (`clio_memory::setup::model_choice`).
fn model_pin() -> ModelPin {
    use clio_memory::setup::model_choice::{ModelChoice, default_choice};
    use clio_memory::setup::{GRANITE, POTION};
    let granite =
        default_choice(std::env::consts::OS, std::env::consts::ARCH) == ModelChoice::Granite;
    pin_of(if granite { &GRANITE } else { &POTION }, granite)
}

/// Temis on this system's runtime; `None` where no runtime is published.
pub fn judge_pin() -> Option<ModelPin> {
    use clio_memory::setup::{TEMIS, runtime_here};
    (!runtime_here().is_empty()).then(|| pin_of(&TEMIS, true))
}

/// The page's voice model: files only, its engine is part of the page.
fn voice_pin() -> ModelPin {
    ModelPin {
        dir: ".cache/clio-models/cohere-transcribe-2-nano-g128".into(),
        files: VOICE_FILES
            .iter()
            .map(|(name, sha256, size)| ModelFile {
                url: format!("{VOICE_BASE}/{name}"),
                name: (*name).into(),
                sha256: (*sha256).into(),
                size: *size,
            })
            .collect(),
        runtime_dir: String::new(),
        runtime: Vec::new(),
    }
}

/// The page's voice model for this machine, with its engine. Linux only: its jail is the one it
/// was tried in.
fn voice_here_pin() -> Option<ModelPin> {
    let (os, sha256) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "linux-x86_64",
            "f1ada06d9b60820d5367df9b1b4f53aca3197000c2228821a9faa93cc8de474b",
        ),
        ("linux", "aarch64") => (
            "linux-arm64",
            "fb5bf3d8f1e7f31d6975a41fb6d03a27859d27018e195eee296d90b182ffa00c",
        ),
        _ => return None,
    };
    let (base, name, sum, size) = VOICE_HERE_MODEL;
    Some(ModelPin {
        dir: ".cache/clio-models/cohere-transcribe-2-nano-q8".into(),
        files: vec![ModelFile {
            url: format!("{base}/{name}"),
            name: name.into(),
            sha256: sum.into(),
            size,
        }],
        runtime_dir: ".cache/clio-models/crispasr".into(),
        runtime: vec![Runtime {
            url: format!("{CRISPASR}/crispasr-{os}.tar.gz"),
            sha256: sha256.into(),
            into: "0.8.61".into(),
        }],
    })
}

/// A model clio-memory pins, with this system's runtime when it needs one.
fn pin_of(spec: &clio_memory::setup::ModelSpec, runtime: bool) -> ModelPin {
    use clio_memory::setup::{RUNTIME_DIR, runtime_here};
    ModelPin {
        dir: spec.dir.into(),
        files: spec
            .files
            .iter()
            .map(|f| ModelFile {
                url: spec.url(f.local).unwrap_or_default(),
                name: f.local.into(),
                sha256: f.sha256.into(),
                size: f.size,
            })
            .collect(),
        runtime_dir: RUNTIME_DIR.into(),
        runtime: if runtime {
            runtime_here()
                .into_iter()
                .map(|a| Runtime {
                    url: a.url.into(),
                    sha256: a.sha256.into(),
                    into: a.into.into(),
                })
                .collect()
        } else {
            Vec::new()
        },
    }
}

// ---- downloading -------------------------------------------------------------------------------

/// The last part of a URL or path: what a message names.
pub fn name_of(src: &str) -> String {
    src.rsplit('/').next().unwrap_or(src).to_owned()
}

/// Kills and reaps a program (a download) when dropped: an early return never leaves one running.
pub(super) struct Reap(pub(super) std::process::Child);

impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Downloads `src` (a URL; a path is copied) to `to`; `on` sees the bytes so far, every 100 ms.
/// Over https a redirect may not leave https. Nothing secret is ever part of a URL.
pub fn get(src: &str, to: &Path, on: &mut dyn FnMut(u64)) -> FRes<()> {
    let net = || Fail::Net(name_of(src));
    let https = src.starts_with("https://");
    let http = src.starts_with("http://");
    if http && !cfg!(debug_assertions) {
        return Err(net());
    }
    if !(https || http) {
        std::fs::copy(src, to).map_err(|_| net())?;
        on(std::fs::metadata(to).map_or(0, |m| m.len()));
        return Ok(());
    }
    let path = std::env::var("PATH").unwrap_or_default();
    let Some(curl) = clio_brain::pi::install::find_in_path("curl", &path) else {
        return Err(Fail::Other("curl is needed to download".into()));
    };
    let mut cmd = clio_core::child::command_foreground(curl);
    // Stalled for a minute is a failure, not a wait forever.
    cmd.args([
        "-fsSL",
        "--retry",
        "3",
        "--connect-timeout",
        "20",
        "-y",
        "60",
        "-Y",
        "1",
    ]);
    if https {
        cmd.args(["--proto", "=https", "--proto-redir", "=https", "--tlsv1.2"]);
    }
    cmd.arg("-o").arg(to).arg(src);
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| net())?;
    let mut child = Reap(child);
    let size = || std::fs::metadata(to).map_or(0, |m| m.len());
    loop {
        match child.0.try_wait() {
            Ok(Some(st)) if st.success() => {
                on(size());
                return Ok(());
            }
            Ok(Some(_)) | Err(_) => return Err(net()),
            Ok(None) => {
                on(size());
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// The SHA-256 of a file, read in pieces; `None` when it cannot be read.
pub fn sha256_file(p: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).ok()?;
    let (mut h, mut buf) = (Sha256::new(), vec![0u8; 1 << 16]);
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The sum `SHA256SUMS` lists for `name` (`<sum>  <name>` or `<sum> *<name>`).
pub fn sum_in(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (sum, file) = l.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name
            && sum.len() == 64
            && sum.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| sum.to_ascii_lowercase())
    })
}

/// Downloads `src` to `to` and keeps it only when its SHA-256 is `want`; otherwise `to` is gone.
pub fn get_verified(src: &str, to: &Path, want: &str, on: &mut dyn FnMut(u64)) -> FRes<()> {
    let r = get(src, to, on).and_then(|()| {
        if sha256_file(to).as_deref() == Some(want) {
            Ok(())
        } else {
            Err(Fail::Sum(name_of(src)))
        }
    });
    if r.is_err() {
        let _ = std::fs::remove_file(to);
    }
    r
}

/// A small text file (`VERSION`, `SHA256SUMS`), downloaded through `tmp`.
fn get_text(src: &str, tmp: &Path) -> FRes<String> {
    let to = tmp.join(format!(".{}.{}", name_of(src), std::process::id()));
    let r = get(src, &to, &mut |_| {})
        .and_then(|()| std::fs::read_to_string(&to).map_err(|_| Fail::Net(name_of(src))));
    let _ = std::fs::remove_file(&to);
    r
}

/// `x.y.z` to numbers, for comparing versions.
pub fn version(v: &str) -> Option<(u32, u32, u32)> {
    clio_brain::pi::install::parse_node_version(v)
}

// ---- Clio's own release ------------------------------------------------------------------------

/// A release of Clio: where its files are and its version.
#[derive(Debug, Clone)]
pub struct Release {
    pub base: String,
    pub version: String,
}

impl Release {
    /// The latest release (its `VERSION` names it); in a debug build, the one `CLIO_RELEASE_BASE`
    /// points at (a URL or a folder with the same file names): the tests' fake release. Release
    /// builds never read it. `tmp`: a private folder to download into.
    pub fn find(tmp: &Path) -> FRes<Self> {
        let over = std::env::var("CLIO_RELEASE_BASE")
            .ok()
            .filter(|b| cfg!(debug_assertions) && !b.is_empty());
        let (base, version_at) = match over {
            Some(b) => {
                let b = b.trim_end_matches('/').to_owned();
                (Some(b.clone()), format!("{b}/VERSION"))
            }
            None => (None, format!("{RELEASES}/latest/download/VERSION")),
        };
        let v = get_text(&version_at, tmp)?.trim().to_owned();
        if version(&v).is_none() {
            return Err(Fail::Other(format!(
                "the release's VERSION is not x.y.z: {}",
                crate::cli::tui::sanitize::line(&v)
            )));
        }
        Ok(Self {
            // Each file of the same release, never `latest` again: a release published while
            // this one downloads cannot mix two.
            base: base.unwrap_or_else(|| format!("{RELEASES}/download/v{v}")),
            version: v,
        })
    }

    pub fn file(&self, name: &str) -> String {
        format!("{}/{name}", self.base)
    }

    /// Whether this release is newer than the running Clio.
    pub fn is_newer(&self) -> bool {
        version(&self.version) > version(env!("CARGO_PKG_VERSION"))
    }
}

/// Clio's two binaries, in the order they are put in place.
pub const BINARIES: [&str; 2] = ["clio-vault", "clio"];

/// Puts `rel`'s `clio-vault` and `clio` in `bin`. Both are downloaded beside their destination and
/// checked against the release's `SHA256SUMS` before either is replaced; then each is renamed
/// over the old one (an atomic swap of one file), with the terminal's signals held off between
/// the two. Returns whether anything changed. `on`: bytes so far and the total, per file.
pub fn install_binaries(rel: &Release, bin: &Path, on: &mut dyn FnMut(&str, u64)) -> FRes<bool> {
    let t = target().ok_or_else(|| Fail::Other("Clio has no build for this system".into()))?;
    std::fs::create_dir_all(bin).map_err(|e| crate::cli::io_err(bin, &e))?;
    let sums = get_text(&rel.file("SHA256SUMS"), bin)?;
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    let clean = |staged: &[(PathBuf, PathBuf)]| {
        for (s, _) in staged {
            let _ = std::fs::remove_file(s);
        }
    };
    for name in BINARIES {
        let asset = format!("{name}-{t}");
        let Some(want) = sum_in(&sums, &asset) else {
            clean(&staged);
            return Err(Fail::Sum(asset));
        };
        let dest = bin.join(name);
        if sha256_file(&dest).as_deref() == Some(want.as_str()) {
            continue;
        }
        let stage = bin.join(format!(".{name}.new"));
        if let Err(e) = get_verified(&rel.file(&asset), &stage, &want, &mut |n| on(name, n)) {
            clean(&staged);
            return Err(e);
        }
        if let Err(e) = crate::cli::set_mode(&stage, 0o755) {
            staged.push((stage, dest));
            clean(&staged);
            return Err(e.into());
        }
        staged.push((stage, dest));
    }
    if staged.is_empty() {
        return Ok(false);
    }
    // Between the two renames a Ctrl-C, a hangup or a TERM waits: only a kill could split them.
    let held = Hold::new();
    for (stage, dest) in &staged {
        std::fs::rename(stage, dest).map_err(|e| Fail::Other(crate::cli::io_err(dest, &e)))?;
    }
    drop(held);
    Ok(true)
}

/// While alive, SIGINT, SIGTERM and SIGHUP are caught and dropped.
struct Hold(Vec<signal_hook::SigId>);

impl Hold {
    fn new() -> Self {
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        Self(
            [
                signal_hook::consts::SIGINT,
                signal_hook::consts::SIGTERM,
                signal_hook::consts::SIGHUP,
            ]
            .into_iter()
            .filter_map(|s| signal_hook::flag::register(s, flag.clone()).ok())
            .collect(),
        )
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        for id in self.0.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

// ---- Node, clio-memory and the model -----------------------------------------------------------

/// The file inside the private Node that says which archive it came from.
const NODE_MARK: &str = ".clio-node";

/// The folder of the private Node: `<data>/node` (`bin/node` inside).
pub fn node_dir(data: &Path) -> PathBuf {
    data.join("node")
}

/// The version of the private Node installed, if any.
pub fn node_installed(data: &Path) -> Option<String> {
    let mark = std::fs::read_to_string(node_dir(data).join(NODE_MARK)).ok()?;
    mark.split_whitespace().next().map(str::to_owned)
}

/// Puts the archive `a` in `<data>/node`, unless that is already it: downloaded, checked,
/// unpacked beside it with the system's `tar`, made private, and only then swapped in. Returns
/// the version it replaced (`Some("")` when there was none), `None` when nothing changed.
pub fn install_node(data: &Path, a: &Archive, on: &mut dyn FnMut(u64)) -> FRes<Option<String>> {
    let dir = node_dir(data);
    let mark = format!("{} {}", a.version, a.sha256);
    if std::fs::read_to_string(dir.join(NODE_MARK)).ok().as_deref() == Some(mark.as_str())
        && dir.join("bin/node").is_file()
    {
        return Ok(None);
    }
    let old = node_installed(data).unwrap_or_default();
    crate::cli::mkdir_private(data)?;
    let file = data.join(".node.download");
    let staging = data.join(".node.new");
    let _ = std::fs::remove_dir_all(&staging);
    let r = get_verified(&a.url, &file, &a.sha256, on).and_then(|()| {
        crate::cli::mkdir_private(&staging)?;
        unpack(&file, &staging)?;
        if !staging.join("bin/node").is_file() {
            return Err(Fail::Other(format!("{} has no bin/node", name_of(&a.url))));
        }
        std::fs::write(staging.join(NODE_MARK), &mark)
            .map_err(|e| crate::cli::io_err(&staging, &e))?;
        clio_brain::pi::install::lock_down(&staging).map_err(|e| Fail::Other(e.to_string()))
    });
    let _ = std::fs::remove_file(&file);
    if let Err(e) = r {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    swap_dir(&staging, &dir)?;
    Ok(Some(old))
}

/// Puts the folder `new` where `dir` is: the old one is moved aside first and removed after.
fn swap_dir(new: &Path, dir: &Path) -> FRes<()> {
    let aside = dir.with_extension("old");
    let _ = std::fs::remove_dir_all(&aside);
    if dir.exists() {
        std::fs::rename(dir, &aside).map_err(|e| crate::cli::io_err(dir, &e))?;
    }
    std::fs::rename(new, dir).map_err(|e| crate::cli::io_err(dir, &e))?;
    let _ = std::fs::remove_dir_all(&aside);
    Ok(())
}

/// Unpacks a `.tar.gz` (or `.tgz`) into `into`, without its top folder.
fn unpack(file: &Path, into: &Path) -> FRes<()> {
    let ok = clio_core::child::command_foreground("tar")
        .arg("-xzf")
        .arg(file)
        .args(["--strip-components=1", "-C"])
        .arg(into)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        Ok(())
    } else {
        Err(Fail::Other(format!(
            "could not unpack {}",
            name_of(&file.display().to_string())
        )))
    }
}

/// Chromium's program inside its folder.
/// The program, in the archive's one folder (`chrome-linux64/`, `chrome-linux-arm64/`), which is
/// moved in as the browser's folder itself.
pub const CHROME: &str = "chrome";
const BROWSER_MARK: &str = ".clio-browser";

/// Puts Chromium `a` in `<data>/browsers/chromium-<revision>`, unless it is there already:
/// downloaded, checked, unpacked beside it with the system's `unzip`, made private, and only then
/// moved in. Whether anything changed.
pub fn install_browser(data: &Path, a: &Archive, on: &mut dyn FnMut(u64)) -> FRes<bool> {
    let root = data.join("browsers");
    let dir = root.join(format!("chromium-{}", a.version));
    if std::fs::read_to_string(dir.join(BROWSER_MARK))
        .ok()
        .as_deref()
        == Some(a.sha256.as_str())
        && dir.join(CHROME).is_file()
    {
        return Ok(false);
    }
    let path = std::env::var("PATH").unwrap_or_default();
    let unzip = clio_brain::pi::install::find_in_path("unzip", &path)
        .ok_or_else(|| Fail::Other("unzip is needed to unpack Chromium".into()))?;
    crate::cli::mkdir_private(&root)?;
    let file = root.join(format!(".chromium-{}.download", a.version));
    let staging = root.join(format!(".chromium-{}.new", a.version));
    let _ = std::fs::remove_dir_all(&staging);
    let r = get_verified(&a.url, &file, &a.sha256, on).and_then(|()| {
        crate::cli::mkdir_private(&staging)?;
        let ok = clio_core::child::command_foreground(unzip)
            .arg("-q")
            .arg(&file)
            .arg("-d")
            .arg(&staging)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        // The archive holds one folder, named for its processor.
        let top: Vec<PathBuf> = std::fs::read_dir(&staging)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        let [top] = top.as_slice() else {
            return Err(Fail::Other(format!("could not unpack {}", name_of(&a.url))));
        };
        let program = a.program.as_deref().unwrap_or(CHROME);
        if !ok || !top.join(program).is_file() {
            return Err(Fail::Other(format!("could not unpack {}", name_of(&a.url))));
        }
        if program != CHROME {
            chrome_launcher(top, program)?;
        }
        std::fs::write(top.join(BROWSER_MARK), &a.sha256)
            .map_err(|e| crate::cli::io_err(top, &e))?;
        clio_brain::pi::install::lock_down(top).map_err(|e| Fail::Other(e.to_string()))?;
        Ok(top.clone())
    });
    let _ = std::fs::remove_file(&file);
    let r = r.and_then(|top| swap_dir(&top, &dir));
    let _ = std::fs::remove_dir_all(&staging);
    r?;
    Ok(true)
}

/// `chrome` in `top`: a script that starts `program` (a path inside `top`, the catalog's) by its
/// real path, where Chromium looks for what it brings (macOS's app finds its framework so).
fn chrome_launcher(top: &Path, program: &str) -> FRes<()> {
    let plain = !program.contains('\'')
        && Path::new(program)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !plain {
        return Err(Fail::Other(format!(
            "{program}: not a path inside the archive"
        )));
    }
    let p = top.join(CHROME);
    std::fs::write(
        &p,
        format!("#!/bin/sh\nexec \"${{0%/*}}\"/'{program}' \"$@\"\n"),
    )
    .map_err(|e| crate::cli::io_err(&p, &e))?;
    crate::cli::set_mode(&p, 0o755).map_err(Fail::Other)
}

/// The libraries `program` needs that this system does not have, as `ldd` names them.
pub fn missing_libs(program: &Path) -> Vec<String> {
    let Ok(out) = clio_core::child::command("ldd")
        .arg(program)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains("not found"))
        .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
        .collect()
}

/// The libraries Chromium links to (`readelf -d chrome`, the same for both processors) that are
/// not part of the C library or always present, and the Debian and Ubuntu packages that bring
/// each: before Ubuntu 24.04 and Debian 13, then after their 64-bit time change (`t64`).
pub const CHROME_LIBS: [(&str, &str, &str); 26] = [
    ("libglib-2.0.so.0", "libglib2.0-0", "libglib2.0-0t64"),
    ("libgobject-2.0.so.0", "libglib2.0-0", "libglib2.0-0t64"),
    ("libgio-2.0.so.0", "libglib2.0-0", "libglib2.0-0t64"),
    ("libnspr4.so", "libnspr4", "libnspr4"),
    ("libnss3.so", "libnss3", "libnss3"),
    ("libnssutil3.so", "libnss3", "libnss3"),
    ("libsmime3.so", "libnss3", "libnss3"),
    ("libdbus-1.so.3", "libdbus-1-3", "libdbus-1-3"),
    ("libatk-1.0.so.0", "libatk1.0-0", "libatk1.0-0t64"),
    (
        "libatk-bridge-2.0.so.0",
        "libatk-bridge2.0-0",
        "libatk-bridge2.0-0t64",
    ),
    ("libcups.so.2", "libcups2", "libcups2t64"),
    ("libxcb.so.1", "libxcb1", "libxcb1"),
    ("libxkbcommon.so.0", "libxkbcommon0", "libxkbcommon0"),
    ("libatspi.so.0", "libatspi2.0-0", "libatspi2.0-0t64"),
    ("libX11.so.6", "libx11-6", "libx11-6"),
    ("libXcomposite.so.1", "libxcomposite1", "libxcomposite1"),
    ("libXdamage.so.1", "libxdamage1", "libxdamage1"),
    ("libXext.so.6", "libxext6", "libxext6"),
    ("libXfixes.so.3", "libxfixes3", "libxfixes3"),
    ("libXrandr.so.2", "libxrandr2", "libxrandr2"),
    ("libgbm.so.1", "libgbm1", "libgbm1"),
    ("libcairo.so.2", "libcairo2", "libcairo2"),
    ("libpango-1.0.so.0", "libpango-1.0-0", "libpango-1.0-0"),
    ("libasound.so.2", "libasound2", "libasound2t64"),
    ("libexpat.so.1", "libexpat1", "libexpat1"),
    ("libudev.so.1", "libudev1", "libudev1"),
];

/// The sonames of `CHROME_LIBS` missing from `ldconfig -p`'s list (`known`).
pub fn missing_sonames(known: &str) -> Vec<&'static str> {
    CHROME_LIBS
        .iter()
        .map(|(so, ..)| *so)
        .filter(|so| {
            !known
                .lines()
                .any(|l| l.trim_start().starts_with(&format!("{so} ")))
        })
        .collect()
}

/// The packages that bring the libraries of `CHROME_LIBS` missing from `ldconfig`'s list
/// (`known`: its `-p` output), named for this system (`os_release`'s text): `None` when some are
/// missing and this is not a Debian or Ubuntu whose names are known.
pub fn chrome_packages(known: &str, os_release: &str) -> Option<Vec<String>> {
    let gone = missing_sonames(known);
    let missing: Vec<&(&str, &str, &str)> = CHROME_LIBS
        .iter()
        .filter(|(so, ..)| gone.contains(so))
        .collect();
    if missing.is_empty() {
        return Some(Vec::new());
    }
    let field = |k: &str| {
        os_release.lines().find_map(|l| {
            l.strip_prefix(&format!("{k}="))
                .map(|v| v.trim_matches('"').to_owned())
        })
    };
    let v = field("VERSION_ID").and_then(|v| {
        let (a, b) = v.split_once('.').unwrap_or((&v, "0"));
        Some((a.parse::<u32>().ok()?, b.parse::<u32>().unwrap_or(0)))
    })?;
    let t64 = match field("ID").as_deref() {
        Some("ubuntu") => v >= (24, 4),
        Some("debian") => v >= (13, 0),
        _ => return None,
    };
    let mut out: Vec<String> = Vec::new();
    for (_, old, new) in missing {
        let p = if t64 { new } else { old };
        if !out.iter().any(|o| o == p) {
            out.push((*p).to_owned());
        }
    }
    Some(out)
}

/// The clio-memory installed in `bin`, by what `--version` says.
pub fn memory_installed(bin: &Path) -> Option<String> {
    let out = clio_core::child::command(bin.join("clio-memory"))
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.split_whitespace().nth(1)?;
    version(v).map(|_| v.to_owned())
}

/// Puts clio-memory `m` in `bin`, unless the one there is it or newer (the person may have
/// updated it on their own): its `SHA256SUMS` must have the pinned SHA-256, the binary must be
/// what it lists, and it is renamed into place. Returns the version replaced, as `install_node`.
pub fn install_memory(bin: &Path, m: &MemoryPin, on: &mut dyn FnMut(u64)) -> FRes<Option<String>> {
    let have = memory_installed(bin);
    if have.as_deref().and_then(version) >= version(&m.version) {
        return Ok(None);
    }
    std::fs::create_dir_all(bin).map_err(|e| crate::cli::io_err(bin, &e))?;
    let sums_src = format!("{}/SHA256SUMS", m.base.trim_end_matches('/'));
    let sums_file = bin.join(".clio-memory.SHA256SUMS");
    get_verified(&sums_src, &sums_file, &m.sums_sha256, &mut |_| {})?;
    let sums = std::fs::read_to_string(&sums_file).unwrap_or_default();
    let _ = std::fs::remove_file(&sums_file);
    let want = sum_in(&sums, &m.asset).ok_or_else(|| Fail::Sum(m.asset.clone()))?;
    let stage = bin.join(".clio-memory.new");
    let src = format!("{}/{}", m.base.trim_end_matches('/'), m.asset);
    get_verified(&src, &stage, &want, on)?;
    crate::cli::set_mode(&stage, 0o755)?;
    std::fs::rename(&stage, bin.join("clio-memory"))
        .map_err(|e| crate::cli::io_err(&bin.join("clio-memory"), &e))?;
    Ok(Some(have.unwrap_or_default()))
}

/// The model's runtime and files under `home`, each kept when its SHA-256 is already right (the
/// runtime by the mark clio-memory's installer leaves, `.sha256`). The runtime comes first, and
/// the files are gathered in a hidden `.<dir>.partial` beside the model's folder, which takes its
/// place only when every file is verified: a failure leaves no model folder that cannot load
/// (the memory then searches by text), and what was verified stays for the next try. `on`: bytes
/// of this call so far, out of [`model_size`]. Returns whether anything was downloaded.
pub fn install_model(home: &Path, m: &ModelPin, on: &mut dyn FnMut(u64)) -> FRes<bool> {
    let mut done = 0u64;
    let mut changed = false;
    let root = home.join(&m.runtime_dir);
    for r in &m.runtime {
        let into = root.join(&r.into);
        if std::fs::read_to_string(into.join(".sha256"))
            .ok()
            .as_deref()
            == Some(r.sha256.as_str())
        {
            continue;
        }
        std::fs::create_dir_all(&root).map_err(|e| crate::cli::io_err(&root, &e))?;
        let file = root.join(format!(".{}.download", r.into));
        let staging = root.join(format!(".{}.new", r.into));
        let _ = std::fs::remove_dir_all(&staging);
        let mut got = 0;
        let res = get_verified(&r.url, &file, &r.sha256, &mut |n| {
            got = n;
            on(n);
        })
        .and_then(|()| {
            std::fs::create_dir_all(&staging).map_err(|e| crate::cli::io_err(&staging, &e))?;
            unpack(&file, &staging)?;
            std::fs::write(staging.join(".sha256"), &r.sha256)
                .map_err(|e| Fail::Other(crate::cli::io_err(&staging, &e)))
        });
        let _ = std::fs::remove_file(&file);
        if let Err(e) = res {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
        swap_dir(&staging, &into)?;
        done += got;
        changed = true;
    }
    let dir = home.join(&m.dir);
    let right =
        |d: &Path, f: &ModelFile| sha256_file(&d.join(&f.name)).as_deref() == Some(&f.sha256);
    if m.files.iter().all(|f| right(&dir, f)) {
        return Ok(changed);
    }
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let partial = dir.with_file_name(format!(".{name}.partial"));
    std::fs::create_dir_all(&partial).map_err(|e| crate::cli::io_err(&partial, &e))?;
    for f in &m.files {
        if !right(&partial, f) {
            let target = partial.join(&f.name);
            // One already right in the model's folder is copied, not downloaded again.
            if right(&dir, f) {
                std::fs::copy(dir.join(&f.name), &target)
                    .map_err(|e| crate::cli::io_err(&target, &e))?;
            } else {
                let tmp = partial.join(format!(".{}.download", f.name));
                get_verified(&f.url, &tmp, &f.sha256, &mut |n| on(done + n))?;
                std::fs::rename(&tmp, &target).map_err(|e| crate::cli::io_err(&target, &e))?;
            }
        }
        done += f.size;
        on(done);
    }
    swap_dir(&partial, &dir)?;
    Ok(true)
}

/// Whether every file of `m` is in its folder under `home` (not checked against its SHA-256).
pub fn model_present(home: &Path, m: &ModelPin) -> bool {
    let dir = home.join(&m.dir);
    m.files.iter().all(|f| dir.join(&f.name).exists())
}

/// What the model's files weigh (the runtime is not counted: its size is not pinned).
pub fn model_size(m: &ModelPin) -> u64 {
    m.files.iter().map(|f| f.size).sum()
}
