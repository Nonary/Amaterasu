//! The pairing, never a current IP, wire field or friendly name, owns the
//! account. The stored SID also prevents adoption after delete/recreate.
pub(crate) mod broker;
#[cfg(windows)]
pub mod controller;
#[cfg(windows)]
pub mod hosted;
#[cfg(windows)]
pub(crate) mod native;

#[cfg(windows)]
pub(crate) fn seat_release() -> Option<&'static streaming_seat_helpers::Selection> {
    use std::sync::LazyLock;
    // Hold one complete release through process exit, including across
    // simultaneous controller starts. Never mix files from two selections.
    static RELEASE: LazyLock<Option<streaming_seat_helpers::Selection>> = LazyLock::new(|| {
        streaming_seat_helpers::selected().unwrap_or_else(|_| {
            let _ = vibeshine_sdk::logging::Logger::stderr(crate::MODULE_ID).log_warning(
                "Managed seat update unavailable",
                "The pinned helper package or its installation could not be verified",
                "All managed sessions keep the bundled helpers until the next host start",
            );
            None
        })
    });
    RELEASE.as_ref()
}

#[cfg(windows)]
fn helper_directory() -> std::io::Result<std::path::PathBuf> {
    if let Some(release) = seat_release() {
        return Ok(release.directory().to_owned());
    }
    let mut path = std::env::current_exe()?;
    path.pop();
    Ok(path)
}

const PREFIX: &str = "svc-amaterasu-";
const SHORT: &str = "svc-ama-";
const BAD: &str = "The saved player binding is invalid or the local account changed";
const UNAVAILABLE: &str = "Protected player storage is unavailable";
const SECRET: usize = 40;
type Sid = [u8; 72];

#[derive(Debug, PartialEq, Eq)]
enum DesktopAccount<'a> {
    Console,
    Paired,
    Named(&'a str),
}

fn selection(values: &vibeshine_sdk::settings::Values) -> Result<DesktopAccount<'_>, &'static str> {
    let name = values
        .get(super::registration::ACCOUNT)
        .and_then(|v| v.as_str())
        .ok_or(BAD)?;
    match name {
        "" => Ok(DesktopAccount::Console),
        "@paired" => Ok(DesktopAccount::Paired),
        _ if name.trim() == name
            && name.encode_utf16().count() <= 20
            && !name.starts_with('@')
            && !name.ends_with('.')
            && !name.to_ascii_lowercase().starts_with(SHORT)
            && !name.to_ascii_lowercase().starts_with(PREFIX)
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || " ._-".contains(c)) =>
        {
            Ok(DesktopAccount::Named(name))
        }
        _ => Err(BAD),
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
fn candidate(label: &str, id: &str, attempt: usize) -> String {
    let mut slug = String::new();
    for b in label.bytes() {
        if b.is_ascii_alphanumeric() {
            slug.push(b.to_ascii_lowercase() as char);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() == 12 {
            break;
        }
    }
    let mut slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        slug = "player";
    }
    if attempt == 0 {
        return format!("{}{slug}", if slug.len() <= 6 { PREFIX } else { SHORT });
    }
    let tag = id
        .bytes()
        .filter(u8::is_ascii_hexdigit)
        .cycle()
        .skip((attempt - 1) * 5)
        .take(6)
        .map(char::from)
        .collect::<String>();
    format!(
        "{SHORT}{}-{tag}",
        slug[..slug.len().min(5)].trim_end_matches('-')
    )
}

struct Record<'a> {
    name: &'a str,
    sid: Sid,
    password: &'a [u8],
}
fn parse(bytes: &[u8]) -> Result<Record<'_>, &'static str> {
    if !(1 + 72 + SECRET..=20 + 72 + SECRET).contains(&bytes.len()) {
        return Err(BAD);
    }
    let (sid, data) = bytes.split_at(72);
    let (password, n) = data.split_at(SECRET);
    let name = std::str::from_utf8(n).map_err(|_| BAD)?;
    if !(name.starts_with(PREFIX) || name.starts_with(SHORT))
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || !password.iter().all(u8::is_ascii_graphic)
    {
        return Err(BAD);
    }
    Ok(Record {
        name,
        sid: sid.try_into().map_err(|_| BAD)?,
        password,
    })
}

fn verified<'a>(
    bytes: &'a [u8],
    lookup: impl FnOnce(&str) -> Result<Sid, &'static str>,
) -> Result<Record<'a>, &'static str> {
    let record = parse(bytes)?;
    if lookup(record.name)? != record.sid {
        return Err(BAD);
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operator_selection_defaults_only_when_the_schema_supplies_an_empty_name() {
        use vibeshine_sdk::client::Protocol;
        let schema = crate::DesktopAccounts.manifest().device.schema.unwrap();
        let mut fields = schema.effective_values(&Default::default()).unwrap();
        assert_eq!(selection(&fields), Ok(DesktopAccount::Console));
        assert!(selection(&Default::default()).is_err());
        for (name, expected) in [
            ("Other User", DesktopAccount::Named("Other User")),
            ("@paired", DesktopAccount::Paired),
        ] {
            fields.insert(crate::registration::ACCOUNT.into(), name.into());
            assert_eq!(selection(&fields), Ok(expected));
        }
        for invalid in [
            " ",
            "@user",
            "svc-ama-test",
            "svc-amaterasu-mac",
            "user/",
            "a:b",
            "..",
            "a\\b",
            r#"a"b"#,
        ] {
            fields.insert(crate::registration::ACCOUNT.into(), invalid.into());
            assert!(selection(&fields).is_err());
        }
    }

    const ID: &str = "5e433128-a673-87b4-8167-5dcbab95f223";
    #[test]
    fn names_are_safe_and_collisions_never_select_an_existing_user() {
        assert!(valid_id(ID));
        assert!(!valid_id("svc-amaterasu-root"));
        assert_eq!(candidate("Ally", ID, 0), "svc-amaterasu-ally");
        assert_eq!(candidate("Steam Deck", ID, 0), "svc-ama-steam-deck");
        assert_eq!(candidate("🎮", ID, 0), "svc-amaterasu-player");
        assert_ne!(candidate("Ally", ID, 0), candidate("Ally", ID, 1));
        for text in [
            "",
            " /\\ & .. / ",
            " X Y :*?<>;$!  ",
            "デスクトップ",
            "ADMINISTRATOR-123456789",
        ] {
            for i in 0..7 {
                let n = candidate(text, ID, i);
                assert!(n.len() <= 20 && !n.ends_with('-') && n.starts_with("svc-"));
                assert!(n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
            }
        }
    }
    #[test]
    fn stored_binding_survives_label_changes_and_rejects_a_replaced_sid() {
        let sid = [1u8; 72];
        let mut v = sid.to_vec();
        v.extend([b'z'; SECRET]);
        v.extend_from_slice(candidate("Ally", ID, 0).as_bytes());
        assert_eq!(
            verified(&v, |_| Ok(sid)).unwrap().name,
            "svc-amaterasu-ally"
        );
        assert_eq!(parse(&v).unwrap().password.len(), SECRET);
        assert!(verified(&v, |_| Ok([2; 72])).is_err());
        assert!(verified(&v, |_| Err(UNAVAILABLE)).is_err());
        for len in 0..=72 + SECRET {
            assert!(parse(&v[..len]).is_err());
        }
        v[77] = 0;
        assert!(parse(&v).is_err());
    }
}
