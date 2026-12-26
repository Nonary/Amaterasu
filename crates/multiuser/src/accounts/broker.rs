//! Resolve the existing paired profile against the interactive session inventory.
//! Discovery has no authority to log on a user, create an account or select a
//! capture route. A matching session alone is never proof of a private output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Availability {
    Unbound,
    InvalidBinding,
    Unavailable,
    SignedOut,
    Ambiguous,
    UnverifiedDisplay,
}

impl Availability {
    fn code(self) -> &'static str {
        match self {
            Self::Unbound => "profile-unbound",
            Self::InvalidBinding => "profile-invalid",
            Self::Unavailable => "session-unavailable",
            Self::SignedOut => "session-inactive",
            Self::Ambiguous => "session-ambiguous",
            Self::UnverifiedDisplay => "display-unverified",
        }
    }
}

struct Session<'a> {
    id: u32,
    active: bool,
    user: &'a str,
    domain: &'a str,
}

fn select<'a>(
    console: u32,
    machine: &str,
    player: &str,
    sessions: impl IntoIterator<Item = Session<'a>>,
) -> Result<u32, Availability> {
    if matches!(console, 0 | u32::MAX) || machine.is_empty() || player.is_empty() {
        return Err(Availability::Unavailable);
    }
    let mut found = None;
    for s in sessions {
        if s.active
            && !matches!(s.id, 0 | u32::MAX)
            && s.id != console
            && s.domain.eq_ignore_ascii_case(machine)
            && s.user.eq_ignore_ascii_case(player)
            && found.replace(s.id).is_some()
        {
            return Err(Availability::Ambiguous);
        }
    }
    found.ok_or(Availability::SignedOut)
}

#[cfg(windows)]
mod native {
    #![allow(unsafe_code)]
    use super::*;
    use crate::{accounts, windows::account};
    use std::{ptr::null_mut, sync::Arc};
    use vibeshine_sdk::state::ProtectedStateStore;
    use windows_sys::Win32::System::RemoteDesktop::*;
    use zeroize::Zeroizing;

    struct List(*mut WTS_SESSION_INFO_1W, u32);

    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: successful level-one WTS enumeration transfers this array.
            unsafe {
                WTSFreeMemoryExW(WTSTypeSessionInfoLevel1, self.0.cast(), self.1);
            }
        }
    }

    pub(in crate::accounts) fn active(name: &str) -> Result<u32, Availability> {
        let machine = std::env::var("COMPUTERNAME").map_err(|_| Availability::Unavailable)?;
        let (mut rows, mut count, mut level) = (null_mut(), 0, 1);
        // SAFETY: WTS supplies count level-one records and owns the terminated
        // strings until the enclosing List is dropped. No record escapes.
        unsafe {
            let console = WTSGetActiveConsoleSessionId();
            if WTSEnumerateSessionsExW(
                WTS_CURRENT_SERVER_HANDLE,
                &mut level,
                0,
                &mut rows,
                &mut count,
            ) == 0
                || rows.is_null()
            {
                return Err(Availability::Unavailable);
            }
            let list = List(rows, count);
            let records = std::slice::from_raw_parts(list.0, list.1 as usize);
            let mut names = Vec::new();
            for s in records {
                if s.State != WTSActive || s.SessionId == console || s.SessionId == 0 {
                    continue;
                }
                let read = |p: *mut u16| {
                    if p.is_null() {
                        return Err(Availability::Unavailable);
                    }
                    let n = (0..=256)
                        .find(|&i| *p.add(i) == 0)
                        .ok_or(Availability::Unavailable)?;
                    String::from_utf16(std::slice::from_raw_parts(p, n))
                        .map_err(|_| Availability::Unavailable)
                };
                names.push((s.SessionId, read(s.pUserName)?, read(s.pDomainName)?));
            }
            let selected = select(
                console,
                &machine,
                name,
                names.iter().map(|(id, user, domain)| Session {
                    id: *id,
                    user,
                    domain,
                    active: true,
                }),
            )?;
            if WTSGetActiveConsoleSessionId() != console || !crate::pacing::connected(selected) {
                return Err(Availability::Unavailable);
            }
            Ok(selected)
        }
    }

    fn inspect(store: &dyn ProtectedStateStore, id: &str) -> Result<(), Availability> {
        if !accounts::valid_id(id) || crate::seat_capability() != Some("console") {
            return Err(Availability::Unavailable);
        }
        let binding = store
            .get_secret(&format!("players/v1/{id}"))
            .map_err(|_| Availability::Unavailable)?
            .map(Zeroizing::new)
            .ok_or(Availability::Unbound)?;
        let name = accounts::verified(&binding, account)
            .map_err(|_| Availability::InvalidBinding)?
            .name
            .to_owned();
        drop(binding);
        active(&name)?;
        Ok(())
    }

    pub fn worker_status(
        store: Arc<dyn ProtectedStateStore>,
    ) -> impl Fn(&str) -> &'static str + Send + Sync {
        move |id| match inspect(store.as_ref(), id) {
            Ok(()) | Err(Availability::SignedOut) if super::super::controller::enabled() => {
                "session-worker"
            }
            Err(status) => status.code(),
            _ => Availability::Unavailable.code(),
        }
    }

    pub fn paired_status(
        store: Arc<dyn ProtectedStateStore>,
    ) -> impl Fn(&str) -> &'static str + Send + Sync {
        move |id| {
            inspect(store.as_ref(), id)
                .map(|()| Availability::UnverifiedDisplay)
                .unwrap_or_else(|status| status)
                .code()
        }
    }
}
#[cfg(windows)]
pub(super) use native::active;
#[cfg(windows)]
pub use native::{paired_status, worker_status};

#[cfg(test)]
mod tests {
    use super::*;
    fn seat(id: u32) -> Session<'static> {
        Session {
            id,
            active: true,
            user: "svc-amaterasu-mac",
            domain: "HostPC",
        }
    }
    #[test]
    fn only_the_bound_local_player_on_a_separate_active_desktop_qualifies() {
        let select_mac =
            |sessions: Vec<Session>| select(1, "HOSTPC", "svc-amaterasu-mac", sessions);
        assert_eq!(
            select_mac(vec![
                seat(0),
                seat(1),
                Session {
                    active: false,
                    ..seat(2)
                },
                Session {
                    domain: "foreign",
                    ..seat(3)
                },
                Session {
                    user: "ConsoleUser",
                    ..seat(4)
                }
            ]),
            Err(Availability::SignedOut)
        );
        assert_eq!(select_mac(vec![seat(1), seat(2)]), Ok(2));
        assert_eq!(
            select_mac(vec![seat(3), seat(2)]),
            Err(Availability::Ambiguous)
        );
        assert_eq!(
            select(u32::MAX, "HOSTPC", "svc-amaterasu-mac", [seat(2)]),
            Err(Availability::Unavailable)
        );
        for status in [
            Availability::Unbound,
            Availability::InvalidBinding,
            Availability::UnverifiedDisplay,
        ] {
            assert_ne!(status.code(), "isolated");
        }
    }
}
