# approbo

approbo is a code review tool for changes written by an AI agent. It shows the
diff one hunk (one block of changed lines) at a time so you can approve, reject,
comment on, or ask about each change.

approbo tracks what you've reviewed on its own, so changes the agent stages or
commits stay in the review until you sign off on them. Submitting never edits
your files or touches git. Instead, approbo turns your notes into one message
for the agent, and the next review shows how it responded.

When connected to Claude Code, Codex, or Antigravity, approbo opens
automatically when the agent finishes a turn, shows only what that session
changed, and sends your feedback straight back as the agent's next instruction.
It runs as a desktop window or in your terminal.

![The review loop: the agent finishes its turn, approbo opens, a debug println is rejected with a reason, the agent replaces it with tracing, and the next review pins the rejection to the fix](docs/loop.gif)

## Install

On Linux and macOS:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/ZamboniL/approbo/releases/latest/download/approbo-installer.sh | sh
```

On Windows, in PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/ZamboniL/approbo/releases/latest/download/approbo-installer.ps1 | iex"
```

Or with Homebrew:

```sh
brew install ZamboniL/tap/approbo
```

Or, with Rust 1.95 or newer, build it from
[crates.io](https://crates.io/crates/approbo) (see
[Install](https://approbo.app/docs/install/)):

```sh
cargo install approbo
```

Later, run `approbo update` (`brew upgrade approbo` for Homebrew) to install
new releases.

Then run the setup wizard:

```sh
approbo setup
```

It asks a few questions about how you like to review, saves your config, and
connects approbo to your coding agents (Claude Code, Codex, or Antigravity). You
can also run `approbo` directly in any git repository to review uncommitted
changes by hand.

## Documentation

The [documentation](https://approbo.app/docs/) has everything
else:

- [Install](https://approbo.app/docs/install/), including
  platform notes for Linux, WSL2, macOS and Windows
- [Your first review](https://approbo.app/docs/quick-start/)
- [Set up Claude Code](https://approbo.app/docs/claude-code/)
- [Reviewing a change](https://approbo.app/docs/reviewing/)
  and the [keys](https://approbo.app/docs/keys/), which you
  can rebind
- [Configuration](https://approbo.app/docs/configuration/),
  [`.approboignore`](https://approbo.app/docs/configuration/#leaving-files-out-with-approboignore)
  to leave files out of reviews, and [plugins](https://approbo.app/docs/plugins/)
- [Command line](https://approbo.app/docs/cli/)
- [Troubleshooting](https://approbo.app/docs/troubleshooting/)

The docs' source is in [`site/src/content/docs`](site/src/content/docs), part of the Astro site in [`site/`](site).

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains
how to report a bug, how the code is laid out, and what a pull request needs.

## License

approbo is free software under the GNU GPL, version 3 or (at
your option) any later version. See [LICENSE](LICENSE). The release archives
also include `THIRD-PARTY-LICENSES`, the licenses of the libraries, fonts,
icons, grammars and themes built into the binary; run
`scripts/third-party-licenses.sh` to write it yourself.

Copyright (C) 2026 the approbo contributors.
