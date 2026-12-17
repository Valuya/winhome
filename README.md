# winhome

Window homes for GNOME on Wayland. Every app gets a home screen and a spot on
it (left half, bottom-right quarter, your own rectangle), a keyboard shortcut
that brings it to the front or starts it, and everything snaps back into place
when you plug or unplug a monitor. Screens can get their brightness and contrast
back too.

```
$ winhome apply
moved Slack: laptop -> left, placed
moved chrome profile 2: placed on right
IntelliJ IDEA wants "office-only", which is not connected

$ winhome focus Claude        # bound to Ctrl+Super+C
focused Claude
```

It comes with a settings app, **WinHome** (`winhome-settings`), to manage apps,
spots, shortcuts and screens without touching the config file.

## Why there is an extension

Wayland gives a client no way to see other applications' windows, let alone
move them, and GNOME does not implement `wlr-foreign-toplevel-management`. So
winhome ships a small GNOME Shell extension that exposes a handful of D-Bus
calls (list windows and monitors, move, place and focus a window) and a change
signal. The extension holds no policy; every decision lives in the Rust code.
It is meant to change rarely, because a changed extension only loads at the
next login.

Screens are read straight from Mutter's `DisplayConfig`, which reports EDID
vendor/product/serial: that is what makes a monitor recognisable across unplug
cycles and between home and office.

## Install

Needs Rust, plus `libgtk-4-dev` and `libadwaita-1-dev` for the settings app
(`cargo build --no-default-features` builds the CLI alone).

```bash
cargo build --release
install -Dm755 target/release/winhome target/release/winhome-settings -t ~/.local/bin
install -Dm644 data/be.valuya.WinHome.Settings.desktop -t ~/.local/share/applications
winhome install-extension
```

Then **log out and back in**. GNOME loads extensions it finds on disk only at
login (extensions.gnome.org can load one live because gnome-shell downloads and
imports it itself), and code it has already loaded stays cached until the next
session.

```bash
winhome status    # extension loaded? daemon running?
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

`~/.config/winhome/config.json` is yours to edit, or let WinHome edit it.
Nothing else writes to it except `winhome save`, `winhome capture` and daemon
autosave, all of which keep the shape below.

```json
{
  "screens": {
    "left":   ["SAM:LU28R55:HNMR302329", "DEL:U2720Q:CN0V7HR8"],
    "laptop": ["@builtin"],
    "right":  ["SAM:C34H89x:H4ZR101337", "Dell 27\""]
  },
  "windows": [
    { "window": "Slack", "screen": "left", "place": "right-half" },
    { "window": "Claude", "screen": "right", "place": "left-two-thirds",
      "launch": "claude-desktop", "shortcut": "<Ctrl><Super>c" },
    { "window": "chrome profile 2", "screen": "right", "place": "bottom-right",
      "launch": "google-chrome --profile-directory='Profile 2'",
      "shortcut": "<Ctrl><Super>2",
      "match": { "class": "Google-chrome", "title": "Work" } },
    { "window": "Settings", "launch": "gnome-control-center",
      "shortcut": "<Ctrl><Super>s" }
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
screen wins. That is how home and office share one set of names: list the home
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

| field | | |
| --- | --- | --- |
| `screen` | optional | home screen name; absent means "whatever screen it is on" |
| `place` | optional | spot on that screen, see below |
| `launch` | optional | command `winhome focus` runs when no window is open |
| `shortcut` | optional | GNOME accelerator bound to `winhome focus <window>` |
| `match` | optional | finer matching, see below |
| `disabled` | optional | `true` parks the rule |

`place` is one of `maximized`, `left-half`, `right-half`, `top-half`,
`bottom-half`, `top-left`, `top-right`, `bottom-left`, `bottom-right`,
`left-third`, `middle-third`, `right-third`, `left-two-thirds`,
`right-two-thirds`, `center`, or a rectangle in fractions of the screen's
usable area (top bar and dock excluded):
`{ "x": 0.25, "y": 0, "width": 0.5, "height": 1 }`. An app that cannot get
that small is lined up against the same edges instead.

When one app needs splitting across screens (the Chrome profiles case) add a
`match` block. It wins over a name-only rule regardless of order.

| field | compared against | notes |
| --- | --- | --- |
| `class` | WM class | exact, or glob if it has `*` / `?` |
| `instance` | WM class instance | |
| `app_id` | desktop file id, `.desktop` stripped | |
| `app_name` | application name | |
| `title` | window title | substring by default, glob if it has `*` / `?` |

All fields given must match. Windows that `winhome focus` started for a rule
belong to that rule for the rest of the session, even when nothing in their
class or title tells them apart.

### options

| option | default | |
| --- | --- | --- |
| `autosave` | `true` | daemon records windows you drag to another screen |
| `place_new_windows` | `true` | newly opened windows go to their home and spot |
| `default_screen` | unset | where unlisted windows go; unset means "leave alone" |
| `ignore` | `[]` | name patterns autosave must never add or touch |
| `settle_ms` | `1500` | grace period after a hotplug before restoring |

### screen_settings

Brightness and contrast, in percent, that a screen name gets when its screen
is plugged in (and when the daemon starts, i.e. at login). A field left out is
left alone.

```json
"screen_settings": {
  "left": { "brightness": 80, "contrast": 55 },
  "laptop": { "brightness": 60 }
}
```

The laptop panel goes through GNOME (no contrast there). External screens are
set over the cable with DDC/CI, which needs `ddcutil` and access to `/dev/i2c-*`
(Ubuntu grants it to the logged-in user). Only screens that just appeared are
set, so a change you make by hand holds until the screen is unplugged. In the
settings app, each screen name has a brightness and a contrast slider; moving
one sets the connected screen right away.

## Shortcuts

`winhome shortcuts` (and the settings app, on every change) writes one GNOME
custom shortcut per rule with a `shortcut`, under Settings → Keyboard →
Custom Shortcuts. They run `winhome focus <rule>`:

- a window of that rule is open: it comes to the front; pressed again while
  one has focus, it cycles to the next;
- none is open: `launch` runs (or `gtk-launch <app_id>` if the rule matches on
  an app id), and the new window is placed and focused.

winhome only owns shortcuts whose path starts with `winhome-`; your other
custom shortcuts are left alone. No winhome process needs to run for them.

## When positions are applied

- after a screen is plugged or unplugged (every window with a rule);
- when a window opens (that window only);
- on `winhome apply` or *Apply now*.

Windows you rearrange by hand afterwards stay where you put them until one of
those happens.

## The cache

`~/.cache/winhome/cache.json` is written by the program: the EDID details behind
each stable id, which screen name each layout resolved to last time, and which
windows `winhome focus` started for which rule. Delete it whenever; nothing
depends on it.

## Commands

| | |
| --- | --- |
| `winhome init` | starter config from the current screens and windows |
| `winhome screens` | connected screens and the names they resolve to |
| `winhome windows` | open windows, the rule matching them, where they sit |
| `winhome apply [--dry-run]` | move windows to their screen and spot |
| `winhome save [--dry-run]` | record the current screens as home |
| `winhome capture <rule>` | record a rule's window screen and spot as home |
| `winhome focus <rule>` | bring a rule's window to the front, or start it |
| `winhome shortcuts` | install the config's shortcuts into GNOME |
| `winhome screen-settings show` | brightness and contrast now, and on plug-in |
| `winhome screen-settings save [screen…]` | keep the current values for next time |
| `winhome screen-settings set <screen> --brightness N [--contrast N]` | choose them, and set them now |
| `winhome screen-settings apply [screen…]` | set connected screens to their saved values |
| `winhome screen-settings forget <screen>` | stop restoring a screen |
| `winhome status` | is the extension loaded, is the daemon running |
| `winhome daemon` | watch hotplugs, new windows and window moves |
| `winhome install-extension` | write and enable the shell bridge |

`--config` and `--cache` override the paths on any command.

## Autosave and hotplug

Unplugging a screen makes the compositor shove windows elsewhere; learning from
that would destroy the config. So the extension tags every change it reports as
`layout`, `user` or `new`, and the daemon only learns from `user`, and stays
deaf for 10 s after any monitor change and 2.5 s after moving windows itself.
Autosave learns screens only; spots change through `capture` or the app.

## Limitations

- GNOME only. A wlroots port would replace the extension with
  `wlr-foreign-toplevel-management`; nothing above it would change.
- Rules match applications, not individual windows. Two windows of one app go
  to the same place unless you split them with a `title` matcher, or start
  them through `winhome focus`.
