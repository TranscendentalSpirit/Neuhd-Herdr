# Neuhd-Herdr

An unofficial fork of [herdr](https://github.com/herdrdev/herdr), the terminal runtime for coding agents, with a calmer sidebar and more control over many agents at once.

![Neuhd-Herdr with sections, groups, split panes, and the quota footer](assets/fork/hero.png)

- **Based on** herdr 0.9.5 plus later upstream work, at commit [`ee5bfb50`](https://github.com/herdrdev/herdr/commit/ee5bfb5041bb3e4a49d591c72308aae3c81ecdde). The full upstream history is kept.
- **Not affiliated** with the herdr project. Please report fork bugs here, not upstream.
- **Changes** are listed in [FORK_CHANGES.md](FORK_CHANGES.md).

> [!WARNING]
> Do not run `herdr update` on this build. It downloads the official release and replaces this binary. See [Turn off update checks](#turn-off-update-checks).

## What the fork adds

### Sections

A section is a foldable master group. Put spaces or whole groups in it by dragging them onto its header.

| Drag to move in | Fold to one line |
| --- | --- |
| ![Dragging a space onto the Pool section](assets/fork/drag-into-section.png) | ![Two folded sections showing agent status and counts](assets/fork/sections-folded.png) |

- Create one: right-click the empty part of the space list, then **New section…**
- Fold it: click the header. A folded section still shows its most urgent agent status and its count.
- Add to it: right-click the header. **New space here** is the first option.
- Removing a section keeps its groups and spaces.
- The agents list shows the section names as dividers.

![Right-click menu of a section](assets/fork/section-menu.png)

### Compact overview

Click **Compact** to see every terminal as a small live card. Each card keeps a fixed height of 1, 4, 5, or 10 lines, so busy agents do not make the screen jump. Press Enter or double-click a card to open it.

![Compact view with live cards from several spaces](assets/fork/overview.png)

### Visual docking

Drag the `⠿` grip of a pane, or a whole tab, to any side of another pane. You see the exact result before you release. Esc cancels, and terminals keep running.

![Docking preview while dragging a pane](assets/fork/docking.png)

### Quieter layout

| Agents hidden (`prefix+a`) | Grouped pane menu |
| --- | --- |
| ![Sidebar with the agents list hidden](assets/fork/agents-hidden.png) | ![Pane menu split into Layout, Move, and Pane](assets/fork/pane-menu.png) |

- Fold or hide the agents list. A hint appears if a hidden agent needs you.
- Choose comfy or compact sidebar spacing in settings.
- Spaces take one line each. To show git details again, set `rows = [["state_icon", "workspace"], ["branch", "git_status"]]` under `[ui.sidebar.spaces]`.
- Drag the sidebar edge to resize it. Double-click to reset.
- Hide pane menu entries you never use in **Settings → pane menu**.

### Footer with Claude quota

The bottom bar shows your Claude 5-hour and weekly usage. Fold or unfold it with `prefix+f`, or drag its top edge.

It needs `jq` and one setup step in Claude Code:

```bash
cp contrib/herdr-quota.sh ~/.claude/herdr-quota.sh
chmod +x ~/.claude/herdr-quota.sh
```

Then add this to `~/.claude/settings.json`:

```json
{ "statusLine": { "type": "command", "command": "~/.claude/herdr-quota.sh" } }
```

Already have a status line script? Pipe the same JSON into `herdr-quota.sh` from inside it. The data stays in `~/.cache/herdr/quota.json` on your machine.

### Commands for many agents

```bash
herdr agent list --status blocked                  # only agents that need you
herdr agent wait-any w1:p1 w2:p1 --until idle      # return when the first one is done
herdr agent prompt-many "run the tests" --status idle --dry-run
herdr agent view set my-view --status blocked      # filter the agents list for every client
herdr agent view clear --source my-view
herdr pane excerpts w1:p1 w1:p2 --lines 10         # read the tail of several panes
```

Drop `--dry-run` to send the prompt.

### Steadier server

- One stalled client can no longer grow the server's memory without limit (64 MiB queue cap).
- A crash in agent detection is written to the log.

## Install from source

You need Rust (the version is pinned in `rust-toolchain.toml`) and [Zig 0.16.0](https://ziglang.org/download/) on your `PATH` or in `$ZIG`. [`just`](https://github.com/casey/just) is optional.

```bash
cargo build --locked --profile ship
install -Dm755 target/ship/herdr ~/.local/bin/herdr
herdr
```

This fork is built and tested on Linux x86_64. macOS and Windows code comes from upstream and has not been tested here.

To try it next to an official herdr, use a debug build. It keeps its own server, config, and sessions under `herdr-dev`:

```bash
just dev
```

A `ship` build uses the same config and sessions as an official herdr.

### Turn off update checks

Add this to `~/.config/herdr/config.toml`:

```toml
[update]
version_check = false
```

This only stops the update notices. `herdr update` still installs the official build.

## Development

```bash
cargo install cargo-nextest just   # once
just t sections                    # run matching tests
just gate                          # lint and all tests
```

Pull in newer upstream work:

```bash
git remote add upstream https://github.com/herdrdev/herdr.git   # once per clone
git fetch --no-tags upstream
git merge upstream/master
```

General herdr usage is covered by the [official docs](https://herdr.dev/docs/).

## License

[Apache License 2.0](LICENSE), same as herdr. Copyright for the original work stays with the herdr authors. See [NOTICE](NOTICE).

The screenshots are rendered from the real interface with made-up demo projects.
