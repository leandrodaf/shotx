---
name: shotx
description: See and capture the Linux (X11) screen with the shotx CLI. Use it to look at what is on the user's screen, capture a window, a monitor or an area, list the open windows and monitors, read the image the user copied, or put an image on the clipboard.
---

# shotx: the screen, from the command line

`shotx` is installed on the user's machine (X11 sessions). Every command prints the path
of the image it wrote (or a JSON line with `--json`), so read that file to see it.

## Look at the screen

```sh
shotx see                      # whole screen, JPEG, longest side 1568 px, in $XDG_RUNTIME_DIR/shotx
shotx see --window firefox     # only a window (id or part of its title/class)
shotx see --json               # {"path", "width", "height", "x", "y", "scale", ...}
```

To turn a point on the image back into screen pixels:
`screen_x = x + image_x / scale`, `screen_y = y + image_y / scale`.

## Know what is on the screen

```sh
shotx windows --json           # front to back: id, title, class, pid, x, y, w, h, active, minimized
shotx monitors --json          # index, name, primary, x, y, w, h
shotx cursor                   # "X Y" of the pointer
```

## Capture exactly what you need

```sh
shotx full    [options]                  # whole screen
shotx window  [--id 0x..|--name TEXT]    # the active window by default
shotx monitor [INDEX|NAME]               # the monitor with the pointer by default
shotx region  X Y WIDTH HEIGHT
```

Options for all of them: `-o PATH` (or `-o -` for stdout), `--tmp` (temporary folder
instead of ~/Pictures/Screenshots), `--max PX` (shrink), `--format png|jpg`,
`--quality N`, `--delay SECONDS`, `--copy` (also to the clipboard), `--copy-only`,
`--json`.

Prefer `--tmp` and `--max 1568` for images you only need to look at: they do not fill
the user's pictures folder, and large images cost more to read.

## Clipboard

```sh
shotx paste --tmp              # the image the user copied, saved to a file; prints the path
shotx copy FILE                # put an image on the clipboard for the user to paste
```

`paste` fails with "holds no image" when the clipboard has text or nothing.

## Ask the user to pick an area

```sh
shotx select -o /tmp/area.png  # the user drags an area and presses Enter
```

It prints the path when confirmed and exits with status 2 when the user cancels (Esc).
Use it when the user wants to show you something specific.

## Notes

- X11 only. On Wayland, shotx says so and exits.
- Capturing a window takes the pixels where it is on the screen: if another window covers
  it, the capture shows that one. `shotx windows` tells which window is active.
- Never capture the screen without a reason the user gave: it may show private things.
