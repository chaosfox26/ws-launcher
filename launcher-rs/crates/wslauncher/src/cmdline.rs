//! Command-line strings for starting the WildStar client on Windows (SPEC-B 3.2 to 3.4).
//!
//! Pure functions, compiled on every platform so they can be unit-tested on Linux; only the Windows
//! build calls them outside the tests. Owner: worker "win+cli".
#![cfg_attr(not(windows), allow(dead_code))]

/// `CreateProcessW` takes at most 32767 UTF-16 units in `lpCommandLine`, terminating NUL included.
pub const MAX_COMMAND_LINE_UNITS: usize = 32766;

/// The client's command line from its tokens: plain join with single spaces, no quoting, no program
/// name (SPEC-B 3.3/3.4: `string.Join(' ', ...)`). The result starts with the first token, which for the
/// real game is `/auth` (the client reads its raw command line and needs that).
pub fn build_command_line(tokens: &[String]) -> String {
    tokens.join(" ")
}

/// The command line as the NUL-terminated UTF-16 buffer `CreateProcessW` wants (it may write into it, so
/// the caller passes it mutably). Refuses a NUL inside the text and a line that is too long.
pub fn command_line_wide(line: &str) -> Result<Vec<u16>, String> {
    if line.contains('\0') {
        return Err("the command line contains a NUL character".to_string());
    }
    let mut wide: Vec<u16> = line.encode_utf16().collect();
    if wide.len() > MAX_COMMAND_LINE_UNITS {
        return Err(format!(
            "the command line is too long ({} characters, the limit is {MAX_COMMAND_LINE_UNITS})",
            wide.len()
        ));
    }
    wide.push(0);
    Ok(wide)
}

/// What `--launch <exe> <args...>` asks for (SPEC-B 3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchRequest {
    /// Path of the client exe, in the form the Windows side understands (`Z:\...` under Wine).
    pub exe: String,
    /// The remaining arguments joined with single spaces, unquoted.
    pub command_line: String,
}

/// `args` are the arguments AFTER `--launch`. `None` when there is no exe path.
pub fn parse_launch(args: &[String]) -> Option<LaunchRequest> {
    let (exe, rest) = args.split_first()?;
    if exe.is_empty() {
        return None;
    }
    Some(LaunchRequest {
        exe: exe.clone(),
        command_line: build_command_line(rest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn join_is_plain_single_spaces_without_quotes_or_program_name() {
        let line = build_command_line(&v(&["/auth", "h.example", "/lang", "en"]));
        assert_eq!(line, "/auth h.example /lang en");
        assert!(line.starts_with("/auth"));
    }

    #[test]
    fn the_play_tokens_give_the_documented_string() {
        // SPEC-B 3.2 / MF:539
        let line = build_command_line(&crate::platform::play_args("bezgelor.com", "de"));
        assert_eq!(
            line,
            "/auth bezgelor.com /authNc bezgelor.com /lang de /patcher bezgelor.com /SettingsKey WildStar /realmDataCenterId 9"
        );
    }

    #[test]
    fn tokens_with_spaces_are_not_quoted() {
        // Parity with the C#: a plain join. The real tokens never contain spaces or quotes.
        assert_eq!(build_command_line(&v(&["a b", "c"])), "a b c");
        assert_eq!(build_command_line(&[]), "");
    }

    #[test]
    fn wide_buffer_is_nul_terminated_and_utf16() {
        let w = command_line_wide("/auth é").unwrap();
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(String::from_utf16(&w[..w.len() - 1]).unwrap(), "/auth é");
        assert_eq!(command_line_wide("").unwrap(), vec![0]);
    }

    #[test]
    fn wide_buffer_rejects_nul_and_overlong_lines() {
        assert!(command_line_wide("a\0b").is_err());
        let longest = "x".repeat(MAX_COMMAND_LINE_UNITS);
        assert_eq!(
            command_line_wide(&longest).unwrap().len(),
            MAX_COMMAND_LINE_UNITS + 1
        );
        let too_long = "x".repeat(MAX_COMMAND_LINE_UNITS + 1);
        assert!(command_line_wide(&too_long)
            .unwrap_err()
            .contains("too long"));
        // astral characters count as two UTF-16 units
        let astral = "\u{1F600}".repeat(MAX_COMMAND_LINE_UNITS / 2 + 1);
        assert!(command_line_wide(&astral).is_err());
    }

    #[test]
    fn launch_request_splits_exe_from_arguments() {
        let r = parse_launch(&v(&[
            "Z:\\g\\Client64\\WildStar64.exe",
            "/auth",
            "h",
            "/lang",
            "en",
        ]))
        .unwrap();
        assert_eq!(r.exe, "Z:\\g\\Client64\\WildStar64.exe");
        assert_eq!(r.command_line, "/auth h /lang en");
        let only_exe = parse_launch(&v(&["x.exe"])).unwrap();
        assert_eq!(only_exe.command_line, "");
        assert_eq!(parse_launch(&[]), None);
        assert_eq!(parse_launch(&v(&[""])), None);
    }
}
