# Agent pack cases

One file per built-in agent pack in `src/agents/`, named after it. `tests/agents.rs`
runs every case against the built binary through `approbo agent`, as its own test
named after the pack and the case. One runs on its own with
`cargo test --test agents -- --exact claude/edit` (without `--exact`, a filter
matches by substring), and `cargo test --test agents -- --list` shows every name.
`agents::tests::agent_case_files` checks that each built-in pack has its file, and
that it has a case for each event in the pack's `[events]`, each tool in its
`[tools]`, its `block` and `context` replies, each `allow_*` reply it sets, and
its resume command. A pack with `[relay]` also needs a `relay` reply, a `[[relay]]`
case for each command it relays, and one the agent runs itself.

```toml
agent = "claude"

# A hook's JSON input, piped to `approbo agent read`.
[[input]]
name = "edit"              # shown when the case fails
json = '{"hook_event_name":"PreToolUse","session_id":"s1","tool_name":"Edit","tool_input":{"file_path":"/repo/a.rs"}}'
want = { event = "pre_tool", tool = "edit", file = "/repo/a.rs" }
```

`want` checks only the fields it lists: `event`, `session`, `cwd`, `transcript`,
`prompt`, `tool` (`edit`, `shell` or `other`), `file`, `command` and
`last_message`. `""` is a field approbo didn't find. An input approbo should
ignore (no session, or an event the pack doesn't map) has `ignored = true`
instead of `want`.

```toml
# What `approbo agent reply` prints, exactly, without the final newline.
[[reply]]
kind = "block"             # block, context, allow or relay
message = "Fix it."        # for block, context and relay
want = '{"decision":"block","reason":"Fix it."}'

[[reply]]
kind = "allow"
event = "pre_tool"         # prompt, pre_tool, post_tool, stop or end
want = ""                  # "" when the pack prints nothing

# A shell command the agent runs, and the approbo arguments the hook runs for it
# instead; [] when the agent runs it itself.
[[relay]]
run = 'approbo note a.rs:1 "x" && make'
want = []

# The command that resumes an ended session; [] when the pack can't.
[[resume]]
session = "abc"
message = "Fix it."
want = ["claude", "--resume", "abc", "Fix it."]
```

A case that fails is a bug in the pack (or the engine): fix that, don't loosen the
case.
