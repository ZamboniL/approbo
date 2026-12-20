---
title: "Keys"
slug: docs/keys
---

The desktop window and terminal interface share the same keybindings. Keys that
only apply to one interface are noted in the last column. Press `?` at any time
to see the key list. On macOS, `Cmd` works in place of `Ctrl`.

These are the default keys. To change them, see
[Changing the keys](#changing-the-keys).

## Moving

| Key | Action | Where |
|---|---|---|
| `j` / `k`, `↓` / `↑` | next / previous hunk | |
| `]` / `[`, `Tab` / `Shift+Tab` | next / previous file | |
| `g` / `G`, `Home` / `End` | first / last hunk | |
| `n` | next undecided hunk | |
| `}` / `{` | next / previous hunk with an agent note | |
| `)` / `(` | next / previous step in the guided tour | |
| `h` / `l`, `←` / `→` | scroll sideways | |
| `0` | scroll back to the left edge | |
| `Ctrl+D` / `Ctrl+U`, `PageDown` / `PageUp` | scroll half a page | terminal |

## Deciding

| Key | Action | Where |
|---|---|---|
| `a` | approve the hunk | |
| `r` | reject the hunk with a reason | |
| `c` | comment on the hunk | |
| `w` | ask a question about the hunk | |
| `x` | clear the hunk's decision | |
| `p` | split a multi-change hunk into smaller sub-hunks | |
| `E` | suggest an inline edit (emits a Suggested edit diff) | |
| `A` / `R` / `C` | approve / reject / comment on the whole file | |
| `z` | approve all undecided hunks in noise files | |
| `Z` | approve all undecided unchanged moved, formatting, and import-reorder hunks | |
| `Ctrl+A` | approve all remaining undecided hunks | |
| `!` | promote the hunk's note into a project rule | |
| `Enter`, `i` | edit the note on the current hunk or file | terminal |
| `m` | write a general message (opens the feedback drawer in the window) | |
| `o` | toggle asking the agent to commit on submit | |

Pressing a hunk's current decision key a second time clears it.

## Commenting on lines

| Key | Action | Where |
|---|---|---|
| `v` | enter or leave line mode | |
| click a line number | start line mode on that line | |
| Shift+click a line number | select a range of lines | |
| `j` / `k`, `↓` / `↑` | move line by line (across hunks) | line mode |
| `J` / `K` | extend selection down / up | line mode |
| `h` / `l`, `←` / `→` | switch old / new side in split view | line mode |
| `a` / `r` / `x` | approve, reject, or clear picked lines | line mode |
| `c`, `i`, `Enter` | comment on selected lines | line mode |
| `E` | suggest an inline edit for selected lines | line mode |
| `Esc` | leave line mode | line mode |

## Views and navigation

| Key | Action | Where |
|---|---|---|
| `f` | toggle full-file view (shows unchanged lines between hunks) | |
| `P` | show or hide a Markdown, SVG or notebook file as it renders, above its hunks | window |
| `s` | toggle unified / split view | |
| `W` | toggle line wrapping | window |
| `b` | toggle ignoring whitespace-only changes | |
| `<` / `>` | resize split-view panes | |
| `Ctrl+F` | search text in the diff | window |
| `Ctrl+P` | quick-open a changed file, or type `@name` to jump to a symbol defined in the diff | |
| `Ctrl+Shift+P` | open the command palette, which finds any action by name | |
| `d` | peek definitions and references for the highlighted identifier (or pick one from the hunk); `Enter` jumps or opens your editor, `e` opens your editor | |
| `e`, `Ctrl+O` | open the current file and line in your external editor | |
| `O` | open the current file in its default app, such as an image viewer or PDF reader (the command palette also opens the original version) | |
| click or select an identifier | highlight all occurrences in the file (`Esc` clears) | |
| `Space` | fold or unfold the selected file | |
| `M` | expand or collapse a moved or mechanical hunk | |
| `I` | toggle the multi-session inbox sidebar or switcher | |
| `t` | toggle the Turn overview | |
| `Ctrl+R` | reload the diff, keeping decisions on unchanged hunks | |
| `Ctrl+,`, `,` | open Settings | window |
| `?` | show keybindings | |

In the window, `Ctrl+Click` or right-clicking an identifier also opens Peek.

## Submitting and leaving

| Key | Action | Where |
|---|---|---|
| `Ctrl+Enter`, `Ctrl+S` | submit the review | |
| `S` | submit after confirmation | terminal |
| `q`, `Ctrl+C` | quit without submitting (asks first if you made decisions) | terminal |

## In a text box

| Key | Action | Where |
|---|---|---|
| `Esc` | leave the text box, close a drawer, or leave the Turn tab | window |
| `Enter` | save | terminal |
| `Esc` | cancel | terminal |
| `Alt+Enter`, `Shift+Enter`, `Ctrl+J` | insert a new line | terminal |
| `Ctrl+R` | cycle through saved reasons | terminal |
| `Ctrl+O` | edit the note in your external editor | terminal |
| `Ctrl+A` / `Ctrl+E` | jump to start / end of line | terminal |
| `Ctrl+U` / `Ctrl+K` | delete to start / end of line | terminal |
| `Ctrl+W` | delete the previous word | terminal |
| `Ctrl+D`, `F2` / `Esc` | save suggested edit diff / cancel | terminal (suggest) |
| `Ctrl+O` / `Ctrl+R` | edit suggestion in `$EDITOR` / reset to original code | terminal (suggest) |

## Changing the keys

Every action on this page outside line mode and text boxes can be rebound. In
the window, open Settings (`Ctrl+,`) and pick **Shortcuts**: click an action's
key, then press the new one, or `Esc` to cancel. **Reset** puts the default keys
back. The change applies right away and is saved to `config.toml`.

In the terminal, or by hand, add a `[keys]` table to `config.toml`:

```toml
[keys]
approve = "y"
reject = ["n", "N"]
```

Run `approbo keys` to list every action's name and its keys now. Rebound ones
are marked `*`:

```
  next                j, Down                 Next hunk
  prev                k, Up                   Previous hunk
...
* approve             y                       Approve hunk
```

The help (`?`), the command palette and the terminal's hint bar show your keys. The rules for writing a
key, and what happens to the keys you move, are under
[`[keys]`](configuration.md#keys).
