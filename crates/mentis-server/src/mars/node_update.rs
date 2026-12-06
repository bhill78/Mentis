//! A linked node brings its own binaries up to the server's release, by pull (nodejobs, 12-05).
//!
//! A deploy moves the server; every linked node keeps its old binaries, and the server then
//! rightly places no work on it (`build_differs`). Here the node follows by itself, over the link
//! it already has:
//!
//! 1. The release carries each platform's node binaries with their SHA-256 (`RELEASE.json`
//!    `nodes.<platform>`: `{commit, dir, files: {name: sha256}}`; the release tool writes it).
//! 2. When a node's hello says it takes updates (`--binaries-root`) and its build differs from the
//!    server's, the server sends it [`UPDATE_METHOD`] naming the release's commit, platform and
//!    files, and serves each file at [`BINARIES_PREFIX`]`<platform>/<name>` to a live node token,
//!    only from the serving release's folder.
//! 3. The node takes no new job, waits until it holds none (never stops work), downloads into
//!    `<root>/.incoming-<commit>`, checks every SHA-256 and that the new server binary says it is
//!    the offered commit, moves it to `<root>/bin-<commit12>`, writes `<root>/current` (the old one
//!    becomes `<root>/previous`, kept for rollback) and ends with [`EXIT_UPDATED`]; `mentis-server
//!    node-supervise` starts it again from `current`.
//!
//! Nothing widens: the node already trusts this server and token with the work it runs, and the
//! files are the release the owner deployed. Releases carry digests, not signatures: a signature
//! check would be a separate addition. A rolled-back server offers its own (older) commit, and the
//! node follows it the same way.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The server's offer to a node (server to node, a notification).
pub const UPDATE_METHOD: &str = "_mentis/update";
/// Where a node downloads one file of its platform's binaries: `<prefix><platform>/<name>`.
pub const BINARIES_PREFIX: &str = "/api/node/binaries/";
/// A node that installed an update ends with this: its supervisor starts it again from `current`.
pub const EXIT_UPDATED: u8 = 4;
/// The file in a binaries root naming the folder to run.
pub const CURRENT: &str = "current";
/// The file naming the folder run before `current` (kept for rollback).
pub const PREVIOUS: &str = "previous";
/// The most files one platform's binaries are.
const MOST_FILES: usize = 8;
/// How long the new server binary has to say its commit.
const SAYS_COMMIT_S: u64 = 20;
/// How long one download may be silent.
const QUIET_S: u64 = 60;

/// The name of the server binary on `platform`.
pub fn server_file(platform: &str) -> &'static str {
    if platform.starts_with("windows-") {
        "mentis-server.exe"
    } else {
        "mentis-server"
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A file name with no folder in it.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.')
}

/// A platform name as `node_jobs::platform` says one (`linux-x86_64`).
fn plain_platform(platform: &str) -> bool {
    !platform.is_empty()
        && platform.len() <= 40
        && platform
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// `rel` under `base`, or `None` when it would leave it.
fn within(base: &Path, rel: &str) -> Option<PathBuf> {
    let rel_path = Path::new(rel);
    if rel.is_empty() || rel_path.is_absolute() || rel_path.has_root() {
        return None;
    }
    let mut out = base.to_path_buf();
    for part in rel_path.components() {
        match part {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// The server's side.

/// Where the serving release is, when the front says (tests, or a layout other than
/// `<release>/bin/mentis-server`).
static RELEASE_ROOT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

/// Serve node binaries from the release at `root` (`None`: from this binary's own release).
pub fn serve_from(root: Option<PathBuf>) {
    let held = RELEASE_ROOT.get_or_init(|| Mutex::new(None));
    *held.lock().expect("no panic is held across this") = root;
}

/// The serving release's folder: the one this binary is in (`<release>/bin/<this>`), when it
/// holds a `RELEASE.json`.
pub fn release_root() -> Option<PathBuf> {
    if let Some(held) = RELEASE_ROOT.get()
        && let Some(root) = held.lock().expect("no panic is held across this").clone()
    {
        return Some(root);
    }
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?.parent()?.to_path_buf();
    root.join("RELEASE.json").is_file().then_some(root)
}

/// One platform's node binaries in a release.
#[derive(Debug, Clone, PartialEq)]
pub struct Carried {
    pub commit: String,
    pub dir: PathBuf,
    pub files: BTreeMap<String, String>,
}

/// What the release at `root` carries for `platform`, or why it carries none.
pub fn carried(root: &Path, platform: &str) -> Result<Carried, String> {
    if !plain_platform(platform) {
        return Err(format!("{platform:?} is not a platform name"));
    }
    let text = std::fs::read_to_string(root.join("RELEASE.json"))
        .map_err(|e| format!("the release's RELEASE.json cannot be read: {e}"))?;
    let doc: Value = serde_json::from_str(&text)
        .map_err(|e| format!("the release's RELEASE.json is not JSON: {e}"))?;
    let entry = doc
        .get("nodes")
        .and_then(|nodes| nodes.get(platform))
        .ok_or_else(|| format!("the release carries no node binaries for {platform}"))?;
    let commit = entry
        .get("commit")
        .and_then(Value::as_str)
        .filter(|c| is_commit(c))
        .ok_or_else(|| format!("the release's {platform} node binaries name no commit"))?;
    let dir = entry
        .get("dir")
        .and_then(Value::as_str)
        .and_then(|dir| within(root, dir))
        .ok_or_else(|| format!("the release's {platform} node binaries name no folder inside it"))?;
    let mut files = BTreeMap::new();
    for (name, digest) in entry
        .get("files")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let digest = digest.as_str().filter(|d| is_sha256(d));
        match digest {
            Some(digest) if plain_name(name) => {
                files.insert(name.clone(), digest.to_ascii_lowercase());
            }
            _ => return Err(format!("the release's {platform} file {name:?} is not a plain name with a SHA-256")),
        }
    }
    if files.is_empty() || files.len() > MOST_FILES || !files.contains_key(server_file(platform)) {
        return Err(format!(
            "the release's {platform} node binaries are not a server binary and at most {MOST_FILES} files"
        ));
    }
    Ok(Carried {
        commit: commit.to_ascii_lowercase(),
        dir,
        files,
    })
}

/// The offer for node `node` whose hello said `facts`: when it takes updates, its build differs
/// from this server's, and the serving release carries its platform's binaries of this server's
/// own commit. `None` otherwise (the node stays refused work, as before).
pub fn offer(node: &str, facts: Option<&Value>) -> Option<Value> {
    offer_from(super::build_commit(), release_root().as_deref(), node, facts)
}

pub fn offer_from(
    server: Option<&str>,
    root: Option<&Path>,
    node: &str,
    facts: Option<&Value>,
) -> Option<Value> {
    super::build_differs_from(server, node, facts)?;
    let (server, root, facts) = (server?, root?, facts?);
    if facts.get("updates").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let platform = facts.get("platform").and_then(Value::as_str)?;
    let carried = match carried(root, platform) {
        Ok(carried) => carried,
        Err(why) => {
            crate::front::say(&format!("node {node}: no update offered: {why}"));
            return None;
        }
    };
    if !carried.commit.eq_ignore_ascii_case(server) {
        crate::front::say(&format!(
            "node {node}: no update offered: the release's {platform} binaries are commit {} but \
             this server is {}",
            &carried.commit[..12],
            server.get(..12).unwrap_or(server)
        ));
        return None;
    }
    Some(json!({"jsonrpc": "2.0", "method": UPDATE_METHOD, "params": {
        "commit": carried.commit, "platform": platform, "files": carried.files,
    }}))
}

/// The file `rest` (`<platform>/<name>`, after [`BINARIES_PREFIX`]) names in the serving release,
/// and its length; `None` when the release carries no such file.
pub fn served_file(rest: &str) -> Option<(PathBuf, u64)> {
    served_file_in(&release_root()?, rest)
}

pub fn served_file_in(root: &Path, rest: &str) -> Option<(PathBuf, u64)> {
    let (platform, name) = rest.split_once('/')?;
    let carried = carried(root, platform).ok()?;
    if !carried.files.contains_key(name) {
        return None;
    }
    let path = carried.dir.join(name);
    let length = std::fs::metadata(&path).ok().filter(|m| m.is_file())?.len();
    Some((path, length))
}

// ---------------------------------------------------------------------------------------------
// The node's side.

/// An offer the node took apart.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub commit: String,
    pub platform: String,
    pub files: BTreeMap<String, String>,
}

impl Update {
    /// The folder under the binaries root it goes to.
    pub fn folder(&self) -> String {
        format!("bin-{}", &self.commit[..12])
    }
}

/// `None`: `line` is not the offer. Otherwise the offer, or why this node will not take it.
pub fn parse_offer(line: &[u8]) -> Option<Result<Update, String>> {
    if !line
        .windows(UPDATE_METHOD.len())
        .any(|part| part == UPDATE_METHOD.as_bytes())
    {
        return None;
    }
    let message: Value = serde_json::from_slice(line).ok()?;
    if message.get("method").and_then(Value::as_str) != Some(UPDATE_METHOD) {
        return None;
    }
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    Some(update_of(&params))
}

fn update_of(params: &Value) -> Result<Update, String> {
    let commit = params
        .get("commit")
        .and_then(Value::as_str)
        .filter(|c| is_commit(c))
        .ok_or("the offer names no commit")?
        .to_ascii_lowercase();
    let platform = params
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let ours = super::node_jobs::platform();
    if platform != ours {
        return Err(format!("the offer is for {platform:?}, this node is {ours}"));
    }
    let mut files = BTreeMap::new();
    for (name, digest) in params
        .get("files")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        match digest.as_str().filter(|d| is_sha256(d)) {
            Some(digest) if plain_name(name) => {
                files.insert(name.clone(), digest.to_ascii_lowercase());
            }
            _ => return Err(format!("the offer's file {name:?} is not a plain name with a SHA-256")),
        }
    }
    if files.is_empty() || files.len() > MOST_FILES || !files.contains_key(server_file(&platform)) {
        return Err("the offer is not a server binary and at most a few files".into());
    }
    Ok(Update {
        commit,
        platform,
        files,
    })
}

/// The folder `current` names under `root`, if it names one there.
pub fn current(root: &Path) -> Option<PathBuf> {
    named(root, CURRENT)
}

fn named(root: &Path, which: &str) -> Option<PathBuf> {
    let name = std::fs::read_to_string(root.join(which)).ok()?;
    let name = name.trim();
    (plain_name(name) && name.starts_with("bin-"))
        .then(|| root.join(name))
        .filter(|dir| dir.is_dir())
}

fn write_atomically(file: &Path, text: &str) -> Result<(), String> {
    let staged = file.with_extension("incoming");
    std::fs::write(&staged, text).map_err(|e| format!("cannot write {}: {e}", staged.display()))?;
    std::fs::rename(&staged, file).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

fn file_sha256(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Ok(sha256_hex(hasher.finalize().as_slice()))
}

/// The commit `server` (a downloaded server binary) says it was built from: `--build-commit`, or,
/// for a build older than that flag, whether its bytes hold `commit` as the build embeds it.
pub async fn says_commit(server: &Path, commit: &str) -> Result<(), String> {
    let mut asking = tokio::process::Command::new(server);
    asking
        .arg("--build-commit")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        asking.creation_flags(CREATE_NO_WINDOW);
    }
    let said = tokio::time::timeout(Duration::from_secs(SAYS_COMMIT_S), asking.output()).await;
    if let Ok(Ok(output)) = said
        && output.status.success()
    {
        let said = String::from_utf8_lossy(&output.stdout).trim().to_ascii_lowercase();
        return if said == commit {
            Ok(())
        } else {
            Err(format!(
                "the downloaded server binary says it is build {said:?}, not the offered {commit}"
            ))
        };
    }
    let bytes = tokio::fs::read(server)
        .await
        .map_err(|e| format!("cannot read {}: {e}", server.display()))?;
    if bytes
        .windows(commit.len())
        .any(|part| part.eq_ignore_ascii_case(commit.as_bytes()))
    {
        Ok(())
    } else {
        Err(format!(
            "the downloaded server binary neither says its build nor holds the offered commit {commit}"
        ))
    }
}

/// The file in a binaries root listing the builds rolled back after they failed to run here
/// (`bin-<commit12>`, one a line): never installed again by this node.
pub const REJECTED: &str = "rejected";

fn rejected_list(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join(REJECTED))
        .unwrap_or_default()
        .lines()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Whether this node may take `update`: not a build it rolled back. Asked before the node drains.
pub fn admissible(root: &Path, update: &Update) -> Result<(), String> {
    if rejected_list(root).contains(&update.folder()) {
        return Err(format!(
            "build {} was rolled back here after it failed to run (listed in {}); it is not \
             installed again: the node stays on its build, refused work, until the server offers \
             another",
            &update.commit[..12],
            root.join(REJECTED).display()
        ));
    }
    Ok(())
}

/// Download `update` into `root` with `fetch(name, to)`, check it, and make it `current`. Returns
/// the folder it is in. Nothing becomes current unless every file and the commit checked.
pub async fn install<F, Fut>(root: &Path, update: &Update, fetch: F) -> Result<PathBuf, String>
where
    F: Fn(String, PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    admissible(root, update)?;
    std::fs::create_dir_all(root)
        .map_err(|e| format!("cannot make {}: {e}", root.display()))?;
    let incoming = root.join(format!(".incoming-{}", &update.commit[..12]));
    if incoming.exists() {
        std::fs::remove_dir_all(&incoming)
            .map_err(|e| format!("cannot clear {}: {e}", incoming.display()))?;
    }
    std::fs::create_dir_all(&incoming)
        .map_err(|e| format!("cannot make {}: {e}", incoming.display()))?;
    let checked = async {
        for (name, want) in &update.files {
            let to = incoming.join(name);
            fetch(name.clone(), to.clone()).await?;
            let got = file_sha256(&to)?;
            if &got != want {
                return Err(format!(
                    "{name} downloaded with SHA-256 {got}, but the release says {want}"
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("cannot make {name} runnable: {e}"))?;
            }
        }
        says_commit(&incoming.join(server_file(&update.platform)), &update.commit).await
    }
    .await;
    if let Err(why) = checked {
        let _ = std::fs::remove_dir_all(&incoming);
        return Err(why);
    }
    let folder = root.join(update.folder());
    let before = current(root);
    if before.as_deref() == Some(folder.as_path()) {
        // The same commit is current already (this process runs from elsewhere): keep it.
        let _ = std::fs::remove_dir_all(&incoming);
        return Ok(folder);
    }
    if folder.exists() {
        std::fs::remove_dir_all(&folder)
            .map_err(|e| format!("cannot replace {}: {e}", folder.display()))?;
    }
    std::fs::rename(&incoming, &folder)
        .map_err(|e| format!("cannot move the update into {}: {e}", folder.display()))?;
    match before.as_ref().and_then(|b| b.file_name()).and_then(|n| n.to_str()) {
        Some(name) => write_atomically(&root.join(PREVIOUS), name)?,
        // It ran from the supervisor's own folder (no `current`): that is what a rollback goes
        // back to, so no older `previous` may stand in for it.
        None => match std::fs::remove_file(root.join(PREVIOUS)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot clear {}: {e}", root.join(PREVIOUS).display())),
        },
    }
    write_atomically(&root.join(CURRENT), &update.folder())?;
    prune(root);
    Ok(folder)
}

/// Remove `bin-*` folders that are neither `current` nor `previous`.
fn prune(root: &Path) {
    let keep: Vec<PathBuf> = [current(root), named(root, PREVIOUS)]
        .into_iter()
        .flatten()
        .collect();
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("bin-") && path.is_dir() && !keep.contains(&path) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// One file of this node's platform from the server at `server` (`http://host:port`), into `to`.
pub async fn fetch(server: &str, token: &str, platform: &str, name: &str, to: &Path) -> Result<(), String> {
    let (host, port) = super::node::server_address(server)?;
    let mut stream = tokio::time::timeout(
        Duration::from_secs(QUIET_S),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| "the server did not answer the download".to_owned())?
    .map_err(|e| format!("the download could not connect: {e}"))?;
    let head = format!(
        "GET {BINARIES_PREFIX}{platform}/{name} HTTP/1.1\r\nHost: {host}:{port}\r\n\
         Authorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|e| format!("the download failed: {e}"))?;
    let mut got = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let (status, length, body_start) = loop {
        let n = tokio::time::timeout(Duration::from_secs(QUIET_S), stream.read(&mut chunk))
            .await
            .map_err(|_| "the download went quiet".to_owned())?
            .map_err(|e| format!("the download failed: {e}"))?;
        if n == 0 {
            return Err("the server closed the download before answering".into());
        }
        got.extend_from_slice(&chunk[..n]);
        if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&got[..end]).into_owned();
            let status = head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|code| code.parse::<u16>().ok())
                .unwrap_or(0);
            let length = head.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<u64>().ok())
                    .flatten()
            });
            break (status, length, end + 4);
        }
        if got.len() > 16 * 1024 {
            return Err("the download's answer head is past its limit".into());
        }
    };
    if status != 200 {
        let body = String::from_utf8_lossy(&got[body_start..]).trim().to_owned();
        return Err(format!("the server refused the download of {name} ({status}): {body}"));
    }
    let length = length.ok_or("the download says no length")?;
    let mut out = tokio::fs::File::create(to)
        .await
        .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    let mut written = (got.len() - body_start) as u64;
    out.write_all(&got[body_start..])
        .await
        .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    while written < length {
        let n = tokio::time::timeout(Duration::from_secs(QUIET_S), stream.read(&mut chunk))
            .await
            .map_err(|_| "the download went quiet".to_owned())?
            .map_err(|e| format!("the download failed: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&chunk[..n])
            .await
            .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
        written += n as u64;
    }
    out.flush()
        .await
        .map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    if written != length {
        return Err(format!("{name}: {written} of {length} bytes arrived"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The supervisor: `mentis-server node-supervise --binaries-root <dir> -- <node arguments>`.

const SUPERVISE_USAGE: &str = "mentis-server node-supervise --binaries-root <dir> -- <mentis-server node arguments>\n\
     Runs `<dir>/<current>/mentis-server node <arguments> --binaries-root <dir>` (this binary's own folder\n\
     until an update made one current), starting it again from `current` each time it ends having\n\
     installed an update. `{bin}` in an argument is the folder it runs from (for `--mars \"{bin}/mars ...\"`).\n\
     A freshly installed build that ends otherwise within a minute is rolled back once (to `previous`,\n\
     or to this binary's own folder after a first update) and listed in `<dir>/rejected`: never installed again.";

/// How long a freshly installed build must run before its ending is its own, not a bad update.
const SETTLED_S: u64 = 60;

/// The program and arguments one supervised start runs, from `root`'s `current` (or `seed`).
pub fn supervised_start(root: &Path, seed: &Path, given: &[String]) -> (PathBuf, Vec<String>) {
    let bin = current(root).unwrap_or_else(|| seed.to_path_buf());
    let program = bin.join(server_file(&super::node_jobs::platform()));
    let shown = bin.display().to_string();
    let mut args = vec!["node".to_owned()];
    args.extend(given.iter().map(|arg| arg.replace("{bin}", &shown)));
    if !given.iter().any(|arg| arg == "--binaries-root") {
        args.push("--binaries-root".into());
        args.push(root.display().to_string());
    }
    (program, args)
}

/// `mentis-server node-supervise ...`.
pub fn supervise(args: &[String]) -> std::process::ExitCode {
    let refused = |why: &str| {
        eprintln!("mentis-server node-supervise: {why}");
        std::process::ExitCode::from(crate::launch::EXIT_REFUSED as u8)
    };
    let (root, given) = match args {
        [flag, root, dashes, rest @ ..] if flag == "--binaries-root" && dashes == "--" => {
            (PathBuf::from(root), rest.to_vec())
        }
        _ => return refused(SUPERVISE_USAGE),
    };
    let Some(seed) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return refused("cannot tell where this binary is");
    };
    let code = supervise_with(&root, &seed, &given, |program, args| {
        let began = std::time::Instant::now();
        let code = match std::process::Command::new(program).args(args).status() {
            Ok(status) => status.code(),
            Err(e) => {
                crate::front::say(&format!(
                    "node-supervise: cannot start {}: {e}",
                    program.display()
                ));
                None
            }
        };
        (code, began.elapsed())
    });
    std::process::ExitCode::from(code.and_then(|c| u8::try_from(c).ok()).unwrap_or(1))
}

/// The supervisor's loop, with `run(program, args) -> (exit code, how long it ran)` starting one
/// node: again from `current` after each update it installed; a freshly installed build that ends
/// otherwise within [`SETTLED_S`] is rolled back once (to `previous`, or to `seed` when the update
/// was the first) and listed in [`REJECTED`], so the node never installs it again. Returns the exit
/// code it ends with.
pub fn supervise_with(
    root: &Path,
    seed: &Path,
    given: &[String],
    mut run: impl FnMut(&Path, &[String]) -> (Option<i32>, Duration),
) -> Option<i32> {
    let mut fresh = false;
    loop {
        let (program, args) = supervised_start(root, seed, given);
        crate::front::say(&format!(
            "node-supervise: starting {}",
            program.display()
        ));
        let (code, ran) = run(&program, &args);
        if code == Some(i32::from(EXIT_UPDATED)) {
            crate::front::say("node-supervise: the node installed an update; starting it from current");
            fresh = true;
            continue;
        }
        if fresh && ran < Duration::from_secs(SETTLED_S) {
            fresh = false;
            match roll_back(root) {
                Ok(to) => {
                    crate::front::say(&format!(
                        "node-supervise: the updated node ended ({code:?}) within {SETTLED_S} s; \
                         rolled back to {to}"
                    ));
                    continue;
                }
                Err(why) => crate::front::say(&format!("node-supervise: no rollback: {why}")),
            }
        }
        return code;
    }
}

/// Undo the last update: list `current` in [`REJECTED`], and make `previous` current (or none, so
/// the supervisor's own folder runs). Says what it went back to.
fn roll_back(root: &Path) -> Result<String, String> {
    let failed = current(root)
        .and_then(|dir| dir.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .ok_or("no installed build is current")?;
    let mut rejected = rejected_list(root);
    if !rejected.contains(&failed) {
        rejected.push(failed);
    }
    write_atomically(&root.join(REJECTED), &(rejected.join("\n") + "\n"))?;
    match named(root, PREVIOUS)
        .and_then(|dir| dir.file_name().and_then(|n| n.to_str()).map(str::to_owned))
    {
        Some(previous) => {
            write_atomically(&root.join(CURRENT), &previous)?;
            Ok(previous)
        }
        None => {
            std::fs::remove_file(root.join(CURRENT))
                .map_err(|e| format!("cannot clear {}: {e}", root.join(CURRENT).display()))?;
            Ok("the supervisor's own binaries".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mentis-node-update-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const C1: &str = "1111111111111111111111111111111111111111";
    const C2: &str = "2222222222222222222222222222222222222222";

    fn release(root: &Path, platform: &str, commit: &str, files: &[(&str, &[u8])]) {
        let dir = root.join("nodes").join(platform);
        std::fs::create_dir_all(&dir).unwrap();
        let mut listed = serde_json::Map::new();
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes).unwrap();
            listed.insert((*name).into(), json!(sha256_hex(Sha256::digest(bytes).as_slice())));
        }
        std::fs::write(
            root.join("RELEASE.json"),
            json!({"id": "r", "nodes": {platform: {"commit": commit,
                   "dir": format!("nodes/{platform}"), "files": listed}}})
            .to_string(),
        )
        .unwrap();
    }

    fn hello(commit: &str, updates: bool) -> Value {
        json!({"commit": commit, "platform": "linux-x86_64", "updates": updates})
    }

    #[test]
    fn an_update_is_offered_only_to_a_differing_node_that_takes_updates_of_a_carried_platform() {
        let root = scratch("offer");
        release(&root, "linux-x86_64", C2, &[("mentis-server", b"server"), ("mars", b"mars")]);
        let offered = offer_from(Some(C2), Some(&root), "n1", Some(&hello(C1, true))).unwrap();
        assert_eq!(offered["method"], UPDATE_METHOD);
        assert_eq!(offered["params"]["commit"], C2);
        assert_eq!(offered["params"]["platform"], "linux-x86_64");
        assert_eq!(offered["params"]["files"].as_object().unwrap().len(), 2);
        // Same build: nothing. A node without --binaries-root: nothing (it would hand it to MARS).
        assert!(offer_from(Some(C2), Some(&root), "n1", Some(&hello(C2, true))).is_none());
        assert!(offer_from(Some(C2), Some(&root), "n1", Some(&hello(C1, false))).is_none());
        // A platform the release lacks, or binaries of another commit than the server's: nothing.
        let mut other = hello(C1, true);
        other["platform"] = json!("macos-aarch64");
        assert!(offer_from(Some(C2), Some(&root), "n1", Some(&other)).is_none());
        assert!(offer_from(Some(C1.replace('1', "3").as_str()), Some(&root), "n1", Some(&hello(C1, true))).is_none());
        // This server's own node, no release, unknown server build: nothing.
        assert!(offer_from(Some(C2), Some(&root), "local", Some(&hello(C1, true))).is_none());
        assert!(offer_from(Some(C2), None, "n1", Some(&hello(C1, true))).is_none());
        assert!(offer_from(None, Some(&root), "n1", Some(&hello(C1, true))).is_none());
    }

    #[test]
    fn only_a_listed_file_of_a_carried_platform_is_served_never_a_path_outside() {
        let root = scratch("served");
        release(&root, "linux-x86_64", C2, &[("mentis-server", b"server")]);
        std::fs::write(root.join("RELEASE.json.bak"), b"x").unwrap();
        let (path, length) = served_file_in(&root, "linux-x86_64/mentis-server").unwrap();
        assert_eq!(length, 6);
        assert!(path.ends_with("mentis-server"));
        for rest in [
            "linux-x86_64/mars",
            "linux-x86_64/../RELEASE.json",
            "../linux-x86_64/mentis-server",
            "windows-x86_64/mentis-server.exe",
            "linux-x86_64",
        ] {
            assert!(served_file_in(&root, rest).is_none(), "{rest}");
        }
        // A RELEASE.json naming a folder outside the release, or a file with a path: refused.
        std::fs::write(
            root.join("RELEASE.json"),
            json!({"nodes": {"linux-x86_64": {"commit": C2, "dir": "../elsewhere",
                   "files": {"mentis-server": "a".repeat(64)}}}})
            .to_string(),
        )
        .unwrap();
        assert!(carried(&root, "linux-x86_64").is_err());
        std::fs::write(
            root.join("RELEASE.json"),
            json!({"nodes": {"linux-x86_64": {"commit": C2, "dir": "nodes/linux-x86_64",
                   "files": {"mentis-server": "a".repeat(64), "../x": "b".repeat(64)}}}})
            .to_string(),
        )
        .unwrap();
        assert!(carried(&root, "linux-x86_64").is_err());
    }

    fn offer_line(commit: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
        let listed: serde_json::Map<String, Value> = files
            .iter()
            .map(|(n, b)| ((*n).to_owned(), json!(sha256_hex(Sha256::digest(b).as_slice()))))
            .collect();
        json!({"jsonrpc": "2.0", "method": UPDATE_METHOD, "params": {
            "commit": commit, "platform": super::super::node_jobs::platform(), "files": listed}})
        .to_string()
        .into_bytes()
    }

    #[test]
    fn an_offer_is_taken_apart_and_refused_when_it_is_not_this_platform_or_names_paths() {
        assert!(parse_offer(b"{\"jsonrpc\":\"2.0\",\"method\":\"session/update\"}").is_none());
        let server = server_file(&super::super::node_jobs::platform());
        let good = parse_offer(&offer_line(C2, &[(server, b"s")])).unwrap().unwrap();
        assert_eq!(good.commit, C2);
        assert_eq!(good.folder(), "bin-222222222222");
        assert!(parse_offer(&offer_line(C2, &[("mars", b"m")])).unwrap().is_err());
        assert!(parse_offer(&offer_line("abc", &[(server, b"s")])).unwrap().is_err());
        assert!(parse_offer(&offer_line(C2, &[(server, b"s"), ("../evil", b"e")])).unwrap().is_err());
        let mut other: Value = serde_json::from_slice(&offer_line(C2, &[(server, b"s")])).unwrap();
        other["params"]["platform"] = json!("plan9-mips");
        assert!(parse_offer(other.to_string().as_bytes()).unwrap().is_err());
    }

    /// A server binary for the test: bytes that embed `commit` as a build does (it cannot run).
    fn fake_server(commit: &str) -> Vec<u8> {
        format!("\0not a program\0{commit}\0").into_bytes()
    }

    async fn install_from(
        root: &Path,
        update: &Update,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> Result<PathBuf, String> {
        let files = files.clone();
        install(root, update, move |name, to| {
            let bytes = files.get(&name).cloned();
            async move {
                let bytes = bytes.ok_or_else(|| format!("no {name}"))?;
                std::fs::write(&to, bytes).map_err(|e| e.to_string())
            }
        })
        .await
    }

    #[tokio::test]
    async fn an_update_becomes_current_only_when_every_digest_and_the_commit_check() {
        let root = scratch("install");
        let server = server_file(&super::super::node_jobs::platform());
        let mut files = BTreeMap::new();
        files.insert(server.to_owned(), fake_server(C1));
        files.insert("mars".to_owned(), b"mars-1".to_vec());
        let listed: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        let first = parse_offer(&offer_line(C1, &listed)).unwrap().unwrap();
        let dir = install_from(&root, &first, &files).await.unwrap();
        assert_eq!(dir, root.join("bin-111111111111"));
        assert_eq!(current(&root), Some(dir.clone()));
        assert_eq!(std::fs::read(dir.join("mars")).unwrap(), b"mars-1");

        // A file whose bytes are not the digest offered: nothing changes, nothing is left behind.
        let mut second = files.clone();
        second.insert(server.to_owned(), fake_server(C2));
        let listed2: Vec<(&str, &[u8])> = second.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        let update2 = parse_offer(&offer_line(C2, &listed2)).unwrap().unwrap();
        let mut tampered = second.clone();
        tampered.insert("mars".into(), b"mars-evil".to_vec());
        let why = install_from(&root, &update2, &tampered).await.unwrap_err();
        assert!(why.contains("SHA-256"), "{why}");
        assert_eq!(current(&root), Some(dir.clone()));
        assert!(!root.join("bin-222222222222").exists());
        assert!(!root.join(".incoming-222222222222").exists());

        // A server binary of another commit than offered (digests consistent): refused.
        let mut wrong = second.clone();
        wrong.insert(server.to_owned(), fake_server(C1));
        let listed3: Vec<(&str, &[u8])> = wrong.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        let update3 = parse_offer(&offer_line(C2, &listed3)).unwrap().unwrap();
        let why = install_from(&root, &update3, &wrong).await.unwrap_err();
        assert!(why.contains("offered commit"), "{why}");
        assert_eq!(current(&root), Some(dir.clone()));

        // The real second update: current moves, the first is kept as previous.
        let dir2 = install_from(&root, &update2, &second).await.unwrap();
        assert_eq!(current(&root), Some(dir2.clone()));
        assert_eq!(named(&root, PREVIOUS), Some(dir.clone()));
        // A third: the first (neither current nor previous) is pruned.
        let mut third = files.clone();
        let c3 = "3333333333333333333333333333333333333333";
        third.insert(server.to_owned(), fake_server(c3));
        let listed4: Vec<(&str, &[u8])> = third.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        let update4 = parse_offer(&offer_line(c3, &listed4)).unwrap().unwrap();
        let dir3 = install_from(&root, &update4, &third).await.unwrap();
        assert_eq!(current(&root), Some(dir3));
        assert_eq!(named(&root, PREVIOUS), Some(dir2));
        assert!(!dir.exists());
    }

    #[test]
    fn the_supervisor_runs_current_or_its_own_folder_and_fills_in_bin() {
        let root = scratch("supervise");
        let seed = root.join("seed");
        let given = vec!["--mars".to_owned(), "{bin}/mars stdio".to_owned()];
        let (program, args) = supervised_start(&root, &seed, &given);
        assert!(program.starts_with(&seed));
        assert_eq!(args[0], "node");
        assert_eq!(args[2], format!("{}/mars stdio", seed.display()));
        assert_eq!(&args[3..], &["--binaries-root".to_owned(), root.display().to_string()]);
        std::fs::create_dir_all(root.join("bin-111111111111")).unwrap();
        std::fs::write(root.join(CURRENT), "bin-111111111111\n").unwrap();
        let (program, args) = supervised_start(&root, &seed, &given);
        assert!(program.starts_with(root.join("bin-111111111111")));
        assert!(args[2].starts_with(&root.join("bin-111111111111").display().to_string()));
        // `current` naming something that is not a bin- folder under the root is not followed.
        std::fs::write(root.join(CURRENT), "../elsewhere").unwrap();
        assert!(supervised_start(&root, &seed, &given).0.starts_with(&seed));
    }

    /// An update built for these tests: a server binary embedding `commit`, and MARS.
    fn built(commit: &str) -> (Update, BTreeMap<String, Vec<u8>>) {
        let server = server_file(&super::super::node_jobs::platform());
        let mut files = BTreeMap::new();
        files.insert(server.to_owned(), fake_server(commit));
        files.insert("mars".to_owned(), format!("mars {commit}").into_bytes());
        let listed: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        (parse_offer(&offer_line(commit, &listed)).unwrap().unwrap(), files)
    }

    /// One supervised node, as a test plays it: the build it runs from is offered `offered`
    /// (installed if it may be: exit 4) unless it is `bad`, which ends at once with 1; a node
    /// refused the offer ends with `refused_code` after a long run.
    fn play(
        root: &Path,
        seed: &Path,
        offered: (Update, BTreeMap<String, Vec<u8>>),
        bad: &str,
        refused_code: i32,
        refused_ran: Duration,
    ) -> (Option<i32>, Vec<String>, Vec<String>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut ran = Vec::new();
        let mut refusals = Vec::new();
        let code = supervise_with(root, seed, &[], |program, _args| {
            let from = program.parent().unwrap().to_path_buf();
            let name = if from == seed {
                "seed".to_owned()
            } else {
                from.file_name().unwrap().to_string_lossy().into_owned()
            };
            ran.push(name.clone());
            assert!(ran.len() < 10, "the supervisor loops: {ran:?}");
            if name == bad {
                return (Some(1), Duration::from_secs(2));
            }
            match runtime.block_on(install_from(root, &offered.0, &offered.1)) {
                Ok(_) => (Some(i32::from(EXIT_UPDATED)), Duration::from_secs(5)),
                Err(why) => {
                    refusals.push(why);
                    (Some(refused_code), refused_ran)
                }
            }
        });
        (code, ran, refusals)
    }

    #[test]
    fn a_first_update_that_fails_goes_back_to_the_supervisors_own_folder_and_is_never_installed_again() {
        let root = scratch("first-fails");
        let seed = root.join("seed");
        // An older `previous` left from before must not be taken for the rollback target.
        std::fs::create_dir_all(root.join("bin-999999999999")).unwrap();
        std::fs::write(root.join(PREVIOUS), "bin-999999999999").unwrap();
        let (code, ran, refusals) = play(
            &root,
            &seed,
            built(C1),
            "bin-111111111111",
            0,
            Duration::from_secs(600),
        );
        assert_eq!(ran, ["seed", "bin-111111111111", "seed"]);
        assert_eq!(code, Some(0));
        assert_eq!(refusals.len(), 1);
        assert!(refusals[0].contains("rolled back"), "{}", refusals[0]);
        assert_eq!(current(&root), None);
        assert_eq!(rejected_list(&root), ["bin-111111111111"]);
    }

    #[test]
    fn a_bad_later_update_is_rolled_back_once_to_previous_and_never_reinstalled() {
        let root = scratch("second-fails");
        let seed = root.join("seed");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (first, files) = built(C1);
        runtime.block_on(install_from(&root, &first, &files)).unwrap();
        // The good build, refused the bad one again, itself ends at once: no second rollback.
        let (code, ran, refusals) = play(
            &root,
            &seed,
            built(C2),
            "bin-222222222222",
            7,
            Duration::from_secs(1),
        );
        assert_eq!(ran, ["bin-111111111111", "bin-222222222222", "bin-111111111111"]);
        assert_eq!(code, Some(7));
        assert_eq!(refusals.len(), 1);
        assert_eq!(current(&root), Some(root.join("bin-111111111111")));
        assert_eq!(rejected_list(&root), ["bin-222222222222"]);
        // A later, different build is still taken.
        let (third, files) = built("3333333333333333333333333333333333333333");
        assert!(admissible(&root, &third).is_ok());
        runtime.block_on(install_from(&root, &third, &files)).unwrap();
    }
}
