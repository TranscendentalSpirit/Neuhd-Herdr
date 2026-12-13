# Neuhd-Herdr

**The original: [herdr](https://github.com/herdrdev/herdr)**, created by [Ogulcan Celik](https://github.com/ogulcancelik) and the [herdr contributors](https://github.com/herdrdev/herdr/graphs/contributors). Go star it first. Everything that makes this work is theirs.

This is an unofficial fork: a calmer herdr, made by an ADHD mind, for running many coding agents without losing track of them.

![Neuhd-Herdr with a section, a group, split terminals, and the quota footer](assets/fork/hero.png)

> [!WARNING]
> **Experimental, and 100% vibe-coded.** Every change in this fork was written by AI agents, steered by one person. The test suite passes, but nobody has reviewed the code line by line. Expect rough edges, and do not trust it with work you cannot lose. For something dependable, use the [original herdr](https://github.com/herdrdev/herdr).

**Jump to:** [Why](#why-it-exists) · [Features](#features) · [Install](#install) · [Manual](MANUAL.md) · [Credits](#credits)

## Why it exists

Ten agents in ten terminals is a lot to hold in your head, and more so in an ADHD one. So this fork tries to follow four rules:

- **Less on screen.** Fold or hide anything you don't need right now.
- **Nothing jumps.** Busy agents scroll inside small cards that keep their size.
- **What needs you stays visible.** Folded things still show a dot when an agent is waiting.
- **Drag it, see it, drop it.** You see the result before you let go, and Esc cancels.

## Features

| Feature | In one line | Video |
| --- | --- | --- |
| [Groups](#groups) | Put related spaces under one header | [32 s](assets/fork/video/01-groups.mp4) |
| [Sections](#sections) | Fold away whole sets of groups and spaces | [41 s](assets/fork/video/02-sections.mp4) |
| [Compact overview](#compact-overview) | See every terminal at once | [23 s](assets/fork/video/03-overview.mp4) |
| [Visual docking](#visual-docking) | Rearrange terminals by dragging | [23 s](assets/fork/video/04-docking.mp4) |
| [Calm layout](#calm-layout) | Hide, fold, and resize what surrounds your work | [27 s](assets/fork/video/05-calm-layout.mp4) |
| [Quota footer](#quota-footer) | Your Claude limits, always in view | |
| [Commands for many agents](#commands-for-many-agents) | Wait for, prompt, and read agents from scripts | |

The animations below play by themselves. The video links go to the same recordings as MP4, which you can pause.

### Groups

Right-click the empty part of the space list, choose **New group…**, then drag spaces onto it.

![Making a group, dragging spaces in, folding it, and picking a color](assets/fork/video/01-groups.gif)

| Right-click the header | Pick a color |
| --- | --- |
| ![Group menu with New space here first](assets/fork/group-menu.png) | ![Header color menu](assets/fork/group-colors.png) |

### Sections

A section is a master group. It holds spaces and whole groups, and folds to one line.

![Making a section, dragging spaces and a group in, folding it, and adding a space](assets/fork/video/02-sections.gif)

| Drag to move in | Fold it: the red dot says someone is waiting |
| --- | --- |
| ![Dragging a space onto the Pool section](assets/fork/drag-into-section.png) | ![A folded section showing a red dot and the number 4](assets/fork/sections-folded.png) |
| **New space here comes first** | **The agents list gets matching dividers** |
| ![Right-click menu of a section](assets/fork/section-menu.png) | ![A section holding spaces and a group, with a Pool divider in the agents list](assets/fork/sections.png) |

### Compact overview

Click **Compact** at the top right. Every terminal becomes a small live card that never changes height.

![Switching to Compact, showing all spaces, changing rows, and opening a card](assets/fork/video/03-overview.gif)

![Compact view with live cards from several spaces](assets/fork/overview.png)

### Visual docking

Drag the `⠿` grip on a terminal's top border. The preview shows exactly where it will land. Terminals keep running.

![Dragging a terminal to a new place, then cancelling a second drag with Esc](assets/fork/video/04-docking.gif)

| Preview before you let go | Right-click menu |
| --- | --- |
| ![Docking preview while dragging a terminal](assets/fork/docking.png) | ![Pane menu split into Layout, Move, and Pane](assets/fork/pane-menu.png) |

### Calm layout

Press `Ctrl+B`, then `A` to hide the agents list. Drag the sidebar edge to make room.

![Hiding the agents list, folding it, resizing the sidebar, and unfolding the footer](assets/fork/video/05-calm-layout.gif)

| Agents list hidden | Footer unfolded |
| --- | --- |
| ![Sidebar with the agents list hidden](assets/fork/agents-hidden.png) | ![Taller footer at the bottom of the window](assets/fork/footer.png) |

### Quota footer

The bottom bar shows how much of your Claude 5-hour and weekly limits you have used, and when they reset. It needs a [one-time setup](MANUAL.md#show-your-claude-quota).

### Commands for many agents

```bash
herdr agent list --status blocked                  # only agents that need you
herdr agent wait-any w1:p1 w2:p1 --until idle      # return when the first one is done
herdr agent prompt-many "run the tests" --status idle --dry-run
herdr pane excerpts w1:p1 w1:p2 --lines 10         # read the tail of several terminals
```

More in the [manual](MANUAL.md#control-many-agents-from-scripts).

### Under the hood

- One stalled window can no longer grow the server's memory without limit (64 MiB cap).
- A crash in agent detection is written to the log.
- Full list: [FORK_CHANGES.md](FORK_CHANGES.md).

## Install

Built and tested on Linux x86_64 only. The macOS and Windows code comes from the original and is untested here.

**1. Get the tools:** [Rust](https://rustup.rs) and [Zig 0.16.0](https://ziglang.org/download/). `zig` must be on your `PATH`, or set `ZIG` to its full path.

**2. Build and install:**

```bash
git clone https://github.com/TranscendentalSpirit/Neuhd-Herdr.git
cd Neuhd-Herdr
cargo build --locked --profile ship
install -Dm755 target/ship/herdr ~/.local/bin/herdr
```

**3. Start it:**

```bash
herdr
```

Then follow [Your first five minutes](MANUAL.md#your-first-five-minutes).

> [!IMPORTANT]
> - Already using the original herdr? The build above replaces `~/.local/bin/herdr` and shares its settings and sessions. To try the fork safely beside it, run `cargo run --locked` instead. That build keeps its own server, settings, and sessions.
> - Never run `herdr update` on this fork. It installs the original over it. [Turn off update notices](MANUAL.md#turn-off-update-notices).

## Credits

- **[herdr](https://github.com/herdrdev/herdr)** is created by **[Ogulcan Celik](https://github.com/ogulcancelik)**, with Can Celik, [JJ Liebig](https://github.com/JJLiebig), akbash, Eric Yue, and [everyone else who contributed](https://github.com/herdrdev/herdr/graphs/contributors). Website and docs: [herdr.dev](https://herdr.dev).
- Their full commit history is kept in this repository. The fork starts at commit [`ee5bfb50`](https://github.com/herdrdev/herdr/commit/ee5bfb5041bb3e4a49d591c72308aae3c81ecdde), after version 0.9.5.
- This fork is not affiliated with or endorsed by the herdr project. Please report fork bugs [here](https://github.com/TranscendentalSpirit/Neuhd-Herdr/issues), not to them.

## Contribute

Ideas and bug reports are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) and the [build commands](MANUAL.md#work-on-the-code).

## License

[Apache License 2.0](LICENSE), same as herdr. Copyright for the original work stays with the herdr authors. See [NOTICE](NOTICE).

The pictures and videos show the real interface with made-up projects and scripted agent output.
