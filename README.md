# winhome

Sends windows back to the screen they belong on, after you plug or unplug a
monitor. GNOME on Wayland.

```
$ winhome apply
moved Slack: laptop -> left
moved chrome profile 2: left -> right
IntelliJ IDEA wants "office-only", which is not connected
```

## Why there is an extension

Wayland gives a client no way to see other applications' windows, let alone
move them, and GNOME does not implement `wlr-foreign-toplevel-management`. So
`winhome` ships a ~250-line GNOME Shell extension that exposes three D-Bus
calls (list windows, list monitors, move window) and a change signal. The
extension holds no policy; all the decisions live in the Rust binary.

Screens are read straight from Mutter's `DisplayConfig`, which reports EDID
vendor/product/serial — that is what makes a monitor recognisable across
unplug cycles and between home and office.

## Install

```bash
cargo build --release
install -Dm755 target/release/winhome ~/.local/bin/winhome
winhome install-extension
```

Then **log out and back in**. Wayland cannot restart gnome-shell in place, so a
freshly installed extension is only picked up at the next session start.

```bash
winhome init      # writes ~/.config/winhome/config.json from what you have now
winhome screens   # check the screens got sensible names
winhome apply
```

To have it run for you:

```bash
install -Dm644 systemd/winhome.service ~/.config/systemd/user/winhome.service
systemctl --user enable --now winhome
```

## The config

`~/.config/winhome/config.json` is yours to edit. Nothing else writes to it
except `winhome save` and daemon autosave, both of which keep the shape below.

```json
{
  "screens": {
    "left":   ["SAM:LU28R55:HNMR302329", "DEL:U2720Q:CN0V7HR8"],
    "middle": ["@builtin"],
    "right":  ["SAM:C34H89x:H4ZR101337", "Dell 27\""]
  },
  "windows": [
    { "window": "Slack",  "screen": "left" },
    { "window": "chrome profile 1", "screen": "right",
      "match": { "class": "Google-chrome", "title": "Profile 1" } },
    { "window": "IntelliJ IDEA", "screen": "middle" }
  ],
  "options": {
    "autosave": true,
    "place_new_windows": true,
    "settle_ms": 1500
  }
}
```

### screens

A name maps to a list of aliases; the first alias that matches a *connected*
screen wins. That is how home and office share one set of names — list the home
monitor and the office monitor under the same `"left"`.

An alias can be:

| alias | matches |
| --- | --- |
| `SAM:C34H89x:H4ZR101337` | the stable id printed by `winhome screens` (EDID-based) |
| `Dell 27"` | the model / display name, with `*` and `?` wildcards |
| `DP-1` | the connector |
| `@builtin` | the laptop panel |
| `@primary` | whatever GNOME calls primary |
| `@1`, `@2`, … | position, counted left to right |

Each screen is claimed once, so two identical monitors listed under the same
model name still end up on two different names.

### windows

`window` is a label *and*, on its own, the matcher: it is compared against the
application name, the WM class, the WM class instance and the desktop-file id.
`"Slack"` is enough for Slack.

When one app needs splitting across screens — the Chrome profiles case — add a
`match` block. It wins over a name-only rule regardless of order.

| field | compared against | notes |
| --- | --- | --- |
| `class` | WM class | exact, or glob if it has `*` / `?` |
| `instance` | WM class instance | |
| `app_id` | desktop file id, `.desktop` stripped | |
| `app_name` | application name | |
| `title` | window title | substring by default, glob if it has `*` / `?` |

All fields given must match. Add `"disabled": true` to park a rule.

### options

| option | default | |
| --- | --- | --- |
| `autosave` | `true` | daemon records windows you drag to another screen |
| `place_new_windows` | `true` | newly opened windows go to their home screen |
| `default_screen` | unset | where unlisted windows go; unset means "leave alone" |
| `ignore` | `[]` | name patterns autosave must never add or touch |
| `settle_ms` | `1500` | grace period after a hotplug before restoring |

## The cache

`~/.cache/winhome/cache.json` is written by the program: the EDID details behind
each stable id, and which screen name each layout resolved to last time — used
as a fallback when the config cannot place a screen. Delete it whenever; nothing
depends on it.

## Commands

| | |
| --- | --- |
| `winhome init` | starter config from the current screens and windows |
| `winhome screens` | connected screens and the names they resolve to |
| `winhome windows` | open windows, the rule matching them, where they sit |
| `winhome apply [--dry-run]` | move windows to their configured screen |
| `winhome save [--dry-run]` | record the current placement as home |
| `winhome daemon` | watch hotplugs and window moves |
| `winhome install-extension` | write and enable the shell bridge |

`--config` and `--cache` override the paths on any command.

## Autosave and hotplug

Unplugging a screen makes the compositor shove windows elsewhere; learning from
that would destroy the config. So the extension tags every change it reports as
`layout`, `user` or `new`, and the daemon only learns from `user` — and stays
deaf for 10 s after any monitor change and 2.5 s after moving windows itself.

## Limitations

- GNOME only. A wlroots port would replace the extension with
  `wlr-foreign-toplevel-management`; nothing above it would change.
- Screens, not geometry: a window is sent to a monitor, its size and position
  within it are left to Mutter.
- Window rules match applications, not individual windows. Two windows of one
  app go to the same screen unless you split them with a `title` matcher.
