// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Stoke contributors. See LICENSE.

//! Small helpers for URLs: percent-encoding and GitHub repo links. Shared by
//! the server (which checks links) and the CLI (which builds them).

/// Percent-encode everything but unreserved characters (RFC 3986).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

const PREFIX: &str = "https://github.com/";

/// `Some(url)` only for exactly `https://github.com/<owner>/<repo>`: no other
/// host, no query, no fragment, no extra path, no trailing slash or `.git`.
pub fn valid_repo_url(url: &str) -> Option<&str> {
    let (owner, repo) = url.strip_prefix(PREFIX)?.split_once('/')?;
    let owner_ok = (1..=39).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-');
    let repo_ok = (1..=100).contains(&repo.len())
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        && !repo.starts_with('.')
        && !repo.ends_with(".git");
    (owner_ok && repo_ok).then_some(url)
}

/// Turn what people paste or what `git remote` prints into the https form:
/// `git@github.com:o/r.git`, `ssh://git@github.com/o/r.git` and
/// `https://github.com/o/r(.git)(/)` all become `https://github.com/o/r`.
/// Returns `None` if the result is not a valid GitHub repo URL.
pub fn github_https(remote: &str) -> Option<String> {
    let s = remote.trim();
    let path = s
        .strip_prefix("git@github.com:")
        .or_else(|| s.strip_prefix("ssh://git@github.com/"))
        .or_else(|| s.strip_prefix(PREFIX))?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let url = format!("{PREFIX}{path}");
    valid_repo_url(&url).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_everything_unsafe() {
        assert_eq!(encode("my game/<x>"), "my%20game%2F%3Cx%3E");
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(encode("é"), "%C3%A9");
    }

    #[test]
    fn only_plain_github_repo_urls_are_valid() {
        for ok in [
            "https://github.com/hackclub/ember",
            "https://github.com/a/b.c_d-e",
            "https://github.com/ims-asb/ember",
        ] {
            assert_eq!(valid_repo_url(ok), Some(ok), "{ok}");
        }
        for bad in [
            "",
            "http://github.com/o/r",
            "https://gitlab.com/o/r",
            "https://github.com.evil.com/o/r",
            "https://evil.com/https://github.com/o/r",
            "https://github.com/o",
            "https://github.com/o/",
            "https://github.com/o/r/",
            "https://github.com/o/r.git",
            "https://github.com/o/r/issues",
            "https://github.com/o/r?x=1",
            "https://github.com/o/r#frag",
            "https://github.com/o/r r",
            "https://github.com/-o/r",
            "https://github.com/o-/r",
            "https://github.com/o/..",
            "https://github.com/o/<script>",
            "https://user@github.com/o/r",
            "https://github.com:443/o/r",
            "javascript:alert(1)",
            " https://github.com/o/r",
        ] {
            assert_eq!(valid_repo_url(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn git_remotes_become_https_urls() {
        let want = Some("https://github.com/o/r".to_string());
        for remote in [
            "git@github.com:o/r.git",
            "git@github.com:o/r",
            "ssh://git@github.com/o/r.git",
            "https://github.com/o/r.git",
            "https://github.com/o/r/",
            "https://github.com/o/r\n",
        ] {
            assert_eq!(github_https(remote), want, "{remote:?}");
        }
        for remote in [
            "git@gitlab.com:o/r.git",
            "https://gitlab.com/o/r",
            "/home/me/repo",
            "git@github.com:o",
            "",
        ] {
            assert_eq!(github_https(remote), None, "{remote:?}");
        }
    }
}
