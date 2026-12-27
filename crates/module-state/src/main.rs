//! Host/operator entry point. The pinned public key and ID are trusted inputs.
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use vibeshine_module_state::{
    Database, Error, MAX_MANIFEST_BYTES, VerifiedModule, package_worker, permissions,
    read_regular_file, signing_message,
};

#[cfg(any(target_os = "linux", windows))]
use vibeshine_module_state::session_config;

struct StagedPackage(PathBuf);

impl Drop for StagedPackage {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("worker"));
        let _ = fs::remove_dir(&self.0);
    }
}

fn write_package(output: &Path, package: &[u8]) -> io::Result<()> {
    let parent = output.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "expected a worker output file")
    })?;
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    for attempt in 0..32 {
        let path = parent.join(format!(
            ".vibeshine-package-{}-{attempt}",
            std::process::id()
        ));
        match builder.create(&path) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            result => result?,
        }
        let staged = StagedPackage(path);
        let file = staged.0.join("worker");
        let mut writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)?;
        writer.write_all(package)?;
        writer.sync_all()?;
        drop(writer);
        // Staging beside the destination keeps both names on the same
        // filesystem. Linking publishes the complete image without replacing.
        return fs::hard_link(&file, output);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no unused worker staging directory",
    ))
}

fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        #[cfg(any(target_os = "linux", windows))]
        [mode, config] if mode == "lock-interfaces" => {
            println!("{}", serde_json::to_string_pretty(&session_config::release_lock(Path::new(config))?)?);
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode, database, config, flags @ ..] if mode == "run-interfaces" => {
            let (trust, trailing) = permissions::RootTrust::parse_prefix(flags)?;
            if !trailing.is_empty() {
                return Err("unexpected run-interfaces argument".into());
            }
            let logs = init_logs(Path::new(database))?;
            let result = session_config::run_with_trust(Path::new(database), Path::new(config), &trust);
            let _ = logs.flush();
            result?;
        },
        #[cfg(target_os = "linux")]
        [mode, uid] if mode == "protect-core" => vibeshine_module_state::protected::linux::serve_core(uid.parse()?)?,
        #[cfg(target_os = "linux")]
        [mode, uid, id, key] if mode == "protect-module" => vibeshine_module_state::protected::linux::serve_module(uid.parse()?, id, &std::fs::read_to_string(key)?)?,
        [mode, worker, output] if mode == "package-worker" => {
            let worker = VerifiedModule::read_artifact(Path::new(worker))?;
            let package = package_worker(worker, br#"{"version":3,"drivers":[]}"#)?;
            write_package(Path::new(output), &package)?;
        }
        [mode, worker, manifest, output] if mode == "package-worker" => {
            let manifest = read_regular_file(Path::new(manifest), MAX_MANIFEST_BYTES)?;
            let worker = VerifiedModule::read_artifact(Path::new(worker))?;
            let package = package_worker(worker, &manifest)?;
            write_package(Path::new(output), &package)?;
        }
        #[cfg(windows)]
        [mode] if mode == "list-display-targets" => {
            let outputs = vibeshine_module_state::interfaces::display::active_targets()?;
            println!("{}",serde_json::to_string_pretty(&outputs)?);
        }
        [mode, database] if mode == "list-permissions" => {
            let reviews=permissions::list(&Database::open(Path::new(database))?)?;
            println!("{}",serde_json::to_string_pretty(&reviews)?);
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode, database, decision, consent] if mode == "approve-root" && consent == "--accept-full-trust" => {
            let choice = serde_json::from_slice(&read_regular_file(Path::new(decision), 128 * 1024)?)?;
            let approval = permissions::approve_root(&Database::open(Path::new(database))?, choice)?;
            eprintln!("Full machine access approved. The native plugin runs outside the sandbox. Revocation cannot undo system changes.");
            println!("{}",serde_json::to_string_pretty(&approval)?);
        }
        [mode, database, decision] if mode == "decide-permissions" => {
            let choice=serde_json::from_slice(&read_regular_file(Path::new(decision), 128 * 1024)?)?;
            let result=permissions::decide_local(&Database::open(Path::new(database))?,choice)?;
            println!("{}",serde_json::to_string_pretty(&result)?);
        }
        #[cfg(target_os = "linux")]
        [mode, database, config] if mode == "review-encoder" => {
            use vibeshine_module_state::{PluginSettings, interfaces::SignedEncoderProvider};
            let settings = PluginSettings::new(Database::open(Path::new(database))?);
            let (_, provider) = SignedEncoderProvider::from_config(settings, None, Path::new(config))?;
            let review = provider.for_playback()?.review()?;
            println!("{}", serde_json::to_string_pretty(&review)?);
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode,database,config] if mode=="review-interfaces" => {
            let reviews=session_config::review(&Database::open(Path::new(database))?,Path::new(config))?;
            println!("{}",serde_json::to_string_pretty(&reviews)?);
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode, database, id, key, signature, artifact] if matches!(mode.as_str(),"review-worker"|"review-protected") => {
            let module=VerifiedModule::verify_files(id, Path::new(key), Path::new(artifact), Path::new(signature))?;
            let review=module.review_standalone(&Database::open(Path::new(database))?,mode=="review-protected")?;
            println!("{}",serde_json::to_string_pretty(&review)?);
        }
        [mode, id, key, signature, artifact] if mode == "inspect-worker" => {
            let report = VerifiedModule::inspect_files(
                id, Path::new(key), Path::new(artifact), Path::new(signature)
            )?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        [mode, id, artifact] if mode == "signing-input" => {
            let data = VerifiedModule::read_artifact(Path::new(artifact))?;
            io::stdout().lock().write_all(&signing_message(id, &data)?)?;
        }
        [mode, database, id, pinned_key, signature, artifact] if matches!(mode.as_str(), "run" | "run-protected" | "purge") => {
            let logs = if mode != "purge" {
                Some(init_logs(Path::new(database))?)
            } else {
                None
            };
            let result = (|| -> Result<(), Error> {
                let module = VerifiedModule::verify_files(
                    id, Path::new(pinned_key), Path::new(artifact), Path::new(signature)
                )?;
                let db = Database::open(Path::new(database))?;
                match mode.as_str() {
                    "run" => module.run(&db)?,
                    "purge" => db.remove_module_data(&module)?,
                    #[cfg(target_os = "linux")]
                    "run-protected" => module.run_with_protected_state(&db)?,
                    _ => return Err("protected native workers require Linux".into()),
                }
                Ok(())
            })();
            if let Some(logs) = logs {
                let _ = logs.flush();
            }
            result?;
        }
        _ => return Err("usage: vibeshine-module-state list-display-targets (Windows) | list-permissions DATABASE | decide-permissions DATABASE DECISION.json | approve-root DATABASE DECISION.json --accept-full-trust | review-encoder DATABASE CONFIG.json (Linux playback) | review-interfaces DATABASE SESSION.json | {review-worker|review-protected} DATABASE MODULE_ID PINNED_PUBLIC_KEY.pem SIGNATURE WORKER | package-worker WORKER [MANIFEST.json] OUTPUT | inspect-worker MODULE_ID PINNED_PUBLIC_KEY.pem SIGNATURE WORKER | lock-interfaces SESSION.json | run-interfaces DATABASE SESSION.json [--trust-root-plugin PIN]... | signing-input MODULE_ID WORKER | protect-core SERVICE_UID | protect-module SERVICE_UID MODULE_ID PINNED_PUBLIC_KEY.pem | {run|run-protected|purge} DATABASE MODULE_ID PINNED_PUBLIC_KEY.pem SIGNATURE WORKER".into()),
    }
    Ok(())
}

fn init_logs(database: &Path) -> Result<vibeshine_module_state::logging::LogStore, Error> {
    let logs = vibeshine_module_state::logging::LogStore::new(
        vibeshine_module_state::log_directory(database),
    )?;
    if let Ok(db) = Database::open(database) {
        vibeshine_module_state::apply_saved_log_level(&db, &logs);
    }
    let sink = logs.clone();
    vibeshine_module_state::set_diagnostic_factory(move |owner| sink.logger(owner))
        .map_err(io::Error::other)?;
    Ok(logs)
}
