# Manual

How to use what Neuhd-Herdr adds. For everything else, the [original herdr docs](https://herdr.dev/docs/) apply.

- [Your first five minutes](#your-first-five-minutes)
- [The screen](#the-screen)
- [Groups](#groups)
- [Sections](#sections)
- [Compact overview](#compact-overview)
- [Docking](#docking)
- [Sidebar and footer](#sidebar-and-footer)
- [Shortcuts](#shortcuts)
- [Show your Claude quota](#show-your-claude-quota)
- [Control many agents from scripts](#control-many-agents-from-scripts)
- [Turn off update notices](#turn-off-update-notices)
- [When something goes wrong](#when-something-goes-wrong)
- [Work on the code](#work-on-the-code)

**How to read shortcuts:** `prefix` is `Ctrl+B`. For `prefix+a`, press `Ctrl+B`, let go, then press `a`.

## Your first five minutes

1. Open a project folder in your terminal and run `herdr`. You get one space with one terminal.
2. Start your agent in it, for example `claude`. Its status dot appears in the sidebar.
3. Press `prefix+v` to add a second terminal on the right. Use it for tests or a dev server.
4. Press `prefix+shift+n` to make another space for another project.
5. Click a space in the sidebar to switch to it.
6. Press `prefix+q` to leave. Everything keeps running. Run `herdr` again to come back.

Lost? `prefix+?` lists every shortcut.

## The screen

![The sidebar on the left, terminals on the right, and the footer below](assets/fork/hero.png)

| Word | Meaning |
| --- | --- |
| **Space** | One project or task. It has its own tabs and terminals. The original docs call it a workspace. |
| **Group** | A header that holds spaces. |
| **Section** | A bigger header that holds spaces and groups. |
| **Pane** | One terminal inside a tab. |
| **Agents list** | The lower half of the sidebar. It shows every agent herdr has found. |

| Dot | The agent is |
| --- | --- |
| Red | blocked: it is waiting for you |
| Teal | done, and you haven't looked yet |
| Yellow | working |
| Green ring | idle |
| Small grey dot | not known, or there is no agent |

Colors follow your theme. If you would rather tell states apart by shape, choose **distinct symbols** in settings (`prefix+s`).

## Groups

![Making a group and dragging spaces into it](assets/fork/video/01-groups.gif)

| To | Do this |
| --- | --- |
| Make one | Right-click the empty part of the space list, then **New group…** |
| Add a space | Drag it onto the header. It says **move into** |
| Make a new space inside | Right-click the header, then **New space here** |
| Fold or unfold | Click the header |
| Rename, or change the color | Right-click the header |
| Take a space out | Right-click the space, then **Remove from group** |
| Delete the group | Right-click the header, then **Dissolve group**. Its spaces stay |

A folded group shows its most urgent dot and how many spaces it holds. The space you are using stays visible.

## Sections

![Making a section and moving spaces and a group into it](assets/fork/video/02-sections.gif)

| To | Do this |
| --- | --- |
| Make one | Right-click the empty part of the space list, then **New section…** |
| Add a space or a whole group | Drag it onto the section's header |
| Make a new space or group inside | Right-click the header, then **New space here** or **New group in section…** |
| Fold or unfold everything in it | Click the header |
| Delete the section | Right-click the header, then **Remove section**. Groups and spaces stay |

The agents list shows section names as dividers, in the same order.

Groups and sections only change how your sidebar looks. They never move files or stop a terminal.

## Compact overview

![Using the Compact overview](assets/fork/video/03-overview.gif)

Click **Compact** at the top right. Click **Full** to go back.

| To | Mouse | Key in Compact |
| --- | --- | --- |
| Pick a card | Click it | Arrow keys, or `h` `j` `k` `l` |
| Open a card | Double-click it, or click **Expand** | `Enter` |
| Show all spaces, or only this one | **Scope** | `s` |
| Change the lines per card | **Rows** | `+` and `-` |
| Change how much the headers show | **Headers** | `d` |
| Go back to the full view | **Full view** | `Esc` |

What you type in Compact never reaches a terminal, so you can't answer an agent by accident.

## Docking

![Docking a terminal by dragging its grip](assets/fork/video/04-docking.gif)

1. Grab the `⠿` grip on a pane's top border. You can also drag a tab out of the tab row.
2. Move over another pane. The highlighted area is where yours will land.
3. Let go to dock it. Press `Esc` or right-click to cancel.

**Without dragging:** right-click a pane, then **Dock pane…**

| Key | What it does |
| --- | --- |
| Arrow keys | Pick a side |
| `Tab` | Next target |
| `t` | Send it to a new tab |
| `n` | Send it to a new space |
| `Enter` | Dock |
| `Esc` | Cancel |

To hide menu entries you never use, open settings (`prefix+s`), then **pane menu**.

## Sidebar and footer

![Hiding, folding, and resizing](assets/fork/video/05-calm-layout.gif)

| To | Do this |
| --- | --- |
| Hide or show the agents list | `prefix+a` |
| Fold the agents list to one line | Click the small arrow on the line above **agents** |
| Hide or show the whole sidebar | `prefix+b` |
| Make the sidebar wider | Drag its right edge. Double-click the edge to reset |
| Give spaces or agents more room | Drag the line between them |
| Make the footer bigger or smaller | `prefix+f`, or drag its top edge |
| Get tighter or looser rows | Settings (`prefix+s`), then **spacing: compact** or **spacing: comfy** |

If a hidden agent needs you, a hint shows up at the bottom of the sidebar.

Each space takes one line. To show the git branch under it again, add this to `~/.config/herdr/config.toml`:

```toml
[ui.sidebar.spaces]
rows = [["state_icon", "workspace"], ["branch", "git_status"]]
```

## Shortcuts

| Keys | What they do |
| --- | --- |
| `prefix+?` | Show every shortcut |
| `prefix+s` | Settings |
| `prefix+q` | Leave; everything keeps running |
| `prefix+shift+n` | New space |
| `prefix+w` | Pick a space with the keyboard |
| `prefix+c` | New tab |
| `prefix+n` / `prefix+p` | Next / previous tab |
| `prefix+v` | New terminal on the right |
| `prefix+minus` | New terminal below |
| `prefix+h` `j` `k` `l` | Move between terminals |
| `prefix+z` | Zoom one terminal; press again to undo |
| `prefix+x` | Close the terminal |
| `prefix+a` | Agents list on or off (this fork) |
| `prefix+f` | Footer big or small (this fork) |

Change any of them under `[keys]` in `~/.config/herdr/config.toml`. `herdr --default-config` prints every option.

## Show your Claude quota

The footer says `quota: n/a` until Claude Code passes its numbers on. You need `jq`.

1. From the Neuhd-Herdr folder, copy the script:

   ```bash
   install -Dm755 contrib/herdr-quota.sh ~/.claude/herdr-quota.sh
   ```

2. Add this to `~/.claude/settings.json`:

   ```json
   { "statusLine": { "type": "command", "command": "~/.claude/herdr-quota.sh" } }
   ```

3. Send any message in Claude Code. The footer fills in.

Already have a status line script? Pipe the same JSON into `herdr-quota.sh` from inside it. The numbers stay on your machine, in `~/.cache/herdr/quota.json`.

## Control many agents from scripts

Run `herdr agent list` first to get the pane ids, such as `w1:p1`.

```bash
# Who needs me?
herdr agent list --status blocked

# Wait until the first of these agents is idle
herdr agent wait-any w1:p1 w2:p1 --until idle

# See who would get a prompt. Drop --dry-run to send it
herdr agent prompt-many "run the tests" --status idle --dry-run

# Read the last 10 lines of two terminals
herdr pane excerpts w1:p1 w1:p2 --lines 10

# Show only blocked agents in the agents list, then undo
herdr agent view set my-view --status blocked
herdr agent view clear --source my-view
```

## Turn off update notices

Add this to `~/.config/herdr/config.toml`:

```toml
[update]
version_check = false
```

This stops the notices only. `herdr update` would still install the original herdr over this fork, so don't run it.

## When something goes wrong

| Problem | Try this |
| --- | --- |
| The build can't find Zig | Run `zig version`. It must print `0.16.0`. Or set `ZIG=/full/path/to/zig` |
| `herdr: command not found` | Add `~/.local/bin` to your `PATH` |
| You installed a new build but see the old one | The old server is still running. Finish your work, run `herdr server stop` (this ends all its terminals), then start `herdr` |
| Clicking and dragging do nothing | Check that `mouse_capture` isn't `false` in your config |
| The footer says `quota: n/a` | Redo [Show your Claude quota](#show-your-claude-quota) and check that `jq` is installed |
| The fork's features are gone | `herdr update` may have put the original back. Install the fork again |

Still stuck? [Open an issue](https://github.com/TranscendentalSpirit/Neuhd-Herdr/issues). This fork is experimental, so a clear bug report really helps.

## Work on the code

```bash
cargo install cargo-nextest just   # once
just dev                           # run a debug build with its own server and settings
just t sections                    # run the tests whose name matches
just gate                          # lint and all tests
```

`just gate` also needs Python 3 and Bun.

To pull in newer work from the original herdr:

```bash
git remote add upstream https://github.com/herdrdev/herdr.git   # once
git fetch --no-tags upstream
git merge upstream/master
```
