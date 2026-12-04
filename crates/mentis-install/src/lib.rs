//! The installed Mentis application's stable layout and topology configuration.
//!
//! This crate deliberately knows nothing about a source checkout, Python, Cargo, Node, or Git. A
//! package is already-built bytes. Installation separates immutable application bytes, mutable
//! configuration, and Brain data; portable mode keeps those three directories under one root.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus};

mod initialize;
pub mod logs;
pub mod bootstrap;
pub mod owner_auth;
#[cfg(windows)]
mod process_tree;
pub mod runtime;
pub mod service;
pub mod updater;

pub use initialize::initialize_new_brain;

pub const CONFIG_FORMAT: u32 = 1;
pub const PACKAGE_FORMAT: u32 = 1;
pub const CONFIG_NAME: &str = "mentis.json";
pub const PACKAGE_NAME: &str = "MENTIS-PACKAGE.json";
pub const UPDATE_STATE_NAME: &str = "update-state.json";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Standalone,
    CentralServer,
    ExecutionNode,
    Hybrid,
}

impl Mode {
    pub fn parse(word: &str) -> Result<Self, Refused> {
        match word {
            "standalone" => Ok(Self::Standalone),
            "central-server" | "server" => Ok(Self::CentralServer),
            "execution-node" | "node" => Ok(Self::ExecutionNode),
            "hybrid" => Ok(Self::Hybrid),
            _ => Err(Refused(format!(
                "unknown topology {word:?}; choose standalone, central-server, execution-node, or hybrid"
            ))),
        }
    }

    pub fn has_brain(self) -> bool {
        matches!(self, Self::Standalone | Self::CentralServer)
    }

    pub fn has_node(self) -> bool {
        matches!(self, Self::ExecutionNode | Self::Hybrid)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Layout {
    pub root: PathBuf,
    pub application: PathBuf,
    pub configuration: PathBuf,
    pub data: PathBuf,
    pub portable: bool,
}

impl Layout {
    pub fn new(
        root: PathBuf,
        configuration: Option<PathBuf>,
        data: Option<PathBuf>,
        portable: bool,
    ) -> Result<Self, Refused> {
        let root = absolute(root, "installation root")?;
        if portable && (configuration.is_some() || data.is_some()) {
            return Err(Refused(
                "portable mode keeps app, config, and data below its one root; do not give separate paths"
                    .into(),
            ));
        }
        let application = root.join("app");
        let configuration = match configuration {
            Some(path) => absolute(path, "configuration directory")?,
            None => root.join("config"),
        };
        let data = match data {
            Some(path) => absolute(path, "data directory")?,
            None => root.join("data"),
        };
        for (left_name, left, right_name, right) in [
            ("application", &application, "configuration", &configuration),
            ("application", &application, "data", &data),
            ("configuration", &configuration, "data", &data),
        ] {
            if left == right {
                return Err(Refused(format!(
                    "{left_name} and {right_name} directories must be separate"
                )));
            }
        }
        Ok(Self {
            root,
            application,
            configuration,
            data,
            portable,
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.configuration.join(CONFIG_NAME)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Configuration {
    pub format: u32,
    pub mode: Mode,
    pub layout: Layout,
    pub host: String,
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<service::Service>,
    /// The directory agent runs start in when a request names none, and the one an execution node
    /// declares. Absent is `<data>/workspace`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<PathBuf>,
    /// The directory of the optional agent runtime (`bin/mars` and what its package declares).
    /// Absent is `<root>/runtime`. See [`runtime`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<PathBuf>,
    /// The server owns dispatch natively (`MENTIS_DISPATCH=rust`) even with no MARS of its own,
    /// as one that dispatches only to linked nodes. An installation with its own MARS does anyway.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_dispatch: bool,
    /// Execution nodes may link on the server's port (`MENTIS_NODE_LINKS=1`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub node_links: bool,
}

impl Configuration {
    pub fn new(
        mode: Mode,
        layout: Layout,
        host: Option<String>,
        port: u16,
        public_origin: Option<String>,
        server_origin: Option<String>,
    ) -> Result<Self, Refused> {
        if port == 0 {
            return Err(Refused("port must be from 1 through 65535".into()));
        }
        if mode.has_node() && server_origin.as_deref().is_none_or(str::is_empty) {
            return Err(Refused(format!(
                "{} needs the central server origin",
                mode_name(mode)
            )));
        }
        if !mode.has_node() && server_origin.is_some() {
            return Err(Refused(format!(
                "{} owns a Brain and does not take a node server origin",
                mode_name(mode)
            )));
        }
        if mode == Mode::Standalone && public_origin.is_some() {
            return Err(Refused(
                "standalone is loopback-only; choose central-server for a public origin".into(),
            ));
        }
        let host = host.unwrap_or_else(|| {
            if mode == Mode::CentralServer {
                "0.0.0.0".into()
            } else {
                "127.0.0.1".into()
            }
        });
        Ok(Self {
            format: CONFIG_FORMAT,
            mode,
            layout,
            host,
            port,
            public_origin,
            server_origin,
            service: None,
            workspace: None,
            runtime: None,
            native_dispatch: false,
            node_links: false,
        })
    }

    /// Change the server settings that are named; `None` leaves one as it is. Only a topology
    /// with a server takes them.
    pub fn set_server(
        &mut self,
        native_dispatch: Option<bool>,
        node_links: Option<bool>,
    ) -> Result<(), Refused> {
        if !self.mode.has_brain() && (native_dispatch == Some(true) || node_links == Some(true)) {
            return Err(Refused(format!(
                "{} runs no server: native dispatch and node links are a Brain server's settings",
                mode_name(self.mode)
            )));
        }
        self.native_dispatch = native_dispatch.unwrap_or(self.native_dispatch);
        self.node_links = node_links.unwrap_or(self.node_links);
        Ok(())
    }

    pub fn workspace(&self) -> PathBuf {
        self.workspace
            .clone()
            .unwrap_or_else(|| self.layout.data.join("workspace"))
    }

    pub fn runtime_directory(&self) -> PathBuf {
        self.runtime
            .clone()
            .unwrap_or_else(|| self.layout.root.join("runtime"))
    }

    pub fn brain(&self) -> Option<PathBuf> {
        self.mode
            .has_brain()
            .then(|| self.layout.data.join("brain"))
    }

    pub fn node_file(&self) -> Option<PathBuf> {
        self.mode
            .has_node()
            .then(|| self.layout.configuration.join("node.json"))
    }

    pub fn owner_credential(&self) -> PathBuf {
        self.layout.configuration.join("owner-auth.json")
    }

    pub fn write(&self) -> Result<(), Refused> {
        fs::create_dir_all(&self.layout.configuration)
            .map_err(|e| refused_io("create configuration directory", e))?;
        fs::create_dir_all(&self.layout.data)
            .map_err(|e| refused_io("create data directory", e))?;
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| Refused(format!("cannot encode configuration: {e}")))?;
        atomic_write(&self.layout.config_file(), &bytes)
            .map_err(|e| refused_io("write configuration", e))
    }

    pub fn read(path: &Path) -> Result<Self, Refused> {
        let bytes = fs::read(path).map_err(|e| refused_io("read configuration", e))?;
        let config: Self = serde_json::from_slice(&bytes).map_err(|e| {
            Refused(format!(
                "configuration {} is not valid JSON: {e}",
                path.display()
            ))
        })?;
        if config.format != CONFIG_FORMAT {
            return Err(Refused(format!(
                "configuration format {} is not supported (this build reads {})",
                config.format, CONFIG_FORMAT
            )));
        }
        Ok(config)
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Package {
    pub format: u32,
    pub version: String,
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UpdateState {
    pub format: u32,
    pub current_version: String,
    pub previous_version: String,
    pub previous_application: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Updated {
    pub current_version: String,
    pub previous_version: String,
    pub previous_application: PathBuf,
}

impl Package {
    pub fn read(package_dir: &Path) -> Result<Self, Refused> {
        let path = package_dir.join(PACKAGE_NAME);
        let bytes = fs::read(&path).map_err(|e| refused_io("read package manifest", e))?;
        let package: Self = serde_json::from_slice(&bytes).map_err(|e| {
            Refused(format!(
                "package manifest {} is not valid: {e}",
                path.display()
            ))
        })?;
        if package.format != PACKAGE_FORMAT {
            return Err(Refused(format!(
                "package format {} is not supported (this build reads {})",
                package.format, PACKAGE_FORMAT
            )));
        }
        if package.files.is_empty() {
            return Err(Refused("the package contains no files".into()));
        }
        Ok(package)
    }

    pub fn verify(&self, package_dir: &Path) -> Result<(), Refused> {
        for (relative, expected) in &self.files {
            let relative = safe_relative(relative)?;
            let path = package_dir.join(relative);
            let actual = sha256(&path).map_err(|e| refused_io("read packaged file", e))?;
            if &actual != expected {
                return Err(Refused(format!(
                    "packaged file {} is changed or damaged",
                    path.display()
                )));
            }
        }
        Ok(())
    }
}

/// Verify all package bytes before making any installed path, then stage and atomically place the
/// immutable application tree. Configuration and data are never replaced by an install.
pub fn install(package_dir: &Path, config: &Configuration) -> Result<(), Refused> {
    let package_dir = absolute(package_dir.to_path_buf(), "package directory")?;
    let package = Package::read(&package_dir)?;
    package.verify(&package_dir)?;
    if config.layout.application.exists() {
        return Err(Refused(format!(
            "application directory {} already exists; use update, not install",
            config.layout.application.display()
        )));
    }
    fs::create_dir_all(&config.layout.root)
        .map_err(|e| refused_io("create installation root", e))?;
    let staged = stage_package(&package_dir, &package, &config.layout.root, "installing")?;
    if let Err(error) = fs::rename(&staged, &config.layout.application) {
        let _ = fs::remove_dir_all(&staged);
        return Err(refused_io("install application", error));
    }
    config.write()
}

/// Verify and stage a release before changing the installed application, then retain the whole
/// prior tree under `releases/`. The caller owns service stop/drain, backup and post-start health;
/// this is the reversible filesystem step shared by Windows and Linux.
pub fn update(package_dir: &Path, config: &Configuration) -> Result<Updated, Refused> {
    let package_dir = absolute(package_dir.to_path_buf(), "package directory")?;
    let package = Package::read(&package_dir)?;
    package.verify(&package_dir)?;
    let current = Package::read(&config.layout.application)?;
    if current.version == package.version {
        return Err(Refused(format!(
            "release {} is already installed",
            package.version
        )));
    }
    let staged = stage_package(&package_dir, &package, &config.layout.root, "updating")?;
    let releases = config.layout.root.join("releases");
    fs::create_dir_all(&releases).map_err(|e| refused_io("create releases directory", e))?;
    let previous = free_release_path(&releases, &current.version);
    if let Err(error) = fs::rename(&config.layout.application, &previous) {
        let _ = fs::remove_dir_all(&staged);
        return Err(refused_io("retain previous application", error));
    }
    if let Err(error) = fs::rename(&staged, &config.layout.application) {
        let restored = fs::rename(&previous, &config.layout.application);
        let _ = fs::remove_dir_all(&staged);
        return Err(Refused(format!(
            "cannot activate release {}: {error}; previous application restored: {}",
            package.version,
            restored.is_ok()
        )));
    }
    let state = UpdateState {
        format: 1,
        current_version: package.version.clone(),
        previous_version: current.version.clone(),
        previous_application: previous.clone(),
    };
    if let Err(error) = write_update_state(config, &state) {
        let failed = free_release_path(&releases, &format!("failed-{}", package.version));
        let moved_failed = fs::rename(&config.layout.application, &failed);
        let restored = fs::rename(&previous, &config.layout.application);
        return Err(Refused(format!(
            "activated release but could not record rollback state ({error}); activation retained: {}; previous application restored: {}",
            moved_failed.is_ok(),
            restored.is_ok()
        )));
    }
    Ok(Updated {
        current_version: package.version,
        previous_version: current.version,
        previous_application: previous,
    })
}

/// Switch back to the retained previous application. The release being left is retained too, so
/// rollback is reversible and never deletes application bytes.
pub fn rollback(config: &Configuration) -> Result<Updated, Refused> {
    let path = config.layout.configuration.join(UPDATE_STATE_NAME);
    let bytes = fs::read(&path).map_err(|e| refused_io("read update state", e))?;
    let state: UpdateState = serde_json::from_slice(&bytes)
        .map_err(|e| Refused(format!("update state {} is not valid: {e}", path.display())))?;
    if state.format != 1 {
        return Err(Refused(format!(
            "update state format {} is not supported",
            state.format
        )));
    }
    let previous = Package::read(&state.previous_application)?;
    previous.verify(&state.previous_application)?;
    if previous.version != state.previous_version {
        return Err(Refused(
            "retained previous release has the wrong version".into(),
        ));
    }
    let current = Package::read(&config.layout.application)?;
    let releases = config.layout.root.join("releases");
    fs::create_dir_all(&releases).map_err(|e| refused_io("create releases directory", e))?;
    let left = free_release_path(&releases, &format!("rolled-back-{}", current.version));
    fs::rename(&config.layout.application, &left)
        .map_err(|e| refused_io("retain rolled-back application", e))?;
    if let Err(error) = fs::rename(&state.previous_application, &config.layout.application) {
        let restored = fs::rename(&left, &config.layout.application);
        return Err(Refused(format!(
            "cannot restore previous release: {error}; current application restored: {}",
            restored.is_ok()
        )));
    }
    let reversed = UpdateState {
        format: 1,
        current_version: previous.version.clone(),
        previous_version: current.version.clone(),
        previous_application: left.clone(),
    };
    write_update_state(config, &reversed)?;
    Ok(Updated {
        current_version: previous.version,
        previous_version: current.version,
        previous_application: left,
    })
}

fn stage_package(
    package_dir: &Path,
    package: &Package,
    root: &Path,
    purpose: &str,
) -> Result<PathBuf, Refused> {
    let staged = root.join(format!(".app-{purpose}-{}", std::process::id()));
    if staged.exists() {
        return Err(Refused(format!(
            "staging directory {} already exists",
            staged.display()
        )));
    }
    let copied = (|| -> io::Result<()> {
        fs::create_dir(&staged)?;
        for relative in package.files.keys() {
            let relative = safe_relative(relative).map_err(|e| io::Error::other(e.0))?;
            let source = package_dir.join(&relative);
            let target = staged.join(&relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(source, target)?;
        }
        let manifest = serde_json::to_vec_pretty(package).map_err(io::Error::other)?;
        atomic_write(&staged.join(PACKAGE_NAME), &manifest)
    })();
    if let Err(error) = copied {
        let _ = fs::remove_dir_all(&staged);
        return Err(refused_io("stage application", error));
    }
    Ok(staged)
}

fn write_update_state(config: &Configuration, state: &UpdateState) -> Result<(), Refused> {
    let encoded = serde_json::to_vec_pretty(state)
        .map_err(|e| Refused(format!("cannot encode update state: {e}")))?;
    atomic_write(
        &config.layout.configuration.join(UPDATE_STATE_NAME),
        &encoded,
    )
    .map_err(|e| refused_io("write update state", e))
}

fn free_release_path(releases: &Path, version: &str) -> PathBuf {
    let safe: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base = releases.join(if safe.is_empty() { "release" } else { &safe });
    if !base.exists() {
        return base;
    }
    (1..)
        .map(|n| {
            releases.join(format!(
                "{}-{n}",
                base.file_name().unwrap().to_string_lossy()
            ))
        })
        .find(|path| !path.exists())
        .expect("an unused release suffix exists")
}

pub fn start(config: &Configuration) -> Result<ExitStatus, Refused> {
    let notes = std::cell::RefCell::new(Vec::new());
    let launch = prepare_start_saying(config, |words| notes.borrow_mut().push(words));
    let notes = notes.into_inner();
    #[cfg(windows)]
    {
        // An installed Windows service keeps what is said, why a start was refused included.
        let mut keeper = service::keeper(config, || secrets_of(config, launch.as_ref().ok()));
        for words in &notes {
            match &mut keeper {
                Some(keeper) => keeper.say(words),
                None => eprintln!("mentis: {words}"),
            }
        }
        let ran = launch.and_then(|mut launch| {
            service::run_windows(
                &mut launch.command,
                config,
                launch.secret.as_deref(),
                keeper.as_mut(),
            )
        });
        if let Some(mut keeper) = keeper {
            if let Err(why) = &ran {
                keeper.say(&why.0);
            }
            keeper.finish(service::LAST_WORDS);
        }
        ran
    }
    #[cfg(not(windows))]
    {
        for words in &notes {
            eprintln!("mentis: {words}");
        }
        let Launch {
            mut command,
            secret,
        } = launch?;
        // The secret reaches the server in its environment alone.
        drop(secret);
        if config.mode.has_node() {
            return command
                .status()
                .map_err(|e| refused_io("start execution node", e));
        }
        use std::os::unix::process::CommandExt as _;
        Err(refused_io("start Mentis", command.exec()))
    }
}

/// What this start knows to be secret, for its log to leave out.
#[cfg(windows)]
fn secrets_of(config: &Configuration, launch: Option<&Launch>) -> Vec<String> {
    let operator = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)));
    let composed = launch
        .into_iter()
        .flat_map(|launch| launch.command.get_envs())
        .filter_map(|(name, value)| Some((name.to_str()?.to_owned(), value?.to_str()?.to_owned())));
    let mut secrets = logs::secret_values(operator.chain(composed));
    secrets.extend(launch.and_then(|launch| launch.secret.clone()));
    let node = config
        .node_file()
        .and_then(|file| fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    secrets.extend(
        node.as_ref()
            .and_then(|node| node.get("token"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
    );
    secrets
}

/// The server process [`start`] runs, ready to be spawned.
pub struct Launch {
    pub command: Command,
    /// The boot secret of a Brain-owning server, also in the command's environment. An execution
    /// node has none.
    pub secret: Option<String>,
}

/// Check the installation and compose its server process, making the workspace it names.
pub fn prepare_start(config: &Configuration) -> Result<Launch, Refused> {
    prepare_start_saying(config, |words| eprintln!("mentis: {words}"))
}

/// [`prepare_start`], with what is worth telling the operator given to `say`.
fn prepare_start_saying(config: &Configuration, say: impl Fn(String)) -> Result<Launch, Refused> {
    let server = config
        .layout
        .application
        .join("bin")
        .join(executable("mentis-server"));
    if !server.is_file() {
        return Err(Refused(format!(
            "installed server {} is missing",
            server.display()
        )));
    }
    let workspace = config.workspace();
    if !workspace.is_absolute() {
        return Err(Refused(format!(
            "workspace {} must be an absolute path",
            workspace.display()
        )));
    }
    if !config.runtime_directory().is_absolute() {
        return Err(Refused(format!(
            "runtime directory {} must be an absolute path",
            config.runtime_directory().display()
        )));
    }
    let operator = |name: &str| std::env::var(name).ok();
    let agents = runtime::resolve(config, operator, say);
    if config.mode.has_node() {
        let node = config.node_file().expect("node mode has a node file");
        if !node.is_file() {
            return Err(Refused(format!(
                "node configuration {} is missing; join this node first",
                node.display()
            )));
        }
        let document: serde_json::Value = serde_json::from_slice(
            &fs::read(&node).map_err(|e| refused_io("read node configuration", e))?,
        )
        .map_err(|e| {
            Refused(format!(
                "node configuration {} is not valid: {e}",
                node.display()
            ))
        })?;
        let origin = document
            .get("server")
            .and_then(serde_json::Value::as_str)
            .or(config.server_origin.as_deref())
            .ok_or_else(|| {
                Refused(format!(
                    "node configuration {} has no server",
                    node.display()
                ))
            })?;
        fs::create_dir_all(&workspace).map_err(|e| refused_io("create workspace directory", e))?;
        let mut command = Command::new(server);
        command
            .args(["node", "--server", origin, "--token-file"])
            .arg(node)
            .args(["--mars", &agents.command])
            .arg("--workspace")
            .arg(&workspace)
            .envs(&agents.environment);
        return Ok(Launch {
            command,
            secret: None,
        });
    }
    let brain = config.brain().expect("Brain mode has a Brain path");
    if !brain.is_dir() {
        return Err(Refused(format!(
            "Brain {} is missing; create or attach it before starting",
            brain.display()
        )));
    }
    let dist = config.layout.application.join("share").join("fluid");
    let route_table = config
        .layout
        .application
        .join("share")
        .join("route-table.json");
    fs::create_dir_all(&workspace).map_err(|e| refused_io("create workspace directory", e))?;
    // Until the last compatibility routes move, an absent capability host is represented by an
    // unreachable loopback endpoint. Rust-owned routes continue to work; forwarded capabilities
    // answer unavailable rather than preventing the core from starting.
    let mut command = Command::new(server);
    let secret = boot_secret()?;
    command
        .arg(brain)
        .arg("--workspace")
        .arg(&workspace)
        .args(["--host", &config.host, "--port", &config.port.to_string()])
        .args(["--upstream", "http://127.0.0.1:1"])
        .arg("--dist")
        .arg(dist)
        .arg("--route-table")
        .arg(route_table)
        .args(["--mars", &agents.command])
        .envs(&agents.environment)
        .envs(runtime::server_settings(config, operator))
        .env("MENTIS_BOOT_SECRET", &secret)
        .env("MENTIS_OWNER_AUTH_FILE", config.owner_credential());
    if let Some(origin) = &config.public_origin {
        command.env("MENTIS_PUBLIC_ORIGIN", origin);
    }
    Ok(Launch {
        command,
        secret: Some(secret),
    })
}

/// This boot's secret for the private loopback routes, native dispatch among them: from the
/// operating system's randomness, never persisted in configuration.
fn boot_secret() -> Result<String, Refused> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| Refused(format!("cannot obtain operating-system randomness: {e}")))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn executable(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.into()
    }
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Standalone => "standalone",
        Mode::CentralServer => "central-server",
        Mode::ExecutionNode => "execution-node",
        Mode::Hybrid => "hybrid",
    }
}

fn absolute(path: PathBuf, what: &str) -> Result<PathBuf, Refused> {
    if !path.is_absolute() {
        return Err(Refused(format!("{what} must be an absolute path")));
    }
    Ok(path)
}

fn safe_relative(text: &str) -> Result<PathBuf, Refused> {
    let path = Path::new(text);
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(Refused(format!(
            "package path {text:?} is not a safe relative path"
        )));
    }
    Ok(path.to_path_buf())
}

fn sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex(&hash.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[usize::from(byte >> 4)] as char);
        text.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    text
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("path has no parent"))?;
    fs::create_dir_all(parent)?;
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("mentis");
    let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn refused_io(action: &str, error: io::Error) -> Refused {
    Refused(format!("cannot {action}: {error}"))
}

#[derive(Debug, Eq, PartialEq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}
