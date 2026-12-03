//! `mentis brain ...`. `status`, `verify` and `inspect` answer as `python -m mentis.brain` does,
//! with its exit statuses: 0 done, 1 checked and found wanting, 2 refused, 3 failed.

use mentis_install::{Configuration, Refused, initialize_new_brain};
use mentis_record::pyjson::{self, Py};
use mentis_record::{Brain, NoAnswer, abspath, brain_inspect, brain_status, brain_verify, migrate};
use std::path::{Path, PathBuf};

const NEEDS: &str = "brain needs create --config FILE, migrate or status or verify with --config \
                     FILE or --brain DIR, or inspect DIR [--json]";

pub fn run(args: &[String]) -> Result<u8, Refused> {
    let Some(action) = args.first().map(String::as_str) else {
        return Err(Refused(NEEDS.into()));
    };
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
