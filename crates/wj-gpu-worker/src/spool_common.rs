//! What every spool implementation shares: the file-name grammar and why a job file is refused.

/// A spool file name: `<client>-<seq>` (`[a-z0-9]{1,32}`, `-`, `[0-9]{1,20}`) and the suffix (T3).
pub fn valid_name(name: &str, suffix: &str) -> bool {
    let Some(stem) = name.strip_suffix(suffix) else { return false };
    let Some((client, seq)) = stem.split_once('-') else { return false };
    valid_client(client) && (1..=20).contains(&seq.len()) && seq.bytes().all(|b| b.is_ascii_digit())
}

/// A client id: `[a-z0-9]{1,32}`.
pub fn valid_client(c: &str) -> bool {
    (1..=32).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Why a job file was not read.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not a regular file with one link, owned by this user (T3): removed unread.
    NotAJobFile,
    /// Over the size cap (T5).
    TooBig,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_grammar() {
        assert!(valid_name("abc123-42.job", ".job"));
        for n in ["../x-1.job", "a/b-1.job", "A-1.job", "abc-.job", "-1.job", "abc-1x.job", "abc-1.res", "abc-1.job.tmp", ""] {
            assert!(!valid_name(n, ".job"), "{n} accepted");
        }
        assert!(!valid_name(&format!("{}-1.job", "a".repeat(33)), ".job"));
        assert!(!valid_name(&format!("a-{}.job", "1".repeat(21)), ".job"));
    }
}
