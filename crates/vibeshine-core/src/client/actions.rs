//! Host execution of operator-authored commands. Providers
//! select capabilities and property bindings. They cannot supply shell text.

pub type Environment = std::collections::BTreeMap<String, String>;

pub fn set_status(env: &mut Environment, status: &str) {
    for (key, value) in env {
        if key.ends_with("_APP_STATUS") {
            *value = status.into();
        }
    }
}
use serde::Deserialize;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use vibeshine_sdk::{
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    session::{Phase, SessionEvent, SessionHooks},
    stream::ProviderResult,
};

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ServerCommand {
    #[serde(alias = "cmd_name")]
    pub name: String,
    #[serde(alias = "cmd_val")]
    pub cmd: String,
    #[serde(default)]
    elevated: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientCommand {
    pub cmd: String,
    #[serde(default)]
    elevated: bool,
}

impl ClientCommand {
    pub fn valid(&self) -> bool {
        !self.elevated && valid_command(&self.cmd)
    }
}

fn valid_command(cmd: &str) -> bool {
    !cmd.trim().is_empty() && cmd.len() <= 2048 && !cmd.contains('\0')
}

pub fn commands(value: &str) -> Option<Vec<ServerCommand>> {
    let commands: Vec<ServerCommand> = serde_json::from_str(value).ok()?;
    (commands.len() <= 256
        && commands.iter().all(|c| {
            !c.elevated
                && valid_command(&c.cmd)
                && !c.name.trim().is_empty()
                && c.name.len() <= 128
                && !c.name.chars().any(char::is_control)
        }))
    .then_some(commands)
}

/// The host supplies an execution capability bound to one pairing and PLAY.
/// This listener never receives transport bytes or a command from the client.
pub struct ConnectionHooks<F> {
    run: F,
    connect: Vec<ClientCommand>,
    disconnect: Vec<ClientCommand>,
    environment: Environment,
    connected: bool,
    logger: Logger,
}

impl<F: Fn(&str, &Environment, bool) -> ProviderResult<()>> ConnectionHooks<F> {
    pub fn new(
        run: F,
        connect: Vec<ClientCommand>,
        disconnect: Vec<ClientCommand>,
        environment: Environment,
        logger: Logger,
    ) -> Self {
        Self {
            run,
            connect,
            disconnect,
            environment,
            logger,
            connected: false,
        }
    }

    fn transition(&mut self, connected: bool) -> Option<Decision> {
        if connected == self.connected {
            return None;
        }
        self.connected = connected;
        let (commands, status) = if connected {
            (&self.connect, "RUNNING")
        } else {
            (&self.disconnect, "PAUSING")
        };
        set_status(&mut self.environment, status);
        let mut changed = None;
        for command in commands {
            if !command.valid() || (self.run)(&command.cmd, &self.environment, connected).is_err() {
                changed = Some(Decision::explained(
                    &self.logger,
                    Warning::new(
                        "Client client action unavailable",
                        "The configured command was invalid, revoked or could not start",
                        "The host skips this action and continues the remaining connection actions",
                    )
                    .for_operation("client.connection", FailureAction::Degrade),
                ));
            }
        }
        changed
    }
}

impl<F: Fn(&str, &Environment, bool) -> ProviderResult<()> + Send + 'static> SessionHooks
    for ConnectionHooks<F>
{
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        let changed = match event.phase {
            Phase::Connected => self.transition(true),
            Phase::Paused | Phase::Ended | Phase::Aborted => self.transition(false),
            _ => None,
        };
        *decision = changed.unwrap_or_else(Decision::fulfilled);
        Ok(())
    }
    fn cleanup(&mut self) -> vibeshine_sdk::lifecycle::CleanupResult {
        self.transition(false);
        Ok(())
    }
}

/// An application action runs only when a retained desktop pauses or resumes.
/// Its lifetime is independent of the client's connect/disconnect shortcuts.
#[derive(Clone, Deserialize, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct StateCommand {
    #[serde(rename = "do")]
    pub resume: String,
    #[serde(rename = "undo")]
    pub pause: String,
    elevated: bool,
}

pub fn state_commands(value: &serde_json::Value) -> Option<Vec<StateCommand>> {
    let list = Vec::<StateCommand>::deserialize(value).ok()?;
    (list.len() <= 16
        && list.iter().all(|c| {
            !c.elevated
                && [&c.resume, &c.pause]
                    .iter()
                    .all(|s| s.is_empty() || valid_command(s))
        }))
    .then_some(list)
}

/// Count viewers of the same game across distinct transport generations.
/// Connection commands run for every device. State commands run once per
/// transition between an idle game and one with viewers.
#[derive(Clone, Default)]
pub struct Playback(Arc<AtomicUsize>);

pub struct ApplicationHooks<F> {
    playback: Playback,
    run: F,
    commands: Vec<StateCommand>,
    environment: Environment,
    connected: bool,
    logger: Logger,
}

impl<F> Drop for ApplicationHooks<F> {
    fn drop(&mut self) {
        if self.connected {
            self.playback.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl<F> ApplicationHooks<F> {
    pub fn sharing(mut self, playback: Playback) -> Self {
        self.playback = playback;
        self
    }

    pub fn new(
        run: F,
        commands: Vec<StateCommand>,
        environment: Environment,
        logger: Logger,
    ) -> Self {
        Self {
            playback: Playback::default(),
            run,
            commands,
            environment,
            connected: false,
            logger,
        }
    }
}

impl<F: Fn(Vec<String>, &Environment) -> ProviderResult<()> + Send + 'static> SessionHooks
    for ApplicationHooks<F>
{
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        let resume = match event.phase {
            Phase::Connected if !self.connected => {
                self.connected = true;
                if self.playback.0.fetch_add(1, Ordering::AcqRel) != 0 || !event.stream.resuming {
                    return decision.fulfill(Ok(()));
                }
                true
            }
            Phase::Paused | Phase::Ended | Phase::Aborted if self.connected => {
                self.connected = false;
                if self.playback.0.fetch_sub(1, Ordering::AcqRel) != 1
                    || event.phase != Phase::Paused
                {
                    return decision.fulfill(Ok(()));
                }
                false
            }
            _ => return decision.fulfill(Ok(())),
        };
        set_status(
            &mut self.environment,
            if resume { "RESUMING" } else { "PAUSING" },
        );
        let actions: Vec<_> = self
            .commands
            .iter()
            .map(|c| if resume { &c.resume } else { &c.pause })
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        if !actions.is_empty() && (self.run)(actions, &self.environment).is_err() {
            *decision = Decision::explained(
                &self.logger,
                Warning::new(
                    "Client application actions unavailable",
                    "The host could not schedule the configured transition commands",
                    "The application state changes without the optional commands",
                )
                .for_operation("client.application", FailureAction::Degrade),
            );
            return Ok(());
        }
        decision.fulfill(Ok(()))
    }
}
