//! `mentis brain ...`. `status`, `verify` and `inspect` answer as `python -m mentis.brain` does,
//! with its exit statuses: 0 done, 1 checked and found wanting, 2 refused, 3 failed.

use mentis_install::bootstrap::{Setup, bootstrap};
use mentis_install::{Configuration, Refused, initialize_new_brain};
use mentis_record::pyjson::{self, Py};
use mentis_record::{
    Brain, NoAnswer, OpenRefused, abspath, brain_inspect, brain_status, brain_verify, migrate,
    schema_status,
};
use std::path::{Path, PathBuf};

const NEEDS: &str = "brain needs create --config FILE, migrate or status or verify with --config \
                     FILE or --brain DIR, or inspect DIR [--json]";

pub fn run(args: &[String]) -> Result<u8, Refused> {
    let Some(action) = args.first().map(String::as_str) else {
        return Err(Refused(NEEDS.into()));
    };
    if action == "bootstrap" {
        return seed(&args[1..]);
    }
    if !matches!(
        action,
        "create" | "migrate" | "status" | "verify" | "inspect"
    ) {
        return Err(Refused(NEEDS.into()));
    }
    let mut root = None;
    let mut json = false;
    let mut at = 1;
    while at < args.len() {
        let given = args[at].as_str();
        let named = match given {
            "--json" if action == "inspect" => {
                json = true;
                at += 1;
                continue;
            }
            "--config" => {
                let path = args.get(at + 1).ok_or_else(|| Refused(NEEDS.into()))?;
                at += 2;
                let config = Configuration::read(Path::new(path))?;
                config
                    .brain()
                    .ok_or_else(|| Refused(format!("{:?} mode has no Brain", config.mode)))?
            }
            "--brain" if action != "create" => {
                let path = args.get(at + 1).ok_or_else(|| Refused(NEEDS.into()))?;
                at += 2;
                PathBuf::from(path)
            }
            // Python names the folder alone.
            folder
                if !folder.starts_with("--")
                    && matches!(action, "status" | "verify" | "inspect") =>
            {
                at += 1;
                PathBuf::from(folder)
            }
            _ => return Err(Refused(NEEDS.into())),
        };
        if root.replace(named).is_some() {
            return Err(Refused(NEEDS.into()));
        }
    }
    let root = root.ok_or_else(|| Refused(NEEDS.into()))?;
    match action {
        "create" => {
            let created = Brain::create(&root).map_err(|why| Refused(why.to_string()))?;
            let (owner, conversation) = initialize_new_brain(&root)?;
            println!(
                "{}",
                serde_json::json!({"corpus_id": created.corpus_id, "owner": owner, "conversation": conversation})
            );
            Ok(0)
        }
        "migrate" => {
            let changed = migrate(&root).map_err(|why| Refused(why.to_string()))?;
            println!(
                "{}",
                serde_json::json!({"applied": changed.applied, "from_version": changed.from_version, "to_version": changed.to_version, "upgrade_id": changed.upgrade_id})
            );
            Ok(0)
        }
        "inspect" => {
            let found = brain_inspect(&root);
            if json {
                println!("{}", pyjson::dumps_indented(&found.answer, 1));
            } else {
                println!("{}", found.words);
            }
            Ok(if found.usable { 0 } else { 2 })
        }
        "status" => Ok(said(action, brain_status(&abspath(&root)))),
        _ => Ok(said(action, brain_verify(&abspath(&root)))),
    }
}

const SEEDS: &str = "brain bootstrap needs (--config FILE|--brain DIR|DIR) --owner @alias \
                     [--runtime NAME] [--check] [--no-tour] [--update-tour]";

/// `python -m mentis.bootstrap`, on a Brain `brain create` made: 0 done, 1 refused.
fn seed(args: &[String]) -> Result<u8, Refused> {
    let usage = || Refused(SEEDS.into());
    let mut root = None;
    let mut owner = None;
    let mut setup = Setup::default();
    let mut at = 0;
    while at < args.len() {
        let given = args[at].as_str();
        let mut value = || {
            at += 1;
            args.get(at).cloned().ok_or_else(usage)
        };
        let named = match given {
            "--config" => {
                let config = Configuration::read(Path::new(&value()?))?;
                Some(
                    config
                        .brain()
                        .ok_or_else(|| Refused(format!("{:?} mode has no Brain", config.mode)))?,
                )
            }
            "--brain" => Some(PathBuf::from(value()?)),
            "--owner" => {
                owner = Some(value()?);
                None
            }
            "--runtime" => {
                setup.runtime = Some(value()?);
                None
            }
            "--check" => {
                setup.check = true;
                None
            }
            "--no-tour" => {
                setup.no_tour = true;
                None
            }
            "--update-tour" => {
                setup.update_tour = true;
                None
            }
            folder if !folder.starts_with("--") => Some(PathBuf::from(folder)),
            _ => return Err(usage()),
        };
        if let Some(named) = named
            && root.replace(named).is_some()
        {
            return Err(usage());
        }
        at += 1;
    }
    // The owner a created Brain has is reused, as Python reuses it; the alias is still asked.
    let (Some(root), Some(_)) = (root, owner) else {
        return Err(usage());
    };
    let root = abspath(&root);
    let answer = match schema_status(&root) {
        Err(OpenRefused::Missing { .. }) => Err(Refused(format!(
            "no Brain at {}: create it with `mentis brain create --config <configuration file>`",
            root.display()
        ))),
        _ => bootstrap(&root, &setup),
    };
    match answer {
        Ok(answer) => {
            println!("{}", pyjson::dumps_indented(&answer, 2));
            Ok(0)
        }
        Err(Refused(why)) => {
            eprintln!("bootstrap refused: {why}");
            Ok(1)
        }
    }
}

fn said(action: &str, answer: Result<(Py, bool), NoAnswer>) -> u8 {
    match answer {
        Ok((answer, good)) => {
            println!("{}", pyjson::dumps_indented(&answer, 2));
            u8::from(!good)
        }
        Err(NoAnswer::Refused(why)) => {
            eprintln!("{action} refused: {why}");
            2
        }
        Err(NoAnswer::Failed(why)) => {
            eprintln!("{why}");
            1
        }
    }
}
