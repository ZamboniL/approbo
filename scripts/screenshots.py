#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Retake the README's GIF and the screenshots in the docs.

    python3 scripts/screenshots.py [NAME...]

NAME is one of the pictures below (all of them by default). Each one is a review
of the same small change to a repository named `ratelimit`, the example the docs
use throughout:

    loop        docs/loop.gif                               the whole loop: the agent
                                                            stops, you reject a hunk,
                                                            it fixes it, you review again
    hero        site/src/assets/hero-workbench.png            the landing page's picture on phones
    agent-notes site/src/content/docs/images/agent-notes.png  an agent's turn, with its notes
    split       site/src/content/docs/images/split.png        the same turn in split view
    turn        site/src/content/docs/images/turn.png         the same turn's Turn tab

The agent's turn is played through the real `approbo hook` and `approbo note`,
as Claude Code would run them. Everything happens in a temporary home directory,
so your config, themes and sessions neither change the pictures nor get touched.
It runs the `approbo` on your PATH (for example after `cargo install --path .`),
or the one in $APPROBO_BIN, and needs a display: see "Scripted screenshots" in
CONTRIBUTING.md. The GIF also needs ffmpeg.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import uuid

CHECKOUT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
IMAGES = os.path.join(CHECKOUT, "site", "src", "content", "docs", "images")
ASSETS = os.path.join(CHECKOUT, "site", "src", "assets")
BIN = os.environ.get("APPROBO_BIN", "approbo")

REASON = "Remove the debug println; log through tracing if you need output here."
REJECT = f'A r "{REASON}" Escape'
# name -> (where it goes, the keys it presses in the agent's turn)
SHOTS = {
    "hero": (os.path.join(ASSETS, "hero-workbench.png"), REJECT),
    "agent-notes": (os.path.join(IMAGES, "agent-notes.png"), REJECT),
    "split": (os.path.join(IMAGES, "split.png"), "s j"),
    "turn": (os.path.join(IMAGES, "turn.png"), REJECT + " t"),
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
# The agent's version of the file starts with a module comment.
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


def session_scene(root):
    """The change made by an agent, which tested it before adding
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
    return s, t


# The loop GIF: the agent's terminal, the review, the agent's fix, the follow-up
# review. Each frame is a screenshot of the real window or a terminal-like card,
# held for a few seconds under a caption.
LOOP_GIF = os.path.join(CHECKOUT, "docs", "loop.gif")
LOOP_FIX_NOTE = "Logs through tracing now, at debug level, so it stays quiet by default"
LOOP_WIDTH = 960
# The window's colors under the default dark-plus theme (its editor background,
# text and muted text), so the cards and the window look like one piece.
INK = {"bg": "0x1e1e1e", "text": "0xd4d4d4", "dim": "0x8f8f8f", "accent": "0x8ab4f8",
       "bad": "0xe8806f"}


def card_agent_turn():
    return [
        ("text", "> Make the limiter refill in proportion to elapsed time,"),
        ("text", "  and add tracing for logging."),
        ("", ""),
        ("dim", "  Write  Cargo.toml"),
        ("dim", "  Write  src/limiter.rs"),
        ("dim", "  Bash   cargo test                      3 passed"),
        ("dim", "  Write  src/limiter.rs"),
        ("", ""),
        ("text", "  The limiter now refills in proportion to the time"),
        ("text", "  elapsed since the last refill. I left a temporary"),
        ("text", "  println in try_acquire while tuning the refill rate."),
        ("", ""),
        ("accent", "  Stop hook: approbo opens the review ..."),
    ]


def card_agent_fix(reason):
    lines = [("accent", "  Stop hook: your review sends the agent back to work"), ("", "")]
    # The message's heading, counts, and the rejection itself, wrapped to the card.
    for row in reason.splitlines():
        if row.startswith(("# ", "Summary:", "### ")):
            color = "text"
        elif row.startswith("+"):
            color, row = "dim", "+ " + row[1:].strip()
        elif row.startswith("**Why"):
            color, row = "bad", row.replace("**", "")
        else:
            continue
        for part in textwrap.wrap(row, 56):
            lines.append((color, "  | " + part))
    return lines + [
        ("", ""),
        ("dim", "  Write  src/limiter.rs"),
        ("dim", "  Bash   cargo test                      3 passed"),
        ("", ""),
        ("text", "  Replaced the println with tracing::debug!."),
        ("", ""),
        ("accent", "  Stop hook: approbo opens the follow-up review ..."),
    ]


def ffmpeg(*args):
    r = subprocess.run(["ffmpeg", "-v", "error", "-y", *args], capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"ffmpeg failed:\n{r.stderr}")


def drawtext(path, size, color, x, y, font):
    # The text goes through a file, so nothing in it needs escaping for the filter.
    return (f"drawtext=fontfile='{font}':textfile='{path}':fontsize={size}"
            f":fontcolor={color}:x={x}:y={y}")


def render_card(lines, out, size, tmp):
    """A terminal-like card, `size` = (w, h), with one colored line per entry."""
    w, h = size
    font = os.path.join(CHECKOUT, "src", "ui", "gui", "fonts", "GeistMono-Regular.ttf")
    pt = h // 30
    filters = []
    for i, (color, text) in enumerate(lines):
        if not text:
            continue
        path = os.path.join(tmp, f"{os.path.basename(out)}.{i}.txt")
        with open(path, "w") as f:
            f.write(text)
        filters.append(drawtext(path, pt, INK[color], w // 12, h // 10 + i * pt * 1.6, font))
    ffmpeg("-f", "lavfi", "-i", f"color=c={INK['bg']}:s={w}x{h}:d=1",
           "-vf", ",".join(filters), "-frames:v", "1", out)


def caption_frame(src, caption, out, tmp):
    """`src` scaled to the GIF's width, under a strip with `caption`."""
    font = os.path.join(CHECKOUT, "src", "ui", "gui", "fonts", "Geist-Medium.ttf")
    strip = 52
    path = out + ".caption.txt"
    with open(path, "w") as f:
        f.write(caption)
    ffmpeg("-i", src, "-vf",
           f"scale={LOOP_WIDTH}:-2:flags=lanczos,pad=iw:ih+{strip}:0:{strip}:color={INK['bg']},"
           + drawtext(path, 22, INK["text"], 24, (strip - 22) // 2, font),
           "-frames:v", "1", out)


def loop_gif(root, out):
    """Play the whole loop and save it as a GIF at `out`."""
    if shutil.which("ffmpeg") is None:
        sys.exit("the loop GIF needs ffmpeg on your PATH")
    scene, turn = session_scene(os.path.join(root, "session"))
    frames = os.path.join(root, "frames")
    os.makedirs(frames)
    shots = []

    def window(keys, seconds, caption):
        raw = os.path.join(frames, f"raw{len(shots):02}.png")
        scene.shoot(raw, ["session", Turn.SESSION], keys)
        shots.append((raw, seconds, caption))

    reject = f'A r "{REASON}"'
    window("", 2.2, "approbo opens on everything the agent changed")
    window("A", 1.2, "Approve, reject or comment on each hunk")
    window('A r "Remove the debug println,"', 0.5, "Reject the debug println, with a reason")
    window(f'{reject} Escape', 2.2, "Reject the debug println, with a reason")
    window(f'{reject} Escape j a', 1.8, "Ctrl+Enter sends the feedback to the agent")
    # The cards match the window's size, which depends on display scaling.
    size = tuple(int(v) for v in subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
         "stream=width,height", "-of", "csv=p=0", shots[0][0]],
        capture_output=True, text=True, check=True).stdout.strip().split(","))

    # Submit the same review for real, through the Stop hook, so the agent gets
    # approbo's actual feedback and the follow-up review is the real one.
    reason = submit_loop_review(scene, turn)

    fixed = refill_by_elapsed(MODULE_DOC + LIMITER).replace(
        "        self.refill();\n",
        '        tracing::debug!(tokens = self.tokens, "acquire");\n        self.refill();\n',
        1,
    )
    turn.edit("src/limiter.rs", fixed)
    turn.bash("cargo test", "running 3 tests\n...\ntest result: ok. 3 passed; 0 failed; 0 ignored")
    turn.says("Replaced the println with tracing::debug!.")
    turn.note("src/limiter.rs:22", LOOP_FIX_NOTE)
    window("", 4.0, "The next review pins your rejection to the agent's fix")

    first_card = os.path.join(frames, "card-turn.png")
    render_card(card_agent_turn(), first_card, size, frames)
    fix_card = os.path.join(frames, "card-fix.png")
    render_card(card_agent_fix(reason), fix_card, size, frames)
    steps = ([(first_card, 2.8, "The agent finishes its turn")] + shots[:-1]
             + [(fix_card, 3.6, "Your feedback becomes the agent's next instruction")]
             + shots[-1:])

    listing = os.path.join(frames, "frames.txt")
    with open(listing, "w") as f:
        for i, (src, seconds, caption) in enumerate(steps):
            framed = os.path.join(frames, f"frame{i:02}.png")
            caption_frame(src, caption, framed, frames)
            f.write(f"file '{framed}'\nduration {seconds}\n")
        # The concat demuxer drops the last duration unless the file repeats.
        f.write(f"file '{framed}'\n")
    palette = os.path.join(frames, "palette.png")
    ffmpeg("-f", "concat", "-safe", "0", "-i", listing,
           "-vf", "palettegen=max_colors=128:stats_mode=full", palette)
    ffmpeg("-f", "concat", "-safe", "0", "-i", listing, "-i", palette,
           "-lavfi", "fps=10,paletteuse=dither=none:diff_mode=rectangle", "-loop", "0", out)
    print(f"approbo: loop saved to {out}")


def submit_loop_review(scene, turn):
    """Run the Stop hook with a scripted review that makes the GIF's decisions and
    submits; return the feedback it sends the agent."""
    script = os.path.join(os.path.dirname(scene.repo), "script")
    os.makedirs(script)
    commands = os.path.join(script, "commands")
    open(commands, "w").close()
    payload = json.dumps({"hook_event_name": "Stop", "session_id": Turn.SESSION,
                          "cwd": scene.repo, "transcript_path": turn.transcript})
    proc = subprocess.Popen([BIN, "hook"], cwd=scene.repo, text=True,
                            env=dict(scene.env, APPROBO_SCRIPT=script),
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    with open(commands, "a") as f:
        for c in [
            {"do": "approve", "file": "Cargo.toml", "hunk": 0, "note": ""},
            {"do": "reject", "file": "src/limiter.rs", "hunk": 0, "note": REASON},
            {"do": "approve", "file": "src/limiter.rs", "hunk": 1, "note": ""},
            {"do": "submit"},
        ]:
            f.write(json.dumps(c) + "\n")
    out, err = proc.communicate(payload, timeout=60)
    if proc.returncode != 0 or not out.strip():
        sys.exit(f"the Stop hook didn't send the review back ({proc.returncode}):\n{out}{err}")
    return json.loads(out)["reason"]


def main():
    names = sys.argv[1:] or ["loop", *SHOTS]
    unknown = [n for n in names if n not in SHOTS and n != "loop"]
    if unknown:
        sys.exit(f"unknown picture {', '.join(unknown)}; pick from loop, {', '.join(SHOTS)}")
    if shutil.which(BIN) is None:
        sys.exit(f"{BIN} isn't on your PATH; run `cargo install --path .` or set APPROBO_BIN")
    with tempfile.TemporaryDirectory(prefix="approbo-screenshots-") as tmp:
        scene = None
        for name in names:
            if name == "loop":
                loop_gif(os.path.join(tmp, "loop"), LOOP_GIF)
                continue
            out, keys = SHOTS[name]
            scene = scene or session_scene(os.path.join(tmp, "session"))[0]
            scene.shoot(out, ["session", Turn.SESSION], keys)


if __name__ == "__main__":
    main()
