use mentis_install::owner_auth::Credential;
use mentis_install::service::{self, Action};
use mentis_install::updater::managed_update;
use mentis_install::{
    Configuration, Layout, Mode, Refused, initialize_new_brain, install, logs, rollback, start,
    update,
};
use mentis_record::{
    BackupKind, Brain, create_backup, discard_quarantine, list_backups, migrate, plan_restore,
    prune_backups, release_backup, restore_backup, resume_restore, verify_backup,
};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "mentis install --package DIR --root DIR --mode MODE [--portable] [--config DIR] [--data DIR] [--host HOST] [--port PORT] [--public-origin URL] [--server URL]\nmentis update --package DIR --config FILE\nmentis rollback --config FILE\nmentis start --config FILE\nmentis service install --config FILE [--name NAME] [--runtime DIR] [--native-dispatch on|off] [--node-links on|off]\nmentis service start|stop --config FILE\nmentis show --config FILE\nmentis brain create --config FILE\nmentis brain migrate (--config FILE|--brain DIR)\nmentis backup create --config FILE --dest DIR [--portable]\nmentis backup verify --backup DIR [--config FILE]\nmentis backup restore-plan --backup DIR (--config FILE|--brain DIR)\nmentis backup restore --backup DIR (--config FILE|--brain DIR) --confirm DIGEST\nmentis backup resume (--config FILE|--brain DIR) --id ID [--reverse]\nmentis backup discard-quarantine (--config FILE|--brain DIR) --id ID --confirm ID\nmentis backup list (--config FILE|--brain DIR)\nmentis backup prune (--config FILE|--brain DIR) [--confirm] [--allow-no-backups]\nmentis backup release (--config FILE|--brain DIR) --id ID --confirm ID\nmentis owner set|token --config FILE --passphrase-env NAME [--code-env NAME]";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => ExitCode::from(code),
        Err(Refused(why)) => {
            eprintln!("mentis: {why}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<u8, Refused> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err(Refused("a command is required".into()));
    };
    match command {
        "install" => install_command(&args[1..]),
        "update" => update_command(&args[1..]),
        "rollback" => {
            let config = Configuration::read(&one_path(&args[1..], "--config")?)?;
            let changed = rollback(&config)?;
            println!("{}", changed.current_version);
            Ok(0)
        }
        "start" => {
            let config = one_path(&args[1..], "--config")?;
            let status = start(&Configuration::read(&config)?)?;
            Ok(status.code().unwrap_or(1) as u8)
        }
        "show" => {
            let config = Configuration::read(&one_path(&args[1..], "--config")?)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&config).map_err(|e| Refused(e.to_string()))?
            );
            Ok(0)
        }
        // The installed Windows service's log, as a process of its own (`logs::Keeper`): started
        // by `mentis start`, never by a person.
        logs::KEEP_COMMAND => {
            let [directory] = &args[1..] else {
                return Err(Refused("keep-log needs the log directory".into()));
            };
            logs::keep(
                Path::new(directory),
                &std::env::var(logs::KEEP_OUT_ENV).unwrap_or_default(),
                std::io::stdin().lock(),
                std::io::stderr(),
            );
            Ok(0)
        }
        "container" => container_command(&args[1..]),
        "brain" => brain_command(&args[1..]),
        "backup" => backup_command(&args[1..]),
        "service" => service_command(&args[1..]),
        "owner" => owner_command(&args[1..]),
        _ => Err(Refused(format!("unknown command {command:?}"))),
    }
}

fn service_command(args: &[String]) -> Result<u8, Refused> {
    let action = args
        .first()
        .ok_or_else(|| Refused("service needs install, start, or stop".into()))?;
    let mut config_path = None;
    let mut name = None;
    let mut runtime = None;
    let mut native_dispatch = None;
    let mut node_links = None;
    let mut at = 1;
    while at < args.len() {
        let flag = &args[at];
        let value = args
            .get(at + 1)
            .ok_or_else(|| Refused(format!("{flag} needs a value")))?;
        match flag.as_str() {
            "--config" => config_path = Some(PathBuf::from(value)),
            "--name" if action == "install" => name = Some(value.clone()),
            "--runtime" if action == "install" => runtime = Some(PathBuf::from(value)),
            "--native-dispatch" if action == "install" => {
                native_dispatch = Some(on_or_off(flag, value)?)
            }
            "--node-links" if action == "install" => node_links = Some(on_or_off(flag, value)?),
            _ => return Err(Refused(format!("unknown service option {flag:?}"))),
        }
        at += 2;
    }
    let path = required(config_path, "--config")?;
    let mut config = Configuration::read(&path)?;
    match action.as_str() {
        "install" => {
            // The service has no shell to take variables from: the configuration names
            // the runtime and the server's settings.
            if let Some(directory) = runtime {
                if !directory.is_absolute() {
                    return Err(Refused("--runtime must be an absolute path".into()));
                }
                config.runtime = Some(directory);
            }
            config.set_server(native_dispatch, node_links)?;
            let installed = service::install(&path, &mut config, name.as_deref())?;
            println!("{}", installed.name);
        }
        "start" => service::action(&config, Action::Start)?,
        "stop" => service::action(&config, Action::Stop)?,
        other => return Err(Refused(format!("unknown service action {other:?}"))),
    }
    Ok(0)
}

fn on_or_off(flag: &str, value: &str) -> Result<bool, Refused> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(Refused(format!("{flag} is on or off, not {value:?}"))),
    }
}

fn backup_command(args: &[String]) -> Result<u8, Refused> {
    let Some(action) = args.first().map(String::as_str) else {
        return Err(Refused("backup needs create or verify".into()));
    };
    let mut config = None;
    let mut dest = None;
    let mut backup = None;
    let mut brain = None;
    let mut confirm = None;
    let mut restore_id = None;
    let mut portable = false;
    let mut reverse = false;
    let mut confirm_prune = false;
    let mut allow_no_backups = false;
    let mut at = 1;
    while at < args.len() {
        let flag = args[at].as_str();
        if matches!(flag, "--portable" | "--reverse" | "--allow-no-backups")
            || (flag == "--confirm" && action == "prune")
        {
            portable |= flag == "--portable";
            reverse |= flag == "--reverse";
            confirm_prune |= flag == "--confirm";
            allow_no_backups |= flag == "--allow-no-backups";
            at += 1;
            continue;
        }
        let value = args
            .get(at + 1)
            .ok_or_else(|| Refused(format!("{flag} needs a value")))?;
        match flag {
            "--config" => config = Some(PathBuf::from(value)),
            "--dest" => dest = Some(PathBuf::from(value)),
            "--backup" => backup = Some(PathBuf::from(value)),
            "--brain" => brain = Some(PathBuf::from(value)),
            "--confirm" => confirm = Some(value.clone()),
            "--id" => restore_id = Some(value.clone()),
            _ => return Err(Refused(format!("unknown backup option {flag:?}"))),
        }
        at += 2;
    }
    match action {
        "create" => {
            if backup.is_some()
                || brain.is_some()
                || confirm.is_some()
                || restore_id.is_some()
                || reverse
            {
                return Err(Refused(
                    "backup create takes --config, --dest, and optional --portable".into(),
                ));
            }
            let config = Configuration::read(&required(config, "--config")?)?;
            let brain = config
                .brain()
                .ok_or_else(|| Refused("this topology has no Brain to back up".into()))?;
            let made = create_backup(
                &brain,
                &required(dest, "--dest")?,
                if portable {
                    BackupKind::Portable
                } else {
                    BackupKind::LocalRecovery
                },
            )
            .map_err(|why| Refused(why.to_string()))?;
            println!(
                "{}",
                serde_json::json!({
                    "backup": made.path, "id": made.id,
                    "kind": if made.kind == BackupKind::Portable { "portable" } else { "local-recovery" },
                    "corpus_id": made.corpus_id, "stored_files": made.stored_files,
                    "unnamed_stored_files": made.unnamed_stored_files, "usable": true
                })
            );
        }
        "verify" => {
            if portable
                || reverse
                || dest.is_some()
                || brain.is_some()
                || confirm.is_some()
                || restore_id.is_some()
            {
                return Err(Refused(
                    "backup verify takes --backup and optional --config".into(),
                ));
            }
            let live = match config {
                Some(path) => Configuration::read(&path)?.brain(),
                None => None,
            };
            let checked = verify_backup(&required(backup, "--backup")?, live.as_deref())
                .map_err(|why| Refused(why.to_string()))?;
            println!(
                "{}",
                serde_json::json!({
                    "usable": checked.usable, "intact": checked.intact,
                    "problems": checked.problems,
                    "live_store_problems": checked.live_store_problems
                })
            );
            if !checked.usable {
                return Ok(1);
            }
        }
        "restore-plan" => {
            if portable || reverse || dest.is_some() || confirm.is_some() || restore_id.is_some() {
                return Err(Refused(
                    "backup restore-plan takes --backup and --config or --brain".into(),
                ));
            }
            let target = restore_target(config, brain)?;
            let plan = plan_restore(&target, &required(backup, "--backup")?)
                .map_err(|why| Refused(why.to_string()))?;
            println!(
                "{}",
                serde_json::json!({
                    "digest": plan.digest, "mode": plan.mode, "brain": plan.brain,
                    "backup": plan.backup, "backup_id": plan.backup_id,
                    "backup_kind": plan.backup_kind, "corpus_id": plan.corpus_id
                })
            );
        }
        "restore" => {
            if portable || reverse || dest.is_some() || restore_id.is_some() {
                return Err(Refused(
                    "backup restore takes --backup, --config or --brain, and --confirm".into(),
                ));
            }
            let target = restore_target(config, brain)?;
            let done = restore_backup(
                &target,
                &required(backup, "--backup")?,
                &required(confirm, "--confirm")?,
            )
            .map_err(|why| Refused(why.to_string()))?;
            println!(
                "{}",
                serde_json::json!({
                    "restored": true, "restore_id": done.restore_id,
                    "brain": done.brain, "backup": done.backup,
                    "quarantine": done.quarantine, "operational": done.operational
                })
            );
        }
        "resume" => {
            if portable || dest.is_some() || backup.is_some() || confirm.is_some() {
                return Err(Refused(
                    "backup resume takes --config or --brain, --id, and optional --reverse".into(),
                ));
            }
            let target = restore_target(config, brain)?;
            let done = resume_restore(&target, &required(restore_id, "--id")?, reverse)
                .map_err(|why| Refused(why.to_string()))?;
            println!(
                "{}",
                serde_json::json!({
                    "restore_id": done.restore_id, "brain": done.brain,
                    "backup": done.backup, "quarantine": done.quarantine,
                    "reversed": reverse, "operational": done.operational
                })
            );
        }
        "discard-quarantine" => {
            if portable || reverse || dest.is_some() || backup.is_some() {
                return Err(Refused(
                    "backup discard-quarantine takes --config or --brain, --id, and --confirm"
                        .into(),
                ));
            }
            let target = restore_target(config, brain)?;
            let done = discard_quarantine(
                &target,
                &required(restore_id, "--id")?,
                &required(confirm, "--confirm")?,
            )
            .map_err(|why| Refused(why.to_string()))?;
            println!(
                "{}",
                serde_json::json!({
                    "restore_id": done.restore_id, "discarded": done.quarantine
                })
            );
        }
        "list" => {
            if portable
                || reverse
                || dest.is_some()
                || backup.is_some()
                || confirm.is_some()
                || restore_id.is_some()
                || confirm_prune
                || allow_no_backups
            {
                return Err(Refused(
                    "backup list takes exactly --config FILE or --brain DIR".into(),
                ));
            }
            let target = restore_target(config, brain)?;
            let listing = list_backups(&target).map_err(|why| Refused(why.to_string()))?;
            println!("{}", serde_json::to_string(&listing).unwrap());
        }
        "prune" => {
            if portable
                || reverse
                || dest.is_some()
                || backup.is_some()
                || confirm.is_some()
                || restore_id.is_some()
                || (allow_no_backups && !confirm_prune)
            {
                return Err(Refused(
                    "backup prune takes --config FILE or --brain DIR, optional --confirm, and optional --allow-no-backups with confirmation".into(),
                ));
            }
            let target = restore_target(config, brain)?;
            let pruned = prune_backups(&target, confirm_prune, allow_no_backups, None)
                .map_err(|why| Refused(why.to_string()))?;
            let mut answer = serde_json::to_value(&pruned).unwrap();
            if pruned.dry_run {
                answer["would_remove"] = answer["removed"].take();
                answer.as_object_mut().unwrap().remove("removed");
            }
            println!("{answer}");
        }
        "release" => {
            if portable
                || reverse
                || dest.is_some()
                || backup.is_some()
                || confirm_prune
                || allow_no_backups
            {
                return Err(Refused(
                    "backup release takes --config FILE or --brain DIR, --id ID, and --confirm ID"
                        .into(),
                ));
            }
            let target = restore_target(config, brain)?;
            let released = release_backup(
                &target,
                &required(restore_id, "--id")?,
                &required(confirm, "--confirm")?,
            )
            .map_err(|why| Refused(why.to_string()))?;
            println!("{}", serde_json::to_string(&released).unwrap());
        }
        other => return Err(Refused(format!("unknown backup action {other:?}"))),
    }
    Ok(0)
}

fn restore_target(config: Option<PathBuf>, brain: Option<PathBuf>) -> Result<PathBuf, Refused> {
    match (config, brain) {
        (Some(config), None) => Configuration::read(&config)?
            .brain()
            .ok_or_else(|| Refused("this topology has no Brain to restore".into())),
        (None, Some(brain)) => Ok(brain),
        _ => Err(Refused(
            "name exactly one restore target: --config FILE or --brain DIR".into(),
        )),
    }
}

fn update_command(args: &[String]) -> Result<u8, Refused> {
    let mut package = None;
    let mut config = None;
    let mut at = 0;
    while at < args.len() {
        let flag = args[at].as_str();
        let value = args
            .get(at + 1)
            .ok_or_else(|| Refused(format!("{flag} needs a value")))?;
        match flag {
            "--package" => package = Some(PathBuf::from(value)),
            "--config" => config = Some(PathBuf::from(value)),
            _ => return Err(Refused(format!("unknown update option {flag:?}"))),
        }
        at += 2;
    }
    let config = Configuration::read(&required(config, "--config")?)?;
    let package = required(package, "--package")?;
    if config.service.is_some() && config.mode.has_brain() {
        let changed = managed_update(&package, &config)?;
        println!(
            "{}",
            serde_json::json!({"update": changed.id, "version": changed.version, "backup": changed.backup, "migrations": changed.migrations})
        );
    } else {
        let changed = update(&package, &config)?;
        println!("{}", changed.current_version);
    }
    Ok(0)
}

fn brain_command(args: &[String]) -> Result<u8, Refused> {
    let [action, flag, path] = args else {
        return Err(Refused(
            "brain needs create --config FILE, or migrate with --config FILE or --brain DIR".into(),
        ));
    };
    if !matches!(action.as_str(), "create" | "migrate")
        || !matches!(flag.as_str(), "--config" | "--brain")
        || (action == "create" && flag != "--config")
    {
        return Err(Refused(
            "brain needs create --config FILE, or migrate with --config FILE or --brain DIR".into(),
        ));
    }
    let root = if flag == "--brain" {
        PathBuf::from(path)
    } else {
        let config = Configuration::read(Path::new(path))?;
        config
            .brain()
            .ok_or_else(|| Refused(format!("{:?} mode has no Brain", config.mode)))?
    };
    if action == "create" {
        let created = Brain::create(&root).map_err(|why| Refused(why.to_string()))?;
        let (owner, conversation) = initialize_new_brain(&root)?;
        println!(
            "{}",
            serde_json::json!({"corpus_id": created.corpus_id, "owner": owner, "conversation": conversation})
        );
    } else {
        let changed = migrate(&root).map_err(|why| Refused(why.to_string()))?;
        println!(
            "{}",
            serde_json::json!({"applied": changed.applied, "from_version": changed.from_version, "to_version": changed.to_version, "upgrade_id": changed.upgrade_id})
        );
    }
    Ok(0)
}

fn owner_command(args: &[String]) -> Result<u8, Refused> {
    let Some(action) = args.first().map(String::as_str) else {
        return Err(Refused("owner needs set or token".into()));
    };
    let mut config = None;
    let mut passphrase_env = None;
    let mut code_env = None;
    let mut at = 1;
    while at < args.len() {
        let flag = args[at].as_str();
        let value = args
            .get(at + 1)
            .ok_or_else(|| Refused(format!("{flag} needs a value")))?;
        match flag {
            "--config" => config = Some(PathBuf::from(value)),
            "--passphrase-env" => passphrase_env = Some(value.clone()),
            "--code-env" => code_env = Some(value.clone()),
            _ => return Err(Refused(format!("unknown owner option {flag:?}"))),
        }
        at += 2;
    }
    let config = Configuration::read(&required(config, "--config")?)?;
    let variable = required(passphrase_env, "--passphrase-env")?;
    let passphrase = std::env::var(&variable)
        .map_err(|_| Refused(format!("environment variable {variable} is not set")))?;
    let code = code_env
        .map(|variable| {
            std::env::var(&variable)
                .map_err(|_| Refused(format!("environment variable {variable} is not set")))
        })
        .transpose()?;
    let credential = Credential::new(config.owner_credential());
    match action {
        "set" if code.is_none() => {
            credential.set_passphrase(&passphrase)?;
            println!("{}", credential.path().display());
        }
        "set" => return Err(Refused("owner set does not take --code-env".into())),
        "token" => println!(
            "{}",
            credential.login_with_code(&passphrase, code.as_deref(), "bearer", "mentis CLI")?
        ),
        other => return Err(Refused(format!("unknown owner action {other:?}"))),
    }
    Ok(0)
}

fn container_command(args: &[String]) -> Result<u8, Refused> {
    if !args.is_empty() {
        return Err(Refused(
            "container takes its settings from MENTIS_* environment variables".into(),
        ));
    }
    let application_root = PathBuf::from(
        std::env::var_os("MENTIS_APPLICATION_ROOT").unwrap_or_else(|| "/opt/mentis".into()),
    );
    let state = PathBuf::from(
        std::env::var_os("MENTIS_STATE_ROOT").unwrap_or_else(|| "/var/lib/mentis".into()),
    );
    let mode = Mode::parse(&std::env::var("MENTIS_MODE").unwrap_or_else(|_| "standalone".into()))?;
    if mode.has_node() {
        return Err(Refused(
            "the Brain container is standalone or central-server; run an execution node on its host"
                .into(),
        ));
    }
    let port = std::env::var("MENTIS_PORT")
        .unwrap_or_else(|_| "8760".into())
        .parse()
        .map_err(|_| Refused("MENTIS_PORT needs a number from 1 through 65535".into()))?;
    // Loopback is the native standalone default. A container has its own network namespace, so
    // it must listen on that namespace and Docker/Podman decides which host interfaces publish it.
    let host = Some(std::env::var("MENTIS_HOST").unwrap_or_else(|_| "0.0.0.0".into()));
    let public_origin = std::env::var("MENTIS_PUBLIC_ORIGIN").ok();
    let layout = Layout::new(
        application_root,
        Some(state.join("config")),
        Some(state),
        false,
    )?;
    let config = Configuration::new(mode, layout, host, port, public_origin, None)?;
    config.write()?;
    let status = start(&config)?;
    Ok(status.code().unwrap_or(1) as u8)
}

fn install_command(args: &[String]) -> Result<u8, Refused> {
    let mut package = None;
    let mut root = None;
    let mut mode = None;
    let mut configuration = None;
    let mut data = None;
    let mut host = None;
    let mut port = 8760u16;
    let mut public_origin = None;
    let mut server_origin = None;
    let mut portable = false;
    let mut at = 0;
    while at < args.len() {
        let flag = args[at].as_str();
        if flag == "--portable" {
            portable = true;
            at += 1;
            continue;
        }
        let value = args
            .get(at + 1)
            .ok_or_else(|| Refused(format!("{flag} needs a value")))?
            .clone();
        match flag {
            "--package" => package = Some(PathBuf::from(value)),
            "--root" => root = Some(PathBuf::from(value)),
            "--mode" => mode = Some(Mode::parse(&value)?),
            "--config" => configuration = Some(PathBuf::from(value)),
            "--data" => data = Some(PathBuf::from(value)),
            "--host" => host = Some(value),
            "--port" => {
                port = value
                    .parse()
                    .map_err(|_| Refused("--port needs a number from 1 through 65535".into()))?
            }
            "--public-origin" => public_origin = Some(value),
            "--server" => server_origin = Some(value),
            _ => return Err(Refused(format!("unknown option {flag:?}"))),
        }
        at += 2;
    }
    let package = required(package, "--package")?;
    let root = required(root, "--root")?;
    let mode = required(mode, "--mode")?;
    let layout = Layout::new(root, configuration, data, portable)?;
    let config = Configuration::new(mode, layout, host, port, public_origin, server_origin)?;
    install(&package, &config)?;
    println!("{}", config.layout.config_file().display());
    Ok(0)
}

fn one_path(args: &[String], flag: &str) -> Result<PathBuf, Refused> {
    if let [given, path] = args
        && given == flag
    {
        return Ok(PathBuf::from(path));
    }
    Err(Refused(format!("this command needs exactly {flag} FILE")))
}

fn required<T>(value: Option<T>, name: &str) -> Result<T, Refused> {
    value.ok_or_else(|| Refused(format!("{name} is required")))
}

#[allow(dead_code)]
fn _is_file(path: &Path) -> bool {
    path.is_file()
}
