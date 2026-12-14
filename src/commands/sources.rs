// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a review by hand gets its diff, besides the working tree, the index and a
//! commit range: one commit (`show`), a patch (`patch`, `pager`), two files
//! (`difftool`), Jujutsu (`jj`) and pull requests (`pr`).

use crate::diff::{self, FileDiff};
use crate::git::{self, Source};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What to review.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// The working tree, `--staged`, or a range, as the arguments say.
    #[default]
    Default,
    /// One commit, against its first parent.
    Show(String),
    /// A patch file, or stdin for `-` / none.
    Patch(Option<String>),
    /// A diff already read (pager mode), with where it came from.
    Text { text: String, label: String },
    /// Two files from `git difftool`, and the name to show.
    Pair {
        left: PathBuf,
        right: PathBuf,
        name: Option<String>,
    },
    /// `jj diff --git`, for a revision (default: the working-copy commit).
    Jj(Option<String>),
    /// A pull request: a number, `owner/repo#N`, or its URL.
    Pr(String),
}

/// A diff to review: the repository it belongs to (if any), what it is, and the
/// files when they're not read from git by `diff::load`.
pub struct Resolved {
    pub repo: PathBuf,
    pub source: Source,
    pub files: Option<Vec<FileDiff>>,
    /// The pull request, for posting the review to it.
    pub github: Option<crate::github::Target>,
}

/// Run a program and return its stdout, or why it failed.
fn output(cmd: &mut Command, what: &str) -> Result<String, String> {
    let out = cmd
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not run {what}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{what} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn rev_parse(repo: &Path, rev: &str) -> Result<String, String> {
    let out = git::run(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map_err(|_| format!("{rev}: not a commit"))?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// The empty tree, the "before" of a root commit.
fn empty_tree(repo: &Path) -> Result<String, String> {
    let out = git::run_stdin(repo, &["hash-object", "-t", "tree", "--stdin"], b"")?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// One commit against its first parent (or nothing, for a root commit).
pub fn show(repo: &Path, rev: &str) -> Result<Source, String> {
    let new = rev_parse(repo, rev)?;
    let old = match rev_parse(repo, &format!("{new}^")) {
        Ok(p) => p,
        Err(_) => empty_tree(repo)?,
    };
    let subject = git::run(repo, &["log", "-1", "--format=%h %s", &new])
        .map(|o| String::from_utf8_lossy(&o).trim().to_owned())
        .unwrap_or_else(|_| rev.to_owned());
    Ok(Source::Range {
        old,
        new,
        label: format!("commit {subject}"),
    })
}

fn read_patch_from(r: &mut dyn Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    r.read_to_end(&mut bytes)
        .map_err(|e| format!("reading stdin: {e}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The text of a patch file, or of stdin.
pub fn read_patch(file: Option<&str>) -> Result<(String, String), String> {
    match file {
        None | Some("-") => Ok((
            read_patch_from(&mut std::io::stdin())?,
            "a patch from stdin".into(),
        )),
        Some(p) => {
            let bytes = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
            Ok((
                String::from_utf8_lossy(&bytes).into_owned(),
                format!(
                    "patch {}",
                    Path::new(p)
                        .file_name()
                        .map_or(p.into(), |n| n.to_string_lossy())
                ),
            ))
        }
    }
}

/// `jj diff --git` in `cwd`, and the workspace root.
fn jj(cwd: &Path, rev: Option<&str>) -> Result<(PathBuf, String, String), String> {
    let root = output(Command::new("jj").arg("root").current_dir(cwd), "jj root")?;
    let root = PathBuf::from(root.trim());
    let rev = rev.unwrap_or("@");
    let text = output(
        Command::new("jj")
            .args(["diff", "--git", "--color=never", "-r", rev])
            .current_dir(&root),
        "jj diff",
    )?;
    Ok((root, text, format!("jj revision {rev}")))
}

/// A pull request reference: the number and, if given, the repository (`owner/repo`)
/// and host.
#[derive(Debug, PartialEq, Eq)]
pub struct PrRef {
    pub number: u64,
    pub slug: Option<String>,
    pub host: Option<String>,
    /// True when the URL explicitly used GitLab's `merge_requests` path.
    pub gitlab: bool,
}

/// `123`, `#123`, `owner/repo#123`, or `https://github.com/owner/repo/pull/123`.
pub fn parse_pr(spec: &str) -> Result<PrRef, String> {
    let bad = || format!("{spec}: not a pull request (use 123, owner/repo#123 or its URL)");
    let spec = spec.trim();
    if let Some(rest) = spec
        .strip_prefix("https://")
        .or_else(|| spec.strip_prefix("http://"))
    {
        // A link copied from the page can carry `?w=1` or `#issuecomment-…`.
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let parts: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        // host/owner/repo/pull/N[/files...] or host/owner/repo/merge_requests/N
        if parts.len() >= 5 && (parts[3] == "pull" || parts[3] == "merge_requests") {
            return Ok(PrRef {
                number: parts[4].parse().map_err(|_| bad())?,
                slug: Some(format!("{}/{}", parts[1], parts[2])),
                host: Some(parts[0].to_owned()),
                gitlab: parts[3] == "merge_requests",
            });
        }
        // GitLab: host/group/project/-/merge_requests/N
        if let Some(i) = parts.iter().position(|p| *p == "merge_requests")
            && i >= 3
            && parts.get(i - 1) == Some(&"-")
        {
            return Ok(PrRef {
                number: parts
                    .get(i + 1)
                    .ok_or_else(bad)?
                    .parse()
                    .map_err(|_| bad())?,
                slug: Some(parts[1..i - 1].join("/")),
                host: Some(parts[0].to_owned()),
                gitlab: true,
            });
        }
        return Err(bad());
    }
    match spec.rsplit_once('#') {
        Some((slug, n)) if !slug.is_empty() => Ok(PrRef {
            number: n.parse().map_err(|_| bad())?,
            slug: Some(slug.to_owned()),
            host: None,
            gitlab: false,
        }),
        _ => Ok(PrRef {
            number: spec.trim_start_matches('#').parse().map_err(|_| bad())?,
            slug: None,
            host: None,
            gitlab: false,
        }),
    }
}

/// `owner/repo` from a remote URL (`git@github.com:o/r.git`, `https://github.com/o/r`).
/// `None` for a local path, which has no repository to name.
fn slug_of(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let (host, path) = if let Some(i) = url.find("://") {
        let rest = &url[i + 3..];
        let j = rest.find('/')?;
        (&rest[..j], &rest[j + 1..])
    } else {
        let i = url.find(':')?;
        (&url[..i], &url[i + 1..])
    };
    // `file:///srv/repo` has no host, `C:\repo` is a drive letter, and git
    // reads `./a:b` as a path because of the slash before the colon.
    let local = host.len() < 2 || host.contains(['/', '\\']) || path.contains('\\');
    (!local && !path.is_empty()).then(|| path.to_owned())
}

fn remotes(repo: &Path) -> Vec<(String, String)> {
    let out = git::run(repo, &["remote", "-v"]).unwrap_or_default();
    let mut v: Vec<(String, String)> = String::from_utf8_lossy(&out)
        .lines()
        .filter(|l| l.ends_with("(fetch)"))
        .filter_map(|l| {
            let mut p = l.split_whitespace();
            Some((p.next()?.to_owned(), p.next()?.to_owned()))
        })
        .collect();
    v.dedup();
    v
}

/// The pull request's base branch, from `gh` when it's installed and signed in.
fn gh_base(repo: &Path, pr: &PrRef) -> Option<String> {
    let mut c = Command::new("gh");
    c.args([
        "pr",
        "view",
        &pr.number.to_string(),
        "--json",
        "baseRefName",
        "-q",
        ".baseRefName",
    ])
    .current_dir(repo);
    if let Some(s) = &pr.slug {
        let s = match &pr.host {
            Some(h) => format!("{h}/{s}"),
            None => s.clone(),
        };
        c.args(["--repo", &s]);
    }
    let out = output(&mut c, "gh").ok()?;
    let b = out.trim();
    (!b.is_empty()).then(|| b.to_owned())
}

/// Fetch a pull request's head and diff it against where it left its base branch.
/// Uses plain `git fetch` of `refs/pull/N/head` (GitHub) or
/// `refs/merge-requests/N/head` (GitLab), so it needs no token for a public
/// repository and no `gh`. The base is `base` if given, else what `gh` says, else
/// the remote's default branch.
pub fn pr(
    repo: &Path,
    spec: &str,
    base: Option<&str>,
) -> Result<(Source, Option<crate::github::Target>), String> {
    let r = parse_pr(spec)?;
    let all = remotes(repo);
    // The remote for this repository: the one whose URL names it, else origin.
    let remote = match &r.slug {
        Some(slug) => all
            .iter()
            .find(|(_, url)| slug_of(url).as_deref() == Some(slug.as_str()))
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| {
                format!(
                    "https://{}/{slug}.git",
                    r.host.as_deref().unwrap_or("github.com")
                )
            }),
        None => all
            .iter()
            .find(|(n, _)| n == "origin")
            .or(all.first())
            .map(|(n, _)| n.clone())
            .ok_or("this repository has no remote to fetch the pull request from")?,
    };
    let gitlab = is_gitlab(&r, &remote, &all);
    let refspec = if gitlab {
        format!("refs/merge-requests/{}/head", r.number)
    } else {
        format!("refs/pull/{}/head", r.number)
    };
    eprintln!("verdict: fetching {refspec} from {remote}");
    git::run(
        repo,
        &["fetch", "--quiet", "--no-tags", "--", &remote, &refspec],
    )
    .map_err(|e| format!("could not fetch pull request {}: {e}", r.number))?;
    let head = rev_parse(repo, "FETCH_HEAD")?;
    let base = match base {
        Some(b) => b.to_owned(),
        None => (!gitlab)
            .then(|| gh_base(repo, &r))
            .flatten()
            .unwrap_or_else(|| default_branch(repo, &remote)),
    };
    if base.starts_with('-') {
        return Err(format!("invalid base branch name `{base}`"));
    }
    // Fetch the base too, so the merge base is current.
    let base_rev = if git::run(
        repo,
        &["fetch", "--quiet", "--no-tags", "--", &remote, &base],
    )
    .is_ok()
    {
        rev_parse(repo, "FETCH_HEAD")?
    } else {
        rev_parse(repo, &base)
            .or_else(|_| rev_parse(repo, &format!("{remote}/{base}")))
            .map_err(|_| format!("base branch {base} not found; pass --base BRANCH"))?
    };
    let mb = git::run(repo, &["merge-base", &base_rev, &head])
        .map_err(|e| format!("pull request {} and {base}: {e}", r.number))?;
    let label = match &r.slug {
        Some(s) => format!("pull request {s}#{}", r.number),
        None => format!("pull request #{}", r.number),
    };
    // Where a review would be posted: the slug given, or the remote's.
    let slug = r.slug.clone().or_else(|| {
        all.iter()
            .find(|(n, _)| *n == remote)
            .and_then(|(_, u)| slug_of(u))
    });
    let github = slug.filter(|_| !gitlab).map(|slug| crate::github::Target {
        slug,
        number: r.number,
        commit: head.clone(),
    });
    Ok((
        Source::Range {
            old: String::from_utf8_lossy(&mb).trim().to_owned(),
            new: head,
            label,
        },
        github,
    ))
}

/// Whether `r` targets a GitLab merge request (either explicitly via its URL
/// path, or via a host/remote URL containing `"gitlab"`).
fn is_gitlab(r: &PrRef, remote: &str, all: &[(String, String)]) -> bool {
    r.gitlab
        || r.host.as_deref().is_some_and(|h| h.contains("gitlab"))
        || all.iter().any(|(n, u)| n == remote && u.contains("gitlab"))
}

/// The remote's default branch name: from `refs/remotes/R/HEAD`, else main or
/// master.
fn default_branch(repo: &Path, remote: &str) -> String {
    if let Ok(o) = git::run(
        repo,
        &[
            "symbolic-ref",
            "--quiet",
            &format!("refs/remotes/{remote}/HEAD"),
        ],
    ) {
        let s = String::from_utf8_lossy(&o);
        // refs/remotes/origin/release/2.0 -> release/2.0: branch names have slashes.
        if let Some(b) = s.trim().strip_prefix(&format!("refs/remotes/{remote}/"))
            && !b.is_empty()
        {
            return b.to_owned();
        }
    }
    for b in ["main", "master"] {
        if rev_parse(repo, &format!("{remote}/{b}")).is_ok() || rev_parse(repo, b).is_ok() {
            return b.to_owned();
        }
    }
    "main".into()
}

/// The repository around `cwd`, or `cwd` itself when there's none (a patch or two
/// files can be reviewed anywhere; there's just no draft or notes then).
fn repo_or_cwd(cwd: &Path) -> PathBuf {
    git::toplevel(cwd).unwrap_or_else(|| cwd.to_path_buf())
}

/// Turn `input` into a diff to review. `path` is where the user pointed verdict.
pub fn resolve(input: &Input, path: &Path, base: Option<&str>) -> Result<Option<Resolved>, String> {
    let need_repo = || {
        git::toplevel(path)
            .ok_or_else(|| format!("{} is not inside a git repository", path.display()))
    };
    Ok(Some(match input {
        Input::Default => return Ok(None),
        Input::Show(rev) => {
            let repo = need_repo()?;
            let source = show(&repo, rev)?;
            Resolved {
                repo,
                source,
                files: None,
                github: None,
            }
        }
        Input::Pr(spec) => {
            let repo = need_repo()?;
            let (source, github) = pr(&repo, spec, base)?;
            Resolved {
                repo,
                source,
                files: None,
                github,
            }
        }
        Input::Patch(file) => {
            let (text, label) = read_patch(file.as_deref())?;
            patch_text(path, &text, label)?
        }
        Input::Text { text, label } => patch_text(path, text, label.clone())?,
        Input::Pair { left, right, name } => {
            let name = name.clone().unwrap_or_else(|| {
                right
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            });
            Resolved {
                repo: repo_or_cwd(path),
                files: Some(diff::files_from_pair(left, right, &name)?),
                source: Source::Patch {
                    label: format!("{name} (difftool)"),
                },
                github: None,
            }
        }
        Input::Jj(rev) => {
            let (root, text, label) = jj(path, rev.as_deref())?;
            let repo = git::toplevel(&root).unwrap_or(root);
            Resolved {
                files: Some(diff::files_from_patch(&text, Some(&repo)).or_else(|e| {
                    if text.trim().is_empty() {
                        Ok(Vec::new())
                    } else {
                        Err(e)
                    }
                })?),
                repo,
                source: Source::Patch { label },
                github: None,
            }
        }
    }))
}

fn patch_text(path: &Path, text: &str, label: String) -> Result<Resolved, String> {
    let repo = repo_or_cwd(path);
    let files = if text.trim().is_empty() {
        Vec::new()
    } else {
        diff::files_from_patch(text, Some(&repo))?
    };
    Ok(Resolved {
        repo,
        source: Source::Patch { label },
        files: Some(files),
        github: None,
    })
}

/// How much of git's output `verdict pager` reads to tell a diff from other text.
/// Output with no diff header in its first part goes to the usual pager as it
/// comes, so `git log` on a big repository doesn't wait for all of it.
pub const PAGER_SNIFF: usize = 256 * 1024;
/// The largest diff `verdict pager` reviews. Past this (an unlimited `git log -p`,
/// say), it stops reading and hands everything to the usual pager instead.
pub const PAGER_MAX: usize = 16 * 1024 * 1024;

/// What `verdict pager` read from git.
#[derive(Debug, PartialEq, Eq)]
pub enum Paged {
    /// A whole diff, to review.
    Diff(String),
    /// Text for the usual pager: what was read so far, whether that's all of it,
    /// and whether it's a diff too big to review.
    Text {
        head: Vec<u8>,
        done: bool,
        too_big: bool,
    },
}

/// Read git's output from `r`: until it shows a diff, or `sniff` bytes without
/// one (text: stop there and let the pager stream the rest), or the end. A diff is
/// read to its end, unless it passes `max` bytes.
pub fn read_pager(r: &mut dyn Read, sniff: usize, max: usize) -> Paged {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut more = |buf: &mut Vec<u8>| -> bool {
        loop {
            match r.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    return true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    };
    let mut sniffer = diff::DiffSniffer::default();
    let mut done = false;
    while !sniffer.feed(&buf) && buf.len() < sniff {
        if !more(&mut buf) {
            done = true;
            break;
        }
    }
    if !sniffer.finish(&buf) {
        return Paged::Text {
            head: buf,
            done,
            too_big: false,
        };
    }
    while !done && buf.len() <= max {
        done = !more(&mut buf);
    }
    if done && buf.len() <= max {
        Paged::Diff(String::from_utf8_lossy(&buf).into_owned())
    } else {
        Paged::Text {
            head: buf,
            done,
            too_big: true,
        }
    }
}

/// The pager for text that isn't a diff, as git would pick it: `$VERDICT_TEXT_PAGER`,
/// then `$PAGER` (unless it's verdict), then `less -R`.
fn text_pager() -> String {
    let set = |k: &str| std::env::var(k).ok().filter(|p| !p.trim().is_empty());
    set("VERDICT_TEXT_PAGER")
        .or_else(|| set("PAGER").filter(|p| !p.contains("verdict")))
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "more".into()
            } else {
                "less -R".into()
            }
        })
}

/// Show text that isn't a diff in the usual pager: `head`, then whatever is left of
/// `rest`, as it comes. The pager command runs through the shell, as git runs it,
/// so quoting and options in `$PAGER` work.
pub fn page_text(head: &[u8], rest: Option<&mut dyn Read>) -> Result<(), String> {
    page_with(&text_pager(), head, rest)
}

fn page_with(pick: &str, head: &[u8], rest: Option<&mut dyn Read>) -> Result<(), String> {
    use std::io::Write;
    let mut cmd = if cfg!(windows) {
        let mut parts = pick.split_whitespace();
        let mut c = Command::new(parts.next().unwrap_or("more"));
        c.args(parts);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", pick]);
        c
    };
    let send = |to: &mut dyn Write, rest: Option<&mut dyn Read>| -> std::io::Result<()> {
        to.write_all(head)?;
        if let Some(r) = rest {
            std::io::copy(r, to)?;
        }
        to.flush()
    };
    match cmd.stdin(Stdio::piped()).spawn() {
        Ok(mut c) => {
            if let Some(mut stdin) = c.stdin.take() {
                // Quitting the pager early closes the pipe: that's not an error.
                let _ = send(&mut stdin, rest);
            }
            let _ = c.wait();
            Ok(())
        }
        Err(_) => {
            let _ = send(&mut std::io::stdout().lock(), rest);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, git};

    #[test]
    fn pull_request_references() {
        assert_eq!(
            parse_pr("123").unwrap(),
            PrRef {
                number: 123,
                slug: None,
                host: None,
                gitlab: false,
            }
        );
        assert_eq!(parse_pr("#7").unwrap().number, 7);
        let r = parse_pr("modem-dev/hunk#42").unwrap();
        assert_eq!((r.number, r.slug.as_deref()), (42, Some("modem-dev/hunk")));
        let r = parse_pr("https://github.com/o/r/pull/9/files").unwrap();
        assert_eq!(
            (r.number, r.slug.as_deref(), r.host.as_deref()),
            (9, Some("o/r"), Some("github.com"))
        );
        let r = parse_pr("https://gitlab.com/g/sub/p/-/merge_requests/5").unwrap();
        assert_eq!((r.number, r.slug.as_deref()), (5, Some("g/sub/p")));
        assert!(parse_pr("nope").is_err());
        assert_eq!(slug_of("git@github.com:o/r.git").as_deref(), Some("o/r"));
        assert_eq!(slug_of("https://github.com/o/r").as_deref(), Some("o/r"));
        assert_eq!(
            slug_of("ssh://git@gitlab.com:2222/g/sub/r.git").as_deref(),
            Some("g/sub/r")
        );
        // Local paths aren't repositories on a forge.
        assert_eq!(slug_of(r"C:\Users\me\repo"), None);
        assert_eq!(slug_of("C:/Users/me/repo"), None);
        assert_eq!(slug_of("file:///srv/repo.git"), None);
        assert_eq!(slug_of("/srv/repo"), None);
        assert_eq!(slug_of("./a:b"), None);
    }

    #[test]
    fn pager_decides_early_and_caps_diffs() {
        // Text with no diff: stops after `sniff` bytes, the rest left to stream.
        let text = "not a diff\n".repeat(100_000);
        match read_pager(&mut text.as_bytes(), 4096, 1 << 20) {
            Paged::Text {
                head,
                done,
                too_big,
            } => {
                assert!(head.len() < 4096 + 64 * 1024 && head.len() < text.len());
                assert!(!done && !too_big);
            }
            d => panic!("{d:?}"),
        }
        // Short text: all of it.
        assert_eq!(
            read_pager(&mut "a\nb\n".as_bytes(), 4096, 1 << 20),
            Paged::Text {
                head: b"a\nb\n".to_vec(),
                done: true,
                too_big: false
            }
        );
        // A diff is read whole.
        let one = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(
            read_pager(&mut one.as_bytes(), 4096, 1 << 20),
            Paged::Diff(one.into())
        );
        // A diff over the limit goes to the pager.
        let big = one.repeat(50_000);
        match read_pager(&mut big.as_bytes(), 4096, 1 << 20) {
            Paged::Text { too_big, done, .. } => assert!(too_big && !done),
            d => panic!("{d:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn text_pager_runs_through_the_shell_and_gets_the_rest() {
        let dir = testutil::temp_dir("pager-sh");
        let out = dir.join("paged out.txt");
        // Quoting only works when the shell runs the command.
        let cmd = format!("cat > '{}'", out.display());
        page_with(&cmd, b"head\n", Some(&mut "rest\n".as_bytes())).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "head\nrest\n");
        // A pager that quits early isn't an error.
        page_with("true", &vec![b'x'; 1 << 20], None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_branch_keeps_slashes() {
        let up = testutil::repo("default-up");
        std::fs::write(up.join("a.txt"), "a\n").unwrap();
        git(&up, &["add", "."]);
        git(&up, &["commit", "-qm", "c"]);
        git(&up, &["branch", "-qm", "release/2.0"]);
        let me = testutil::temp_dir("default-me");
        git(&me, &["clone", "-q", up.to_str().unwrap(), "."]);
        assert_eq!(default_branch(&me, "origin"), "release/2.0");
        let _ = std::fs::remove_dir_all(&up);
        let _ = std::fs::remove_dir_all(&me);
    }

    #[test]
    fn show_diffs_a_commit_against_its_parent() {
        let dir = testutil::repo("show");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "first"]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(&dir, &["commit", "-qam", "second"]);
        let s = show(&dir, "HEAD").unwrap();
        let files = diff::load(&dir, &s, None).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].old, ["one\n"]);
        assert!(s.describe().contains("second"));
        // A root commit is diffed against nothing.
        let root = show(&dir, "HEAD~1").unwrap();
        let files = diff::load(&dir, &root, None).unwrap();
        assert_eq!(files[0].new, ["one\n"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pull_requests_from_a_local_remote() {
        // A "remote" with refs/pull/1/head, like GitHub has.
        let up = testutil::repo("pr-up");
        std::fs::write(up.join("a.txt"), "base\n").unwrap();
        git(&up, &["add", "."]);
        git(&up, &["commit", "-qm", "base"]);
        git(&up, &["checkout", "-qb", "feature"]);
        std::fs::write(up.join("a.txt"), "feature\n").unwrap();
        git(&up, &["commit", "-qam", "feature"]);
        git(&up, &["update-ref", "refs/pull/1/head", "feature"]);
        git(&up, &["checkout", "-q", "main"]);
        let me = testutil::temp_dir("pr-me");
        git(&me, &["clone", "-q", up.to_str().unwrap(), "."]);
        let (s, target) = pr(&me, "1", Some("main")).unwrap();
        // A local path isn't a GitHub repository: nowhere to post a review.
        assert_eq!(target, None);
        let files = diff::load(&me, &s, None).unwrap();
        assert_eq!(files[0].new, ["feature\n"]);
        assert_eq!(s.describe(), "pull request #1");
        let _ = std::fs::remove_dir_all(&up);
        let _ = std::fs::remove_dir_all(&me);
    }

    #[test]
    fn pr_urls_with_a_fragment_or_query() {
        let r = parse_pr("https://github.com/o/r/pull/9#issuecomment-123").unwrap();
        assert_eq!(r.number, 9);
        assert_eq!(r.slug.as_deref(), Some("o/r"));
        assert_eq!(
            parse_pr("https://github.com/o/r/pull/9?w=1")
                .unwrap()
                .number,
            9
        );
        assert_eq!(
            parse_pr("https://github.com/o/r/pull/9/files#diff-abc")
                .unwrap()
                .number,
            9
        );
    }

    #[test]
    fn self_hosted_gitlab_mr_urls_are_identified_as_gitlab() {
        let r = parse_pr("https://git.company.com/team/app/-/merge_requests/42").unwrap();
        assert_eq!(r.number, 42);
        assert_eq!(r.slug.as_deref(), Some("team/app"));
        assert_eq!(r.host.as_deref(), Some("git.company.com"));
        assert!(r.gitlab);
        assert!(is_gitlab(
            &r,
            "origin",
            &[(
                "origin".into(),
                "https://git.company.com/team/app.git".into()
            )]
        ));

        let r2 = parse_pr("https://git.company.com/team/app/merge_requests/7").unwrap();
        assert!(r2.gitlab);
        assert!(is_gitlab(&r2, "origin", &[]));

        let gh = parse_pr("https://git.company.com/team/app/pull/7").unwrap();
        assert!(!gh.gitlab);
        assert!(!is_gitlab(&gh, "origin", &[]));
    }

    #[test]
    fn pr_rejects_option_like_base_branch_names() {
        let up = testutil::repo("pr-flag-up");
        std::fs::write(up.join("a.txt"), "base\n").unwrap();
        git(&up, &["add", "."]);
        git(&up, &["commit", "-qm", "base"]);
        git(&up, &["checkout", "-qb", "feature"]);
        std::fs::write(up.join("a.txt"), "feature\n").unwrap();
        git(&up, &["commit", "-qam", "feature"]);
        git(&up, &["update-ref", "refs/pull/1/head", "feature"]);
        git(&up, &["checkout", "-q", "main"]);
        let me = testutil::temp_dir("pr-flag-me");
        git(&me, &["clone", "-q", up.to_str().unwrap(), "."]);

        let err = pr(&me, "1", Some("--upload-pack=false")).unwrap_err();
        assert!(err.contains("invalid base branch"), "{err}");

        let _ = std::fs::remove_dir_all(&up);
        let _ = std::fs::remove_dir_all(&me);
    }

    #[test]
    fn read_patch_from_accepts_non_utf8_bytes() {
        let raw = b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-caf\xe9\n+caf\xe9!\n";
        let text = read_patch_from(&mut &raw[..]).unwrap();
        assert!(text.contains("diff --git a/x b/x"));
        assert!(text.contains('\u{FFFD}'));
    }

    #[test]
    fn read_pager_sniffs_incrementally_across_tiny_chunks() {
        struct TinyReader<'a> {
            data: &'a [u8],
            step: usize,
        }
        impl Read for TinyReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.data.len().min(self.step).min(buf.len());
                buf[..n].copy_from_slice(&self.data[..n]);
                self.data = &self.data[n..];
                Ok(n)
            }
        }

        // Colored diff arriving 7 bytes at a time, including a final line without trailing `\n`.
        let colored = "\x1b[1mdiff --git a/x b/x\x1b[m\n\x1b[36m@@ -1 +1 @@\x1b[m";
        let mut r = TinyReader {
            data: colored.as_bytes(),
            step: 7,
        };
        assert_eq!(
            read_pager(&mut r, 4096, 1 << 20),
            Paged::Diff(colored.to_owned())
        );

        // Large non-diff text arriving in small chunks stops promptly at `sniff`.
        let text = "plain log line\n".repeat(4000);
        let mut r = TinyReader {
            data: text.as_bytes(),
            step: 13,
        };
        match read_pager(&mut r, 4096, 1 << 20) {
            Paged::Text {
                head,
                done,
                too_big,
            } => {
                assert!(head.len() >= 4096 && head.len() < 4096 + 64);
                assert!(!done && !too_big);
            }
            other => panic!("expected Text, got {other:?}"),
        }
    }
}
