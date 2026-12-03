//! `mentis owner ...`: the owner's console, with `python -m mentis.owner_auth`'s words, answers
//! and exit codes (0 done, 1 refused by the credential, 2 asked wrongly).

use crate::console;
use mentis_install::owner_auth::{
    Credential, MIN_PASSPHRASE, TRUSTED_LOCAL, TRUSTED_LOCAL_ACCEPTANCE, credential_path,
};
use mentis_install::{Configuration, Refused};
use mentis_record::pyjson::{self, Py};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const CREDENTIAL_ENV: &str = "MENTIS_OWNER_AUTH_FILE";
const CODE_PROMPT: &str = "Code from your authenticator app (or a recovery code): ";

/// Why an action ended without doing what was asked.
enum Stop {
    /// The command line is wrong: exit 2, with the usage.
    Usage(String),
    /// The credential or the owner's proof refused it: exit 1, the reason alone.
    Refused(String),
}

impl From<Refused> for Stop {
    fn from(why: Refused) -> Self {
        Stop::Refused(why.0)
    }
}

#[derive(Default)]
struct Options {
    what: Option<String>,
    config: Option<PathBuf>,
    brain: Option<PathBuf>,
    file: Option<PathBuf>,
    passphrase_env: Option<String>,
    code_env: Option<String>,
    why: Option<String>,
    accept: Option<String>,
}

pub fn run(args: &[String]) -> Result<u8, Refused> {
    match owner(args) {
        Ok(()) => Ok(0),
        Err(Stop::Usage(why)) => Err(Refused(why)),
        Err(Stop::Refused(why)) => {
            eprintln!("{why}");
            Ok(1)
        }
    }
}

fn options(action: &str, args: &[String]) -> Result<Options, Stop> {
    let mut out = Options::default();
    let mut at = 0;
    while at < args.len() {
        let flag = args[at].as_str();
        if !flag.starts_with("--") {
            if !matches!(action, "scheduled" | "mfa") || out.what.is_some() {
                return Err(Stop::Usage(format!("unknown owner argument {flag:?}")));
            }
            out.what = Some(flag.to_owned());
            at += 1;
            continue;
        }
        let value = args
            .get(at + 1)
            .ok_or_else(|| Stop::Usage(format!("{flag} needs a value")))?
            .clone();
        match flag {
            "--config" => out.config = Some(value.into()),
            "--brain" => out.brain = Some(value.into()),
            "--file" => out.file = Some(value.into()),
            "--passphrase-env" | "--passphrase-from-env" => out.passphrase_env = Some(value),
            "--code-env" | "--code-from-env" => out.code_env = Some(value),
            "--why" if action == "scheduled" => out.why = Some(value),
            "--accept" if action == "trust-local" => out.accept = Some(value),
            _ => return Err(Stop::Usage(format!("unknown owner option {flag:?}"))),
        }
        at += 2;
    }
    Ok(out)
}

/// The credential the command names: an installation's, a Brain's, or the file itself. As
/// Python's, `MENTIS_OWNER_AUTH_FILE` stands for a Brain's own and `--file` overrides it.
fn credential(options: &Options) -> Result<Credential, Stop> {
    let named = std::env::var_os(CREDENTIAL_ENV)
        .filter(|named| !named.is_empty())
        .map(PathBuf::from);
    let absolute = |path: PathBuf| std::path::absolute(&path).unwrap_or(path);
    let path = match (&options.config, &options.brain, &options.file) {
        (Some(config), None, None) => Configuration::read(config)
            .map_err(|why| Stop::Usage(why.0))?
            .owner_credential(),
        (None, None, Some(file)) => absolute(file.clone()),
        (None, Some(brain), None) => match named {
            Some(named) => absolute(named),
            None => credential_path(&absolute(brain.clone()), None),
        },
        (None, None, None) if named.is_some() => absolute(named.unwrap_or_default()),
        _ => {
            return Err(Stop::Usage(
                "name the installation (--config), the Brain (--brain) or the credential file (--file)"
                    .into(),
            ));
        }
    };
    Ok(Credential::new(path))
}

fn from_env(variable: &str) -> Result<String, Stop> {
    std::env::var(variable)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Stop::Refused(format!("{variable} is not set")))
}

fn ask(prompt: &str) -> Result<String, Stop> {
    console::secret(prompt).ok_or_else(|| Stop::Refused("no passphrase was given".into()))
}

fn passphrase(options: &Options) -> Result<String, Stop> {
    match &options.passphrase_env {
        Some(variable) => from_env(variable),
        None => ask("Owner passphrase: "),
    }
}

fn new_passphrase(options: &Options) -> Result<String, Stop> {
    if let Some(variable) = &options.passphrase_env {
        return from_env(variable);
    }
    let first = ask("New owner passphrase: ")?;
    if first.chars().count() < MIN_PASSPHRASE {
        return Err(Stop::Refused(format!(
            "a passphrase is at least {MIN_PASSPHRASE} characters"
        )));
    }
    if ask("Again: ")? != first {
        return Err(Stop::Refused(
            "the two did not match; nothing was changed".into(),
        ));
    }
    Ok(first)
}

fn enrolled(credential: &Credential) -> bool {
    credential.mfa_state()["enabled"] == true
}

/// The second factor, asked for only where the installation has one.
fn code(options: &Options, credential: &Credential) -> Option<String> {
    if let Some(variable) = &options.code_env {
        return Some(std::env::var(variable).unwrap_or_default());
    }
    if !enrolled(credential) {
        return None;
    }
    console::secret(CODE_PROMPT)
}

fn set_command(options: &Options) -> String {
    let place = match (&options.config, &options.brain, &options.file) {
        (Some(config), _, _) => format!("--config \"{}\"", config.display()),
        (_, Some(brain), _) => format!("--brain \"{}\"", brain.display()),
        (_, _, Some(file)) => format!("--file \"{}\"", file.display()),
        _ => "--config <configuration file>".into(),
    };
    format!("mentis owner set {place}")
}

/// `Credential.prove`'s refusals that come before anything is checked, in its words.
fn provable(
    options: &Options,
    credential: &Credential,
    passphrase: &str,
    code: Option<&str>,
) -> Result<(), Stop> {
    let why = if credential.trusted_local() {
        "this installation trusts its local owner: no login is needed".to_owned()
    } else if !credential.configured() {
        format!("no owner passphrase is set: run {}", set_command(options))
    } else if passphrase.is_empty() {
        "a passphrase is required".into()
    } else if enrolled(credential) && code.is_none_or(|code| code.trim().is_empty()) {
        "this installation asks for a code from your authenticator app (or a recovery code) as well"
            .into()
    } else {
        return Ok(());
    };
    Err(Stop::Refused(why))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn shown(credential: &Credential) -> Py {
    Py::str(credential.path().display().to_string())
}

fn status(credential: &Credential) -> Py {
    let document = credential.document();
    let live = document
        .as_ref()
        .and_then(|document| document.get("sessions"))
        .and_then(Py::as_list)
        .map_or(0, |rows| {
            rows.iter()
                .filter(|row| match row.get("expires") {
                    Some(Py::Int(digits)) => digits.parse::<f64>().is_ok_and(|at| at > now()),
                    Some(Py::Float(at)) => *at > now(),
                    _ => false,
                })
                .count()
        });
    let mode = if credential.trusted_local() {
        Py::str(TRUSTED_LOCAL)
    } else if document.is_some() {
        Py::str("authenticated")
    } else {
        Py::None
    };
    let set_at = document
        .as_ref()
        .and_then(|document| document.get("set_at"))
        .cloned()
        .unwrap_or(Py::None);
    let scheduled = credential
        .scheduled_state()
        .get("allowed")
        .cloned()
        .unwrap_or(Py::Bool(false));
    pyjson::dict([
        ("file", shown(credential)),
        ("configured", Py::Bool(document.is_some())),
        ("mode", mode),
        ("set_at", set_at),
        ("live_sessions", Py::int(live)),
        ("scheduled_activity", scheduled),
        ("mfa", Py::Bool(enrolled(credential))),
    ])
}

/// `mfa_state()`, in Python's order and with the enrolment time as the file holds it.
fn mfa_state(credential: &Credential) -> Py {
    let state = credential.mfa_state();
    let at = credential
        .document()
        .filter(|_| enrolled(credential))
        .and_then(|document| document.get("mfa")?.get("totp")?.get("enrolled").cloned())
        .unwrap_or(Py::None);
    pyjson::dict([
        ("available", Py::Bool(state["available"] == true)),
        ("enabled", Py::Bool(enrolled(credential))),
        ("enrolled", at),
        (
            "recovery_left",
            Py::int(state["recovery_left"].as_u64().unwrap_or(0)),
        ),
    ])
}

fn scheduled(options: &Options, credential: &Credential, what: &str) -> Result<(), Stop> {
    if what != "status" {
        if !credential.configured() {
            return Err(Stop::Refused(format!(
                "this installation has no owner credential yet: set a passphrase first ({})",
                set_command(options)
            )));
        }
        credential.set_scheduled(what == "allow", options.why.as_deref().unwrap_or(""))?;
    }
    println!(
        "{}",
        pyjson::dict([
            ("file", shown(credential)),
            ("scheduled_activity", credential.scheduled_state()),
        ])
        .dumps()
    );
    if what == "revoke" {
        eprintln!(
            "scheduled activity revoked: no scheduled Magnet is collected on this installation until `scheduled allow`; owner sessions are unchanged"
        );
    }
    Ok(())
}

fn mfa(options: &Options, credential: &Credential, what: &str) -> Result<(), Stop> {
    if what != "status" {
        let passphrase = passphrase(options)?;
        let code = code(options, credential);
        let given = code.as_deref().unwrap_or("");
        if what == "off" {
            if enrolled(credential) {
                provable(options, credential, &passphrase, code.as_deref())?;
                credential.mfa_disable(&passphrase, given)?;
            }
            println!("two-step sign-in is off: the passphrase alone signs in");
        } else {
            if !enrolled(credential) {
                return Err(Stop::Refused(
                    "two-step sign-in is not on for this installation".into(),
                ));
            }
            provable(options, credential, &passphrase, code.as_deref())?;
            let codes = credential.mfa_recovery(&passphrase, given)?;
            println!("New recovery codes (the earlier ones no longer work):");
            for code in codes {
                println!("  {code}");
            }
        }
    }
    println!(
        "{}",
        pyjson::dict([("file", shown(credential)), ("mfa", mfa_state(credential))]).dumps()
    );
    Ok(())
}

fn owner(args: &[String]) -> Result<(), Stop> {
    let actions = "owner needs set, token, status, revoke, trust-local, scheduled or mfa";
    let Some(action) = args.first().map(String::as_str) else {
        return Err(Stop::Usage(actions.into()));
    };
    if !matches!(
        action,
        "set" | "token" | "status" | "revoke" | "trust-local" | "scheduled" | "mfa"
    ) {
        return Err(Stop::Usage(format!(
            "unknown owner action {action:?}: {actions}"
        )));
    }
    let options = options(action, &args[1..])?;
    let what = options.what.clone().unwrap_or_else(|| "status".into());
    if action == "mfa" && !matches!(what.as_str(), "status" | "off" | "recovery") {
        return Err(Stop::Usage(
            "owner mfa takes status, off or recovery (enrol from the security page)".into(),
        ));
    }
    if action == "scheduled" && !matches!(what.as_str(), "status" | "revoke" | "allow") {
        return Err(Stop::Usage(
            "owner scheduled takes status, revoke or allow".into(),
        ));
    }
    if action == "set" && options.code_env.is_some() {
        return Err(Stop::Usage("owner set does not take --code-env".into()));
    }
    let credential = credential(&options)?;
    let path = credential.path().display().to_string();
    match action {
        "set" => {
            credential.set_passphrase(&new_passphrase(&options)?)?;
            println!("{path}");
        }
        "token" => {
            let passphrase = passphrase(&options)?;
            let code = code(&options, &credential);
            let token =
                credential.login_with_code(&passphrase, code.as_deref(), "bearer", "mentis CLI")?;
            println!("{token}");
        }
        "status" => println!("{}", status(&credential).dumps()),
        "revoke" => {
            let ended = if credential.configured() {
                credential.revoke_all(None)?
            } else {
                0
            };
            println!("{ended} session(s) ended");
        }
        "trust-local" => {
            credential.trust_local(
                options
                    .accept
                    .as_deref()
                    .unwrap_or(TRUSTED_LOCAL_ACCEPTANCE),
            )?;
            println!(
                "{path}: this installation now trusts its local owner (no passphrase, no login); every earlier session has ended. Switch back with `set`."
            );
        }
        "scheduled" => scheduled(&options, &credential, &what)?,
        _ => mfa(&options, &credential, &what)?,
    }
    Ok(())
}
