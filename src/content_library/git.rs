// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Read-only git pull of template files, through the `git` binary in a subprocess (never in-process).
//!
//! * https only; the address the SSRF guard resolved is handed to git (`http.curloptResolve`), so a DNS
//!   answer that changes after the check cannot redirect the fetch.
//! * No credentials: a URL with a user name or password is refused before this module is reached.
//! * A shallow, blob-less fetch of one ref into a throw-away bare repository (no checkout, no hooks, no
//!   submodules, no LFS, no redirects, no prompts, a clean environment), 60 seconds per command.
//! * Only files under `templates/` and `blueprints/` are read, only regular files, at most
//!   [`super::MAX_FILES`] of them and [`super::MAX_FILE_BYTES`] each; the size is known from the tree
//!   before a blob is read.
//!
//! The real fetcher is not exercised by the tests (no network access); the tests use a fake and check
//! the command line and the tree parser. Not verified against a live git server.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_REPO_BYTES: u64 = 50 * 1024 * 1024;
const MAX_TREE_LISTING: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: String,
    pub host: String,
    pub port: u16,
    /// The address the SSRF guard approved.
    pub addr: SocketAddr,
    /// A branch, tag or full commit SHA.
    pub reference: String,
    /// When set, the fetched commit must be exactly this SHA.
    pub expect_sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub sha: String,
    /// (path, text) of every file under templates/ and blueprints/.
    pub files: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// git is not available here: the API answers 501.
    Unavailable(String),
    Failed(String),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::Unavailable(m) | GitError::Failed(m) => f.write_str(m),
        }
    }
}

#[allow(async_fn_in_trait)]
pub trait GitFetcher {
    async fn fetch(&self, req: &FetchRequest) -> Result<Fetched, GitError>;
}

pub fn is_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// A ref name git would accept on a command line without being read as an option.
pub fn valid_ref(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 100
        && !r.starts_with('-')
        && !r.contains("..")
        && r.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
}

/// The arguments of the fetch, with every hardening flag. Pure, so it is tested.
pub fn fetch_args(req: &FetchRequest) -> Vec<String> {
    let resolve = format!("{}:{}:{}", req.host, req.port, req.addr.ip());
    vec![
        "-c".into(),
        "protocol.allow=never".into(),
        "-c".into(),
        "protocol.https.allow=always".into(),
        "-c".into(),
        "http.followRedirects=false".into(),
        "-c".into(),
        "core.hooksPath=/dev/null".into(),
        "-c".into(),
        format!("http.curloptResolve={resolve}"),
        "fetch".into(),
        "--depth=1".into(),
        "--no-tags".into(),
        "--no-recurse-submodules".into(),
        "--filter=blob:none".into(),
        "--".into(),
        req.url.clone(),
        req.reference.clone(),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub object: String,
    pub size: u64,
    pub path: String,
}

/// Parse `git ls-tree -r -l -z` output. Anything that is not a regular file (a symlink, a submodule)
/// is an error: a template repository has no reason to carry one.
pub fn parse_ls_tree(raw: &str) -> Result<Vec<TreeEntry>, String> {
    let mut out = Vec::new();
    for rec in raw.split('\0').filter(|r| !r.is_empty()) {
        let (meta, path) = rec
            .split_once('\t')
            .ok_or_else(|| "unreadable tree listing".to_string())?;
        let parts: Vec<&str> = meta.split_whitespace().collect();
        let [mode, kind, object, size] = parts.as_slice() else {
            return Err("unreadable tree listing".into());
        };
        if *kind != "blob" || !matches!(*mode, "100644" | "100755") {
            return Err(format!(
                "'{}' is a {} (mode {}); only regular files are read",
                path.chars().take(60).collect::<String>(),
                if *kind == "commit" {
                    "submodule"
                } else {
                    "link or special file"
                },
                mode
            ));
        }
        let size: u64 = size
            .parse()
            .map_err(|_| "unreadable tree listing".to_string())?;
        out.push(TreeEntry {
            object: (*object).to_string(),
            size,
            path: path.to_string(),
        });
    }
    if out.len() > super::MAX_FILES {
        return Err(format!(
            "the repository has {} files under templates/ and blueprints/; the limit is {}",
            out.len(),
            super::MAX_FILES
        ));
    }
    if let Some(big) = out.iter().find(|e| e.size > super::MAX_FILE_BYTES as u64) {
        return Err(format!(
            "'{}' is {} bytes; the limit is {}",
            big.path.chars().take(60).collect::<String>(),
            big.size,
            super::MAX_FILE_BYTES
        ));
    }
    Ok(out)
}

/// Fetches with the system `git`.
pub struct SystemGit;

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir_size(p: &Path) -> u64 {
    let mut total = 0;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => total += dir_size(&e.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

async fn run(dir: &Path, args: &[String]) -> Result<Vec<u8>, GitError> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "https")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = match tokio::time::timeout(COMMAND_TIMEOUT, cmd.output()).await {
        Err(_) => return Err(GitError::Failed("git did not finish in 60 seconds".into())),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(GitError::Unavailable(
                "git is not installed in this image; git template sync is not available here"
                    .into(),
            ));
        }
        Ok(Err(e)) => return Err(GitError::Failed(format!("could not run git: {e}"))),
        Ok(Ok(o)) => o,
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        // The URL carries no credentials (refused earlier), but keep the message short anyway.
        let short: String = err.lines().take(3).collect::<Vec<_>>().join("; ");
        return Err(GitError::Failed(format!(
            "git {} failed: {}",
            args.iter()
                .find(|a| !a.starts_with('-') && *a != "protocol.allow=never")
                .map(String::as_str)
                .unwrap_or(""),
            short.chars().take(300).collect::<String>()
        )));
    }
    Ok(out.stdout)
}

impl GitFetcher for SystemGit {
    async fn fetch(&self, req: &FetchRequest) -> Result<Fetched, GitError> {
        if !valid_ref(&req.reference) {
            return Err(GitError::Failed(format!(
                "'{}' is not a usable branch, tag or commit",
                req.reference.chars().take(40).collect::<String>()
            )));
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = TempDir(
            std::env::temp_dir().join(format!("veyron-gitsync-{}-{nanos}", std::process::id())),
        );
        std::fs::create_dir_all(&dir.0)
            .map_err(|e| GitError::Failed(format!("could not make a work directory: {e}")))?;
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        run(&dir.0, &s(&["init", "--bare", "--quiet", "."])).await?;
        run(&dir.0, &fetch_args(req)).await?;
        if dir_size(&dir.0) > MAX_REPO_BYTES {
            return Err(GitError::Failed(format!(
                "the fetched repository is larger than {} MiB",
                MAX_REPO_BYTES / 1024 / 1024
            )));
        }
        let sha = String::from_utf8_lossy(
            &run(
                &dir.0,
                &s(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"]),
            )
            .await?,
        )
        .trim()
        .to_string();
        if !is_sha(&sha) {
            return Err(GitError::Failed("git did not return a commit".into()));
        }
        if let Some(want) = &req.expect_sha
            && !want.eq_ignore_ascii_case(&sha)
        {
            return Err(GitError::Failed(format!(
                "the pinned commit is {}, but '{}' is now at {}; re-pin to accept the change",
                &want[..want.len().min(12)],
                req.reference,
                &sha[..12]
            )));
        }
        let listing = run(
            &dir.0,
            &s(&[
                "ls-tree",
                "-r",
                "-l",
                "-z",
                &sha,
                "--",
                "templates",
                "blueprints",
            ]),
        )
        .await?;
        if listing.len() > MAX_TREE_LISTING {
            return Err(GitError::Failed("the tree listing is too large".into()));
        }
        let entries =
            parse_ls_tree(&String::from_utf8_lossy(&listing)).map_err(GitError::Failed)?;
        let mut files = Vec::new();
        for e in entries {
            let blob = run(&dir.0, &s(&["cat-file", "blob", &e.object])).await?;
            let text = String::from_utf8(blob).map_err(|_| {
                GitError::Failed(format!(
                    "'{}' is not UTF-8 text",
                    e.path.chars().take(60).collect::<String>()
                ))
            })?;
            files.push((e.path, text));
        }
        Ok(Fetched { sha, files })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> FetchRequest {
        FetchRequest {
            url: "https://git.example.org/acme/templates.git".into(),
            host: "git.example.org".into(),
            port: 443,
            addr: "93.184.216.34:443".parse().unwrap(),
            reference: "main".into(),
            expect_sha: None,
        }
    }

    #[test]
    fn the_fetch_is_https_only_shallow_and_pinned_to_the_guarded_address() {
        let a = fetch_args(&req()).join(" ");
        assert!(a.contains("protocol.allow=never"));
        assert!(a.contains("protocol.https.allow=always"));
        assert!(a.contains("http.followRedirects=false"));
        assert!(a.contains("core.hooksPath=/dev/null"));
        assert!(a.contains("http.curloptResolve=git.example.org:443:93.184.216.34"));
        assert!(a.contains("--depth=1") && a.contains("--no-recurse-submodules"));
        assert!(a.ends_with("-- https://git.example.org/acme/templates.git main"));
    }

    #[test]
    fn refs_cannot_be_read_as_options() {
        assert!(valid_ref("main") && valid_ref("release/1.2") && valid_ref("v1.0.0"));
        for bad in ["", "-x", "--upload-pack=sh", "a..b", "a b", "a;b", "a\nb"] {
            assert!(!valid_ref(bad), "{bad:?}");
        }
        assert!(is_sha(&"a".repeat(40)) && !is_sha("main") && !is_sha(&"g".repeat(40)));
    }

    #[test]
    fn the_tree_listing_is_parsed_and_non_files_are_refused() {
        let ok = format!(
            "100644 blob {} {:>7}\ttemplates/web.json\0100755 blob {} {:>7}\tblueprints/a.json\0",
            "a".repeat(40),
            120,
            "b".repeat(40),
            30
        );
        let e = parse_ls_tree(&ok).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].path, "templates/web.json");
        assert_eq!(e[0].size, 120);
        let link = format!(
            "120000 blob {} {:>7}\ttemplates/x.json\0",
            "a".repeat(40),
            5
        );
        assert!(
            parse_ls_tree(&link)
                .unwrap_err()
                .contains("only regular files")
        );
        let sub = format!("160000 commit {} {:>7}\ttemplates/sub\0", "a".repeat(40), 0);
        assert!(parse_ls_tree(&sub).unwrap_err().contains("submodule"));
        let big = format!(
            "100644 blob {} {:>7}\ttemplates/big.json\0",
            "a".repeat(40),
            super::super::MAX_FILE_BYTES + 1
        );
        assert!(parse_ls_tree(&big).unwrap_err().contains("limit"));
        assert!(parse_ls_tree("garbage").is_err());
    }

    #[test]
    fn too_many_files_are_refused() {
        let many: String = (0..=super::super::MAX_FILES)
            .map(|i| {
                format!(
                    "100644 blob {} {:>7}\ttemplates/t{i}.json\0",
                    "a".repeat(40),
                    10
                )
            })
            .collect();
        assert!(parse_ls_tree(&many).unwrap_err().contains("limit"));
    }
}
