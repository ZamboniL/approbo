---
title: "Syntax highlighting"
slug: docs/highlighting
---

approbo uses VS Code's TextMate grammars and color themes (through
[giallo](https://github.com/getzola/giallo)), with 260 languages and 65 themes
built in. Run `approbo langs` to list languages and aliases, or
`approbo themes` to list themes (the active one is marked with `*`).

Set `theme` and `light_theme` under [`[highlight]`](configuration.md#highlight)
to pick your syntax themes for dark and light modes. In the window, the theme
colors the whole interface (sidebar, top and bottom bars, panels and text) to
match the code; the terminal interface keeps its own colors.

## Add a language or theme

approbo loads custom grammars, themes, and unpacked VS Code extensions from its
config directory on startup, so changes take effect on your next review.

1. Create the config folders if they don't exist yet:

   ```sh
   approbo init
   ```

2. Place your files in the matching folder:

   | Folder | Accepts |
   |---|---|
   | `grammars/` | TextMate grammars (`.tmLanguage`, `.tmLanguage.json`) |
   | `themes/` | VS Code color themes (`.json`) and `.tmTheme` files |
   | `extensions/` | unpacked VS Code extensions |

   A `.vsix` package is a zip file. Unpack it into its own subfolder under
   `extensions/`:

   ```sh
   unzip svelte-vscode.vsix -d ~/.config/approbo/extensions/svelte
   ```

3. Verify that approbo picked it up:

   ```sh
   approbo langs | grep user
   ```

   Custom languages are marked `[user]`. Any grammars that failed to load
   appear under `Warnings:` at the bottom of `approbo langs`.

Sublime Text's `.sublime-syntax` format isn't supported.

## Choose a file's language

approbo picks a file's language in this order (with custom languages taking
priority over built-in ones at each step):

1. Your mappings in [`[languages]`](configuration.md#languages).
2. Known file names (such as `Dockerfile`, `Makefile`, `Gemfile`, plus any
   names declared by your extensions).
3. The file extension (longest match wins, so `d.ts` beats `ts`).
4. The first line (for shebangs like `#!/usr/bin/env python3`).

Run `approbo lang FILE` to check which language approbo picks for a path:

```sh
approbo lang src/types.d.ts
```

```text
typescript
```

In [`[languages]`](configuration.md#languages), values can be a language name
or alias from `approbo langs`, a file extension (`ts`), or a custom grammar's
scope (`source.svelte`). Files that match nothing render as plain text.
