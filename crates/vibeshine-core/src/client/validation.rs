//! Validate declarations before publishing any routes or authorizing effects.
use crate::Error;
use serde_json::Value;
use std::collections::BTreeSet;
use vibeshine_sdk::{client::*, interfaces::Requirement, settings::FieldKind};

pub(crate) fn public_field(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        && !matches!(
            key.to_ascii_lowercase().as_str(),
            "rikey"
                | "rikeyid"
                | "salt"
                | "pin"
                | "otp"
                | "otpauth"
                | "passphrase"
                | "clientcert"
                | "clientchallenge"
                | "serverchallengeresp"
                | "clientpairingsecret"
                | "authorization"
                | "token"
                | "password"
        )
}

pub(crate) fn public_tag(name: &str) -> bool {
    let tag = name.to_ascii_lowercase();
    !(name.len() > 64
        || !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        || tag.starts_with("pyrowave")
        || tag.starts_with("vibeshine")
        || tag.starts_with("xml")
        || matches!(
            tag.as_str(),
            "root"
                | "hostname"
                | "uniqueid"
                | "appversion"
                | "gfeversion"
                | "externalip"
                | "localip"
                | "externalport"
                | "httpsport"
                | "pairstatus"
                | "currentgame"
                | "state"
                | "mac"
                | "servercodecmodesupport"
                | "maxlumapixelshevc"
                | "app"
                | "apptitle"
                | "id"
                | "ishdrsupported"
                | "paired"
                | "sessionurl0"
                | "gamesession"
                | "resume"
                | "cancel"
        ))
}

fn valid_endpoint(path: &str) -> bool {
    Source::valid_template(path)
        && crate::http::target_route(path).1.is_none()
        && !matches!(
            path.to_ascii_lowercase().as_str(),
            "/pair"
                | "/unpair"
                | "/serverinfo"
                | "/applist"
                | "/appasset"
                | "/launch"
                | "/resume"
                | "/cancel"
                | "/pyrowave-udp-probe"
                | "/pyrowave-bandwidth-probe"
        )
}

fn session_bindings(s: &SessionBindings) -> bool {
    let title = |name: &str| {
        !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
    };
    let mut actions = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut keys = BTreeSet::new();
    !s.buttons.is_empty()
        && s.reserved_titles.len() <= 16
        && s.reserved_titles.iter().all(|name| title(name))
        && s.buttons.iter().all(|button| {
            let e = &button.entry;
            actions.insert(button.action)
                && uuid(&e.uuid)
                && e.uuid != "00000000-0000-0000-0000-000000000000"
                && names.insert(e.uuid.to_ascii_lowercase())
                && title(&e.name)
                && button.aliases.len() <= 16
                && std::iter::once(&e.id)
                    .chain(&button.aliases)
                    .all(|&id| id > 1 && id <= i32::MAX as u32 && ids.insert(id))
                && button.visibility.as_deref().is_none_or(|key| {
                    matches!(button.action, SessionAction::Input | SessionAction::Monitor)
                        && public_field(key)
                        && keys.insert(key.to_ascii_lowercase())
                })
                && button.cover_reference.as_deref().is_none_or(|value| {
                    button.action == SessionAction::Monitor
                        && title(value)
                        && !value.starts_with("library/")
                        && !value.starts_with("steam:")
                })
        })
}

// Bound the largest JSON object upfront, even for escaped text. This
// keeps each page within the worker limit without truncating a public field.
fn catalog_fields(m: &Manifest) -> bool {
    let mut remaining = MAX_CATALOG_FIELDS - 2;
    m.catalog_fields.len() <= 16
        && m.catalog_fields.iter().enumerate().all(|(i, key)| {
            let Some(field) = m
                .application
                .as_ref()
                .and_then(|s| s.fields.iter().find(|f| f.key == *key))
            else {
                return false;
            };
            if m.catalog_fields[..i].contains(key) {
                return false;
            }
            let size = match &field.kind {
                FieldKind::Boolean { .. } => 5,
                FieldKind::Integer { .. } | FieldKind::Number { .. } => 32,
                // Control characters are invalid, so each scalar needs at most
                // four UTF-8 bytes, including escaped quotes and backslashes.
                FieldKind::Text { max_length, .. } => 2 + 4 * max_length,
                FieldKind::Choice { options, .. } => options
                    .iter()
                    .map(|option| {
                        serde_json::to_string(&option.value).map_or(MAX_CATALOG_FIELDS, |v| v.len())
                    })
                    .max()
                    .unwrap_or(MAX_CATALOG_FIELDS),
            };
            let Some(next) = remaining.checked_sub(key.len() + 4 + size) else {
                return false;
            };
            remaining = next;
            true
        })
}

pub(crate) fn manifest(m: &Manifest) -> Result<(), Error> {
    if m.sessions.as_ref().is_some_and(|s| !session_bindings(s)) {
        return Err("Invalid or conflicting session menu bindings".into());
    }
    if let Some(schema) = &m.settings {
        schema.validate()?;
    }
    if m.query.len() > 64
        || m.query.iter().any(|k| !public_field(k))
        || m.query
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect::<BTreeSet<_>>()
            .len()
            != m.query.len()
        || m.listen.len() > hooks::Stage::ALL.len()
        || m.listen
            .iter()
            .enumerate()
            .any(|(i, s)| m.listen[..i].contains(s))
        || m.target_key.as_ref().is_some_and(|v| {
            !m.query.contains(v)
                || matches!(
                    v.to_ascii_lowercase().as_str(),
                    "appid" | "mode" | "uniqueid" | "uuid" | "devicename" | "pairedsessionapp"
                )
        })
        || m.routes.len() > MAX_ROUTES
        || m.remember_on.len() > m.routes.len()
        || m.remember_on.iter().enumerate().any(|(i, key)| {
            m.remember_on[..i].contains(key) || !m.routes.iter().any(|r| &r.operation == key)
        })
        || m.device.rules.len() > MAX_ROUTES + 32
        || m.guards.len() > 128
    {
        return Err("Invalid client declaration limits or private query field".into());
    }
    if let Some(schema) = &m.application {
        schema.validate()?;
    }
    if !catalog_fields(m) {
        return Err("Catalog fields must be distinct, declared application preferences within the row limit".into());
    }
    if m.announcements
        .iter()
        .any(|(k, v)| !public_tag(k) || v.len() > 128 || v.chars().any(char::is_control))
    {
        return Err("Invalid public discovery field".into());
    }
    if m.selectors.len() > 16
        || m.selectors.iter().any(|s| {
            !m.query.contains(&s.field)
                || matches!(
                    s.field.to_ascii_lowercase().as_str(),
                    "uniqueid" | "uuid" | "devicename"
                )
                || s.value.as_ref().is_some_and(|v| {
                    v.is_empty() || v.len() > 128 || v.chars().any(char::is_control)
                })
        })
        || m.viewer.as_ref().is_some_and(|b| {
            b.view_only == b.ordinary
                || [&b.view_only, &b.ordinary].iter().any(|s| {
                    s.is_empty() || s.len() > 64 || !s.bytes().all(|c| c.is_ascii_graphic())
                })
                || m.display_key.as_ref() == Some(&b.field)
                || m.cancel_app_key.as_ref() == Some(&b.field)
        })
        || m.cancel_app_key
            .as_ref()
            .is_some_and(|k| m.display_key.as_ref() == Some(k))
        || m.display_key
            .iter()
            .chain(&m.cancel_app_key)
            .chain(m.viewer.iter().map(|b| &b.field))
            .any(|key| {
                !m.query.contains(key)
                    || Some(key) == m.target_key.as_ref()
                    || matches!(
                        key.to_ascii_lowercase().as_str(),
                        "appid"
                            | "mode"
                            | "uniqueid"
                            | "uuid"
                            | "devicename"
                            | "pairedsessionapp"
                            | "hdrmode"
                            | "localaudioplaymode"
                            | "gcpersist"
                    )
            })
    {
        return Err("Invalid protocol selection or request binding".into());
    }
    if let Some(proof) = m.invitation_proof.as_ref().map(|p| &p.field)
        && (proof.is_empty()
            || proof.len() > 64
            || !proof.bytes().all(|b| b.is_ascii_alphanumeric())
            || matches!(
                proof.to_ascii_lowercase().as_str(),
                "phrase"
                    | "uniqueid"
                    | "salt"
                    | "clientcert"
                    | "clientchallenge"
                    | "serverchallengeresp"
                    | "clientpairingsecret"
            )
            || m.query.iter().any(|k| k.eq_ignore_ascii_case(proof)))
    {
        return Err("Invalid invitation proof parameter".into());
    }
    let setting = |name: &str| {
        m.settings
            .as_ref()
            .and_then(|s| s.fields.iter().find(|f| f.key == name))
            .map(|f| &f.kind)
    };
    let b = &m.bindings;
    let mut bound = BTreeSet::new();
    for key in [&b.pairing, &b.discovery].into_iter().flatten() {
        if !bound.insert(key) || !matches!(setting(key), Some(FieldKind::Boolean { .. })) {
            return Err("Invalid host boolean binding".into());
        }
    }
    for key in [&b.shortcuts, &b.transitions].into_iter().flatten() {
        if !bound.insert(key)
            || !matches!(setting(key),Some(FieldKind::Text{default,..}) if default=="[]")
        {
            return Err("A command binding must declare an empty list by default".into());
        }
    }
    if let Some((key, value)) = &b.disable_when
        && !matches!(setting(key),Some(FieldKind::Choice{options,..}) if options.iter().any(|c|c.value==*value))
    {
        return Err("Invalid activation binding".into());
    }
    let device = &m.device;
    if let Some(schema) = &device.schema {
        schema.validate()?;
    }
    if device.exports.len() > 64
        || device.exports.iter().collect::<BTreeSet<_>>().len() != device.exports.len()
        || device.exports.iter().any(|key| {
            !device
                .schema
                .as_ref()
                .is_some_and(|s| s.fields.iter().any(|f| &f.key == key))
                || matches!(
                    key.as_str(),
                    "name"
                        | "uuid"
                        | "connected"
                        | "enabled"
                        | "allow_sleep"
                        | "allow_client_commands"
                        | "do"
                        | "undo"
                        | "display_mode"
                        | "always_use_virtual_display"
                        | "config_overrides"
                        | "output_name_override"
                        | "virtual_display_mode"
                        | "virtual_display_layout"
                        | "requested_resolution_only"
                        | "prefer_10bit_sdr"
                        | "hdr_profile"
                        | "last_seen"
                        | "requested_resolution_catalog_supported"
                )
        })
    {
        return Err("Only an explicitly declared device field can be exported, without replacing a host setting".into());
    }
    if let Some(preset) = &device.enrollment {
        if !matches!(
            setting(&preset.when_enabled),
            Some(FieldKind::Boolean { default: false })
        ) {
            return Err("Pairing presets require explicit operator approval".into());
        }
        let schema = device
            .schema
            .as_ref()
            .ok_or("No device settings for this preset")?;
        schema.validate_edits(&preset.first)?;
        schema.validate_edits(&preset.subsequent)?;
    }
    let device_field = |name: &str| {
        device
            .schema
            .as_ref()
            .and_then(|s| s.fields.iter().find(|f| f.key == name))
            .map(|f| &f.kind)
    };
    for rule in &device.rules {
        Requirement::new(&rule.operation, 1, 0).validate()?;
        let field = device_field(&rule.field).ok_or("Unknown permission field")?;
        let valid = match &rule.require {
            Check::Equals(value) => field.accepts_value(value),
            Check::OneOf(values) => {
                !values.is_empty() && values.iter().all(|v| field.accepts_value(v))
            }
            Check::AnyBits(mask) | Check::AllBits(mask) => {
                *mask != 0 && matches!(field, FieldKind::Integer { .. })
            }
        };
        if !valid {
            return Err("Invalid permission check".into());
        }
    }
    for guard in &m.guards {
        if let Some(op) = &guard.operation {
            Requirement::new(op, 1, 0).validate()?;
        }
        if !guard.stage.accepts_checks()
            || guard.app_id.is_some()
                && (!matches!(
                    guard.stage,
                    hooks::Stage::BeforeLaunch | hooks::Stage::BeforeCancel
                ) || guard.app_id == Some(0))
            || matches!(&guard.require,hooks::Requirement::Permission(op) if !device.rules.iter().any(|r|r.operation==*op))
        {
            return Err("Invalid client check or undeclared permission".into());
        }
    }
    let mut editors = BTreeSet::new();
    for flags in &device.flags {
        let mut used = 0;
        if flags.items.is_empty()
            || !editors.insert(&flags.field)
            || !matches!(device_field(&flags.field), Some(FieldKind::Integer { .. }))
            || flags.items.iter().any(|(mask, label)| {
                let valid = mask.is_power_of_two()
                    && used & mask == 0
                    && label.len() <= 128
                    && !label.trim().is_empty()
                    && !label.chars().any(char::is_control);
                used |= mask;
                !valid
            })
        {
            return Err("Invalid device permission editor".into());
        }
    }
    let device_defaults = device
        .schema
        .iter()
        .flat_map(|schema| &schema.fields)
        .map(|f| (f.key.clone(), f.kind.default_value()))
        .collect();
    if device
        .rules
        .iter()
        .any(|r| r.operation == operations::VIDEO_PLAN)
        && device.permits(operations::VIDEO_PLAN, &device_defaults)
    {
        return Err("Initial video preferences must default off".into());
    }
    let mut intervals = 0;
    for (index, route) in m.routes.iter().enumerate() {
        Requirement::new(&route.operation, 1, 0).validate()?;
        if route.operation == operations::VIDEO_PLAN
            || m.routes[..index]
                .iter()
                .any(|r| r.source.overlaps(&route.source))
            || route.max_body > MAX_BODY
            || (!matches!(
                route.target,
                Target::Service { .. } | Target::Object { .. } | Target::Packet { .. }
            ) && route.max_body > MAX_INLINE)
            || !match &route.source {
                Source::Get(path) => route.max_body == 0 && valid_endpoint(path),
                Source::Post(path)
                | Source::Put(path)
                | Source::Patch(path)
                | Source::Delete(path) => valid_endpoint(path),
                Source::Negotiated {
                    channel,
                    kind,
                    exact_size,
                } => {
                    // Accept fixed incoming reports in unclaimed 0x010x
                    // slots, plus the standard client loss report. Preserve
                    // termination, rumble, HDR and every other transport ID.
                    let fixed_report = matches!(kind, 0x0100..=0x010f | 0x0201)
                        && !matches!(kind, 0x0100 | 0x0109 | 0x010b | 0x010e)
                        && exact_size.is_some_and(|n| n != 0 && n == route.max_body)
                        && matches!(route.target, Target::Handler | Target::Adjust(_))
                        && !device.permits(&route.operation, &device_defaults);
                    route.scope == Scope::Connected
                        && ((0x3000..=0xefff).contains(kind) || fixed_report)
                        && exact_size.is_none_or(|n| n <= route.max_body)
                        && Requirement::new(channel, 1, 0).validate().is_ok()
                }
                Source::FrameSent => {
                    matches!(route.target, Target::Handler | Target::Datagrams)
                        && route.scope == Scope::Connected
                        && route.max_body == 0
                        && !device.permits(&route.operation, &device_defaults)
                }
                Source::Interval {
                    channel,
                    milliseconds,
                } => {
                    intervals += 1;
                    intervals <= 4
                        && (250..=60_000).contains(milliseconds)
                        && route.scope == Scope::Connected
                        && route.max_body == 0
                        && matches!(
                            route.target,
                            Target::Handler | Target::Packet { .. } | Target::Adjust(_)
                        )
                        && !device.permits(&route.operation, &device_defaults)
                        && Requirement::new(channel, 1, 0).validate().is_ok()
                }
                Source::Control(kind) => {
                    route.scope == Scope::Connected && (0x3000..=0x4fff).contains(kind)
                }
            }
        {
            return Err("Invalid or duplicate paired route".into());
        }
        match &route.target {
            Target::Availability | Target::LiveStreams
                if route.scope != Scope::Paired
                    || !matches!(route.source, Source::Get(_))
                    || device.permits(&route.operation, &device_defaults) =>
            {
                return Err("A discovery read needs a paired GET with explicit permission".into());
            }
            Target::Datagrams if !matches!(route.source, Source::FrameSent) => {
                return Err("Only a submitted picture can supply datagram observations".into());
            }
            Target::Service {
                interface,
                operation,
            } => interface.validate_call(operation, "")?,
            Target::Packet { max_reply }
                if !(1..=MAX_PACKET).contains(max_reply)
                    || route.max_body > MAX_PACKET
                    || !matches!(
                        route.source,
                        Source::Negotiated { .. } | Source::Interval { .. }
                    )
                    || device.permits(&route.operation, &device_defaults) =>
            {
                return Err(
                    "A control packet needs a bounded channel and explicit permission".into(),
                );
            }
            Target::Object { max_reply, headers }
                if !(1..=MAX_BODY).contains(max_reply)
                    || headers.as_ref().is_some_and(|h| {
                        !super::routes::metadata::valid(h, &route.source)
                            || (route.max_body == 0 && h.verify_sha256.is_some())
                            || h.echo_query.as_ref().is_some_and(|echo| {
                                !m.query.contains(&echo.field)
                                    || matches!(
                                        echo.field.to_ascii_lowercase().as_str(),
                                        "uuid" | "uniqueid" | "devicename"
                                    )
                            })
                    })
                    || route.source.path().is_none()
                    || device.permits(&route.operation, &device_defaults) =>
            {
                return Err("An object needs a bounded HTTP route and explicit permission".into());
            }
            Target::Catalog { .. } | Target::Library { .. } | Target::Cover
                if !(matches!(route.source, Source::Get(_))
                    || matches!(
                        (&route.target, &route.source),
                        (Target::Library { .. }, Source::Post(_))
                    ))
                    || matches!(&route.target, Target::Library {max_reply} if !(1..=MAX_BODY).contains(max_reply))
                    || device.permits(&route.operation, &device_defaults)
                    || matches!(&route.target, Target::Catalog {offset} if !m.query.contains(offset)
                        || matches!(offset.to_ascii_lowercase().as_str(), "uuid" | "uniqueid" | "devicename")) =>
            {
                return Err(
                    "A library operation needs a read or lookup route, an explicit grant and declared inputs"
                        .into(),
                );
            }
            Target::Adjust(_)
                if route.scope != Scope::Connected
                    || matches!(route.source, Source::Get(_) | Source::Control(_))
                    || device.permits(&route.operation, &device_defaults) =>
            {
                return Err(
                    "A live adjustment needs a connected write, negotiated control or timer and device permission".into(),
                );
            }
            Target::ConfiguredShortcut | Target::ShortcutNames
                if b.shortcuts.is_none()
                    || device.permits(&route.operation, &device_defaults)
                    || route.scope != Scope::Connected
                    || match route.target {
                        Target::ShortcutNames => {
                            !matches!(route.source, Source::Get(_))
                                || !m.routes.iter().any(|write| {
                                    write.operation == route.operation
                                        && matches!(write.target, Target::ConfiguredShortcut)
                                })
                        }
                        _ => !matches!(
                            route.source,
                            Source::Control(_) | Source::Negotiated { .. } | Source::Post(_)
                        ),
                    } =>
            {
                return Err("Invalid shortcut binding".into());
            }
            _ => (),
        }
    }
    if m.console.name.len() > 48
        || m.console.name.chars().any(char::is_control)
        || m.console
            .invitation_title
            .as_ref()
            .is_some_and(|v| v.len() > 96 || v.chars().any(char::is_control))
    {
        return Err("Invalid console label".into());
    }
    if let Some(link) = &m.console.links
        && (!valid_bindings(link)
            || link.name.is_empty()
            || link.name.len() > 40
            || link.name.chars().any(char::is_control)
            || [&link.scheme, &link.file_extension].iter().any(|k| {
                k.is_empty() || k.len() > 20 || !k.bytes().all(|b| b.is_ascii_lowercase())
            })
            || matches!(
                link.scheme.as_str(),
                "javascript" | "vbscript" | "data" | "file" | "http" | "https" | "blob" | "about"
            ))
    {
        return Err("Invalid client link settings".into());
    }
    Ok(())
}

fn valid_bindings(links: &ClientLinks) -> bool {
    let binding = |s: &str| {
        !s.is_empty()
            && s.len() <= 64
            && s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    };
    let pairing = &links.pairing;
    let mut keys = BTreeSet::new();
    if ![&pairing.pin, &pairing.passphrase, &pairing.name]
        .iter()
        .all(|key| binding(key) && keys.insert(key.as_str()))
    {
        return false;
    }
    keys.clear();
    let s = &links.shortcut;
    binding(&s.action)
        && (1..=16).contains(&s.fields.len())
        && s.fields
            .iter()
            .all(|(key, _)| binding(key) && keys.insert(key))
        && s.fields
            .iter()
            .any(|(_, v)| matches!(v, LinkValue::AppUuid))
        && !matches!(&s.format,ShortcutFormat::Bracketed{heading} if heading.len()>96 || heading.chars().any(char::is_control))
}
pub(crate) fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

pub(super) fn profile(p: &Profile) -> bool {
    let valid = |e: &Entry| {
        uuid(&e.uuid)
            && !e.name.trim().is_empty()
            && e.name.len() <= 256
            && !e.name.chars().any(char::is_control)
    };
    let mut seen = BTreeSet::new();
    let mut uuids = BTreeSet::new();
    let mut actions = Vec::new();
    p.catalog.tiles.len() <= 16
        && p.catalog.desktop.as_ref().is_none_or(|e| {
            uuids.insert(e.uuid.to_ascii_lowercase());
            e.id == 1 && valid(e)
        })
        && p.catalog.tiles.iter().all(|tile| {
            let e = &tile.entry;
            let unique = tile.action == TileAction::Desktop || !actions.contains(&tile.action);
            actions.push(tile.action);
            unique
                && (2..=i32::MAX as u32).contains(&e.id)
                && valid(e)
                && seen.insert(e.id)
                && uuids.insert(e.uuid.to_ascii_lowercase())
        })
        && p.selection
            .missing_id
            .as_ref()
            .is_none_or(|v| v.starts_with('-') && v.parse::<i32>().is_ok_and(|n| n < 0))
        && serde_json::to_vec(&p.context).is_ok_and(|v| v.len() <= 8192)
}

pub(super) fn normalize(field: &FieldKind, value: &Value) -> Option<Value> {
    let value = match (field, value) {
        (FieldKind::Integer { .. }, Value::String(text)) => Value::from(text.parse::<i64>().ok()?),
        _ => value.clone(),
    };
    field.accepts_value(&value).then_some(value)
}
