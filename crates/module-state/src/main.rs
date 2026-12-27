//! Host/operator entry point. The pinned public key and ID are trusted inputs.
// Link the embedded C API. All SDK operations go through its Rust binding.
extern crate streaming_abi as _;

use serde_json::{Value, json};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use streaming_sdk::Endpoint;

type Error = Box<dyn std::error::Error + Send + Sync>;

const USAGE: &str = concat!(
    "usage: vibeshine-module-state ",
    "list-display-targets (Windows) | ",
    "list-permissions DATABASE | ",
    "decide-permissions DATABASE DECISION.json | ",
    "approve-root DATABASE DECISION.json --accept-full-trust | ",
    "review-encoder DATABASE CONFIG.json (Linux playback) | ",
    "review-interfaces DATABASE SESSION.json | ",
    "{review-worker|review-protected} DATABASE MODULE_ID PINNED_PUBLIC_KEY.pem SIGNATURE WORKER | ",
    "package-worker WORKER [MANIFEST.json] OUTPUT | ",
    "inspect-worker MODULE_ID PINNED_PUBLIC_KEY.pem SIGNATURE WORKER | ",
    "lock-interfaces SESSION.json | ",
    "run-interfaces DATABASE SESSION.json [--trust-root-plugin PIN]... | ",
    "signing-input MODULE_ID WORKER | ",
    "protect-core SERVICE_UID | ",
    "protect-module SERVICE_UID MODULE_ID PINNED_PUBLIC_KEY.pem | ",
    "{run|run-protected|purge} DATABASE MODULE_ID PINNED_PUBLIC_KEY.pem SIGNATURE WORKER",
);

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

fn open(domain: &str, config: Value) -> Result<Endpoint, Error> {
    Ok(Endpoint::open(domain, &serde_json::to_vec(&config)?)?)
}

fn database_path(path: &str) -> Result<String, Error> {
    std::path::absolute(path)?
        .into_os_string()
        .into_string()
        .map_err(|_| "expected a UTF-8 database path".into())
}

fn print_json(bytes: &[u8]) -> Result<(), Error> {
    let value: Value = serde_json::from_slice(bytes)?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &value)?;
    writeln!(stdout)?;
    Ok(())
}

fn package(worker: &str, manifest: Option<&str>, output: &str) -> Result<(), Error> {
    let mut packages = open("packages", json!({"files":{"executable":worker}}))?;
    let bytes = packages.call("module.package_files", &serde_json::to_vec(&manifest)?)?;
    write_package(Path::new(output), &bytes)?;
    Ok(())
}

fn files(id: &str, key: &str, signature: &str, artifact: &str) -> Value {
    json!({"id":id, "pinned_key":key, "signature":signature, "executable":artifact})
}

// Authenticate the exact image before opening or creating the operator's database.
// The same handle retains that image for review, launch or deletion.
fn verified(database: &str, files: Value) -> Result<(Endpoint, Value), Error> {
    let mut packages = open("packages", json!({"files":files, "local_operator":true}))?;
    let metadata = serde_json::from_slice(&packages.call("module.verify_files", b"")?)?;
    packages.call_json::<()>("database.open", &database)?;
    Ok((packages, metadata))
}

fn decide(database: &str, decision: &str, method: &str) -> Result<Vec<u8>, Error> {
    let mut packages = open("packages", json!({"local_operator":true}))?;
    let request = json!({"path":decision, "limit":128 * 1024});
    let bytes = packages.call("file.read", &serde_json::to_vec(&request)?)?;
    // Preserve the original bytes so duplicate fields cannot be silently overwritten.
    packages.call("permissions.validate", &bytes)?;
    packages.call_json::<()>("database.open", &database_path(database)?)?;
    Ok(packages.call(method, &bytes)?)
}

fn with_logs(database: &str, run: impl FnOnce() -> Result<(), Error>) -> Result<(), Error> {
    let logs = streaming_sdk::logs::LogStore::for_database(database)?;
    // An unreadable preference leaves the store at Info. Flush even failed runs
    // without replacing their outcome with the logger's cleanup result.
    vibeshine_module_state::apply_saved_log_level(Path::new(database), &logs);
    logs.install_factory()?;
    let result = run();
    let _ = logs.flush();
    result
}

fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        #[cfg(any(target_os = "linux", windows))]
        [mode, config] if mode == "lock-interfaces" => {
            let mut packages = open("packages", json!({"session":{"path":config}}))?;
            print_json(&packages.call("session.release_lock", b"")?)?;
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode, database, config, flags @ ..] if mode == "run-interfaces" => {
            // Only startup arguments from this operator invocation can grant trust.
            // Validate them before touching the database or starting the log store.
            let mut packages = open(
                "packages",
                json!({
                    "local_operator":true, "session":{"path":config, "startup_args":flags}
                }),
            )?;
            let database = database_path(database)?;
            with_logs(&database, || {
                packages.call_json::<()>("database.open", &database)?;
                packages.call("session.run", b"")?;
                Ok(())
            })?;
        }
        #[cfg(target_os = "linux")]
        [mode, uid] if mode == "protect-core" => {
            let mut packages = open("packages", json!({"local_operator":true}))?;
            packages.call_json::<()>("protected.serve_core", &uid.parse::<u32>()?)?;
        }
        #[cfg(target_os = "linux")]
        [mode, uid, id, key] if mode == "protect-module" => {
            let mut packages = open("packages", json!({"local_operator":true}))?;
            packages.call_json::<()>(
                "protected.serve_module",
                &json!({
                    "uid":uid.parse::<u32>()?, "id":id, "pinned_key":key
                }),
            )?;
        }
        [mode, worker, output] if mode == "package-worker" => package(worker, None, output)?,
        [mode, worker, manifest, output] if mode == "package-worker" => {
            package(worker, Some(manifest), output)?;
        }
        #[cfg(windows)]
        [mode] if mode == "list-display-targets" => {
            let mut packages = open("packages", json!({}))?;
            print_json(&packages.call("display.active_targets", b"")?)?;
        }
        [mode, database] if mode == "list-permissions" => {
            let mut packages = open("packages", json!({"database":database_path(database)?}))?;
            print_json(&packages.call("permissions.list", b"")?)?;
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode, database, decision, consent]
            if mode == "approve-root" && consent == "--accept-full-trust" =>
        {
            let approval = decide(database, decision, "permissions.approve_root")?;
            eprintln!(
                "Full machine access approved. The native plugin runs outside the sandbox. Revocation cannot undo system changes."
            );
            print_json(&approval)?;
        }
        [mode, database, decision] if mode == "decide-permissions" => {
            print_json(&decide(database, decision, "permissions.decide_local")?)?;
        }
        #[cfg(target_os = "linux")]
        [mode, database, config] if mode == "review-encoder" => {
            let mut packages = open("packages", json!({"database":database_path(database)?}))?;
            print_json(&packages.call("encoder.review", &serde_json::to_vec(config)?)?)?;
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode, database, config] if mode == "review-interfaces" => {
            let mut packages = open(
                "packages",
                json!({
                    "database":database_path(database)?, "session":{"path":config}
                }),
            )?;
            print_json(&packages.call("session.review", b"")?)?;
        }
        #[cfg(any(target_os = "linux", windows))]
        [mode, database, id, key, signature, artifact]
            if matches!(mode.as_str(), "review-worker" | "review-protected") =>
        {
            let (mut packages, _) = verified(
                &database_path(database)?,
                files(id, key, signature, artifact),
            )?;
            let protected = mode == "review-protected";
            print_json(&packages.call("module.review", &serde_json::to_vec(&protected)?)?)?;
        }
        [mode, id, key, signature, artifact] if mode == "inspect-worker" => {
            let mut packages = open(
                "packages",
                json!({"files":files(id,key,signature,artifact)}),
            )?;
            print_json(&packages.call("module.inspect_files", b"")?)?;
        }
        [mode, id, artifact] if mode == "signing-input" => {
            let mut packages = open("packages", json!({"files":{"id":id,"executable":artifact}}))?;
            let data = packages.call("module.read_artifact", b"")?;
            io::stdout()
                .lock()
                .write_all(&packages.call("module.signing_message", &data)?)?;
        }
        [mode, database, id, key, signature, artifact] if mode == "purge" => {
            let (mut packages, metadata) = verified(
                &database_path(database)?,
                files(id, key, signature, artifact),
            )?;
            packages.call_json::<()>("database.remove_module_data", &metadata["artifact"])?;
        }
        [mode, database, id, key, signature, artifact]
            if matches!(mode.as_str(), "run" | "run-protected") =>
        {
            let database = database_path(database)?;
            with_logs(&database, || {
                let (mut packages, _) = verified(&database, files(id, key, signature, artifact))?;
                let method = match mode.as_str() {
                    "run" => "module.run",
                    #[cfg(target_os = "linux")]
                    "run-protected" => "module.run_protected",
                    _ => return Err("protected native workers require Linux".into()),
                };
                packages.call(method, b"")?;
                Ok(())
            })?;
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
