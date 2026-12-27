//! Scope sandbox consent to the operator's connected routes. All participants
//! in a route share its description, but each still needs its own approval.
use super::{Error, Session};
use data_encoding::HEXLOWER;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use vibeshine_sdk::interfaces::extensions::{HOOKS, MAJOR};

#[derive(Clone, Default)]
pub(super) struct Graph {
    raw: String,
    components: BTreeMap<String, String>,
}

pub(crate) struct Scope {
    pub digest: String,
    pub legacy: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Node<'a> {
    Worker(&'a str),
    Service(&'a str, u16),
}

fn sort_set(value: &mut Value, name: &str) {
    if let Some(items) = value.get_mut(name).and_then(Value::as_array_mut) {
        items.sort_by_cached_key(Value::to_string);
    }
}

fn normalize(entry: &mut Value) {
    // Executable bytes and the authenticated release are checked independently.
    // Keep the module ID, publisher pin, authority and configured resources.
    if entry["execution"] != "root"
        && let Some(package) = entry["package"].as_object_mut()
    {
        for name in ["executable", "signature", "updates"] {
            package.remove(name);
        }
    }
    sort_set(entry, "grants");
    if let Some(access) = entry.get_mut("access") {
        sort_set(access, "grants");
    }
    if let Some(layers) = entry.get_mut("layers").and_then(Value::as_array_mut) {
        // Layer order is part of the call path.
        for layer in layers {
            normalize(layer);
        }
    }
}

impl Graph {
    pub(super) fn scope(&self, owner: &str, native: bool) -> Scope {
        if !native
            && let Some((_, id)) = owner.rsplit_once(':')
            && let Some(digest) = self.components.get(id)
        {
            return Scope {
                digest: digest.clone(),
                legacy: Some(self.raw.clone()),
            };
        }
        // Preserve the byte-exact Root startup pin. Unknown identities also
        // fall back to the complete graph, never an empty component.
        Scope {
            digest: self.raw.clone(),
            legacy: None,
        }
    }

    pub(super) fn build(session: &Session, data: &[u8]) -> Result<Self, Error> {
        use Node::{Service, Worker};
        // The typed parser has already checked fields, shape and duplicates.
        // Keep all global restrictions, including any future policy fields.
        let mut config: Value = serde_json::from_slice(data)?;
        config.sort_all_objects();
        let mut entries = Vec::new();
        let mut rows = Vec::new();
        for provider in &session.providers {
            let mut nodes = vec![
                Service(&provider.interface, provider.major),
                Worker(&provider.package.id),
            ];
            nodes.extend(provider.layers.iter().map(|l| Worker(&l.package.id)));
            let grants = provider
                .access
                .grants
                .iter()
                .chain(provider.layers.iter().flat_map(|l| &l.access.grants));
            nodes.extend(grants.map(|g| Service(&g.interface, g.major)));
            rows.push(nodes);
        }
        for consumer in &session.consumers {
            let mut nodes = vec![Worker(&consumer.package.id)];
            nodes.extend(
                consumer
                    .grants
                    .iter()
                    .map(|g| Service(&g.interface, g.major)),
            );
            rows.push(nodes);
        }
        for kind in ["providers", "consumers"] {
            if let Some(Value::Array(items)) = config.as_object_mut().and_then(|c| c.remove(kind)) {
                for mut item in items {
                    normalize(&mut item);
                    entries.push(Sha256::digest(serde_json::to_vec(&(kind, item))?));
                }
            }
        }
        if entries.len() != rows.len() {
            return Err("inconsistent session graph".into());
        }
        // Callers, participants and privileged effects remain connected even
        // when the host supplies the intermediate service.
        for hook in &session.hooks {
            let mut nodes = vec![Service(HOOKS, MAJOR)];
            nodes.extend(
                hook.participants
                    .iter()
                    .map(|p| Service(&p.interface, p.major)),
            );
            rows.push(nodes);
        }
        for rule in session
            .delegations
            .iter()
            .chain(session.deferred_delegations.iter().map(|d| &d.rule))
        {
            let mut nodes = vec![
                Service(&rule.entry.interface, rule.entry.major),
                Service(&rule.effect.interface, rule.effect.major),
            ];
            for owner in [&rule.origin, &rule.provider] {
                if let Some((_, id)) = owner.rsplit_once(':') {
                    nodes.push(Worker(id));
                }
            }
            rows.push(nodes);
        }
        for name in ["admin_operations", "delegations", "deferred_delegations"] {
            sort_set(&mut config, name);
        }
        let mut base = Sha256::new();
        base.update(b"amaterasu.sandbox.routes.v1\0");
        base.update(serde_json::to_vec(&config)?);
        let mut neighbors = BTreeMap::<Node, Vec<usize>>::new();
        for (index, nodes) in rows.iter().enumerate() {
            for node in nodes {
                neighbors.entry(*node).or_default().push(index);
            }
        }
        let mut components = BTreeMap::new();
        while let Some((&start, _)) = neighbors.first_key_value() {
            let mut pending = vec![start];
            let mut selected = BTreeSet::new();
            let mut workers = Vec::new();
            while let Some(node) = pending.pop() {
                let Some(indices) = neighbors.remove(&node) else {
                    continue;
                };
                if let Worker(id) = node {
                    workers.push(id);
                }
                for i in indices {
                    if selected.insert(i) {
                        pending.extend(rows[i].iter().copied());
                    }
                }
            }
            let mut hash = base.clone();
            for index in selected {
                if let Some(entry) = entries.get(index) {
                    hash.update(entry);
                }
            }
            let digest = HEXLOWER.encode(&hash.finalize());
            for id in workers {
                components.insert(id.to_owned(), digest.clone());
            }
        }
        Ok(Self {
            raw: HEXLOWER.encode(&Sha256::digest(data)),
            components,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn package(id: &str) -> Value {
        json!({"id":id,"pinned_key":"publisher.pem","executable":id,"signature":"worker.sig"})
    }

    fn graph(bytes: &[u8]) -> Result<Graph, Error> {
        Graph::build(&serde_json::from_slice(bytes)?, bytes)
    }

    #[test]
    fn sandbox_ignores_formatting_unrelated_workers_and_install_paths_but_root_is_exact()
    -> Result<(), Error> {
        let mut config =
            json!({"providers":[{"interface":"test.alpha","major":1,"package":package("alpha")}]});
        let owner = "publisher:key:alpha";
        let initial = graph(&serde_json::to_vec(&config)?)?;
        let pretty = graph(&serde_json::to_vec_pretty(&config)?)?;
        assert_eq!(
            initial.scope(owner, false).digest,
            pretty.scope(owner, false).digest
        );
        assert_ne!(
            initial.scope(owner, true).digest,
            pretty.scope(owner, true).digest
        );
        assert_eq!(
            initial.scope(owner, false).legacy.unwrap(),
            initial.scope(owner, true).digest
        );
        assert!(initial.scope(owner, true).legacy.is_none());
        config["providers"][0]["package"]["executable"] = json!("alpha.2");
        config["providers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"interface":"test.beta","major":1,"package":package("beta")}));
        let disconnected = graph(&serde_json::to_vec(&config)?)?;
        assert_eq!(
            initial.components["alpha"],
            disconnected.components["alpha"]
        );
        config["providers"][1]["access"] =
            json!({"grants":[{"interface":"test.alpha","major":1,"operation":"read"}]});
        let connected = graph(&serde_json::to_vec(&config)?)?;
        assert_ne!(
            disconnected.components["alpha"],
            connected.components["alpha"]
        );
        assert_eq!(connected.components["alpha"], connected.components["beta"]);
        config["providers"][1]["package"]["pinned_key"] = json!("new.pem");
        assert_ne!(
            connected.components["alpha"],
            graph(&serde_json::to_vec(&config)?)?.components["alpha"]
        );
        Ok(())
    }

    #[test]
    fn grants_are_a_set_but_intermediaries_are_ordered() -> Result<(), Error> {
        let mut config = json!({
            "providers":[{"interface":"test.alpha","major":1,"package":package("alpha"), "layers":[
                {"package":package("first"),"operations":["read"]},
                {"package":package("second"),"operations":["read"]}
            ]}],
            "consumers":[{"package":package("client"),"grants":[
                {"interface":"test.alpha","major":1,"operation":"read"},
                {"interface":"test.beta","major":1,"operation":"write"}
            ]}]
        });
        let initial = graph(&serde_json::to_vec(&config)?)?;
        config["consumers"][0]["grants"]
            .as_array_mut()
            .unwrap()
            .reverse();
        assert_eq!(
            initial.components,
            graph(&serde_json::to_vec(&config)?)?.components
        );
        config["providers"][0]["layers"]
            .as_array_mut()
            .unwrap()
            .reverse();
        let swapped = graph(&serde_json::to_vec(&config)?)?;
        assert_ne!(initial.components["client"], swapped.components["client"]);
        Ok(())
    }
}
