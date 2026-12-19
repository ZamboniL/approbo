// SPDX-License-Identifier: GPL-3.0-or-later
//! Thin wrapper around the `git` CLI. We shell out instead of linking libgit2:
//! zero build deps, and git itself is always the source of truth.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The result of a git operation.
pub type Result<T> = std::result::Result<T, Error>;

/// Why a git operation failed.
#[derive(Debug)]
pub enum Error {
    /// git couldn't be started: not installed, or not on PATH.
    Spawn(std::io::Error),
    /// git ran and failed.
    Git { args: String, stderr: String },
    /// Reading or writing a file failed.
    Io { path: String, err: std::io::Error },
    /// Something git said that we can't use, or input that isn't valid, such as a
    /// range that isn't one.
    Invalid(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Spawn(e) => write!(f, "failed to run git: {e}"),
            Error::Git { args, stderr } => write!(f, "git {args}: {stderr}"),
            Error::Io { path, err } => write!(f, "{path}: {err}"),
            Error::Invalid(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for String {
    fn from(e: Error) -> String {
        e.to_string()
    }
}

impl Error {
    /// A failed file operation on `path`.
    pub fn io(path: &str) -> impl FnOnce(std::io::Error) -> Error + '_ {
        move |err| Error::Io {
            path: path.to_owned(),
            err,
        }
    }
}

/// Which index file a git command reads and writes.
#[derive(Clone, Copy, Debug)]
pub enum Index<'a> {
    /// The repository's own index: what `git add` stages.
    Git,
    /// Another index file.
    File(&'a Path),
}

fn git_in(repo: &Path, index: Index) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(repo);
    if let Index::File(f) = index {
        c.env("GIT_INDEX_FILE", f);
    }
    // No optional locks: `git status` would otherwise rewrite the index to refresh
    // its stat data, holding index.lock while it does. Watch mode runs it every
    // second, and the agent's own `git add` or `git commit` would then fail on
    // the lock. Locks git needs for a change it was asked to make are still taken.
    c.env("GIT_OPTIONAL_LOCKS", "0");
    c
}

fn check(args: &[&str], out: std::process::Output) -> Result<Vec<u8>> {
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(Error::Git {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        })
    }
}

/// Run `git ARGS` in `repo` and return its stdout, or an error with its stderr.
pub fn run(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run_in(repo, Index::Git, args)
}

/// [`run`], with `index` as the index.
pub fn run_in(repo: &Path, index: Index, args: &[&str]) -> Result<Vec<u8>> {
    let out = git_in(repo, index)
        .args(args)
        .output()
        .map_err(Error::Spawn)?;
    check(args, out)
}

/// Run git with `input` on its stdin. The input is written on its own thread while
/// the output is read: git may fill the stdout pipe before it has read all of its
/// input, and writing everything first would then wait on it forever.
pub fn run_stdin(repo: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    run_stdin_in(repo, Index::Git, args, input)
}

/// [`run_stdin`], with `index` as the index.
fn run_stdin_in(repo: &Path, index: Index, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    let mut child = git_in(repo, index)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Error::Spawn)?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let (wrote, out) = std::thread::scope(|s| {
        // Dropping `stdin` when the write is done closes it, so git sees the end.
        let writer = s.spawn(move || stdin.write_all(input));
        let out = child.wait_with_output();
        (writer.join(), out)
    });
    let out = check(args, out.map_err(Error::Spawn)?)?;
    // A write error with a successful exit means git stopped reading early, which
    // it doesn't do for the commands we run: something is wrong.
    match wrote {
        Ok(Ok(())) => Ok(out),
        Ok(Err(e)) => Err(Error::Invalid(format!("git {}: {e}", args.join(" ")))),
        Err(_) => Err(Error::Invalid("writing to git panicked".into())),
    }
}

/// A file mode as git records it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// 100644
    Regular,
    /// 100755
    Executable,
    /// 120000
    Symlink,
    /// 160000: a submodule.
    Gitlink,
}

impl Mode {
    /// Parse git's octal mode. Unusual regular-file modes that old gits wrote, such
    /// as 100664, count as regular files.
    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "100755" => Mode::Executable,
            "120000" => Mode::Symlink,
            "160000" => Mode::Gitlink,
            _ if s.starts_with("100") => Mode::Regular,
            _ => return None,
        })
    }

    /// The mode as git writes it: `100644`, `100755`.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Regular => "100644",
            Mode::Executable => "100755",
            Mode::Symlink => "120000",
            Mode::Gitlink => "160000",
        }
    }

    /// Stored as a blob: a file, or a symlink, whose blob is its target.
    pub fn is_blob(self) -> bool {
        self != Mode::Gitlink
    }

    /// What it is, in words.
    pub fn describe(self) -> &'static str {
        match self {
            Mode::Regular => "regular file",
            Mode::Executable => "executable file",
            Mode::Symlink => "symlink",
            Mode::Gitlink => "submodule",
        }
    }
}

/// Whether git records the executable bit in this repository (`core.fileMode`).
/// Never where files have no such bit. Cached per repository.
pub fn tracks_exec_bit(repo: &Path) -> bool {
    if !cfg!(unix) {
        return false;
    }
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<PathBuf, bool>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock()
        && let Some(&v) = map.get(repo)
    {
        return v;
    }
    let v = run(repo, &["config", "--bool", "core.fileMode"])
        .map_or(true, |o| String::from_utf8_lossy(&o).trim() != "false");
    if let Ok(mut map) = cache.lock() {
        map.insert(repo.to_path_buf(), v);
    }
    v
}

/// The mode git would record for a working-tree file with metadata `meta` (from
/// `symlink_metadata`): a symlink is one, and the executable bit counts when
/// `exec_bit` says git tracks it. Otherwise the file keeps `tracked`, the mode it
/// had, or is a regular file.
pub fn worktree_mode(meta: &std::fs::Metadata, tracked: Option<Mode>, exec_bit: bool) -> Mode {
    if meta.file_type().is_symlink() {
        return Mode::Symlink;
    }
    #[cfg(unix)]
    if exec_bit {
        use std::os::unix::fs::PermissionsExt;
        // Like git: the owner's bit decides.
        return if meta.permissions().mode() & 0o100 != 0 {
            Mode::Executable
        } else {
            Mode::Regular
        };
    }
    let _ = exec_bit;
    match tracked {
        Some(m @ (Mode::Regular | Mode::Executable)) => m,
        // A symlink checked out as a plain file, where there are none.
        Some(Mode::Symlink) if !cfg!(unix) => Mode::Symlink,
        _ => Mode::Regular,
    }
}

/// Whether `path` (repo-relative) is something git stores as a blob in the working
/// tree: a file, or a symlink (dangling ones too).
pub fn on_disk(repo: &Path, path: &str) -> bool {
    std::fs::symlink_metadata(repo.join(path)).is_ok_and(|m| m.is_file() || m.is_symlink())
}

/// What git stores for the symlink at `path`: its target. `None` when it isn't one.
pub fn link_target(path: &Path) -> Option<Vec<u8>> {
    if !std::fs::symlink_metadata(path).ok()?.is_symlink() {
        return None;
    }
    let target = std::fs::read_link(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(target.as_os_str().as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        Some(target.to_string_lossy().replace('\\', "/").into_bytes())
    }
}

/// An entry of a tree or of the index.
pub struct Item {
    pub mode: Mode,
    /// The blob's object id.
    pub oid: String,
}

/// `paths` in runs short enough to pass on one command line. Windows caps a whole
/// command line at 32K characters; Linux allows far more, but the same budget is
/// plenty there.
fn arg_chunks<'a>(paths: &'a [&'a str]) -> impl Iterator<Item = &'a [&'a str]> {
    const BUDGET: usize = 24_000;
    let mut rest = paths;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut len = 0;
        let n = rest
            .iter()
            .take_while(|p| {
                len += p.len() + 3; // a space, and quotes if the path needs them
                len <= BUDGET
            })
            .count()
            .max(1);
        let (chunk, tail) = rest.split_at(n);
        rest = tail;
        Some(chunk)
    })
}

/// Where to read a file's version from: an index or a commit.
#[derive(Clone, Copy, Debug)]
pub enum Rev<'a> {
    Index(Index<'a>),
    /// A commit or tree.
    Tree(&'a str),
}

/// The entries for `paths` in `rev`, in a few git calls however many paths there
/// are. Paths that aren't there are left out.
pub fn items(repo: &Path, rev: Rev, paths: &[&str]) -> Result<HashMap<String, Item>> {
    let mut found = HashMap::new();
    let (index, tree) = match rev {
        Rev::Index(i) => (i, None),
        Rev::Tree(t) => (Index::Git, Some(t)),
    };
    for chunk in arg_chunks(paths) {
        let mut args = vec!["--literal-pathspecs"];
        match tree {
            None => args.extend(["ls-files", "--stage", "-z", "--"]),
            Some(t) => args.extend(["ls-tree", "-r", "-z", "--full-tree", t, "--"]),
        }
        args.extend_from_slice(chunk);
        let out = run_in(repo, index, &args)?;
        for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            // ls-files: "<mode> <oid> <stage>\t<path>"; ls-tree: "<mode> <type> <oid>\t<path>".
            let rec = String::from_utf8_lossy(rec);
            let Some((meta, path)) = rec.split_once('\t') else {
                continue;
            };
            let f: Vec<&str> = meta.split(' ').collect();
            // The index lists mode, oid and stage; a tree lists mode, type and oid.
            let ((true, [mode, oid, _]) | (false, [mode, _, oid])) = (tree.is_none(), f.as_slice())
            else {
                continue;
            };
            let Some(mode) = Mode::parse(mode) else {
                continue;
            };
            // With a conflict the index has several stages; the first will do.
            found.entry(path.to_owned()).or_insert(Item {
                mode,
                oid: (*oid).to_owned(),
            });
        }
    }
    Ok(found)
}

/// Which of `oids` the object database holds as blobs, in one git call.
pub fn present(repo: &Path, oids: &[&str]) -> Result<std::collections::HashSet<String>> {
    if oids.is_empty() {
        return Ok(Default::default());
    }
    if let Some(bad) = oids
        .iter()
        .find(|o| o.is_empty() || o.chars().any(|c| c.is_whitespace() || c == '\0'))
    {
        return Err(Error::Invalid(format!("invalid object id: {bad:?}")));
    }
    let input = oids.join("\n") + "\n";
    let out = run_stdin(repo, &["cat-file", "--batch-check"], input.as_bytes())?;
    // "<oid> <type> <size>", "<oid> missing", or "<oid> ambiguous".
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            let (Some(oid), Some("blob"), Some(size), None) =
                (f.next(), f.next(), f.next(), f.next())
            else {
                return None;
            };
            size.parse::<u64>().ok()?;
            Some(oid.to_owned())
        })
        .collect())
}

/// The contents of each blob in `oids`, in order, in one git call.
pub fn blobs(repo: &Path, oids: &[&str]) -> Result<Vec<Vec<u8>>> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let input = oids.join("\n") + "\n";
    let out = run_stdin(repo, &["cat-file", "--batch"], input.as_bytes())?;
    let bad = || Error::Invalid("git cat-file --batch: unexpected output".into());
    let mut rest = out.as_slice();
    let mut blobs = Vec::with_capacity(oids.len());
    for oid in oids {
        // "<oid> <type> <size>\n<contents>\n", or "<oid> missing\n".
        let nl = rest.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
        let header = String::from_utf8_lossy(&rest[..nl]).into_owned();
        rest = &rest[nl + 1..];
        let size: usize = match header.rsplit(' ').next().map(str::parse) {
            Some(Ok(n)) if header.split(' ').count() == 3 => n,
            _ => return Err(Error::Invalid(format!("object {oid}: {header}"))),
        };
        if rest.len() < size + 1 {
            return Err(bad());
        }
        blobs.push(rest[..size].to_vec());
        rest = &rest[size + 1..];
    }
    Ok(blobs)
}

/// Like [`blobs`], but missing or non-blob objects become `None` instead of an error.
pub fn blobs_opt(repo: &Path, oids: &[&str]) -> Result<Vec<Option<Vec<u8>>>> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let input = oids.join("\n") + "\n";
    let out = run_stdin(repo, &["cat-file", "--batch"], input.as_bytes())?;
    let bad = || Error::Invalid("git cat-file --batch: unexpected output".into());
    let mut rest = out.as_slice();
    let mut blobs = Vec::with_capacity(oids.len());
    for _ in oids {
        let nl = rest.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
        let header = String::from_utf8_lossy(&rest[..nl]).into_owned();
        rest = &rest[nl + 1..];
        let mut parts = header.split(' ');
        let (_, kind, size) = (parts.next(), parts.next(), parts.next());
        let Some(Ok(size)) = size
            .filter(|_| parts.next().is_none())
            .map(str::parse::<usize>)
        else {
            // "<oid> missing" or ambiguous: no body follows.
            blobs.push(None);
            continue;
        };
        if rest.len() < size + 1 {
            return Err(bad());
        }
        if kind == Some("blob") {
            blobs.push(Some(rest[..size].to_vec()));
        } else {
            blobs.push(None);
        }
        rest = &rest[size + 1..];
    }
    Ok(blobs)
}

/// The root of the repository that holds `dir`, or `None` outside one.
pub fn toplevel(dir: &Path) -> Option<PathBuf> {
    let out = run(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    let s = String::from_utf8(out).ok()?;
    Some(PathBuf::from(s.trim_end_matches(['\n', '\r'])))
}

/// How a file changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Modified,
    Deleted,
    Untracked,
    /// Deleted at one path and added at another with similar content. approbo pairs
    /// these itself (see `pair_renames` in `diff/load.rs`); git never reports it to us.
    Renamed,
}

impl Status {
    /// One letter for the file list: `M`, `D`, ...
    pub fn letter(self) -> &'static str {
        match self {
            Status::Modified => "M",
            Status::Deleted => "D",
            Status::Untracked => "A",
            Status::Renamed => "R",
        }
    }
}

/// A changed file and how it changed.
pub struct Entry {
    pub path: String,
    pub status: Status,
}

/// What a review compares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// approbo's base (see `base.rs`) -> working tree, new files included.
    /// Approvals are recorded with the base; nothing else changes.
    Worktree,
    /// HEAD -> index. Feedback only.
    Staged,
    /// Commit `old` -> commit `new` (resolved ids). Feedback only. `label` is what
    /// the user typed, for display.
    Range {
        old: String,
        new: String,
        label: String,
    },
    /// A diff from outside git's own reading: a patch file, a pager's input, two
    /// files from `git difftool`, `jj diff`. Feedback only. `label` says where it
    /// came from.
    Patch { label: String },
    /// Changes captured for a Claude Code session by `approbo hook`, stored
    /// independently of git's base commit and approvals.
    Session { id: String },
}

impl Source {
    /// Decisions only produce feedback; nothing in git changes.
    pub fn read_only(&self) -> bool {
        !matches!(self, Source::Worktree | Source::Session { .. })
    }

    /// A live review against files on disk (working tree or hook session), where
    /// caller search, background checks and `approbo note` apply.
    pub fn is_live(&self) -> bool {
        matches!(self, Source::Worktree | Source::Session { .. })
    }

    /// The agent session this review is of, if any.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Source::Session { id } => Some(id),
            _ => None,
        }
    }

    /// Short description for headers and the feedback message.
    pub fn describe(&self) -> String {
        match self {
            Source::Worktree => "unreviewed changes".into(),
            Source::Staged => "staged changes".into(),
            Source::Range { label, .. } | Source::Patch { label } => label.clone(),
            Source::Session { .. } => "session changes".into(),
        }
    }

    /// Where the old and new sides are read from, for the sources read from git
    /// other than the working tree.
    pub fn revs(&self) -> Option<(Rev<'_>, Rev<'_>)> {
        match self {
            Source::Staged => Some((Rev::Tree("HEAD"), Rev::Index(Index::Git))),
            Source::Range { old, new, .. } => Some((Rev::Tree(old), Rev::Tree(new))),
            Source::Worktree | Source::Patch { .. } | Source::Session { .. } => None,
        }
    }
}

/// Parse a range: `A..B`, `A..` (to HEAD), `..B` (from HEAD) or `A...B` (from the
/// merge base of A and B, like `git diff A...B`).
pub fn parse_range(repo: &Path, spec: &str) -> Result<Source> {
    let commit = |r: &str| -> Result<String> {
        let r = if r.is_empty() { "HEAD" } else { r };
        if r.starts_with('-') {
            return Err(Error::Invalid(format!("{r}: not a commit")));
        }
        let out = run(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{r}^{{commit}}"),
            ],
        )
        .map_err(|_| Error::Invalid(format!("{r}: not a commit")))?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    };
    let (old, new) = if let Some((a, b)) = spec.split_once("...") {
        let (a, b) = (commit(a)?, commit(b)?);
        let base = run(repo, &["merge-base", &a, &b])
            .map_err(|e| Error::Invalid(format!("{spec}: {e}")))?;
        (String::from_utf8_lossy(&base).trim().to_owned(), b)
    } else if let Some((a, b)) = spec.split_once("..") {
        (commit(a)?, commit(b)?)
    } else {
        return Err(Error::Invalid(format!("{spec}: not a range (use A..B)")));
    };
    Ok(Source::Range {
        old,
        new,
        label: spec.to_owned(),
    })
}

/// A path git listed, as a string; `None`, with a warning on stderr (once per
/// name), when it isn't valid UTF-8. approbo keeps paths as strings, and a lossy
/// one would name neither the file on disk nor its entry in git.
pub fn utf8_path(raw: &[u8]) -> Option<String> {
    if let Ok(p) = std::str::from_utf8(raw) {
        return Some(p.to_owned());
    }
    static WARNED: std::sync::Mutex<Option<std::collections::HashSet<Vec<u8>>>> =
        std::sync::Mutex::new(None);
    let mut warned = WARNED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if warned.get_or_insert_default().insert(raw.to_owned()) {
        eprintln!(
            "approbo: skipping {}: file name isn't valid UTF-8",
            String::from_utf8_lossy(raw)
        );
    }
    None
}

/// Files that differ between the two sides of `source`, other than the working
/// tree (see [`changed`]).
pub fn changed_in(repo: &Path, source: &Source) -> Result<Vec<Entry>> {
    let mut args = vec![
        "diff",
        "--name-status",
        "-z",
        // Renames are paired by approbo, the same way for every source.
        "--no-renames",
        "--no-ext-diff",
    ];
    match source {
        Source::Worktree => {
            return Err(Error::Invalid(
                "the working tree is compared with approbo's base".into(),
            ));
        }
        Source::Staged => args.push("--cached"),
        Source::Range { old, new, .. } => {
            args.push(old);
            args.push(new);
        }
        Source::Patch { label } => {
            return Err(Error::Invalid(format!("{label} isn't read from git")));
        }
        Source::Session { .. } => {
            return Err(Error::Invalid(
                "session changes aren't read from git".into(),
            ));
        }
    }
    let out = run(repo, &args)?;
    let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
    let mut entries = Vec::new();
    while let (Some(st), Some(path)) = (fields.next(), fields.next()) {
        let status = match st.first() {
            Some(b'A') => Status::Untracked,
            Some(b'D') => Status::Deleted,
            Some(b'M' | b'T') => Status::Modified,
            _ => continue,
        };
        let Some(path) = utf8_path(path) else {
            continue;
        };
        entries.push(Entry { path, status });
    }
    Ok(entries)
}

/// The repository's git directory (`.git`, or the worktree's own git dir).
/// Remembered for each `repo` once found, since a review asks for it often and a
/// git process is slow to start on Windows. A miss isn't remembered: `repo` may
/// become a repository later.
pub fn git_dir(repo: &Path) -> Option<PathBuf> {
    static FOUND: std::sync::Mutex<Option<std::collections::HashMap<PathBuf, PathBuf>>> =
        std::sync::Mutex::new(None);
    let lock = || {
        FOUND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if let Some(d) = lock().as_ref().and_then(|m| m.get(repo)) {
        return Some(d.clone());
    }
    let out = run(repo, &["rev-parse", "--absolute-git-dir"]).ok()?;
    let dir = PathBuf::from(String::from_utf8(out).ok()?.trim());
    lock()
        .get_or_insert_default()
        .insert(repo.to_owned(), dir.clone());
    Some(dir)
}

/// The content the index holds for `path`.
#[cfg(test)]
pub fn index_blob(repo: &Path, path: &str) -> Result<Vec<u8>> {
    run(repo, &["cat-file", "blob", &format!(":{path}")])
}

/// Write `content` to the object database; return its object id. Nothing refers to
/// the object yet, so this changes nothing anyone can see.
pub fn hash_object(repo: &Path, content: &[u8]) -> Result<String> {
    let oid = run_stdin(repo, &["hash-object", "-w", "--stdin"], content)?;
    Ok(String::from_utf8_lossy(&oid).trim().to_owned())
}

/// The empty tree's object id for `repo` (SHA-1 or SHA-256).
pub fn empty_tree(repo: &Path) -> Result<String> {
    let oid = run_stdin(repo, &["hash-object", "-t", "tree", "--stdin"], b"")?;
    Ok(String::from_utf8_lossy(&oid).trim().to_owned())
}

/// Write each of `contents` to the object database; return their object ids, in
/// order. Like [`hash_object`], but with one git process for all of them: the
/// contents go to temporary files in the git directory, and `git hash-object
/// --stdin-paths` reads them all.
pub fn hash_objects(repo: &Path, contents: &[&[u8]]) -> Result<Vec<String>> {
    if contents.len() < 2 {
        return contents.iter().map(|c| hash_object(repo, c)).collect();
    }
    let Some(git) = git_dir(repo) else {
        return Err(Error::Invalid("no git directory".into()));
    };
    let parent = git.join("approbo");
    std::fs::create_dir_all(&parent)
        .map_err(|e| Error::Invalid(format!("{}: {e}", parent.display())))?;
    let dir = tempfile::Builder::new()
        .prefix("blobs-")
        .tempdir_in(&parent)
        .map_err(|e| Error::Invalid(format!("{}: {e}", parent.display())))?;
    // `--stdin-paths` takes one path per line and unquotes a leading '"'.
    let usable = dir
        .path()
        .to_str()
        .is_some_and(|d| !d.contains(['\n', '\r']) && !d.starts_with('"'));
    if !usable {
        return contents.iter().map(|c| hash_object(repo, c)).collect();
    }
    let mut input = String::new();
    for (i, c) in contents.iter().enumerate() {
        let p = dir.path().join(i.to_string());
        std::fs::write(&p, c).map_err(|e| Error::Invalid(format!("{}: {e}", p.display())))?;
        input.push_str(p.to_str().expect("checked above"));
        input.push('\n');
    }
    // Content from stdin is hashed as is; `--no-filters` does the same for files.
    let out = run_stdin(
        repo,
        &["hash-object", "-w", "--no-filters", "--stdin-paths"],
        input.as_bytes(),
    )?;
    let oids: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .map(str::to_owned)
        .collect();
    if oids.len() != contents.len() {
        return Err(Error::Invalid("git hash-object: unexpected output".into()));
    }
    Ok(oids)
}

/// How [`hash_files`] reads a working-tree file.
#[derive(Clone, Copy)]
pub enum Hash {
    /// The bytes on disk, as they are.
    Raw,
    /// As `git add` would store it: line endings converted and clean filters (Git
    /// LFS, ...) run, as the file's attributes, config and index say. When that
    /// differs from the bytes on disk, the stored form is written to the object
    /// database, so it can be read back. Nothing refers to it yet, so this changes
    /// nothing anyone can see.
    Stored,
}

/// The object id of each working-tree file in `paths` (repo-relative), in order.
pub fn hash_files(repo: &Path, paths: &[&str], how: Hash) -> Result<Vec<String>> {
    match how {
        Hash::Raw => hash_object_files(repo, paths, Some("--no-filters")),
        Hash::Stored => hash_files_both(repo, paths).map(|(_, stored)| stored),
    }
}

/// Both the raw (`--no-filters`) and stored (`git add`) object ids for `paths`,
/// avoiding a redundant `hash-object --no-filters` pass when callers need both.
pub fn hash_files_both(repo: &Path, paths: &[&str]) -> Result<(Vec<String>, Vec<String>)> {
    let raw = hash_object_files(repo, paths, Some("--no-filters"))?;
    let mut oids = hash_object_files(repo, paths, None)?;
    // `hash-object` doesn't read the index, and `git add` leaves a file's line
    // endings alone when its index version already has a CR (`core.autocrlf`,
    // `text=auto`). So the files `hash-object` converts go through `git add` in a
    // copy of the index, which gives the form git really stores.
    let converted: Vec<usize> = (0..paths.len()).filter(|&i| oids[i] != raw[i]).collect();
    if converted.is_empty() {
        return Ok((raw, oids));
    }
    let list: Vec<&str> = converted.iter().map(|&i| paths[i]).collect();
    for (i, oid) in converted.into_iter().zip(add_to_index_copy(repo, &list)?) {
        oids[i] = oid;
    }
    Ok((raw, oids))
}

/// The blob `git add` stores for each working-tree file in `paths`, in order. The
/// files are added to a temporary copy of git's index, removed afterwards: git's
/// own index isn't touched. The blobs are written to the object database.
fn add_to_index_copy(repo: &Path, paths: &[&str]) -> Result<Vec<String>> {
    let Some(git) = git_dir(repo) else {
        return Err(Error::Invalid("no git directory".into()));
    };
    let dir = git.join("approbo");
    std::fs::create_dir_all(&dir).map_err(|e| Error::Invalid(format!("{}: {e}", dir.display())))?;
    let tmp = tempfile::Builder::new()
        .prefix("index-")
        .tempdir_in(&dir)
        .map_err(|e| Error::Invalid(format!("{}: {e}", dir.display())))?;
    let copy = tmp.path().join("index");
    let out = run(repo, &["rev-parse", "--git-path", "index"])?;
    let index = repo.join(String::from_utf8_lossy(&out).trim());
    // Without an index yet, `git add` starts an empty one.
    if index.is_file() {
        std::fs::copy(&index, &copy)
            .map_err(|e| Error::Invalid(format!("{}: {e}", index.display())))?;
        // git re-reads an entry whose file changed in the same second as the index
        // was written ("racily clean"), judging by the index file's mtime. The copy
        // must keep that mtime, or git trusts the stale entry and stores old content.
        if let Ok(m) = std::fs::metadata(&index).and_then(|m| m.modified()) {
            let _ = std::fs::File::options()
                .write(true)
                .open(&copy)
                .and_then(|f| f.set_modified(m));
        }
    }
    for chunk in arg_chunks(paths) {
        // A split index would have git write a new shared index beside git's own.
        let mut args = vec!["-c", "core.splitIndex=false", "--literal-pathspecs"];
        args.extend(["add", "-f", "--"]);
        args.extend_from_slice(chunk);
        run_in(repo, Index::File(&copy), &args)?;
    }
    let found = items(repo, Rev::Index(Index::File(&copy)), paths)?;
    paths
        .iter()
        .map(|p| {
            found
                .get(*p)
                .map(|i| i.oid.clone())
                .ok_or_else(|| Error::Invalid(format!("{p}: not added by git add")))
        })
        .collect()
}

/// The object id `git hash-object` gives each working-tree file in `paths`, with
/// `flag` passed to it.
fn hash_object_files(repo: &Path, paths: &[&str], flag: Option<&str>) -> Result<Vec<String>> {
    let args = |tail: &[&'static str]| -> Vec<&str> {
        std::iter::once("hash-object")
            .chain(flag)
            .chain(tail.iter().copied())
            .collect()
    };
    let mut oids = vec![String::new(); paths.len()];
    // hash-object reads through a symlink, but git stores its target.
    let mut rest = Vec::with_capacity(paths.len());
    for (i, p) in paths.iter().enumerate() {
        match link_target(&repo.join(p)) {
            Some(target) => {
                let tail: &[&'static str] = &["--stdin"];
                let out = run_stdin(repo, &args(tail), &target)?;
                oids[i] = String::from_utf8_lossy(&out).trim().to_owned();
            }
            None => rest.push(i),
        }
    }
    // `--stdin-paths` reads one path per line and unquotes a leading '"', so the few
    // paths it would misread are hashed one at a time.
    let (odd, plain): (Vec<usize>, Vec<usize>) = rest
        .into_iter()
        .partition(|&i| paths[i].contains(['\n', '\r']) || paths[i].starts_with('"'));
    if !plain.is_empty() {
        let input: String = plain.iter().map(|&i| format!("{}\n", paths[i])).collect();
        let out = run_stdin(repo, &args(&["--stdin-paths"]), input.as_bytes())?;
        let out = String::from_utf8_lossy(&out);
        let lines: Vec<&str> = out.lines().collect();
        if lines.len() != plain.len() {
            return Err(Error::Invalid("git hash-object: unexpected output".into()));
        }
        for (&i, oid) in plain.iter().zip(lines) {
            oid.clone_into(&mut oids[i]);
        }
    }
    for i in odd {
        let mut a = args(&["--"]);
        a.push(paths[i]);
        let out = run(repo, &a)?;
        oids[i] = String::from_utf8_lossy(&out).trim().to_owned();
    }
    Ok(oids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, git};

    #[test]
    fn hash_objects_matches_hash_object() {
        let dir = testutil::repo("hash-objects");
        let contents: [&[u8]; 4] = [b"one\n", b"two\r\nlines\r\n", b"", b"\x00\xff binary"];
        let oids = hash_objects(&dir, &contents).unwrap();
        let each: Vec<String> = contents
            .iter()
            .map(|c| hash_object(&dir, c).unwrap())
            .collect();
        assert_eq!(oids, each);
        // The objects are written, and the temporary files are gone.
        assert_eq!(
            run(&dir, &["cat-file", "blob", &oids[1]]).unwrap(),
            contents[1]
        );
        let left = std::fs::read_dir(git_dir(&dir).unwrap().join("approbo")).unwrap();
        assert_eq!(left.count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_leaves_the_index_alone() {
        // `git status` rewrites the index when it can lock it, to refresh stat
        // data. Watch mode runs it every second; it mustn't hold index.lock while
        // the agent's own git commands need it.
        let dir = testutil::repo("optional-locks");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "c"]);
        // Same content, new modification time: the index's stat data is stale.
        std::fs::File::options()
            .write(true)
            .open(dir.join("a.txt"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        let index = dir.join(".git/index");
        let before = std::fs::read(&index).unwrap();
        assert!(run(&dir, &["status", "--porcelain"]).unwrap().is_empty());
        assert!(
            crate::base::load(&dir)
                .unwrap()
                .changed(&dir)
                .unwrap()
                .is_empty()
        );
        assert_eq!(std::fs::read(&index).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn present_rejects_ambiguous_non_blob_and_whitespace_oids() {
        let dir = testutil::repo("git-present-validation");
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "c1"]);

        let commit_oid = String::from_utf8(run(&dir, &["rev-parse", "HEAD"]).unwrap())
            .unwrap()
            .trim()
            .to_owned();
        let tree_oid = String::from_utf8(run(&dir, &["rev-parse", "HEAD^{tree}"]).unwrap())
            .unwrap()
            .trim()
            .to_owned();
        let blob_oid = String::from_utf8(run(&dir, &["rev-parse", "HEAD:a.txt"]).unwrap())
            .unwrap()
            .trim()
            .to_owned();

        // Valid blob is accepted; commit, tree, and missing OIDs are excluded.
        let missing = "0".repeat(40);
        let found = present(&dir, &[&blob_oid, &commit_oid, &tree_oid, &missing]).unwrap();
        assert_eq!(found, [&blob_oid].into_iter().cloned().collect());

        // Ambiguous short prefix is excluded (by pigeonhole principle, >=17 blobs share a 1-hex prefix).
        let mut blobs = Vec::new();
        for i in 0..20 {
            blobs.push(hash_object(&dir, format!("blob-{i}\n").as_bytes()).unwrap());
        }
        let ambiguous_prefix = (0..16)
            .map(|n| format!("{n:x}"))
            .find(|p| blobs.iter().filter(|b| b.starts_with(p)).count() >= 2)
            .unwrap();
        assert!(present(&dir, &[&ambiguous_prefix]).unwrap().is_empty());

        // Whitespace, newlines, NUL, and empty OIDs are rejected with an error.
        let with_newline = format!("{blob_oid}\n{blob_oid}");
        let with_space = format!("{blob_oid} ");
        for bad in ["", with_newline.as_str(), with_space.as_str(), "abc\0def"] {
            assert!(
                matches!(present(&dir, &[bad]), Err(Error::Invalid(_))),
                "expected Invalid error for {bad:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_range_rejects_leading_dash_endpoints() {
        let dir = testutil::repo("git-parse-range-dash");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "c1"]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        git(&dir, &["commit", "-qm", "c2"]);

        for bad in [
            "--default=HEAD..HEAD",
            "HEAD..--stat",
            "-n..HEAD",
            "--all...HEAD",
            "HEAD...--verify",
        ] {
            assert!(
                matches!(parse_range(&dir, bad), Err(Error::Invalid(_))),
                "expected Invalid error for {bad}"
            );
        }

        assert!(parse_range(&dir, "HEAD~1..HEAD").is_ok());
        assert!(parse_range(&dir, "..HEAD").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
