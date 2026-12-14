//! `rust-view`: one JSON report per crate of the given cargo projects, kept in a store the
//! dashboard reads.

mod ssh;

use rust_view_core::report::{self, DepKind, DepSource, Dependency};
use rust_view_core::{CrateInput, Report, Source, analyze};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use ssh::{PackageRequest, Remote, RemoteFile, SshError};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fmt, fs, io, thread};

const USAGE: &str = "\
usage: rust-view [-i TARGET]... [-o DIR] [--open] [TARGET]...

Reports on cargo projects, one report per crate, and keeps them in ~/.rust-view for the dashboard.
TARGET is a cargo project directory, its Cargo.toml, or an SSH target
([user@]host:path or ssh://[user@]host[:port]/path).

  -i, --input TARGET  report on TARGET; repeatable, same as a bare TARGET
  -o, --out DIR       write DIR/<crate>.json instead; `-` prints one report per line
      --open          open the dashboard in the browser, after any reports are written
  -h, --help          print this help

$RUST_VIEW_HOME replaces ~/.rust-view, $BROWSER the system's opener, and $SSH the ssh binary.
";

/// The dashboard as one self-contained page, or a stub if it was not built (see `build.rs`).
const PAGE: &str = include_str!(concat!(env!("OUT_DIR"), "/index.html"));

/// What wraps the store's index in `index.js`. A `file://` page can run a script beside it but
/// cannot fetch or list files, so the store is scripts that hand their JSON to the page.
const INDEX: [&str; 2] = ["rustView.index(", ")"];

#[derive(Debug)]
enum TargetInput {
    Local(PathBuf),
    Remote(Remote),
}

impl TargetInput {
    fn parse(arg: OsString) -> Result<Self, Error> {
        match Remote::parse(&arg) {
            Ok(Some(remote)) => Ok(Self::Remote(remote)),
            Ok(None) => Ok(Self::Local(PathBuf::from(arg))),
            Err(message) => Err(Error::Usage(message)),
        }
    }
}

#[derive(Debug)]
enum Error {
    Usage(String),
    /// `cargo metadata` could not run or failed.
    Cargo {
        manifest: String,
        message: String,
    },
    /// Talking to a remote host over SSH failed.
    Ssh {
        target: String,
        message: String,
    },
    /// `cargo metadata` printed something unexpected.
    Metadata(serde_json::Error),
    /// The manifest is not a package of its own workspace.
    NoPackage(String),
    /// The file is outside the workspace, so it has no workspace-relative path.
    Outside(String),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Encode(serde_json::Error),
    /// There is no home directory to keep the store in.
    NoHome,
    /// The dashboard was written to `page` but the browser did not open it.
    Open {
        page: PathBuf,
        message: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Usage(message) => write!(f, "{message}"),
            Error::Cargo { manifest, message } => {
                write!(f, "{manifest}: cargo metadata: {message}")
            }
            Error::Ssh { target, message } => write!(f, "{target}: ssh: {message}"),
            Error::Metadata(e) => write!(f, "cargo metadata: unexpected output: {e}"),
            Error::NoPackage(manifest) => write!(f, "{manifest}: no package found"),
            Error::Outside(path) => write!(f, "{path}: outside the workspace"),
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Encode(e) => write!(f, "encoding report: {e}"),
            Error::NoHome => write!(f, "no home directory; set RUST_VIEW_HOME"),
            Error::Open { page, message } => {
                write!(f, "{}: could not open: {message}", page.display())
            }
        }
    }
}

impl From<SshError> for Error {
    fn from(err: SshError) -> Self {
        match err {
            SshError::Transport { target, message } => Error::Ssh { target, message },
            SshError::Cargo { manifest, message } => Error::Cargo { manifest, message },
        }
    }
}

/// The parts of `cargo metadata` used here.
#[derive(Deserialize)]
struct Metadata {
    /// Workspace members and, when resolved, every package they depend on.
    packages: Vec<Package>,
    workspace_members: Vec<String>,
    /// `None` under `--no-deps`.
    resolve: Option<Resolve>,
    workspace_root: PathBuf,
    target_directory: PathBuf,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    source: Option<String>,
    manifest_path: PathBuf,
    dependencies: Vec<Dep>,
    targets: Vec<Target>,
    description: Option<String>,
    license: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    categories: Vec<String>,
    repository: Option<String>,
    homepage: Option<String>,
    documentation: Option<String>,
    /// Declared features, by name.
    #[serde(default)]
    features: BTreeMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct Dep {
    name: String,
    req: String,
    kind: Option<DepKind>,
    source: Option<String>,
}

#[derive(Deserialize)]
struct Target {
    src_path: PathBuf,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<NodeDep>,
    /// The features enabled on the package.
    #[serde(default)]
    features: Vec<String>,
}

#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    dep_kinds: Vec<NodeDepKind>,
}

#[derive(Deserialize)]
struct NodeDepKind {
    kind: Option<DepKind>,
}

/// What is under way, which a terminal's stderr shows beside a spinner. Empty when nothing is.
static STATUS: Mutex<String> = Mutex::new(String::new());

/// The status with the spinner's line wiped, so what is printed while it is held starts a line.
fn wiped() -> MutexGuard<'static, String> {
    let status = STATUS.lock().unwrap_or_else(PoisonError::into_inner);
    if !status.is_empty() && io::stderr().is_terminal() {
        let _ = write!(io::stderr(), "\r{:1$}\r", "", status.chars().count() + 2);
    }
    status
}

/// Says what is under way, or with `""` that nothing is.
fn status(text: &str) {
    *wiped() = text.into();
}

/// Prints a line to stderr, clear of the spinner.
fn note(line: &str) {
    let _held = wiped();
    let _ = writeln!(io::stderr(), "{line}");
}

/// Draws the spinner for as long as there is a status, if stderr is a terminal.
fn spin() {
    if !io::stderr().is_terminal() {
        return;
    }
    thread::spawn(|| {
        for frame in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars().cycle() {
            {
                let status = STATUS.lock().unwrap_or_else(PoisonError::into_inner);
                if !status.is_empty() {
                    let _ = write!(io::stderr(), "\r{frame} {status}");
                }
            }
            thread::sleep(Duration::from_millis(80));
        }
    });
}

/// One project in the store's index, which runs oldest first.
#[derive(Serialize, Deserialize)]
struct Entry {
    /// Names the project's script, `reports/<id>.js`.
    id: String,
    name: String,
    /// The project directory.
    path: String,
    /// When the reports were written, in milliseconds since the epoch.
    time: u64,
    /// The reports' schema version.
    version: u32,
    crates: Vec<String>,
}

fn main() -> ExitCode {
    let (mut targets, mut out, mut open) = (Vec::new(), None, false);
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let usage = match arg.to_str() {
            Some("-h" | "--help") => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Some("-i" | "--input") => match args.next() {
                Some(target) => match TargetInput::parse(target) {
                    Ok(target) => {
                        targets.push(target);
                        continue;
                    }
                    Err(e) => e,
                },
                None => Error::Usage("-i needs a target".into()),
            },
            Some("-o" | "--out") => match args.next() {
                Some(dir) => {
                    out = Some(PathBuf::from(dir));
                    continue;
                }
                None => Error::Usage("-o needs a directory".into()),
            },
            Some("--open") => {
                open = true;
                continue;
            }
            Some("-") => Error::Usage("`-` is not a path; use `-o -` for stdout".into()),
            Some(flag) if flag.starts_with('-') => Error::Usage(format!("unknown option `{flag}`")),
            _ => match TargetInput::parse(arg) {
                Ok(target) => {
                    targets.push(target);
                    continue;
                }
                Err(e) => e,
            },
        };
        eprintln!("error: {usage}\n\n{USAGE}");
        return ExitCode::from(2);
    }
    if targets.is_empty() && !open {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    }
    spin();
    let exports = targets.iter().map(|target| export(target, out.as_deref()));
    // Lazy, so the page opens once every report it is to show is in the store.
    let opened = open.then_some(()).into_iter().map(|()| {
        status("");
        launch()
    });
    let mut code = ExitCode::SUCCESS;
    for e in exports.chain(opened).filter_map(Result::err) {
        note(&format!("error: {e}"));
        code = ExitCode::FAILURE;
    }
    status("");
    code
}

/// Reports on the package at `target`, or on every member if `target` is a workspace root. They go
/// to the store, or to `out`: a directory, or `-` for stdout.
fn export(target: &TargetInput, out: Option<&Path>) -> Result<(), Error> {
    match target {
        TargetInput::Local(path) => export_local(path, out),
        TargetInput::Remote(remote) => export_remote(remote, out),
    }
}

fn export_local(path: &Path, out: Option<&Path>) -> Result<(), Error> {
    let manifest = match path.is_dir() {
        true => path.join("Cargo.toml"),
        false => path.to_path_buf(),
    };
    status("reading cargo metadata");
    let meta = metadata(&manifest)?;
    let same = |a: &Path, b: &Path| matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b);
    let workspace = same(&manifest, &meta.workspace_root.join("Cargo.toml"));
    let packages: Vec<_> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .filter(|p| workspace || same(&manifest, &p.manifest_path))
        .collect();
    if packages.is_empty() {
        return Err(Error::NoPackage(manifest.display().to_string()));
    }
    let mut reports = Vec::new();
    for (i, package) in packages.iter().enumerate() {
        status(&format!(
            "analyzing {} ({}/{})",
            package.name,
            i + 1,
            packages.len()
        ));
        let analysis = analyze(&[input(package, &meta)]);
        for e in &analysis.errors {
            note(&format!("warning: {}: {e}", package.name));
        }
        reports.push(analysis.report);
    }
    let manifest = manifest
        .canonicalize()
        .unwrap_or_else(|_| manifest.to_path_buf());
    let dir = manifest.parent().unwrap_or(Path::new("."));
    let display_path = dir.display().to_string();
    let name = dir
        .file_name()
        .map_or("project".into(), |name| name.to_string_lossy().into_owned());
    finish(&name, &display_path, &reports, out)
}

fn export_remote(remote: &Remote, out: Option<&Path>) -> Result<(), Error> {
    status(&format!("reading cargo metadata ({})", remote.dest));
    let (manifest, meta) = remote_metadata(remote)?;
    let ws_root = meta.workspace_root.to_string_lossy();
    let ws_manifest = ssh::posix_join(&ws_root, "Cargo.toml");
    let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
    let workspace = same(&manifest, &ws_manifest);
    let packages: Vec<_> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .filter(|p| workspace || same(&manifest, &p.manifest_path.to_string_lossy()))
        .collect();
    if packages.is_empty() {
        return Err(Error::NoPackage(remote.uri(&manifest)));
    }
    let pkg_paths: Vec<(String, Vec<String>)> = packages
        .iter()
        .map(|p| {
            let manifest_str = p.manifest_path.to_string_lossy();
            let dir = ssh::posix_parent(&manifest_str).to_string();
            let targets = p
                .targets
                .iter()
                .map(|t| t.src_path.to_string_lossy().into_owned())
                .collect();
            (dir, targets)
        })
        .collect();
    let requests: Vec<PackageRequest<'_>> = pkg_paths
        .iter()
        .map(|(dir, targets)| PackageRequest {
            dir,
            targets: targets.iter().map(String::as_str).collect(),
        })
        .collect();
    status(&format!("fetching sources ({})", remote.dest));
    let target_dir = meta.target_directory.to_string_lossy();
    let fetched = remote.fetch_sources(&target_dir, &requests)?;

    let mut reports = Vec::new();
    for (i, (package, files)) in packages.iter().zip(fetched).enumerate() {
        status(&format!(
            "analyzing {} ({}/{})",
            package.name,
            i + 1,
            packages.len()
        ));
        let analysis = analyze(&[remote_input(package, &meta, files)]);
        for e in &analysis.errors {
            note(&format!("warning: {}: {e}", package.name));
        }
        reports.push(analysis.report);
    }
    let dir = ssh::posix_parent(&manifest);
    let name = ssh::posix_file_name(dir).unwrap_or("project");
    let display_path = remote.uri(dir);
    finish(name, &display_path, &reports, out)
}

fn finish(name: &str, path: &str, reports: &[Report], out: Option<&Path>) -> Result<(), Error> {
    let Some(out) = out else {
        return save(name, path, reports);
    };
    for report in reports {
        if out == Path::new("-") {
            let json = serde_json::to_string(report).map_err(Error::Encode)?;
            let _held = wiped();
            writeln!(io::stdout(), "{json}").map_err(|source| Error::Io {
                path: "<stdout>".into(),
                source,
            })?;
        } else {
            let json = serde_json::to_string_pretty(report).map_err(Error::Encode)?;
            if let Some(c) = report.crates.first() {
                write(&out.join(format!("{}.json", c.name)), &(json + "\n"))?;
            }
        }
    }
    Ok(())
}

/// The store: `$RUST_VIEW_HOME`, else `~/.rust-view`.
fn home() -> Result<PathBuf, Error> {
    match env::var_os("RUST_VIEW_HOME").filter(|home| !home.is_empty()) {
        Some(home) => Ok(home.into()),
        None => env::home_dir()
            .map(|home| home.join(".rust-view"))
            .ok_or(Error::NoHome),
    }
}

/// Writes `path`, creating its directory.
fn write(path: &Path, contents: &str) -> Result<(), Error> {
    path.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(path, contents))
        .map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })
}

/// Keeps the project's reports in the store, in place of its last ones, and lists it in the index.
fn save(name: &str, path: &str, reports: &[Report]) -> Result<(), Error> {
    let home = home()?;
    // The name for reading, and a hash of the path (FNV-1a) to tell same-named projects apart.
    let slug: String = name
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || "-_.".contains(c) => c,
            _ => '_',
        })
        .collect();
    let hash = path.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    let id = format!("{slug}-{hash:08x}");
    let script = |id: &str| home.join("reports").join(format!("{id}.js"));

    let body = serde_json::to_string(reports).map_err(Error::Encode)?;
    let key = serde_json::to_string(&id).map_err(Error::Encode)?;
    write(&script(&id), &format!("rustView.report({key},{body})\n"))?;

    let index = home.join("index.js");
    let listed = |text: String| {
        let entries = text.trim().strip_prefix(INDEX[0])?.strip_suffix(INDEX[1])?;
        serde_json::from_str::<Vec<Entry>>(entries).ok()
    };
    let mut entries = match fs::read_to_string(&index) {
        Ok(text) => listed(text).unwrap_or_else(|| {
            note(&format!(
                "warning: {}: not an index; starting a new one",
                index.display()
            ));
            Vec::new()
        }),
        Err(_) => Vec::new(),
    };
    // Drop this project's last entry, and any whose script has been deleted.
    entries.retain(|e| e.id != id && script(&e.id).exists());
    entries.push(Entry {
        id,
        name: name.to_string(),
        path: path.to_string(),
        time: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64),
        version: report::VERSION,
        crates: reports
            .iter()
            .flat_map(|r| &r.crates)
            .map(|c| c.name.clone())
            .collect(),
    });
    let entries = serde_json::to_string(&entries).map_err(Error::Encode)?;
    write(&index, &format!("{}{entries}{}\n", INDEX[0], INDEX[1]))?;
    write(&home.join("index.html"), PAGE)
}

/// Writes the dashboard into the store and opens it in the browser.
fn launch() -> Result<(), Error> {
    let page = home()?.join("index.html");
    write(&page, PAGE)?;
    let (program, args): (OsString, &[&str]) = match env::var_os("BROWSER") {
        Some(browser) if !browser.is_empty() => (browser, &[]),
        _ if cfg!(target_os = "macos") => ("open".into(), &[]),
        _ if cfg!(windows) => ("cmd".into(), &["/C", "start", ""]),
        _ => ("xdg-open".into(), &[]),
    };
    let failed = |message: String| Error::Open {
        page: page.clone(),
        message,
    };
    let status = Command::new(&program)
        .args(args)
        .arg(&page)
        .status()
        .map_err(|e| failed(format!("{}: {e}", program.display())))?;
    match status.success() {
        true => Ok(()),
        false => Err(failed(format!("{}: {status}", program.display()))),
    }
}

/// Remote `cargo metadata` with dependencies resolved, falling back to `--no-deps`.
fn remote_metadata(remote: &Remote) -> Result<(String, Metadata), Error> {
    let decode = |(manifest, json): (String, Vec<u8>)| {
        let meta = serde_json::from_slice(&json).map_err(Error::Metadata)?;
        Ok((manifest, meta))
    };
    match remote.metadata(&[]) {
        Ok(pair) => decode(pair),
        Err(err @ SshError::Transport { .. }) => Err(err.into()),
        Err(err @ SshError::Cargo { .. }) => {
            let first: Error = err.into();
            let pair = remote.metadata(&["--no-deps"])?;
            note(&format!("warning: dependency graph omitted: {first}"));
            decode(pair)
        }
    }
}

/// `cargo metadata` with dependencies resolved, or without if they can't be (e.g. offline).
fn metadata(manifest: &Path) -> Result<Metadata, Error> {
    query(manifest, &[]).or_else(|e| {
        let meta = query(manifest, &["--no-deps"])?;
        note(&format!("warning: dependency graph omitted: {e}"));
        Ok(meta)
    })
}

fn query(manifest: &Path, flags: &[&str]) -> Result<Metadata, Error> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let failed = |message: String| Error::Cargo {
        manifest: manifest.display().to_string(),
        message,
    };
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(manifest)
        .args(flags)
        .output()
        .map_err(|e| failed(e.to_string()))?;
    if !output.status.success() {
        return Err(failed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(Error::Metadata)
}

/// Builds a [`CrateInput`] from files already fetched over SSH.
fn remote_input(package: &Package, meta: &Metadata, fetched: Vec<RemoteFile>) -> CrateInput {
    let manifest = package.manifest_path.to_string_lossy();
    let dir = ssh::posix_parent(&manifest);
    let ws_root = meta.workspace_root.to_string_lossy();
    let base = match ssh::posix_relative(&ws_root, dir).is_some() {
        true => ws_root.as_ref(),
        false => dir,
    };
    let mut files = Vec::new();
    for entry in fetched {
        match entry {
            RemoteFile::Ok { path, bytes } => {
                let Some(rel) = ssh::posix_relative(base, &path) else {
                    note(&format!(
                        "warning: {}: {}",
                        package.name,
                        Error::Outside(path)
                    ));
                    continue;
                };
                match String::from_utf8(bytes) {
                    Ok(text) => files.push(Source { path: rel, text }),
                    Err(e) => note(&format!("warning: {}: {path}: {e}", package.name)),
                }
            }
            RemoteFile::Err { path, message } => {
                if ssh::posix_relative(base, &path).is_none() {
                    note(&format!(
                        "warning: {}: {}",
                        package.name,
                        Error::Outside(path)
                    ));
                } else {
                    note(&format!("warning: {}: {path}: {message}", package.name));
                }
            }
        }
    }
    let mut roots = Vec::new();
    for target in &package.targets {
        // Two targets can share a root.
        if let Some(root) = ssh::posix_relative(base, &target.src_path.to_string_lossy())
            && !roots.contains(&root)
        {
            roots.push(root);
        }
    }
    CrateInput {
        name: package.name.clone(),
        version: package.version.clone(),
        path: ssh::posix_relative(base, dir).unwrap_or_else(|| ".".into()),
        dependencies: package.dependencies.iter().map(dependency).collect(),
        packages: packages(package, meta),
        roots,
        files,
    }
}

/// Reads the package's sources. Unreadable files are skipped with a warning.
fn input(package: &Package, meta: &Metadata) -> CrateInput {
    let dir = package.manifest_path.parent().unwrap_or(Path::new("."));
    let base = match dir.starts_with(&meta.workspace_root) {
        true => meta.workspace_root.as_path(),
        false => dir,
    };
    let mut paths = Vec::new();
    walk(dir, &meta.target_directory, &mut paths);
    let mut roots = Vec::new();
    for target in &package.targets {
        if !paths.contains(&target.src_path) {
            paths.push(target.src_path.clone());
        }
        // Two targets can share a root.
        if let Some(root) = relative(base, &target.src_path)
            && !roots.contains(&root)
        {
            roots.push(root);
        }
    }
    let mut files = Vec::new();
    for path in paths {
        let Some(rel) = relative(base, &path) else {
            note(&format!(
                "warning: {}: {}",
                package.name,
                Error::Outside(path.display().to_string())
            ));
            continue;
        };
        match fs::read_to_string(&path) {
            Ok(text) => files.push(Source { path: rel, text }),
            Err(source) => note(&format!(
                "warning: {}: {}",
                package.name,
                Error::Io { path, source }
            )),
        }
    }
    CrateInput {
        name: package.name.clone(),
        version: package.version.clone(),
        path: relative(base, dir).unwrap_or_else(|| ".".into()),
        dependencies: package.dependencies.iter().map(dependency).collect(),
        packages: packages(package, meta),
        roots,
        files,
    }
}

/// `root` and everything it transitively depends on, by name then version. Empty if unresolved.
/// A name and version resolved from several sources is one package: the first by source (path,
/// git, registry) then cargo id gives the manifest, and all give their edges.
fn packages(root: &Package, meta: &Metadata) -> Vec<report::Package> {
    let Some(resolve) = &meta.resolve else {
        return Vec::new();
    };
    let by_id: HashMap<&str, &Package> = meta.packages.iter().map(|p| (p.id.as_str(), p)).collect();
    let nodes: HashMap<&str, &Node> = resolve.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut seen = HashSet::from([root.id.as_str()]);
    let mut queue = vec![root.id.as_str()];
    let mut out = Vec::new();
    while let Some(id) = queue.pop() {
        let (Some(package), Some(node)) = (by_id.get(id), nodes.get(id)) else {
            continue;
        };
        let mut dependencies = Vec::new();
        for dep in &node.deps {
            let Some(target) = by_id.get(dep.pkg.as_str()) else {
                continue;
            };
            // One entry per kind; a kind repeats when it is declared for several targets. Only
            // `root`'s own dev-dependencies are part of its graph, not another member's.
            let mut kinds = Vec::new();
            for kind in dep
                .dep_kinds
                .iter()
                .map(|k| k.kind.unwrap_or(DepKind::Normal))
            {
                if kinds.contains(&kind) || (kind == DepKind::Dev && id != root.id) {
                    continue;
                }
                kinds.push(kind);
                let edge = report::PackageDep {
                    name: target.name.clone(),
                    version: target.version.clone(),
                    kind,
                };
                if !dependencies.contains(&edge) {
                    dependencies.push(edge);
                }
            }
            if !kinds.is_empty() && seen.insert(&dep.pkg) {
                queue.push(&dep.pkg);
            }
        }
        let package = report::Package {
            name: package.name.clone(),
            version: package.version.clone(),
            source: source(package.source.as_deref()),
            description: package.description.clone(),
            license: package.license.clone(),
            authors: package.authors.clone(),
            keywords: package.keywords.clone(),
            categories: package.categories.clone(),
            repository: package.repository.clone(),
            homepage: package.homepage.clone(),
            documentation: package.documentation.clone(),
            features: package
                .features
                .keys()
                .map(|f| (f.clone(), node.features.contains(f)))
                .collect(),
            dependencies,
        };
        out.push((id, package));
    }
    let rank = |source| match source {
        DepSource::Path => 0,
        DepSource::Git => 1,
        DepSource::Registry => 2,
    };
    out.sort_by(|(a_id, a), (b_id, b)| {
        (&a.name, &a.version, rank(a.source), a_id).cmp(&(
            &b.name,
            &b.version,
            rank(b.source),
            b_id,
        ))
    });
    let mut out: Vec<_> = out.into_iter().map(|(_, package)| package).collect();
    out.dedup_by(|next, kept| {
        let same = (&next.name, &next.version) == (&kept.name, &kept.version);
        if same {
            for edge in next.dependencies.drain(..) {
                if !kept.dependencies.contains(&edge) {
                    kept.dependencies.push(edge);
                }
            }
        }
        same
    });
    out
}

fn source(source: Option<&str>) -> DepSource {
    match source {
        None => DepSource::Path,
        Some(s) if s.starts_with("git+") => DepSource::Git,
        Some(_) => DepSource::Registry,
    }
}

fn dependency(dep: &Dep) -> Dependency {
    let source = source(dep.source.as_deref());
    // cargo prints a bare `1.2` as `^1.2`, and no requirement as `*`.
    let req = match (dep.req.as_str(), source) {
        ("*", DepSource::Path | DepSource::Git) => None,
        (req, _) => Some(req.strip_prefix('^').unwrap_or(req).to_string()),
    };
    Dependency {
        name: dep.name.clone(),
        req,
        kind: dep.kind.unwrap_or(DepKind::Normal),
        source,
    }
}

/// Collects `.rs` files under `dir` in name order, skipping `target`, hidden directories, and
/// nested packages.
fn walk(dir: &Path, target: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => {
                let hidden = entry.file_name().to_string_lossy().starts_with('.');
                if !hidden && path != target && !path.join("Cargo.toml").exists() {
                    walk(&path, target, out);
                }
            }
            Ok(t) if t.is_file() && path.extension().is_some_and(|e| e == "rs") => out.push(path),
            _ => {}
        }
    }
}

/// `path` relative to `base`, `/`-separated; `.` for `base` itself.
fn relative(base: &Path, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(base).ok()?;
    let parts: Vec<_> = rest.iter().map(|p| p.to_string_lossy()).collect();
    Some(match parts.is_empty() {
        true => ".".into(),
        false => parts.join("/"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `root` takes a path `itoa` and a git one; `mid` takes the registry's. All are 1.0.0.
    #[test]
    fn same_name_and_version_is_one_package() {
        const REGISTRY: Option<&str> =
            Some("registry+https://github.com/rust-lang/crates.io-index");
        let package = |id: &str, name: &str, source: Option<&str>| {
            json!({
                "id": id, "name": name, "version": "1.0.0", "source": source, "description": id,
                "manifest_path": "/w/Cargo.toml", "dependencies": [], "targets": [],
            })
        };
        let node = |id: &str, deps: &[(&str, &str)]| {
            let dep =
                |(pkg, kind): &(&str, &str)| json!({ "pkg": pkg, "dep_kinds": [{ "kind": kind }] });
            json!({ "id": id, "deps": deps.iter().map(dep).collect::<Vec<_>>() })
        };
        let mut packages = vec![
            package("root", "root", None),
            package("mid", "mid", REGISTRY),
            package("itoa-registry", "itoa", REGISTRY),
            package("itoa-git", "itoa", Some("git+https://example.com/itoa")),
            package("itoa-path", "itoa", None),
            package("ryu", "ryu", REGISTRY),
            package("cc", "cc", REGISTRY),
        ];
        let mut nodes = vec![
            node(
                "root",
                &[
                    ("mid", "normal"),
                    ("itoa-git", "normal"),
                    ("itoa-path", "normal"),
                ],
            ),
            node("mid", &[("itoa-registry", "normal")]),
            node("itoa-registry", &[("ryu", "normal")]),
            node("itoa-git", &[("ryu", "normal"), ("cc", "build")]),
            node("itoa-path", &[]),
            node("ryu", &[]),
            node("cc", &[]),
        ];
        let edges = |p: &report::Package| -> Vec<_> {
            let edge = |d: &report::PackageDep| (d.name.clone(), d.kind);
            let mut edges: Vec<_> = p.dependencies.iter().map(edge).collect();
            edges.sort_by(|a, b| a.0.cmp(&b.0));
            edges
        };
        // In whatever order cargo lists them.
        for _ in 0..2 {
            let meta: Metadata = serde_json::from_value(json!({
                "packages": packages, "workspace_members": ["root"], "resolve": { "nodes": nodes },
                "workspace_root": "/w", "target_directory": "/w/target",
            }))
            .unwrap();
            let root = meta.packages.iter().find(|p| p.id == "root").unwrap();
            let out = super::packages(root, &meta);
            let [cc, itoa, mid, root, ryu] = &out[..] else {
                panic!("{out:#?}")
            };
            assert_eq!((cc.name.as_str(), ryu.name.as_str()), ("cc", "ryu"));
            // The path package's manifest, and every source's edges.
            assert_eq!(
                (itoa.description.as_deref(), itoa.source),
                (Some("itoa-path"), DepSource::Path)
            );
            let (normal, build) = (DepKind::Normal, DepKind::Build);
            assert_eq!(edges(itoa), [("cc".into(), build), ("ryu".into(), normal)]);
            assert_eq!(edges(mid), [("itoa".into(), normal)]);
            assert_eq!(
                edges(root),
                [("itoa".into(), normal), ("mid".into(), normal)]
            );
            packages.reverse();
            let deps = |n: &mut serde_json::Value| n["deps"].as_array_mut().unwrap().reverse();
            nodes.iter_mut().for_each(deps);
        }
    }
}
