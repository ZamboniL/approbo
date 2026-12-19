---
title: "Plugins"
slug: docs/plugins
---

A plugin extends approbo without rebuilding it. Each plugin is a folder inside
`plugins/` in your [config directory](configuration.md) containing a
`plugin.toml` manifest. Plugins can add new [language packs](language-packs.md)
and [agent packs](agent-packs.md), or replace built-in ones.

## Add a plugin

Here's how to add a language pack for Elixir:

1. Create the plugin and `packs/` folders:

   ```sh
   mkdir -p ~/.config/approbo/plugins/elixir/packs
   ```

2. Write `~/.config/approbo/plugins/elixir/plugin.toml`:

   ```toml
   version = 1
   name = "elixir"
   description = "Elixir and mix"
   ```

3. Write `~/.config/approbo/plugins/elixir/packs/elixir.toml` (see
   [The pack format](language-packs.md#the-pack-format)):

   ```toml
   version = 1
   name = "elixir"
   extensions = ["ex", "exs"]
   line_comments = ["#"]

   [commands]
   test = ["mix test"]

   [[rule]]
   kind = "debug"
   pattern = 'IO\.inspect'
   ```

4. Check that approbo loaded it:

   ```sh
   approbo plugins
   ```

   ```text
   Plugins dir: /home/you/.config/approbo/plugins

   elixir: Elixir and mix
     /home/you/.config/approbo/plugins/elixir
     pack elixir (.ex, .exs)
   ```

5. Test it on a change with `approbo pack flags` or `approbo pack command mix
   test`.

Your next review picks up the plugin automatically. To add an agent pack
instead, put it in `agents/` (see [Add an agent pack](agent-packs.md#add-an-agent-pack)).

## `plugin.toml`

`version`
: Plugin format version. Required; must be `1`.

`name`
: Plugin name shown in `approbo plugins`. Required and unique.

`description`
: Optional one-line description.

`packs`
: Optional list of language pack paths relative to the plugin folder. Defaults
  to all `.toml` files in `packs/`.

`agents`
: Optional list of agent pack paths relative to the plugin folder. Defaults to
  all `.toml` files in `agents/`.

Unknown keys are errors.

## Priority and overrides

Plugin packs take priority over built-in packs. If a plugin pack has the same
name as a built-in pack, it replaces the built-in pack completely (approbo
doesn't merge them, so copy the built-in file from
[`src/packs/`](https://github.com/ZamboniL/approbo/tree/main/src/packs) if you
want to tweak it). When two plugins define the same pack name, the plugin whose
folder name sorts first wins.

## Troubleshooting plugins

If a plugin or any of its packs fails to load, approbo skips that whole plugin
and continues. Reviews don't show plugin warnings, so run `approbo plugins`
after making changes to check for errors under `Warnings:`.

Plugins only load from your user config directory, never from the repository
under review.
