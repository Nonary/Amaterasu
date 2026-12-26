//! Recognize direct Steam catalog launches without invoking a shell or
//! reinterpreting a game executable merely because it has Steam metadata.
use std::io;

fn split(command: &str) -> Option<(&str, &str)> {
    match command.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"'),
        None => Some(command.split_at(command.find(char::is_whitespace).unwrap_or(command.len()))),
    }
}

pub(super) fn arguments(command: &str) -> Option<&str> {
    let mut command = command.trim();
    let (mut program, mut rest) = split(command)?;
    if program.eq_ignore_ascii_case("start") {
        let target = rest.trim_start();
        command = target.strip_prefix(r#""""#).unwrap_or(target).trim_start();
        (program, rest) = split(command)?;
    }
    if program
        .get(..8)
        .is_some_and(|v| v.eq_ignore_ascii_case("steam://"))
    {
        return Some(command);
    }
    let name = program.rsplit(['/', '\\']).next()?;
    (name.eq_ignore_ascii_case("steam") || name.eq_ignore_ascii_case("steam.exe"))
        .then(|| rest.trim_start())
}

pub(super) fn line(exe: &str, args: &str, offline: bool) -> io::Result<String> {
    // A compound cmd.exe expression must not silently become different Steam
    // arguments. The remembered login must be the one used at startup.
    if args.contains(['&', '|', '<', '>', '\r', '\n'])
        || args
            .split_whitespace()
            .any(|word| word.trim_matches('"').eq_ignore_ascii_case("-login"))
    {
        return Err(io::Error::other(
            "Desktop Steam launches require a direct command using the remembered login",
        ));
    }
    let mode = if offline { " -offlinemode" } else { "" };
    Ok(format!(r#""{exe}"{mode} {args}"#))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_steam_places_offline_before_launcher_or_game_arguments() {
        let exe = r"C:\Program Files (x86)\Steam\steam.exe";
        for (command, args) in [
            ("steam.exe -applaunch 42", "-applaunch 42"),
            ("steam steam://rungameid/42", "steam://rungameid/42"),
            ("STEAM://RUNGAMEID/42", "STEAM://RUNGAMEID/42"),
            (
                r#""D:\My Steam\STEAM.EXE" -applaunch 42 "test arg""#,
                r#"-applaunch 42 "test arg""#,
            ),
            ("steam.exe", ""),
            (r#"start "" steam://run/42"#, "steam://run/42"),
            (r#"START "" "D:\Steam\steam.exe" -silent"#, "-silent"),
        ] {
            assert_eq!(arguments(command), Some(args));
            assert_eq!(
                line(exe, args, true).unwrap(),
                format!(r#""{exe}" -offlinemode {args}"#)
            );
            assert_eq!(
                line(exe, args, false).unwrap(),
                format!(r#""{exe}" {args}"#)
            );
        }
        assert_eq!(arguments("game.exe --steam"), None);
        assert_eq!(arguments("steamhelper.exe -applaunch 42"), None);
        assert!(line(exe, "-applaunch 42 & echo test", true).is_err());
        assert!(line(exe, "-LOGIN another", false).is_err());
    }
}
