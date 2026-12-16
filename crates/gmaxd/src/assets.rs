//! One installation per process. The installer authenticates the manifest
//! against release metadata. Check its contract here and hash assets on use,
//! so a status query doesn't need the embedding library or load a model.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::{env, fs, io::Read};

const MANIFEST: &str = "gmax-assets.json";
const BINARY: &str = "bin/gmaxd";
const HELPER: &str = "dist/vendor/maintenance";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    version: String,
    platform: String,
    target: String,
    source_sha256: String,
    executable: String,
    files: Vec<File>,
    onnx: Onnx,
    maintenance: Maintenance,
    assets: Directories,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    path: String,
    size: u64,
    sha256: String,
    executable: bool,
    // Bound to this process's parsed manifest. Never persist runtime state
    // in the payload or the user's home.
    #[cfg(unix)]
    #[serde(skip)]
    verified: std::sync::Mutex<Option<Identity>>,
}

#[cfg(unix)]
#[derive(PartialEq)]
struct Identity(u64, u64, u64, i64, i64, i64, i64);

#[cfg(unix)]
fn identity(m: &fs::Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;
    Identity(m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Onnx {
    Bundled { path: String, version: String },
    System { soname: String, #[serde(rename = "minimumVersion")] minimum_version: String },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Maintenance {
    Qualified { directory: String },
    Unavailable { reason: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Directories {
    grammars: String,
    marketplace: String,
    plugins: String,
    notices: String,
    mlx: Option<String>,
}

pub(crate) struct Payload {
    pub inventory_sha256: String,
    pub root: PathBuf,
    manifest: Manifest,
}

static PAYLOAD: OnceLock<Payload> = OnceLock::new();
static DEVELOPMENT_ROOT: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn root() -> &'static Path {
    if let Some(payload) = current() {
        return &payload.root;
    }
    DEVELOPMENT_ROOT.get_or_init(|| development_root(&env::current_exe().expect("current executable")))
}

fn development_root(exe: &Path) -> PathBuf {
    let dir = exe.parent().expect("executable directory");
    dir.ancestors().find(|p| checkout(p)).unwrap_or(dir).to_owned()
}

pub(crate) fn current() -> Option<&'static Payload> {
    PAYLOAD.get()
}

// Guidance only. The channel must never select or authenticate a payload.
// npm installs into <wrapper>/native. Preserve guidance for earlier
// layouts whose package metadata lived beside the payload inventory.
#[derive(Clone, Copy)]
pub(crate) enum Installation {
    Direct,
    Npm,
    Standalone,
}

fn managed_prefix(root: &Path) -> Option<&Path> {
    let releases = root.parent()?;
    if !releases.ends_with("lib/gmax/releases") { return None; }
    releases.ancestors().nth(3)
}

fn installation(root: &Path) -> Installation {
    if managed_prefix(root).is_some() {
        Installation::Direct
    } else if root.join("package.json").is_file()
        || (root.ends_with("native") && root.parent().is_some_and(|p| p.join("package.json").is_file()))
    {
        Installation::Npm
    } else {
        Installation::Standalone
    }
}

impl Installation {
    pub fn guidance(self) -> &'static str {
        match self {
            Self::Direct => "Direct installation. Use the original installer with the same prefix to update or roll back.",
            Self::Npm => "npm installation. Update grepmax in the original project or global prefix.",
            Self::Standalone => "Standalone payload. Keep bin/gmaxd, gmax-assets.json and the matching runtime files together.",
        }
    }

    pub fn repair(self) -> &'static str {
        match self {
            Self::Direct => "Restore a complete verified release with the original installer and prefix, or roll back to the previous version.",
            Self::Npm => "Reinstall the same grepmax version through npm in the original project or global prefix.",
            Self::Standalone => "Restore the complete matching native payload from a verified archive.",
        }
    }

    pub fn path_hint(self) -> &'static str {
        match self {
            Self::Direct => "restore the direct installation's bin directory to PATH",
            Self::Npm => "restore the npm installation's bin directory to PATH",
            Self::Standalone => "restore the native gmax entry to PATH",
        }
    }
}

fn checkout(root: &Path) -> bool {
    root.join("crates/gmaxd/Cargo.toml").is_file() && root.join("crates/gmaxd/src/main.rs").is_file()
}

pub(crate) fn init() -> Result<()> {
    let exe = env::current_exe()?.canonicalize()?;
    let installed = exe.ends_with(BINARY) || exe.ends_with("bin/gmax") || exe.ends_with("bin/grepmax");
    let explicit = env::var_os("GMAX_PACKAGE_ROOT");
    let root = if let Some(dir) = &explicit {
        let dir = Path::new(dir);
        ensure!(dir.is_absolute(), "GMAX_PACKAGE_ROOT must be an absolute payload directory");
        dir.canonicalize().with_context(|| format!("invalid GMAX_PACKAGE_ROOT {}", dir.display()))?
    } else if installed {
        exe.ancestors().nth(2).context("missing native installation root")?.to_owned()
    } else {
        // Unpackaged Cargo binaries have no installation. Never probe cwd or npm prefixes.
        DEVELOPMENT_ROOT.get_or_init(|| development_root(&exe));
        return Ok(());
    };
    ensure!(root.to_str().is_some(), "native asset root must be UTF-8");
    let file = root.join(MANIFEST);
    // The differential harnesses point raw Cargo binaries at a source checkout.
    if !installed && !file.try_exists()? && !file.is_symlink() && checkout(&root) {
        DEVELOPMENT_ROOT.get_or_init(|| root);
        return Ok(());
    }
    let source = if explicit.is_some() { "GMAX_PACKAGE_ROOT" } else { "native installation" };
    let payload = Payload::load(root).with_context(|| {
        let hint = installation(file.parent().expect("manifest directory")).repair();
        format!("invalid {source} at {}. {hint}", file.display())
    })?;
    if exe != payload.root.join(BINARY) {
        payload.check_binary(&exe)?;
    }
    PAYLOAD.set(payload).map_err(|_| anyhow::anyhow!("installation already selected"))
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn platform() -> Result<(&'static str, &'static str)> {
    match (env::consts::OS, env::consts::ARCH, cfg!(target_env = "musl")) {
        ("linux", "x86_64", false) => Ok(("linux-x64-gnu", "x86_64-unknown-linux-gnu")),
        ("linux", "aarch64", false) => Ok(("linux-arm64-gnu", "aarch64-unknown-linux-gnu")),
        ("linux", "x86_64", true) => Ok(("linux-x64-musl", "x86_64-unknown-linux-musl")),
        ("linux", "aarch64", true) => Ok(("linux-arm64-musl", "aarch64-unknown-linux-musl")),
        ("macos", "aarch64", _) => Ok(("darwin-arm64", "aarch64-apple-darwin")),
        _ => bail!("unsupported native asset target"),
    }
}

// Reject links in every component, including dangling ones. An absent file
// is allowed at discovery, but never when the consumer requests it.
fn location(root: &Path, relative: &str) -> Result<PathBuf> {
    ensure!(!root.symlink_metadata()?.is_symlink(), "linked payload root {}", root.display());
    let mut path = root.to_owned();
    for part in relative.split('/') {
        ensure!(!matches!(part, "" | "." | "..") && !part.contains(['\\', ':']) && !part.chars().any(char::is_control),
            "unsafe asset path {relative:?}");
        path.push(part);
        match path.symlink_metadata() {
            Ok(m) => ensure!(!m.is_symlink(), "linked asset {}", path.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

impl File {
    fn check(&self, path: &Path, hash: bool) -> Result<()> {
        let meta = path.metadata()?;
        ensure!(meta.is_file() && meta.len() == self.size, "wrong type or size for {}", path.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!((meta.permissions().mode() & 0o111 != 0) == self.executable, "wrong mode for {}", path.display());
        }
        if hash {
            #[cfg(unix)]
            let mut cached = self.verified.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(unix)]
            if cached.as_ref() == Some(&identity(&meta)) {
                return Ok(());
            }
            let mut input = fs::File::open(path)?;
            let mut sha = Sha256::new();
            let mut buf = [0u8; 65536];
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 { break; }
                sha.update(&buf[..n]);
            }
            let actual: String = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
            ensure!(self.sha256 == actual, "SHA-256 mismatch for {}", path.display());
            #[cfg(unix)]
            {
                ensure!(identity(&meta) == identity(&input.metadata()?) && identity(&meta) == identity(&path.metadata()?),
                    "asset changed during verification: {}", path.display());
                *cached = Some(identity(&meta));
            }
        }
        Ok(())
    }
}

impl Payload {
    pub fn installation(&self) -> Installation {
        installation(&self.root)
    }

    pub fn direct_entry(&self) -> Option<PathBuf> {
        let entry = managed_prefix(&self.root)?.join("bin/gmax");
        (entry.canonicalize().ok()? == self.root.join(BINARY)).then_some(entry)
    }

    fn load(root: PathBuf) -> Result<Self> {
        let file = location(&root, MANIFEST)?;
        let meta = file.metadata()?;
        ensure!(meta.is_file() && meta.len() <= 1024 * 1024, "expected a regular manifest up to 1 MiB");
        let bytes = fs::read(file)?;
        let inventory_sha256 = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        let m: Manifest = serde_json::from_slice(&bytes)?;
        let (key, target) = platform()?;
        let glibc = key.ends_with("-gnu") && m.target.strip_prefix(target).and_then(|s| s.strip_prefix('.'))
            .is_some_and(|s| s.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())));
        ensure!(m.schema_version == 1 && m.version == env!("CARGO_PKG_VERSION")
            && m.platform == key && (m.target == target || glibc) && m.executable == BINARY && digest(&m.source_sha256),
            "expected schema 1, {key}, {} and {BINARY}", env!("CARGO_PKG_VERSION"));
        let mut previous = "";
        for f in &m.files {
            ensure!(previous < f.path.as_str() && !matches!(f.path.as_str(), MANIFEST | "package.json")
                && f.size <= 9_007_199_254_740_991 && digest(&f.sha256), "invalid or duplicate record {}", f.path);
            location(&root, &f.path)?;
            previous = &f.path;
        }
        let p = Self { root, manifest: m, inventory_sha256 };
        let dirs = &p.manifest.assets;
        let darwin = key == "darwin-arm64";
        ensure!(dirs.grammars == "grammars" && dirs.plugins == "plugins" && dirs.marketplace == ".claude-plugin"
            && dirs.notices == "notices" && dirs.mlx.as_deref() == darwin.then_some("mlx-embed-server"), "invalid asset directories");
        for name in ["LICENSE", "notices/NOTICE", "grammars/tree-sitter-swift.wasm", ".claude-plugin/marketplace.json",
            "plugins/grepmax/hooks.json", "plugins/grepmax/.claude-plugin/plugin.json", "plugins/grepmax/skills/grepmax/SKILL.md"] {
            p.record(name)?;
        }
        if darwin {
            for name in ["server.py", "pyproject.toml", "uv.lock", "gemma-contract.json", "gemma/pyproject.toml",
                "gemma/uv.lock", "gemma_backend.py", "prepare_gemma.py"] {
                p.record(&format!("mlx-embed-server/{name}"))?;
            }
        }
        let binary = p.record(BINARY)?;
        ensure!(binary.executable, "expected executable {BINARY}");
        binary.check(&p.root.join(BINARY), false)?;
        match &p.manifest.onnx {
            Onnx::System { soname, minimum_version } => {
                ensure!(key.ends_with("-musl") && soname == "libonnxruntime.so.1" && minimum_version == "1.30", "invalid system ONNX policy");
            }
            Onnx::Bundled { path, version } => {
                let expected = if darwin { "lib/libonnxruntime.1.dylib" } else { "lib/libonnxruntime.so.1" };
                ensure!(!key.ends_with("-musl") && path == expected && !version.is_empty(), "invalid bundled ONNX policy");
                p.record(path)?;
                for name in ["pins.json", "LICENSE", "ThirdPartyNotices.txt"] {
                    p.record(&format!("notices/onnxruntime/{name}"))?;
                }
            }
        }
        match &p.manifest.maintenance {
            Maintenance::Qualified { directory } => {
                ensure!(directory == HELPER && matches!(key, "linux-x64-gnu" | "darwin-arm64"), "invalid helper directory or platform");
                for name in ["manifest.json", "acceptance.json", "THIRD-PARTY-NOTICES.txt"] {
                    p.record(&format!("{directory}/{name}"))?;
                }
                let suffix = if darwin { key } else { "linux-x64" };
                ensure!(p.record(&format!("{directory}/gmax-bounded-maintenance-{suffix}"))?.executable, "invalid helper executable");
            }
            Maintenance::Unavailable { reason } => ensure!(!reason.is_empty(), "missing helper policy"),
        }
        Ok(p)
    }

    fn record(&self, name: &str) -> Result<&File> {
        self.manifest.files.iter().find(|f| f.path == name).with_context(|| format!("missing asset record {name}"))
    }

    pub fn check_binary(&self, path: &Path) -> Result<()> {
        let path = path.canonicalize()?;
        self.record(BINARY)?.check(&path, true)
            .with_context(|| format!("{} is incompatible with {}", path.display(), self.root.display()))
    }

    pub fn grammar(&self, file: &str) -> Result<Vec<u8>> {
        let name = format!("{}/{file}", self.manifest.assets.grammars);
        Ok(fs::read(self.verified(&name)?)?)
    }

    pub fn verified(&self, name: &str) -> Result<PathBuf> {
        let remedy = || format!("Invalid native asset {name}. {}", self.installation().repair());
        let path = location(&self.root, name).with_context(remedy)?;
        self.record(name).and_then(|file| file.check(&path, true)).with_context(remedy)?;
        Ok(path)
    }

    fn directory(&self, name: &str) -> Result<PathBuf> {
        let prefix = format!("{name}/");
        for f in self.manifest.files.iter().filter(|f| f.path.starts_with(&prefix)) {
            self.verified(&f.path)?;
        }
        Ok(self.root.join(name))
    }

    pub fn plugins(&self) -> Result<()> {
        self.directory(&self.manifest.assets.marketplace)?;
        self.directory(&self.manifest.assets.plugins)?;
        Ok(())
    }

    pub fn mlx(&self) -> Result<Option<PathBuf>> {
        self.manifest.assets.mlx.as_deref().map(|dir| self.directory(dir)).transpose()
    }

    pub fn maintenance(&self) -> Result<Option<PathBuf>> {
        match &self.manifest.maintenance {
            Maintenance::Qualified { directory } => self.directory(directory).map(Some),
            Maintenance::Unavailable { .. } => Ok(None),
        }
    }

    pub fn bundled_ort(&self) -> Option<PathBuf> {
        match &self.manifest.onnx {
            Onnx::Bundled { path, .. } => Some(self.root.join(path)),
            Onnx::System { .. } => None,
        }
    }
}

pub(crate) fn check_ort(path: &Path) -> Result<()> {
    if let Some(p) = current() && let Onnx::Bundled { path: name, .. } = &p.manifest.onnx && path == p.root.join(name) {
        p.verified(name).context("bundled ONNX Runtime unavailable")?;
    } else if !path.is_file() {
        let remedy = if cfg!(target_env = "musl") { "install it with apk add onnxruntime" } else { "supply --ort-lib with the path to a compatible library" };
        bail!("ONNX Runtime is missing at {}. {remedy}", path.display());
    }
    Ok(())
}
