//! Parsing `/proc`.

/// A process's state (the letter in `/proc/<pid>/stat`) and parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) state: u8,
    pub(crate) parent: i32,
}

/// Parses the state and parent out of the contents of `/proc/<pid>/stat`.
pub(crate) fn parse_stat(stat: &[u8]) -> Option<Stat> {
    // The command name in parentheses may contain spaces and parentheses
    let close = stat.iter().rposition(|&byte| byte == b')')?;
    // ") S 1234 ..."
    let rest = stat.get(close + 2..)?;
    let state = *rest.first()?;
    let rest = std::str::from_utf8(rest.get(2..)?).ok()?;
    Some(Stat {
        state,
        parent: rest.split(' ').next()?.parse().ok()?,
    })
}

/// A process's state and parent, or `None` if it's gone.
pub(crate) fn stat(pid: u32) -> Option<Stat> {
    parse_stat(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_with_odd_names() {
        assert_eq!(
            parse_stat(b"42 (a) b) S 7 42 42 0 -1"),
            Some(Stat {
                state: b'S',
                parent: 7
            })
        );
        assert_eq!(parse_stat(b"42 (x"), None);
    }

    #[test]
    fn own_stat() {
        let me = stat(std::process::id()).unwrap();
        assert_eq!(me.parent as u32, std::os::unix::process::parent_id());
    }
}
