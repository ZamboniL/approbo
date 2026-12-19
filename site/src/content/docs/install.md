---
title: "Install"
slug: docs/install
---

You can download a prebuilt binary or build approbo from source with Cargo. Both
give you a single `approbo` executable with both the desktop window and the terminal
interface built in.

## Install a prebuilt binary

1. Open the [releases page](https://github.com/ZamboniL/approbo/releases) and
   download the archive for your platform:

   | System | Archive |
   |---|---|
   | Linux, x86_64 | `approbo-<version>-x86_64-unknown-linux-gnu.tar.gz` |
   | Linux, arm64 | `approbo-<version>-aarch64-unknown-linux-gnu.tar.gz` |
   | macOS, Apple silicon | `approbo-<version>-aarch64-apple-darwin.tar.gz` |
   | macOS, Intel | `approbo-<version>-x86_64-apple-darwin.tar.gz` |
   | Windows, x86_64 | `approbo-<version>-x86_64-pc-windows-msvc.zip` |

   Each archive has a matching `.sha256` file if you want to verify the download.

2. Unpack the archive and move `approbo` (`approbo.exe` on Windows) into a
   folder on your `PATH`.

3. Check that your shell finds it:

   ```sh
   approbo --help
   ```

   The first line of the output is:

   ```text
   Review AI-written changes hunk by hunk, and send the review to the agent
   ```

Later, run `approbo update` (or click **Update Now** in the app) to install new
releases.

## Install with Cargo

You need Rust 1.95 or newer and a C compiler (used to build the syntax
highlighter's compression library).

1. Build [approbo from crates.io](https://crates.io/crates/approbo) and install
   it into `~/.cargo/bin`:

   ```sh
   cargo install approbo
   ```

2. Run `approbo --help` to confirm it's on your `PATH`.

To build a terminal-only binary without window dependencies (for example, on a
remote server), run:

```sh
cargo install approbo --no-default-features --features tui
```

A copy installed this way checks crates.io for new versions. `approbo update`
(or **Update Now** in the app) runs `cargo install` for the new version with
the same features you built it with, so it compiles again. If `cargo` isn't on
your `PATH` anymore, it installs the prebuilt binary instead.

To build the latest unreleased code instead, clone the
[repository](https://github.com/ZamboniL/approbo) and run `cargo install --path .`
inside it.

## Platforms

Linux
: approbo opens its window with X11 or Wayland (using Wayland when both are
  available and `XDG_SESSION_TYPE=wayland`). X11 needs `libxkbcommon-x11-0` and
  `libxcb-xkb1` on Debian and Ubuntu; without them, approbo falls back to
  Wayland. Set `APPROBO_GUI_BACKEND=x11` or `wayland` to pick one yourself.

WSL2
: approbo runs as a Linux binary and opens its window through WSLg over X11,
  avoiding Wayland resize crashes in WSLg. If neither `DISPLAY` nor
  `WAYLAND_DISPLAY` is set, approbo detects `/mnt/wslg` and sets them for you.
  Mesa often draws WSLg windows on the CPU even when WSL can reach your GPU,
  which makes the window much slower. When `/dev/dxg` is there, the first window
  checks in the background whether Mesa's `d3d12` GPU driver works, without
  opening anything, and every window after that draws on the GPU if it does. The
  check runs again after a GPU or Mesa driver update. Setting `GALLIUM_DRIVER`
  yourself turns it off.

macOS
: Runs natively and keeps the standard macOS window buttons in the top bar.

Windows
: Runs natively. The desktop window is the default, and the terminal interface
  works in Windows Terminal and the console.

On Linux and Windows, approbo draws its own title bar. If that doesn't play well
with your window manager, set `APPROBO_TITLE_BAR=system` to use the system's
title bar instead.
