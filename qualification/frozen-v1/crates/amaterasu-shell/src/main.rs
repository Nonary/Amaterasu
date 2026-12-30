//! Frozen bootstrap. No product verbs, providers, routes, transports,
//! platform integrations, credentials, update discovery or fallback policy.
#![cfg_attr(all(windows, feature = "windowless"), windows_subsystem = "windows")]
mod load;
mod store;
mod supervise;
mod trust;

use sha2::{Digest, Sha256};
use std::{env, path::Path};
use store::{Locked, Store};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn control(locked: &mut Locked<'_>, args: &[String]) -> Result<()> {
    match args {
        [action] if action == "status" => (),
        [action, path, rest @ ..] if action == "inspect" && rest.len() <= 1 => {
            let (active, next, _) = locked.inspect(Path::new(path), rest.first())?;
            println!(
                "{}",
                serde_json::json!({
                    "changed": active.changes(&next),
                    "next": next,
                    "active": active,
                })
            );
            return Ok(());
        }
        [action, path, rest @ ..] if action == "stage" && rest.len() <= 1 => {
            locked.stage(Path::new(path), rest.first())?
        }
        [action, path] if action == "rotate" => locked.rotate(Path::new(path))?,
        [action, rest @ ..] if action == "rollback" && rest.len() <= 1 => {
            locked.rollback(rest.first())?
        }
        _ => {
            return Err("generation status | inspect DIRECTORY [ID] | stage DIRECTORY [ID] | rotate DIRECTORY | rollback [ID]".into());
        }
    }
    let state = &locked.state;
    let check = |envelope| locked.store.checked(&locked.root, envelope);
    let active = check(&state.current)?;
    let pending = state.pending.as_ref().map(check).transpose()?;
    let previous = state
        .previous
        .as_ref()
        .map(|p| locked.root.verify(p, None))
        .transpose()?;
    println!(
        "{}",
        serde_json::json!({
            "root": locked.root.version,
            "sequence_floor": state.high,
            "active": active,
            "pending": pending,
            "failed": state.failed,
            "previous": previous.as_ref().map(|g| g.sequence),
            "reversible": pending.as_ref().or(previous.as_ref()).map(|g| active.changes(g)),
        })
    );
    Ok(())
}

fn run() -> Result<i32> {
    let args: Vec<_> = env::args().skip(1).collect();
    let store = Store::open()?;
    if let [command, parent, ticket, rest @ ..] = args.as_slice()
        && command == "--generation-trial"
    {
        return supervise::child(&store, parent, ticket, rest);
    }
    #[cfg(windows)]
    if let Some((graph, _lease)) = store.reader()? {
        if args.first().is_some_and(|verb| verb == "generation") {
            return Err("machine generation control requires an administrator".into());
        }
        return load::run(&store, &graph, &args, None);
    }
    let mut locked = store.lock()?;
    if let [command, rest @ ..] = args.as_slice()
        && command == "generation"
    {
        control(&mut locked, rest)?;
        return Ok(0);
    }
    let graph = locked.current()?;
    if graph.entry().activates(&args)
        && let Some(candidate) = &locked.state.pending
    {
        match store
            .checked(&locked.root, candidate)
            .and_then(|next| graph.transition(&next))
        {
            Ok(()) if graph.entry().attached == Some(true) => {
                return supervise::attached(locked, &args);
            }
            Ok(()) => return supervise::activate(locked, &args),
            Err(error) => {
                eprintln!(
                    "Pending generation is unusable ({error}). Retaining the verified selection."
                );
                locked.reject()?;
            }
        }
    }
    let _lease = store.lease(&graph)?;
    drop(locked);
    load::run(&store, &graph, &args, None)
}

fn main() {
    let code = run().unwrap_or_else(|e| {
        eprintln!("Bootstrap failed: {e}");
        1
    });
    std::process::exit(code);
}
