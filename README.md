# shotx

**Screenshots on Linux (X11) that work over anything, full-screen games included, and a
command line an AI agent can drive.**

Press a key, drag over an area, press Enter: it is on the clipboard. The game you are
playing stays on screen. Most screenshot tools open their selector as a normal window,
the window manager gives it the focus and a full-screen game minimizes. shotx freezes
the screen into a window the window manager never handles, and holds the keyboard and
mouse only while you select. The active window is never changed, and if it moved behind
anyway, shotx brings it back.

The same program is a CLI to capture the whole screen, a monitor, a window or a
rectangle, list windows and monitors, and read or set the clipboard. Every command
prints the file it wrote, or JSON. AI agents use it to see the screen.

One static binary in Rust, no runtime dependencies. It talks to the X server directly
and needs no Flameshot, ImageMagick or xclip.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/leandrodaf/shotx/main/install.sh | sh
```

This downloads the latest release (x86_64 or aarch64), checks its SHA-256 and puts
`shotx` in `~/.local/bin`. From a clone, `./install.sh` builds it with cargo instead.

Then bind `shotx` to a key. In GNOME: Settings → Keyboard → Custom Shortcuts, command
`/home/you/.local/bin/shotx`.

Needs an X11 session (on Ubuntu, "Ubuntu on Xorg" at login). `zenity` is used only for
"Save as".

## The selector

| | |
|---|---|
| Drag | select an area (Ctrl+A: the whole screen) |
| Enter, Ctrl+C, double click, ✓ | copy to the clipboard |
| Ctrl+S, *Save* | save in `~/Pictures/Screenshots` and copy |
| Ctrl+Shift+S, *Save as...* | choose the file, and copy |
| Esc, right click, ✕ | cancel |

`shotx select -o FILE` also writes FILE on any confirmation and prints its path. It exits
with status 2 when cancelled. A second press while the selector is open does nothing.

The toolbar speaks Portuguese when the session language is Portuguese, and English
otherwise.

## Command line

```sh
shotx full                          # whole screen -> ~/Pictures/Screenshots/shotx_<time>.png
shotx monitor                       # the monitor with the pointer (or: shotx monitor 1 / DP-1)
shotx window                        # the active window (or --id 0x3a00007 / --name firefox)
shotx region 100 100 800 600        # x y width height
shotx see                           # small JPEG of the screen in a temporary file (for AI)

shotx windows [--json] [--all]      # windows, front to back, with position and size
shotx monitors [--json]
shotx cursor [--json]

shotx copy picture.png              # put an image on the clipboard
shotx paste [-o file.png]           # save the image on the clipboard
```

Options for the capture commands:

| | |
|---|---|
| `-o PATH` | where to write; `-o -` writes the image to stdout |
| `--tmp` | write to `$XDG_RUNTIME_DIR/shotx` (private, emptied at logout) |
| `--copy` / `--copy-only` | also / only put it on the clipboard |
| `--max PX` | shrink so the longest side is at most PX |
| `--format png\|jpg`, `--quality N` | format (default from the file name, else PNG) |
| `--delay SECONDS` | wait before capturing |
| `--json` | print `{"path", "width", "height", "x", "y", "source_width", "source_height", "scale", "copied"}` |

`$SHOTX_DIR` changes the default folder.

### For AI agents

```sh
shotx see --json
# {"path":"/run/user/1000/shotx/shotx_2026-12-18_17-54-43.jpg","width":1568,"height":656,"x":0,"y":0,"source_width":3440,"source_height":1440,"scale":0.4558,"copied":false}
```

Read the file to see the screen. A point on the image maps back to the screen with
`screen_x = x + image_x / scale`. [skills/shotx/SKILL.md](skills/shotx/SKILL.md) covers
every command for an agent. For Claude Code, copy that folder to `~/.claude/skills/`.

## How it works

- **Capture:** one `GetImage` on the root window, in the X server's own pixel format.
- **Selector:** the frozen screen goes into an override-redirect window with dimmed and
  bright copies in server-side pixmaps. Drawing is a few `CopyArea` calls, so it keeps up
  with the mouse on large screens.
- **Clipboard:** on X11, the program that copies keeps the data. After a copy, shotx forks
  a small background process that owns `CLIPBOARD` and serves `image/png`, in pieces
  (INCR) for large images. It exits as soon as something else is copied.

## License

MIT
