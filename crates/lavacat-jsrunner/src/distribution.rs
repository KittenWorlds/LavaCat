//! Installed runner packages. A trusted installation directory and release
//! verification remain the trust root. Hashes detect partial updates.
use crate::{ABI_VERSION, RunnerError, error, protocol::REQUIRED};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(feature = "controller")]
use std::path::PathBuf;
use std::{fs, io::Read, path::Path};

/// Scheduling preference declared by a distribution (issue #4 FR-17/18).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Prefer low latency for active documents.
    #[default]
    Interactive,
    /// Coalesce non-interactive work and wake less often.
    Economy,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    engine: String,
    version: String,
    abi: u32,
    capabilities: Vec<String>,
    mode: Mode,
    sha256: String,
}

fn digest(path: &Path) -> Result<String, RunnerError> {
    let mut file = fs::File::open(path).map_err(error)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 32768];
    loop {
        let n = file.read(&mut buf).map_err(error)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    use std::fmt::Write;
    let mut value = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(value, "{byte:02x}").map_err(error)?;
    }
    Ok(value)
}

/// Build the installed JSON sidecar from the final executable, after linking,
/// stripping or signing. The release package ships this adjacent to the binary.
#[cfg(feature = "service")]
pub fn manifest(engine: &str, mode: Mode) -> Result<String, RunnerError> {
    let m = Manifest {
        engine: engine.into(),
        mode,
        abi: ABI_VERSION,
        version: env!("CARGO_PKG_VERSION").into(),
        capabilities: REQUIRED.iter().map(|s| (*s).into()).collect(),
        sha256: digest(&std::env::current_exe().map_err(error)?)?,
    };
    serde_json::to_string_pretty(&m).map_err(error)
}

#[cfg(feature = "controller")]
pub(crate) fn compatible(engine: &str, version: &str, capabilities: &[String]) -> bool {
    !engine.is_empty()
        && engine.len() <= 64
        && engine
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        && version.len() <= 64
        && semver::Version::parse(version).is_ok()
        && REQUIRED
            .iter()
            .all(|required| capabilities.iter().any(|c| c == required))
}

/// One validated package in the local catalog. Metadata cannot specify paths.
#[cfg(feature = "controller")]
#[derive(Debug, Clone)]
pub struct Distribution {
    executable: PathBuf,
    engine: String,
    version: String,
    mode: Mode,
}

#[cfg(feature = "controller")]
impl Distribution {
    /// Fixed engine identifier, checked again against the process hello.
    pub fn engine(&self) -> &str {
        &self.engine
    }
    /// Installed package version (SemVer 2.0).
    pub fn version(&self) -> &str {
        &self.version
    }
    /// Preferred scheduling profile.
    pub fn mode(&self) -> Mode {
        self.mode
    }
    /// Path derived from the sidecar's name inside the trusted directory.
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// A local development build before release packaging.
    #[cfg(debug_assertions)]
    pub fn development(path: PathBuf, engine: &str, mode: Mode) -> Self {
        Self {
            executable: path,
            engine: engine.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            mode,
        }
    }

    /// Start the selected package for an embedder with trusted content.
    pub fn start(
        &self,
        timeout: std::time::Duration,
    ) -> Result<crate::RunnerController, RunnerError> {
        self.start_with_isolation(timeout, crate::Isolation::Trusted)
    }

    /// Verify both the selected package identity and the browser's runtime
    /// isolation policy (#26). Static package metadata cannot relax either.
    pub fn start_with_isolation(
        &self,
        timeout: std::time::Duration,
        isolation: impl Into<crate::LaunchPolicy>,
    ) -> Result<crate::RunnerController, RunnerError> {
        let child =
            crate::RunnerController::spawn_with_isolation(&self.executable, timeout, isolation)?;
        if child.engine() != self.engine || child.version() != self.version {
            return Err(error("selected distribution changed"));
        }
        Ok(child)
    }
}

#[cfg(feature = "controller")]
fn read(path: &Path) -> Result<Manifest, RunnerError> {
    let meta = path.symlink_metadata().map_err(error)?;
    if !meta.is_file() || meta.len() > 16384 {
        return Err(error("invalid runner manifest size or type"));
    }
    let m: Manifest = serde_json::from_slice(&fs::read(path).map_err(error)?).map_err(error)?;
    if m.abi != ABI_VERSION
        || !compatible(&m.engine, &m.version, &m.capabilities)
        || m.sha256.len() != 64
        || !m.sha256.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(error("incompatible runner manifest"));
    }
    Ok(m)
}

#[cfg(feature = "controller")]
pub(crate) fn verify_installed(path: &Path) -> Result<Option<Distribution>, RunnerError> {
    let mut name = path.as_os_str().to_owned();
    name.push(".runner.json");
    let sidecar = Path::new(&name);
    // Raw paths outside the managed directory support embedders and tests.
    if path.parent().and_then(Path::file_name) != Some(std::ffi::OsStr::new("runners"))
        && !sidecar.exists()
    {
        return Ok(None);
    }
    let m = read(sidecar)?;
    if !path.symlink_metadata().map_err(error)?.is_file() || digest(path)? != m.sha256 {
        return Err(error("runner binary does not match its manifest"));
    }
    Ok(Some(Distribution {
        executable: path.into(),
        engine: m.engine,
        version: m.version,
        mode: m.mode,
    }))
}

/// Select the newest compatible release per engine in `root/runners`. Ignore
/// malformed, incomplete and incompatible installs. No PATH or current-directory lookup.
#[cfg(feature = "controller")]
pub fn discover(root: &Path, mode: Mode) -> Result<Vec<Distribution>, RunnerError> {
    let dir = root.join("runners");
    if !dir.symlink_metadata().map_err(error)?.is_dir() {
        return Err(error("invalid runner directory"));
    }
    let dir = dir.canonicalize().map_err(error)?;
    let mut found = std::collections::BTreeMap::<String, (semver::Version, Distribution)>::new();
    for entry in fs::read_dir(&dir).map_err(error)?.take(512).flatten() {
        let name = entry.file_name();
        let Some(binary) = name.to_str().and_then(|s| s.strip_suffix(".runner.json")) else {
            continue;
        };
        if !binary.starts_with("lavacat-jsrunner-")
            || !binary.ends_with(std::env::consts::EXE_SUFFIX)
            || !binary
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        {
            continue;
        }
        let path = dir.join(binary);
        let Ok(Some(package)) = verify_installed(&path) else {
            continue;
        };
        let version = semver::Version::parse(package.version()).map_err(error)?;
        if found.get(package.engine()).is_some_and(|(other, p)| {
            other
                .cmp_precedence(&version)
                .then_with(|| p.executable.cmp(&package.executable))
                .is_ge()
        }) {
            continue;
        }
        found.insert(package.engine.clone(), (version, package));
    }
    let mut catalog: Vec<_> = found.into_values().map(|(_, package)| package).collect();
    catalog.sort_by_key(|package| package.mode != mode);
    if catalog.is_empty() {
        return Err(error("no valid installed page distribution"));
    }
    Ok(catalog)
}

#[cfg(all(test, feature = "controller"))]
mod tests {
    use super::*;
    #[test]
    fn selection_orders_semver_and_obeys_profile_when_engine_names_change() {
        let root = std::env::temp_dir().join(format!(
            "lavacat-versions-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("runners");
        fs::create_dir_all(&dir).unwrap();
        for (engine, version, mode) in [
            ("a", "1.9.0", Mode::Interactive),
            ("a", "1.10.0", Mode::Interactive),
            ("b", "1.2.0", Mode::Economy),
            ("b", "1.2.0-rc", Mode::Economy),
            ("bad", "2", Mode::Interactive),
            ("bad/input", "3.0.0", Mode::Interactive),
        ] {
            let name = format!(
                "lavacat-jsrunner-{}{}",
                version,
                std::env::consts::EXE_SUFFIX
            );
            let path = dir.join(&name);
            fs::write(&path, name.as_bytes()).unwrap();
            let m = Manifest {
                engine: engine.into(),
                version: version.into(),
                mode,
                abi: ABI_VERSION,
                capabilities: REQUIRED.iter().map(|s| (*s).into()).collect(),
                sha256: digest(&path).unwrap(),
            };
            fs::write(
                dir.join(format!("{name}.runner.json")),
                serde_json::to_vec(&m).unwrap(),
            )
            .unwrap();
        }
        let packages = discover(&root, Mode::Interactive).unwrap();
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].version(), "1.10.0");
        assert_eq!(packages[1].version(), "1.2.0");
        assert_eq!(discover(&root, Mode::Economy).unwrap()[0].engine(), "b");
        fs::remove_dir_all(&root).unwrap();
    }
}
