# verdict

verdict is a code review tool for changes written by an AI agent. It shows the
diff one hunk (one block of changed lines) at a time so you can approve, reject,
comment on, or ask about each change.

verdict tracks what you've reviewed on its own, so changes the agent stages or
commits stay in the review until you sign off on them. Submitting never edits
your files or touches git. Instead, verdict turns your notes into one message
for the agent, and the next review shows how it responded.

When connected to Claude Code, Codex, or Antigravity, verdict opens
automatically when the agent finishes a turn, shows only what that session
changed, and sends your feedback straight back as the agent's next instruction.
It runs as a desktop window or in your terminal.

![verdict reviewing a change: one file approved, a debug println rejected with a reason](docs/screenshot.png)

## Install

Download the archive for your platform from the
[releases page](https://github.com/ZamboniL/verdict/releases), unpack it, and
put `verdict` on your `PATH`. To build from source instead, see
[Install](https://verdict-two-peach.vercel.app/docs/install/#build-from-source).
Later, run `verdict update` to install new releases.

Then run the setup wizard:

```sh
verdict setup
```

It asks a few questions about how you like to review, saves your config, and
connects verdict to your coding agents (Claude Code, Codex, or Antigravity). You
can also run `verdict` directly in any git repository to review uncommitted
changes by hand.

## Documentation

The [documentation](https://verdict-two-peach.vercel.app/docs/) has everything
else:

- [Install](https://verdict-two-peach.vercel.app/docs/install/), including
  platform notes for Linux, WSL2, macOS and Windows
- [Your first review](https://verdict-two-peach.vercel.app/docs/quick-start/)
- [Set up Claude Code](https://verdict-two-peach.vercel.app/docs/claude-code/)
- [Reviewing a change](https://verdict-two-peach.vercel.app/docs/reviewing/)
  and the [keys](https://verdict-two-peach.vercel.app/docs/keys/), which you
  can rebind
- [Configuration](https://verdict-two-peach.vercel.app/docs/configuration/)
  and [plugins](https://verdict-two-peach.vercel.app/docs/plugins/)
- [Command line](https://verdict-two-peach.vercel.app/docs/cli/)
- [Troubleshooting](https://verdict-two-peach.vercel.app/docs/troubleshooting/)

The docs' source is in [`site/src/content/docs`](site/src/content/docs), part of the Astro site in [`site/`](site).

## Contributing

Issues and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains
how to report a bug, how the code is laid out, and what a pull request needs.

## License

verdict is free software under the GNU GPL, version 3 or (at
your option) any later version. See [LICENSE](LICENSE).

Copyright (C) 2026 the verdict contributors.
