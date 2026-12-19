#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Retake the screenshots in the README and the docs.

    python3 scripts/screenshots.py [NAME...]

NAME is one of the pictures below (all of them by default). Each one is a review
of the same small change to a repository named `ratelimit`, the example the docs
use throughout:

    docs/screenshot.png                         a review started by hand
    site/src/content/docs/images/agent-notes.png  an agent's turn, with its notes
    site/src/content/docs/images/split.png        the same turn in split view
    site/src/content/docs/images/turn.png         the same turn's Turn tab

The agent's turn is played through the real `approbo hook` and `approbo note`,
as Claude Code would run them. Everything happens in a temporary home directory,
so your config, themes and sessions neither change the pictures nor get touched.
It runs the `approbo` on your PATH (for example after `cargo install --path .`),
or the one in $APPROBO_BIN, and needs a display: see "Scripted screenshots" in
CONTRIBUTING.md.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import uuid

CHECKOUT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
IMAGES = os.path.join(CHECKOUT, "site", "src", "content", "docs", "images")
BIN = os.environ.get("APPROBO_BIN", "approbo")

REJECT = 'A r "Remove the debug println, use the tracing crate if you need logs here." Escape'
# name -> (where it goes, how the review starts, the keys it presses)
SHOTS = {
    "screenshot": (os.path.join(CHECKOUT, "docs", "screenshot.png"), "manual", REJECT),
    "agent-notes": (os.path.join(IMAGES, "agent-notes.png"), "session", REJECT),
    "split": (os.path.join(IMAGES, "split.png"), "session", "s j"),
    "turn": (os.path.join(IMAGES, "turn.png"), "session", REJECT + " t"),
}

CARGO = """[package]
name = "ratelimit"
version = "0.1.0"
edition = "2021"

[dependencies]
"""
LIMITER = """use std::time::{Duration, Instant};

/// A token bucket.
pub struct Limiter {
    tokens: u32,
    capacity: u32,
    refill_every: Duration,
    last: Instant,
}

impl Limiter {
    pub fn new(capacity: u32, refill_every: Duration) -> Self {
        Limiter { tokens: capacity, capacity, refill_every, last: Instant::now() }
    }

    /// Try to take one token.
    pub fn try_acquire(&mut self) -> bool {
        self.refill();
        if self.tokens > 0 {
            self.tokens -= 1;
            true
        } else {
            false
        }
    }

    fn refill(&mut self) {
        let elapsed = self.last.elapsed();
        if elapsed >= self.refill_every {
            self.tokens = self.capacity;
            self.last = Instant::now();
        }
    }
}
"""
# The agent's version of the file starts with a module comment, so its hunks sit
# a few lines lower than in the README's.
MODULE_DOC = """//! A token-bucket rate limiter.
//!
//! Callers take one token per request and wait when none are left.

"""


def add_tracing(cargo):
    return cargo + 'tracing = "0.1"\n'


def refill_by_elapsed(limiter):
    return limiter.replace(
        """        if elapsed >= self.refill_every {
            self.tokens = self.capacity;""",
        """        // Refill proportionally instead of all at once.
        let earned = (elapsed.as_millis() / self.refill_every.as_millis().max(1)) as u32;
        if earned > 0 {
            self.tokens = (self.tokens + earned).min(self.capacity);""",
    )


def debug_println(limiter):
    return limiter.replace(
        "        self.refill();\n",
        '        println!("acquire: {} tokens left", self.tokens);\n        self.refill();\n',
        1,
    )


class Scene:
    """A home directory and a `ratelimit` repository at its first commit."""

    def __init__(self, root, limiter):
        self.home = os.path.join(root, "home")
        self.repo = os.path.join(root, "ratelimit")
        os.makedirs(self.home)
        os.makedirs(os.path.join(self.repo, "src"))
        env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith(("APPROBO_", "CLAUDE", "CODEX", "GIT_")) and k != "TMUX"
        }
        env.update(
            HOME=self.home,
            XDG_CONFIG_HOME=os.path.join(self.home, ".config"),
            APPROBO_NO_UPDATE_CHECK="1",
            APPROBO_NO_SETUP_CHECK="1",
            GIT_AUTHOR_NAME="demo",
            GIT_AUTHOR_EMAIL="demo@example.com",
            GIT_COMMITTER_NAME="demo",
            GIT_COMMITTER_EMAIL="demo@example.com",
        )
        self.env = env
        self.write("Cargo.toml", CARGO)
        self.write("src/limiter.rs", limiter)
        self.run(["git", "init", "-q", "-b", "main"])
        self.run(["git", "add", "-A"])
        self.run(["git", "commit", "-qm", "init"])

    def run(self, args, stdin=None, env=None):
        r = subprocess.run(
            args, cwd=self.repo, input=stdin, text=True, capture_output=True,
            env=env or self.env,
        )
        if r.returncode != 0:
            sys.exit(f"{' '.join(args)} failed ({r.returncode}):\n{r.stdout}{r.stderr}")
        return r

    def write(self, path, text):
        with open(os.path.join(self.repo, path), "w") as f:
            f.write(text)

    def shoot(self, out, args, keys):
        env = dict(self.env, APPROBO_SCREENSHOT=out, APPROBO_KEYS=keys)
        r = self.run([BIN, *args, "--gui"], env=env)
        print(r.stderr.strip().splitlines()[-1])


class Turn:
    """One Claude Code turn in `scene`: its transcript and its hook calls."""

    SESSION = "a7c4e91b-3d52-4f0e-9a61-2c8e5b7d1f04"

    def __init__(self, scene):
        self.scene = scene
        self.transcript = os.path.join(os.path.dirname(scene.repo), f"{self.SESSION}.jsonl")
        open(self.transcript, "w").close()

    def log(self, entry):
        with open(self.transcript, "a") as f:
            f.write(json.dumps(entry) + "\n")

    def hook(self, event, **extra):
        payload = {
            "hook_event_name": event,
            "session_id": self.SESSION,
            "cwd": self.scene.repo,
            "transcript_path": self.transcript,
            **extra,
        }
        self.scene.run([BIN, "hook"], stdin=json.dumps(payload))

    def tool(self, name, tool_input, result="ok"):
        tid = "toolu_" + uuid.uuid4().hex[:20]
        self.log({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": tid, "name": name, "input": tool_input}]}})
        self.log({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": tid, "is_error": False, "content": result}]}})

    def prompt(self, text):
        self.log({"type": "user", "message": {"content": text}})
        self.hook("UserPromptSubmit", prompt=text)

    def edit(self, path, text):
        tool_input = {"file_path": os.path.join(self.scene.repo, path), "content": text}
        self.hook("PreToolUse", tool_name="Write", tool_input=tool_input)
        self.scene.write(path, text)
        self.tool("Write", tool_input)

    def bash(self, command, output):
        tool_input = {"command": command}
        self.hook("PreToolUse", tool_name="Bash", tool_input=tool_input)
        self.hook("PostToolUse", tool_name="Bash", tool_input=tool_input)
        self.tool("Bash", tool_input, output)

    def says(self, text):
        self.log({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})

    def note(self, *args):
        env = dict(self.scene.env, CLAUDECODE="1", CLAUDE_CODE_SESSION_ID=self.SESSION)
        self.scene.run([BIN, "note", *args], env=env)


def manual_scene(root):
    """The README's: the change made by hand, reviewed with a plain `approbo`."""
    s = Scene(root, LIMITER)
    s.write("Cargo.toml", add_tracing(CARGO))
    s.write("src/limiter.rs", debug_println(refill_by_elapsed(LIMITER)))
    return s


def session_scene(root):
    """The docs': the same change made by an agent, which tested it before adding
    the println, and left notes on its work."""
    start = MODULE_DOC + LIMITER
    s = Scene(root, start)
    t = Turn(s)
    t.prompt("Make the limiter refill in proportion to elapsed time, and add tracing for logging.")
    t.edit("Cargo.toml", add_tracing(CARGO))
    t.edit("src/limiter.rs", refill_by_elapsed(start))
    t.bash("cargo test", "running 3 tests\n...\ntest result: ok. 3 passed; 0 failed; 0 ignored")
    t.edit("src/limiter.rs", debug_println(refill_by_elapsed(start)))
    t.says(
        "The limiter now refills in proportion to the time elapsed since the last refill, "
        "and tracing is added to Cargo.toml. I left a temporary println in try_acquire "
        "while tuning the refill rate."
    )
    t.note("--summary", "Refill the limiter in proportion to elapsed time, and add tracing for logging.")
    t.note("--file", "src/limiter.rs", "Proportional refill for the token bucket")
    t.note("Cargo.toml:7", "Add tracing for logging")
    t.note("src/limiter.rs:22", "Temporary: shows the token count while I tune the rate",
           "--confidence", "low")
    t.note("src/limiter.rs:34-37", "Refill by elapsed time instead of all at once",
           "--confidence", "medium",
           "--why", "A burst right after a long idle period used to get the whole bucket back in one step.")
    return s, Turn.SESSION


def main():
    names = sys.argv[1:] or list(SHOTS)
    unknown = [n for n in names if n not in SHOTS]
    if unknown:
        sys.exit(f"unknown screenshot {', '.join(unknown)}; pick from {', '.join(SHOTS)}")
    if shutil.which(BIN) is None:
        sys.exit(f"{BIN} isn't on your PATH; run `cargo install --path .` or set APPROBO_BIN")
    with tempfile.TemporaryDirectory(prefix="approbo-screenshots-") as tmp:
        manual = session = None
        for name in names:
            out, kind, keys = SHOTS[name]
            if kind == "manual":
                manual = manual or manual_scene(os.path.join(tmp, "manual"))
                manual.shoot(out, ["."], keys)
            else:
                session = session or session_scene(os.path.join(tmp, "session"))
                scene, sid = session
                scene.shoot(out, ["session", sid], keys)


if __name__ == "__main__":
    main()
