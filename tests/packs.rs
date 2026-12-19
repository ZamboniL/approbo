// SPDX-License-Identifier: GPL-3.0-or-later
//! The language pack cases of `tests/packs/`, run against the built binary through
//! `approbo pack`, one test each: `cargo test --test packs php/var_dump` runs one.
//!
//! A `[[case]]` gets a repository of its own with its `old` file committed, has
//! `new` written over it (or the file deleted) and asks `approbo pack flags` what a
//! review would flag. A `[[command]]` goes to `approbo pack command`, an
//! `[[output]]` to `approbo pack output`. See tests/packs/README.md for the format.
//!
//! Starting processes is most of what this costs, on Windows above all, so the
//! cases run in batches before the tests report: cases with non-overlapping paths
//! share a repository, one `git fast-import` commits every bucket to a shared
//! repository, each bucket's repository is a clone of it, and each `approbo` run
//! takes a whole batch. The tests then compare what came back.

use libtest_mimic::{Arguments, Trial};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A file of `tests/packs/`: one pack's cases.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PackCases {
    pack: String,
    #[serde(default, rename = "case")]
    cases: Vec<Case>,
    #[serde(default, rename = "command")]
    commands: Vec<CommandCase>,
    #[serde(default, rename = "output")]
    outputs: Vec<OutputCase>,
}

/// A change to one file, and exactly the flags it should raise.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    path: String,
    #[serde(default)]
    old: String,
    #[serde(default)]
    new: String,
    /// The whole file was deleted (`old` is what it held).
    #[serde(default)]
    deleted: bool,
    flags: Vec<String>,
}

/// A shell command and what it should count as: `test`, `lint`, `build` or
/// `other` (an install is `other`).
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandCase {
    run: String,
    kind: String,
}

/// A check's output and whether it shows a failure.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputCase {
    text: String,
    failed: bool,
}

fn main() {
    let args = Arguments::from_args();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/packs");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    files.sort();
    let mut cases = Vec::new();
    let mut commands = Vec::new();
    let mut outputs = Vec::new();
    for p in files {
        let shown = p.file_name().unwrap().to_string_lossy().into_owned();
        let set: PackCases = toml::from_str(&std::fs::read_to_string(&p).unwrap())
            .unwrap_or_else(|e| panic!("{shown}: {e}"));
        let pack = set.pack;
        for c in set.cases {
            cases.push((format!("{pack}/{}", c.name), c));
        }
        for c in set.commands {
            commands.push((format!("{pack}/command {}", c.run), c));
        }
        for (i, o) in set.outputs.into_iter().enumerate() {
            outputs.push((format!("{pack}/output {}", i + 1), o));
        }
    }

    // Every case is a test, so --list and the filters see them all, but only the
    // ones the filters select run (none for --list).
    let picked = |name: &str| !args.list && !args.is_filtered_out(&Trial::test(name, || Ok(())));
    let threads = args
        .test_threads
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    let mut trials = Vec::new();

    let run: Vec<&Case> = cases
        .iter()
        .filter(|(n, _)| picked(n))
        .map(|(_, c)| c)
        .collect();
    let mut got = all_flags(&run, threads).into_iter();
    for (name, c) in &cases {
        let want = sorted(c.flags.iter().map(String::as_str));
        let got = if picked(name) {
            got.next().unwrap()
        } else {
            Err(String::new())
        };
        trials.push(compare(name.clone(), want, got));
    }

    let run: Vec<&str> = commands
        .iter()
        .filter(|(n, _)| picked(n))
        .map(|(_, c)| c.run.as_str())
        .collect();
    let mut got = batch(&["pack", "command"], &run.join("\n"), '\n', run.len()).into_iter();
    for (name, c) in commands {
        let got = if picked(&name) {
            got.next().unwrap()
        } else {
            Err(String::new())
        };
        trials.push(compare(name, c.kind, got));
    }

    let run: Vec<&OutputCase> = outputs
        .iter()
        .filter(|(n, _)| picked(n))
        .map(|(_, o)| o)
        .collect();
    let texts: String = run.iter().map(|o| format!("{}\0", o.text)).collect();
    let mut got = batch(&["pack", "output", "-z"], &texts, '\n', run.len()).into_iter();
    for (name, o) in outputs {
        let want = if o.failed { "failed" } else { "passed" };
        let got = if picked(&name) {
            got.next().unwrap()
        } else {
            Err(String::new())
        };
        trials.push(compare(name, want.to_string(), got));
    }
    trials.push(Trial::test(
        "harness/batch_uses_isolated_config_and_git_env",
        test_isolation,
    ));
    libtest_mimic::run(&args, trials).exit();
}

/// A test that passes when `got` is `want`.
fn compare(name: String, want: String, got: Result<String, String>) -> Trial {
    Trial::test(name, move || {
        let got = got?;
        if want == got {
            Ok(())
        } else {
            Err(format!("want {want}, got {got}").into())
        }
    })
}

fn sorted<'a>(flags: impl Iterator<Item = &'a str>) -> String {
    let mut v: Vec<&str> = flags.collect();
    v.sort();
    v.dedup();
    format!("{v:?}")
}

/// The flags each of `cases` raises on its own file, in order: each case gets a
/// repository holding its `old` file, committed, with its change on top.
fn all_flags(cases: &[&Case], threads: usize) -> Vec<Result<String, String>> {
    if cases.is_empty() {
        return Vec::new();
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("packs");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // No user or system git config, and no approbo config, so only the pack decides.
    std::fs::write(root.join("gitconfig"), "[core]\n\tautocrlf = false\n").unwrap();

    // Pack cases with non-overlapping paths into the same repository so we clone
    // and diff a handful of repositories instead of hundreds.
    let mut buckets: Vec<Vec<usize>> = Vec::new();
    let mut bucket_paths: Vec<Vec<String>> = Vec::new();
    let mut bucket_of = vec![0usize; cases.len()];
    for (i, c) in cases.iter().enumerate() {
        let low = c.path.to_ascii_lowercase();
        let pos = bucket_paths.iter().position(|paths| {
            !paths
                .iter()
                .any(|p| p == &low || path_prefix(p, &low) || path_prefix(&low, p))
        });
        let bi = match pos {
            Some(bi) => {
                buckets[bi].push(i);
                bucket_paths[bi].push(low);
                bi
            }
            None => {
                let bi = buckets.len();
                buckets.push(vec![i]);
                bucket_paths.push(vec![low]);
                bi
            }
        };
        bucket_of[i] = bi;
    }

    // Every bucket's commit, each on a branch of its own, in one shared repository.
    git(&root, &["init", "-q", "--bare", "cases.git"], None).unwrap();
    let mut stream = Vec::new();
    for (bi, bucket) in buckets.iter().enumerate() {
        stream.extend(
            format!("commit refs/heads/b{bi}\ncommitter t <t@t> 0 +0000\ndata 3\nold\n").bytes(),
        );
        for &i in bucket {
            let c = cases[i];
            stream.extend(
                format!("M 100644 inline {}\ndata {}\n", quote(&c.path), c.old.len()).bytes(),
            );
            stream.extend(c.old.bytes());
            stream.push(b'\n');
        }
    }
    git(
        &root.join("cases.git"),
        &["fast-import", "--quiet"],
        Some(&stream),
    )
    .unwrap();

    // A clone per bucket, with each case's change made.
    let ids: Vec<usize> = (0..buckets.len()).collect();
    let made: Vec<Result<(), String>> = in_parallel(&ids, threads, |chunk| {
        for &bi in chunk {
            let repo = format!("b{bi}");
            git(
                &root,
                &["clone", "-q", "-b", &repo, "cases.git", &repo],
                None,
            )?;
            for &i in &buckets[bi] {
                let c = cases[i];
                let file = root.join(&repo).join(&c.path);
                if c.deleted {
                    std::fs::remove_file(&file).map_err(|e| e.to_string())?;
                } else {
                    std::fs::write(&file, &c.new).map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    });
    if let Some(Err(e)) = made.into_iter().find(Result::is_err) {
        return cases.iter().map(|_| Err(e.clone())).collect();
    }

    // One `approbo pack flags` per batch: its lines are `repo<TAB>file<TAB>flag`.
    let printed = in_parallel(&ids, threads, |chunk| {
        let mut args = vec!["pack".to_string(), "flags".to_string()];
        // Two at least, so every line names its repository.
        args.extend(chunk.iter().map(|bi| format!("b{bi}")));
        if chunk.len() == 1 {
            args.push(format!("b{}", chunk[0]));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        approbo(&args, Some(&root), "")
    });
    let mut flags: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
    let mut failed = None;
    for out in &printed {
        match out {
            Ok(text) => {
                for l in text.lines() {
                    let mut parts = l.splitn(3, '\t');
                    if let (Some(repo), Some(file), Some(flag)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        flags.entry(repo).or_default().push((file, flag));
                    }
                }
            }
            Err(e) => failed = Some(e.clone()),
        }
    }
    if let Some(e) = failed {
        return cases.iter().map(|_| Err(e.clone())).collect();
    }
    cases
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let repo = format!("b{}", bucket_of[i]);
            let raised = flags.get(repo.as_str());
            Ok(sorted(
                raised
                    .into_iter()
                    .flatten()
                    .filter(|(file, _)| *file == c.path)
                    .map(|(_, flag)| *flag),
            ))
        })
        .collect()
}

/// Whether `a` is a directory prefix of `b` (both lowercased, `/`-separated).
fn path_prefix(a: &str, b: &str) -> bool {
    b.strip_prefix(a).is_some_and(|rest| rest.starts_with('/'))
}

/// `f` on `items` split into up to `threads` chunks, one thread each; the results
/// in chunk order.
fn in_parallel<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    f: impl Fn(&[T]) -> R + Sync,
) -> Vec<R> {
    let size = items.len().div_ceil(threads.max(1)).max(1);
    std::thread::scope(|s| {
        let running: Vec<_> = items.chunks(size).map(|c| s.spawn(|| f(c))).collect();
        running.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

/// `path` quoted for `git fast-import`.
fn quote(path: &str) -> String {
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

/// Run `approbo ARGS` once over `n` inputs in `stdin`, and split what it printed
/// into one result per input.
fn batch(args: &[&str], stdin: &str, sep: char, n: usize) -> Vec<Result<String, String>> {
    if n == 0 {
        return Vec::new();
    }
    let got = approbo(args, None, stdin).and_then(|out| {
        let each: Vec<String> = out.split_terminator(sep).map(str::to_string).collect();
        if each.len() == n {
            Ok(each)
        } else {
            Err(format!(
                "approbo {args:?}: {n} inputs, {} results:\n{out}",
                each.len()
            ))
        }
    });
    match got {
        Ok(each) => each.into_iter().map(Ok).collect(),
        Err(e) => (0..n).map(|_| Err(e.clone())).collect(),
    }
}

const GIT_OVERRIDE_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
];

/// Keep `cmd` away from the user's own config: git's and approbo's live in `root`.
fn isolate(cmd: &mut Command, root: &Path) {
    cmd.env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("APPDATA", root.join("config"))
        .env("GIT_CONFIG_GLOBAL", root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for var in GIT_OVERRIDE_ENV_VARS {
        cmd.env_remove(var);
    }
}

/// Run git in `dir`, isolated by the config in the packs' scratch directory.
fn git(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<(), String> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("packs");
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    isolate(&mut cmd, &root);
    let out = run(cmd, stdin.unwrap_or_default())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn approbo_command(args: &[&str], root: Option<&Path>) -> Result<Command, String> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_approbo"));
    cmd.args(args);
    if let Some(root) = root {
        cmd.current_dir(root);
        isolate(&mut cmd, root);
    } else {
        let isolated = Path::new(env!("CARGO_TARGET_TMPDIR")).join("packs-batch");
        std::fs::create_dir_all(&isolated).map_err(|e| e.to_string())?;
        isolate(&mut cmd, &isolated);
    }
    Ok(cmd)
}

/// Run the built approbo, in `root` when given, with `stdin` piped in. Returns
/// what it printed.
fn approbo(args: &[&str], root: Option<&Path>, stdin: &str) -> Result<String, String> {
    let cmd = approbo_command(args, root)?;
    let out = run(cmd, stdin.as_bytes())?;
    if !out.status.success() {
        return Err(format!(
            "approbo {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn test_isolation() -> Result<(), libtest_mimic::Failed> {
    let cmd = approbo_command(&["pack", "command"], None)?;
    for key in ["HOME", "XDG_CONFIG_HOME", "APPDATA", "GIT_CONFIG_GLOBAL"] {
        if !cmd.get_envs().any(|(k, v)| k == key && v.is_some()) {
            return Err(format!("{key} was not isolated for batch command").into());
        }
    }
    for &var in GIT_OVERRIDE_ENV_VARS {
        if !cmd.get_envs().any(|(k, v)| k == var && v.is_none()) {
            return Err(format!("{var} was not stripped by isolate()").into());
        }
    }
    Ok(())
}

/// Run `cmd` with `stdin` written to it, from a thread of its own so a full
/// stdout pipe can't stall the write.
fn run(mut cmd: Command, stdin: &[u8]) -> Result<std::process::Output, String> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut pipe = child.stdin.take().unwrap();
    let input = stdin.to_vec();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        pipe.write_all(&input)
    });
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    writer.join().unwrap().map_err(|e| e.to_string())?;
    Ok(out)
}
