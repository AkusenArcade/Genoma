# Changelog

Every change an interface could notice, newest first. Versions follow
[semantic versioning](https://semver.org): an interface written for 1.x runs
on every later 1.x (`docs/compatibility.md`). What breaks one is marked
**Breaking** with what to change. Internal work (performance, refactors) is listed only when it
changes what a shell sees.

## 1.0.0 — 2026-12-30

The interface is frozen: what 1.0 promises is in `docs/compatibility.md`.

### Removed

**Breaking**: the names 0.1.65 replaced, which it and 0.1.66 still answered
to. Run on either, an interface says in the log where it uses one.

| Gone | Write |
|---|---|
| `g.parse_json`, `g.to_json`, `g.json_set` | `g.json.decode`, `g.json.encode`, `g.json.set` |
| `g.json(path)` | `g.json.read(path)` |
| `g.focus_move`, `g.focus_press`, `g.focus_clear`, `g.has_focus` | `g.focus.move`, `g.focus.press`, `g.focus.clear`, `g.focus.held` |
| `g.windows_look`, `g.windows_soften` | `compositor:windows_look`, `compositor:windows_soften` (`@genoma/compositor`) |
| `g.desktop_entries()` | `apps.list` (`@genoma/apps`) |
| `displays.heads` | `displays.list` |
| `network.failure`, `bluetooth.failure` | `network.error`, `bluetooth.error` |
| a workspace's `idx` | `index` |
| `@genoma/niri` | `@genoma/compositor` |
| `fill_across = true` | `fill_angle = 90` |

## 0.1.66 — 2026-12-30

- **LocalSend, a device that wants a PIN.** A transfer going out to one waits in the new stage `"pin"`; `localsend:pin(id, pin, remember)` gives it, and a wrong one is asked for again. One kept is tried first the next time, `localsend.remembered` lists the devices it is kept for and `localsend:forget_pin(id)` forgets it. They are written in the state folder, readable by their owner alone. It failed before, saying the device asked for a PIN.
- `localsend:start` with another `port` moves the server there; the devices are still looked for on 53317. A transfer's id is never given twice after such a move.

## 0.1.65 — 2026-12-30

Names that change before the 1.0 freezes them. The old ones still answer,
and the log says once where one was used; they go with 1.0.

### Added

- `g.json.decode`, `g.json.encode`, `g.json.set` and `g.json.read`, for
  `g.parse_json`, `g.to_json`, `g.json_set` and `g.json(path)`.
- `g.focus.move`, `g.focus.press`, `g.focus.clear` and `g.focus.held`, for
  `g.focus_move`, `g.focus_press`, `g.focus_clear` and `g.has_focus`.
- `compositor:windows_look` and `compositor:windows_soften`
  (`@genoma/compositor`), for `g.windows_look` and `g.windows_soften`.
- `displays.list` for `displays.heads`; `network.error` and `bluetooth.error`
  for `failure`; a workspace's `index` for `idx`.
- An application of `apps.list` says its `path`, the folder it starts in: all
  `g.desktop_entries` said, which goes.
- Exact types for `g.dbus`'s options and for what `@genoma/media`, `audio`,
  `bluetooth`, `tray`, `polkit` and `notifications` give, whose fields
  `genoma check` could not see.
- `docs/compatibility.md`: what 1.0 promises and how a name changes after it.

### Deprecated

- `@genoma/niri`: `@genoma/compositor` answers the same everywhere.
- `fill_across`: it is `fill_angle = 90`.

## 0.1.64 — 2026-12-30

### Fixed

- Text read from right to left (Hebrew, Arabic). A label with a `max_width`
  is drawn in its own box, not to the right of it, and one with room to spare
  starts at its right side. In a `g.field` the text starts at the right, the
  caret, a press and the selection are where the letters are, in a line
  written both ways too, and Left and Right go where they point (by the
  direction of the whole line, as elsewhere). A letter with its marks is one.
- `@genoma/localsend`: LocalSend 1.19 can add this machine to its favourites.
  Its fingerprint is told in upper case, as LocalSend writes its own.

## 0.1.63 — 2026-12-30

### Added

- Accessibility, tried with Orca. New roles: `alert`, `checkbox`, `switch`,
  `radio`, `link`, `heading`, `image`, `progress`, `field`, `combo`,
  `tab_list`, `tab`, `list`, `list_item`, `tree`, `tree_item`, `menu`,
  `menu_item`, `dialog`, `tooltip`. New properties on every node, told to
  assistive technology alone: `description`, `value` with `value_min` and
  `value_max`, `checked`, `selected`, `expanded`, `disabled`, and `active`
  for the row the arrows are on where an interface walks its rows by itself.
  They take a function, as `name` now does.
- A screen reader follows the keyboard's focus, a field's text, caret and
  selection (a password's length only), a `status` or an `alert` that
  changes. What it asks for is done: a press, the focus, a slider's value, a
  field's text, caret and selection.
- Something pressed, a heading, a label, a status, a timer or a tooltip
  without a `name` is called what is written in it.
- `on_focus` on a `g.field`: the keyboard's walk (Tab in a `navigate` node)
  reaches the field and leaves it, and a press on another such field tells
  the first that the keys went.
- The kit: every component has its role, name and state. Menu items take
  `checked`; `chart` takes `name`; `list`, `tree` and `calendar` say which
  row is the chosen one; the colour picker's strips are sliders.

### Changed

- The keyboard's focus walks every role that is pressed, not `button` and
  `slider` alone, and passes over what is `disabled`. The kit's disabled
  buttons, toggles and sliders are.
- `kit.field` gives its keys back when Tab leaves it or another is pressed,
  and `kit.dialog`'s buttons are walked with Tab and the arrows.

## 0.1.62 — 2026-12-30

### Added

- Crash reports: a run that ends by a panic, a fatal signal or a protocol
  error leaves one in `$XDG_STATE_HOME/genoma/crashes`: the backtrace, the
  last log lines, the machine, the nodes on screen without their texts.
  `genoma crash` prints the last one. Nothing is sent anywhere.
- `g.field` on several lines, `multiline = true`: Return makes a line more
  and Ctrl+Return reaches `on_submit`, Up, Down, Page Up and Page Down keep
  their column, a selection crosses lines, and it scrolls by itself, a drag
  held past its edge included. `wrap` folds the lines at its width, `tab`
  says what Tab types, `max_height` how far it grows with its lines. Only
  the lines in view are shaped, so long files are fine. See
  `examples/editor`.
- `selection` on a field: what is selected, as `string.find` gives it,
  brought into sight. `on_caret(from, to, line, column)` says where the caret
  went.
- `max_height` on any node.
- `@genoma/gamepad`: the game controllers. Which are connected and whose
  letters they have, their buttons by place, their sticks and triggers. Once
  required, a controller walks a `navigate` node as the keyboard does: the
  cross and the left stick are the arrows, going on while held, the south
  button Return, the east one Escape. Heard only while the interface has the
  keyboard, unless `gamepad:listen("always")`. Boards made for a PlayStation
  4 or a Pokkén pad, which the kernel has no driver for, are read right too.
  See `examples/gamepad`.
- `@genoma/typing`: into other programs, for a keyboard on the screen or a
  dictation. `typing.wanted` says when a field somewhere wants text, of what
  kind and what is around its caret (an input method); `text`, `compose`,
  `erase` and `key` write there, or type key by key where no field says so,
  X11 programs included, whatever the layout. niri, Hyprland and Stroma;
  Umbriel has neither protocol. See `examples/keyboard`.
- `navigate_by = "place"` on a `navigate` node: the arrows go to the nearest
  one on that side, for a grid.
- `on_scroll` is also told how far there is to scroll:
  `on_scroll(x, y, room_x, room_y)`.

### Changed

- A video drawn plainly with nothing over it (opaque, square corners, no
  fade) goes to the compositor as it was decoded, in a subsurface of the
  window, and the interface draws nothing while it plays; with a control
  over it, it is drawn with the rest as before, changing over in one frame.
  A copied video, and one in a layer surface on Stroma, are drawn as ever.
  `GENOMA_VIDEO=drawn` turns it off.
- A video's edges are on whole logical units.
- In a field, an accented letter in two parts or an emoji of several is one
  character to the arrows and to erasing. The text it is first given is no
  step to undo: Ctrl+Z no longer empties it.

### Fixed

- Started with no compositor to talk to, it says so and ends, with no crash.
- The drawing thread gone, the program ends and says so: it used to stay,
  frozen.
- A session that ends is no longer a panic in the log.
- A paused video moved to another point shows that point's frame: it was
  drawn before the GPU had written it, and stayed the frame before.

## 0.1.61 — 2026-12-30

### Fixed

- A transition on a node that is not `present` no longer asks for
  frames while what holds it is seen. Back in the layout, a spring is where
  it would have been instead of setting off late.
- A transition that ends while nothing shows it is dropped, where it was
  going: a shell's closed panels kept over a thousand, looked at every frame.
- On Stroma, a shell's pictures, shapes and fields that nothing shows any
  more are let go of in the compositor after 20 seconds: kept for as long
  as the shell ran, each wallpaper shown left some 19 MB there.

## 0.1.60 — 2026-12-28

### Added

- `g.timer { beat = true }`: ticks on the beat that motion held to a rate
  (`fps`) keeps, so a simulation stepped by the script moves evenly and is
  drawn in the same frames as the rest.
- For compositors: `Profile::stages()` in genoma-render gives a matrix ICC
  profile's curves and matrix, for a display engine to apply.

## 0.1.59 — 2026-12-27

### Fixed
- A client's picture with its shadow cut off stays on whole pixels at a fractional scale: Chrome's window was soft, and jumped by half a pixel when a frame drew it whole.

## 0.1.58 — 2026-12-27

### Added

- Cameras' raw files (ARW, CR2, CR3, NEF, RAF, ORF, RW2, PEF, DNG and
  others) in `g.picture`, `g.image` and thumbnails, with how they were
  taken: the camera's own rendering where it is large enough, else the
  sensor's data developed at full size in the same tones.

### Fixed

- `@genoma/audio` wrote into freed memory each time an audio stream, link or
  card went away, and the program could end by it a moment later, often at
  the sound of a notification.

## 0.1.57 — 2026-12-27

### Added

- `@genoma/processes`: every process with what it uses of the processor,
  the memory, the graphics card and the disk, its parent and its cgroup, read
  only while something watches; and `processes:signal`, which cannot reach
  another process that was given the same pid.

## 0.1.56 — 2026-12-27

### Fixed

- `on_key` names a multimedia key as xkb does, `XF86Calculator`: it gave the
  C header's `XF86XK_Calculator`, which no compositor's configuration takes.

## 0.1.55 — 2026-12-26

### Added

- `compositor.pointer_halo` and `compositor:toggle_pointer_halo()`: the
  pointer lit for who watches the screen, a disc under it and a wave at each
  press (Stroma 0.1.0-beta.26).

### Fixed

- `@genoma/drives`: a disk udisks lists without its drive is there again. It
  happens at start-up, to NVMe disks above all, and Rizoma then missed an
  internal disk mounted at /mnt. Its drive is found by its serial; an
  internal disk with no drive at all is listed as its own.

## 0.1.54 — 2026-12-24

### Fixed

- Where the pointer is on a node (`on_press`, `on_move`, `on_click` and the
  others) is told from the node's own corner also when it is scrolled partly
  out of its scroller: it was told from the edge of the part in sight.
- A reload that fails leaves nothing of the tree it was building; and a
  surface whose tree fails when its area changes keeps its last one working,
  where it stayed drawn but no longer answered.
- An internal error caught by an interface's `pcall` no longer stops every
  binding after it.
- Lists of many hundreds of rows in sight take less time to put in order.
- Memory: a large block freed goes back to the system. On Stroma Bioma takes
  about 50 MB less (148 to 99 MB, measured with one 3440×1440 wallpaper).

## 0.1.53 — 2026-12-24

### Added

- `on_key_up(name)`: a key let go, told to the node its press went to, also
  when the keyboard leaves with the key held. For what lasts while a key is
  down.

### Fixed

- The pointer's shape follows what is under it when that changes and the
  pointer does not move.

## 0.1.52 — 2026-12-24

### Added

- `g.pdf { src, password, keep }`: a PDF's pages drawn off the loop at any
  size (`pdf:page(n, width)`, a source for `g.image`), whole or in part, its
  text to choose, copy and find, its links and its outline. Passwords too.
  All in safe Rust: a document from anywhere is read in the interface's own
  process.
- `on_scale` on a `g.window`: the pixels a logical unit takes on its screen.

### Changed

- A scroller given a new place while it still glides stays there: it went on
  to where the wheel had sent it.

## 0.1.51 — 2026-12-23

### Fixed

- A window or an offscreen surface turned by a quarter and turned back no
  longer ends the drawing.

## 0.1.50 — 2026-12-23

### Added

- `g.render { path, width, height, node, on_done }`: nodes drawn once into
  a PNG, a logical unit a pixel, with no surface: an editor's work saved as
  it is seen, at its picture's full size.

- A `g.player`'s `tags`: the title, artist, album, album artist, genre,
  track, disc and year its file says, and its cover as a file's path. A
  player of music shows what it plays.
- A `g.player`'s `queue(src)` and `on_next`: the next file goes on in the
  same sinks, with no silence between: an album as it was made.
- `g.tags { files, on_file, on_done }`: the same words of many files, and
  their length, read on threads without playing them: a folder's songs, to
  be put in their album's order.

### Fixed

- The reference said `on_drag(dx, dy)`: what it gives is where the pointer
  is, from the node's corner, as `on_move` does. Nothing changes in what is
  called.

## 0.1.49 — 2026-12-23

### Changed

- `g.directory` sorted by name puts the hidden entries together, before
  the others (after them when descending), folders and files each among
  their own: `.config` was among the Cs. By size, date or type nothing
  changes.

## 0.1.48 — 2026-12-22

### Added

- `g.window` takes `extend`, a function giving `{ w, h }` more than its
  own size: a floating window that grows for something it opens, frame by
  frame with it, and gives it back. nil leaves the size as it is.

## 0.1.47 — 2026-12-22

### Added

- `t:cursor()` also gives `text`, the character the cursor is on ("" on a
  blank), and `wide`, whether it takes two columns. A line's text cannot
  be counted by column: wide characters and combining ones shift it.

## 0.1.46 — 2026-12-22

### Fixed

- A `g.popup` opened with its content growing goes on growing: its first
  frame, where nothing had been laid out yet, was its only one, and it
  stayed invisible at height 0 until something else drew it.

## 0.1.45 — 2026-12-22

### Added

- `g.palette { src, size, colours, on_done(colours, width, height) }`: the
  colours of a picture, found off the frame by k-means in Oklab (seeded the
  same way each time, so a picture always gives the same colours), the most
  used first, each `{ l, a, b, share, colour }`. Read once per picture: a
  wallpaper's colours to cycle (Bioma's colour cycling) or to theme with.
- `g.popup` takes `offset = { x, y }` (or a function giving it): moved from
  where its side and alignment put it, along with the compositor's
  `xdg_positioner.set_offset`.
- `move_window` on a node of a `g.popup`: dragging it moves the popup
  anywhere on the screen, until it closes. A floating preview the hand can
  put aside (Rizoma's glance). It follows the pointer's relative motion
  (`zwp_relative_pointer_v1`), which does not depend on where the popup
  is; a finger, without it, by where it is over the popup. One reposition
  at a time, the next once the last is configured.

## 0.1.44 — 2026-12-21

### Fixed

- `@genoma/localsend` shows its certificate when it sends: a phone's
  LocalSend asks for one and ended the handshake without it
  ("CertificateRequired"), so nothing was sent.

## 0.1.43 — 2026-12-21

### Added

- `cursor = "none"`: the pointer hidden over a node, until it leaves it or
  the node asks for a shape again (a video playing with its controls gone).

- `compositor.frames` and `compositor:watch_frames(id)`: a window's
  pictures followed (a game's), told to the shell once a second: each new
  picture on screen as the time since the one before, the time from an
  input it took to the first picture after it on screen, its monitor's
  refresh, and each new picture as it came, shown or not (`made`: the rate
  the game makes them at, as MangoHud reads it), in microseconds. Stroma's
  (from 0.1.0-beta.19).
- `g.player` and the `g.video` node: video, with its sound, played by
  GStreamer. A player (`src` a path or a URI; `playing`, `loop`, `muted`,
  `volume`, `on_ended`, `on_error`) has `state`, `position`, `duration`,
  `width` and `height`, and `play`, `pause`, `toggle`, `seek` (to the
  keyframe, or `exact`), `open` and `close`; paused, its first frame shows.
  A phone's video is turned upright as its file says. A `g.video` shows a
  player's frames, `fit` contain unless said; one player can be shown by
  several. Where the GPU that draws has VA (gst-plugin-va), the video is
  decoded there and its frames drawn where they lie, without a copy (a
  4K phone video: about 2% of a core, against 180% copied); elsewhere, or
  if that fails before the first frame, they are copied. While no
  `g.video` shows a player it rests where it was, unless `background`
  keeps it playing for its sound. `rate` plays it faster or slower (0.25
  to 4, voices keeping their pitch); `audio_tracks` and `audio_track`
  choose its sound; subtitles, the file's own or a file beside it named as
  it is (or `subtitles`), come as text in `subtitle`, for the interface to
  draw in its own type, with `subtitle_tracks` and `subtitle_track` (0
  off). GStreamer and its base and good
  plugins are now dependencies; gst-libav, gst-plugin-va and
  gst-plugins-bad optional.
- `g.picture { src }`: a still picture on the GPU for a viewer, decoded
  once at full size on a thread, with copies halved down to 512 so the one
  drawn is the one nearest the size it is seen at (no shimmer from a 50 MP
  photograph seen whole); `turn` turns the view. `g.video` shows it, and
  takes `view = { x, y, w, h, scale }`: the part seen, so zoom and pan never
  decode again (for a g.player's frames too).
  An SVG is drawn 4096 on its longest side; `animated` says a GIF, WebP
  or APNG has more than one frame (shown first frame only: g.image plays
  them).
  `taken` is how a photograph was taken (camera, lens, exposure, aperture,
  ISO, focal length, date, place), from its EXIF.
- `player:step(n)`: n frames on or back, paused there; `player:still(path,
  done)`: the frame shown written as a PNG, decoded again on a thread.
- Pictures are read by one new crate, `genoma-picture`, for `g.image` and
  for thumbnails: HEIC and AVIF (libheif), JPEG XL, TIFF and BMP besides
  PNG, JPEG, WebP and GIF; each upright as its file says (EXIF orientation,
  HEIF's own turns) and in sRGB, its embedded colour profile undone (a
  Display P3 photograph no longer looks washed out or too strong).
- Thumbnails of videos and of HEIC, AVIF, JPEG XL, TIFF and BMP pictures
  (`@genoma/thumbnails`) are Genoma's own: for a video a frame a tenth of
  the way in, upright as the file says, made by
  `genoma thumbnail` in the same sandbox as other thumbnailers
  (GStreamer's plugin list read, not made again each time), before any
  thumbnailer installed. ffmpegthumbnailer is no longer needed for them.
- An external picture's `src` may end in its own size (`…/WxH`), and is
  then placed as its box's `fit` says rather than stretched.
- `@genoma/localsend`: files to and from the devices nearby in
  LocalSend's protocol (v2), with no LocalSend program. `start` serves on
  port 53317 (HTTPS, a self-signed certificate kept in
  `$XDG_STATE_HOME/genoma/localsend`) and says this machine is here by
  multicast every half minute; `devices` are those heard from in the last
  minute and a quarter; `send` asks a device and moves files and folders;
  a transfer coming in waits in `transfers` at "asking" until `answer`,
  then is written to the downloads folder, each file renamed into place
  only whole (and matching its SHA-256 when the sender gave one). One
  transfer in at a time. Port 53317, TCP and UDP, must be open in a
  firewall.

### Fixed

- `g.untracked(fn)` gives back all of fn's results, not only the first:
  `local x, y = g.untracked(sel)` left y nil (Bioma's region selection
  froze on its first click).

- A frosted glass (`backdrop_blur`) fades with its node: faded out, it no
  longer leaves its frost on the surface.

## 0.1.42 — 2026-12-17

### Fixed

- A high-resolution wheel's parts are gathered into whole notches before
  `on_wheel` hears them (`steps` true is always whole notches now). Each
  part used to arrive as an eighth of a step flagged as a step, and what
  reads a step as a notch scrolled eight times as far: lists that snap to
  their rows, a shell's own wheel handlers, a terminal's lines.

## 0.1.41 — 2026-12-17

### Added

- `compositor.config`: the compositor's configuration as last read, how
  many times, why the last reading failed and the files whose change it
  was for (Stroma's; the shell says it).
- `compositor.combo` and `compositor:show_keys(on)`: the combinations
  pressed, told to the shell while it shows them (Stroma's: on Wayland only
  the compositor sees the keys).

### Changed

- GPU memory is taken in blocks of 8 MiB, never larger: a picture larger
  than a block has one of its own, given back with it. A compositor held
  some 100 MB more after a client that animated had gone (the last,
  grown, block of each kind is kept however empty); now some 40, and 7 MB
  less at rest, the time to draw unchanged. `GENOMA_MEMORY_PERF` still
  takes wgpu's large blocks.

- The application icon lookup (`icons`) lives in genoma-core, so a
  program without the services finds icons as the cells do (Stroma's
  tabs); genoma-services re-exports it.

## 0.1.40 — 2026-12-16

### Changed

- `fps` holds everything a node does of itself, on any node: an `orbit`, a
  `wave`, a `sway`, a filling arc, a `pulse`, particles and a shader's
  `follow`, where it held a shader's `clock` alone. Up to 60 the frames fall
  on one beat all surfaces share, so several small motions on a screen cost
  one redraw of it and not one each. Transitions keep the screen's rate.
- `genoma tree` says when a shader's numbers are what keeps it drawing.
- genoma-render: `Renderer::changed` says where a picture differs from the
  one before it (a client's buffer, by its damage), and only there is it
  drawn again. Unsaid, the whole picture is, as before.
- genoma-render: frosted glass is blurred again only for what changes under
  it: what changes over it, as a window's content over its own glass, left
  the blur to be made again at every frame.
- A clip on a rounded shape holding one picture over all of it cuts that
  picture's own corners, with no texture between
  (`DrawList::round_off`).
- genoma-render: a kept target is brought up to date only where its owner's
  frames changed since it was last written, and so is its HDR or ICC
  encoding, which went over the whole screen at every frame. It is written
  whole after `keep_target`, after a change of encoding, and while the frame
  is turned, zoomed or recoloured. A caller that writes into such a buffer
  itself keeps it anew (`keep_target`) for the next frame to be whole.

### Fixed

- genoma-render: what changes on something tilted, turned or scaled by an
  `affine` is drawn again where it lands. Its clip was measured before its
  matrix, so a partial redraw could leave the old picture there.
- genoma-render: two frosted glasses of different blurs drawn in one frame
  keep their own: one of them could be read with the other's.
- A spring on a shader held under 30 frames a second by `fps` keeps its
  pace: it ran as many times slower as frames were missing.
- A picture read by several at once (a wallpaper, by its screens and its
  blurred copy) is always let go once read: now and then it stayed in memory
  whole, as decoded.
- `paints` on a simulation is ignored: with no window open it was not drawn,
  and so not stepped.

## 0.1.39 — 2026-12-16

### Changed

- genoma-render: a change under frosted glass draws again what the blur
  reaches around it, not the glass's whole area and every glass that met it.
  A compositor with see-through windows over something that moves is the one
  that gains most.

### Fixed

- genoma-render: glasses that overlap keep a frost each. They shared one, and
  a glass read past its own area what another had left there.

## 0.1.38 — 2026-12-16

### Added

- genoma-render: `Renderer::copy_kept`, a kept target given a frame already
  drawn for another owner (a screen's, as it was before its HDR or ICC
  encoding) instead of drawing it again, for a compositor's screen casts.
- `paints` on a shader: where it paints by its time, a period and windows in
  it. One large but mostly empty at any moment (a light running along a line)
  is then drawn, and drawn again, only where it is lit.

### Changed

- genoma-render: a kept target's frames (`draw_kept`, `draw_kept_fenced`) are
  drawn again only where they changed since its owner's last, as a surface's
  are; they were drawn whole, with all their frosted glass, every time.

### Fixed

- A shader held to a rate (`fps`) keeps to it while its `clock_rate` or its
  `opacity` is on its way: either was a frame at every refresh.
- A picture the renderer does not hold no longer moves those after it a layer
  early: what came after it could be drawn under its own ground.

## 0.1.37 — 2026-12-15

### Added

- genoma-render: `Profile`, an ICC display profile read from its bytes, and
  `Encoding::Profile`, a screen's frames written through it (matrix and
  table profiles, the `vcgt` calibration included), for a compositor.

### Changed

- **Breaking** (genoma-render): `Encoding` is no longer `Copy`.

### Fixed

- A client's SDR picture in wider primaries (Display P3, through
  `color-management-v1`) keeps its white on an SDR screen: it was
  compressed as HDR is, and came out dimmer.

## 0.1.36 — 2026-12-15

### Added

- `@genoma/shares`: folders on other machines (Windows shares, SFTP)
  mounted for the user through gvfs, with no root: `parse` what a person
  types, `connect` with a user and a password the keyring can keep, `at` an
  address how it stands (its folder, why it failed, what it asks), `list`,
  `disconnect`, `forget`.
- `g.directory`'s `refreshing`: it is being read again, asked by `reload`.
- genoma-scene: an external picture shown in part
  (`genoma:external/<key>/<opaque>/<u0,v0,u1,v1>`), for a compositor whose
  clients say which part of their buffer to show.

## 0.1.35 — 2026-12-15

### Added

- `GENOMA_NO_RELOAD=1`: no hot reload, the first load kept. For an app
  holding what a reload cannot rebuild: Floema's tabs ended, their programs
  with them, at every save of its folder and at every upgrade of its
  package. `g.pty` does not pass it on.

## 0.1.34 — 2026-12-15

### Added

- A workspace's `layout`: how a Stroma room lays out its windows
  (`scrolling`, `dwindle`, `monocle`), followed as it changes.

## 0.1.33 — 2026-12-14

### Added

- `g.window { parent = function() … end }`: the parent read each time the
  window opens (`present` turning true), so one window shown again and
  again can be the dialog of a different program each time: a portal
  backend keeping its dialog ready between requests.
- `g.directory { kinds = { "*.png", "image/*" } }`: only files of these
  kinds, as a file chooser's filter names them (globs without case, MIME
  types with their subtypes, `type/*`); folders always show.

## 0.1.32 — 2026-12-14

### Added

- `g.windows_look { tissue_opacity, tissue_padding }`: the shell's tissues,
  told to a compositor that draws its own tissues of windows (Stroma,
  stroma-scene-v1 version 6, `tissue_look`): the tray's fill and the
  margin its windows are drawn in by.
- `g.dbus.serve`: a method with `later = true` answers when it can. Its
  `call` gets an answer last, after the caller's name: `answer:reply(…)`
  sends the values in `returns`, `answer:fail(name, message)` an error,
  `answer:answered()` tells whether either was done. Collected unanswered
  (Luau's garbage collector), the caller gets `org.freedesktop.DBus.Error.NoReply`. What a portal
  backend's dialog needs: the choice comes when the person has made it.
- `g.window { parent = "wayland:<handle>" }`: the window over another
  program's, by the handle that program exported (xdg-foreign), named
  before its first commit so the compositor places it as that window's
  dialog from the start. A bare handle works too; `x11:` handles and an
  empty one are ignored.
- `g.window { dialog = true, modal = true }`: the window marked as a dialog
  (xdg-dialog-v1), floated by the compositors that read it even with no
  parent.
- genoma-render: `Renderer::trim()` lets the waiting sheets go and polls
  the device, for a caller that has stopped drawing (Stroma at rest).

### Changed

- The renderer asks wgpu to save memory (`MemoryHints::MemoryUsage`): under
  Stroma at rest its video memory fell from 414 to 233 MB, with the same
  CPU and GPU time. `GENOMA_MEMORY_PERF=1` brings the old hint back.

## 0.1.31 — 2026-12-12

### Added

- `g.windows_soften(output, blur)`: how far out of focus a compositor that
  draws the windows itself (Stroma, stroma-scene-v1 version 5) takes those
  on a monitor while something of the interface stands open in front of
  them; 0 brings them back. They move on the interface's `soften` timing,
  now told to the compositor with `window_open`, `window_close` and
  `window_move`.
- A workspace's `preset`: what divides a Stroma room into zones.
- `compositor.keyboard.latched` and `.locked`: the modifiers Stroma's
  sticky keys keep, for the next key and until they are pressed again.
- `DrawList::recolour` (genoma-render): a whole frame's colours taken
  through a matrix, and inverted, last of all: a compositor's colour
  filters.
- `Renderer::encode(owner, Encoding)` (genoma-render): a compositor's
  screen in HDR. Its frame is drawn in half floats as an SDR screen's is,
  then written into its 10-bit buffers (`AB30`, `XB30`) as PQ over
  BT.2020, SDR white at the luminance asked, SDR content decoded with
  gamma 2.2 or the piecewise sRGB curve. `Renderer::snapshot_encoded` reads
  such a frame back, one 10-bit word a pixel; `pq` is the curve.
- Every drawing's pipelines are made for each format drawn in, so one
  renderer draws an HDR screen beside an SDR one.
- `Renderer::describe(key, Option<Colour>)` (genoma-render): what a
  client's buffer is when it is not SDR in sRGB primaries (`Transfer`: sRGB,
  gamma 2.2, PQ, extended linear; a matrix to BT.709; its reference white
  as a share of SDR white). It is decoded as it is drawn into the screens'
  common space, and compressed under SDR white (a shoulder from 0.8, as
  Umbriel's) on a screen with no room above it. Client buffers may now be
  `AR30`, `XR30` (red and blue swapped back), `AB4H` and `XB4H`.
- Grain (genoma-render): `Image::filter`'s fourth value, unused until now,
  lightens or darkens each pixel by up to half of it, the same at every
  frame. A compositor lays it on its frost, where a wide soft gradient
  shows its steps on an 8-bit screen; 0, as `NO_FILTER` has it, is none.
- An image's mask may be another picture read at a part of its own
  (`Mask::uv`) and reach whole below full alpha (`Mask::full_at`): a
  compositor cuts a window's frost to where the window's picture is.
- `DrawList::part` (genoma-render): only a part of a frame shown, grown to
  fill its target, upright or turned, SDR or HDR. A compositor's zoom.
  `DrawList::above` is what is drawn over it at the target's own pixels,
  not grown: its pointer.
- `compositor.zoom` and `compositor:zoom_to(times, output)`: Stroma's zoom,
  each output's apart; `zoom` is nil where the compositor has none it tells
  of.

### Changed

- **Breaking** (genoma-render): `Image::mask` is an `Option<Mask>`, no
  longer an `Option<u64>`. `mask: None` stays as it is; write
  `Some(Mask::of(key))` for `Some(key)` and read `.map(|m| m.key)`. A list
  on the wire keeps its old form for such a mask, so lists from an older
  Genoma still decode.
- A picture used as another's mask is brought in from its client's buffer
  whether or not the list also draws it: a frost cut to a window's picture
  was left out of the frames that did not draw the window itself. A
  picture left out for want of its mask is now a warning in the log (the
  first, then every 600th).
- `g.image` and `g.contours` reading the same file at the same time decode
  it once between them: a wallpaper's screens, its blurred copy and its
  outlines each decoded it whole, and a 12096 × 8048 photograph took a
  shell past a gigabyte for a moment (1.2 GB → 0.57 GB at its peak).

## 0.1.30 — 2026-12-09

### Added

- `compositor.permissions`, `compositor:answer_permission(id, answer)` and
  `compositor:showing_permission(id)`: Stroma's programs waiting to copy the
  screen or to type and move the pointer, and the shell's answer (once,
  always, deny), read from its event stream.
- `compositor.picking`, `compositor:showing_pick()` and
  `compositor:cancel_pick()`: a program waiting for a source to share,
  chosen in Stroma's overview, for the shell to show and cancel.
- `tint` in `g.windows_look`: a colour the compositor's own glass takes a
  light hint of (Stroma's scratchpad plate), told over stroma-scene-v1
  version 4 (`glass_tint`).
- `DrawList::scaled(s)` (genoma-render): a list composed in logical units
  grown to a surface of `s` physical pixels a unit, every length with it,
  texts and shader nodes through their scale, pictures on whole pixels (a
  whole picture at its size times `s`, rounded, so a client's buffer lands
  one to one), a path through its matrix, distance fields resampled and groups keyed
  anew. A compositor composes once and draws each monitor at its own
  scale.
- `DrawList::turn` (genoma-render): a list composed upright drawn onto a
  target standing on its side, by wl_output's eight transforms (a
  monitor turned), in every way a list is drawn (a surface, a buffer, a
  snapshot): drawn whole, frosted glass and partial redraws included, in
  a canvas, then turned onto the target pixel for pixel. `upright` and
  `turn_matrix` give the size it is composed at and where a point lands.

## 0.1.29 — 2026-12-07

### Added

- `compositor.gaps` on Stroma: its layout's gap, every side alike, from
  the `layout` line of its event stream (Stroma 1 with that line; before
  it, none, as on any compositor that does not say).

- BlueZ's pairing agent: `bluetooth:serve_agent()` registers it as the
  default one; each question BlueZ asks (`confirm`, `display`, `pin`,
  `passkey`, `authorize`) is `bluetooth.prompt` until `bluetooth:accept(id,
  text?)` or `bluetooth:reject(id)` answers it, or BlueZ cancels it.
  Without an agent, a device that shows a passkey or wants a PIN could not
  pair. `bluetooth.agent` says whether it is registered.

- `network.saved`: every Wi-Fi network a saved profile knows, in range or
  not, so one out of range can be forgotten too.

- `g.windows_look { ring_from, ring_to, ring, ring_width, ring_angle,
  radius }`: how Stroma is to draw its windows — the focused one's ring lit
  along an angle, the others' in one colour, their corners — told over
  stroma-scene-v1 version 3 (`window_look`).

- `rim_angle` on a capsule: its rim lit over the whole shape along an
  angle, `rim_top` to `rim_bottom` mixed in sRGB, as niri lights a window's
  border. Unset, the light falls from the top to mid-height as before.

- `Renderer::keep_target(key, dmabuf)`, `draw_kept(key, list, done)` and
  `forget_target(key)`: a compositor's few monitor buffers imported once
  and drawn into without waiting, `done` called on the render thread once
  the GPU has finished. `draw_into` imported the buffer at every frame and
  held the caller until the GPU was done.

- Stroma in `@genoma/compositor` (`compositor.name` "stroma"): its event
  stream read into the common model (rooms as workspaces, windows with their
  pid and place, the focus, the keyboard's layouts), and its actions: focus
  a workspace or a window, close, quit, centre, switch layout, power the
  monitors. Found by `STROMA_SOCKET` or its socket beside
  `WAYLAND_DISPLAY`, before the others, as Stroma nested may run inside one.

- `Renderer::offscreen(id)`: a target drawn into a texture nobody shows,
  frames drawn as a surface's (canvas, damage, frost) and not presented.
  What a compositor without a screen draws into, so its tests measure real
  drawing (Stroma's headless backend).

- `g.glass { blur, saturation, contrast, brightness, noise }`: the glass a
  compositor that draws the shell's surfaces itself (Stroma) lays under
  their blurred shapes, as the shell says; sent with each list. Elsewhere
  it does nothing.

- For a compositor drawing with `genoma-render`: pictures made elsewhere,
  drawn without a copy. `Renderer::formats` lists the (DRM format, modifier)
  pairs it samples; `Renderer::bring` takes a one-plane dmabuf or `wl_shm`
  pixels as a buffer; `Renderer::name` shows a buffer under an image key
  (in a scene, `src = "genoma:external/<key>[/1]"`, `/1` when its alpha means
  nothing); `drop_buffer`, `when_done`, and `draw_into` a screen's dmabuf.
  The device asks for dmabuf import where the driver has it. Nothing changes
  for shells and apps.
- `genoma_render::wire`: a draw list as bytes, for a compositor to draw a
  shell's surfaces in its own frame. Large payloads (pixels, fields,
  meshes, shader sources, births) travel once by key; texts travel as text
  and attributes and are shaped again; a list decoded is the list encoded.
- On Stroma (`stroma-scene-v1`), layer surfaces send their frames to the
  compositor as draw lists, with their glass shapes, and keep a 1×1
  transparent buffer stretched to their size; Stroma draws them in its own
  frame, their glass over live windows. Nowhere else does anything change.
  `GENOMA_NO_SCENE=1` draws them here even on Stroma.

### Changed

- Texts and fields put the middle of their letters on the middle of their
  line, whatever the face: cosmic-text centres a face's declared ascent and
  descent, so the same line held Spectral in the middle, Literata low and
  Newsreader high. The middle is the capitals' for a line without lower
  case, else halfway between the capitals' and the lower case's, from the
  face's OS/2 heights; a face without them keeps cosmic-text's place.
- Frosted glass (`backdrop_blur`) reads what is under it from the surface as
  drawn, at the point it is drawn, instead of drawing that again into a
  texture of its own: one set of textures a surface, at its size halved,
  shared by all its glasses and made once, each glass blurring its own
  region of it, all of a layer's in the same few passes; it is made again
  only when what changed meets its area.
  Rizoma's and Floema's glass looks the same and costs less; a surface with
  glass is drawn into a canvas.
- Damage is a few rectangles, not one around everything: changes far apart
  (two corners of a full-screen surface) no longer redraw the whole of it.
- A frame is one submission: its blurred and post-processed groups are
  drawn in the frame's own encoder, the pipelines' buffers written in it in
  order (a staging belt) instead of through the queue, each drawing with
  its own text renderers and viewport; their textures come from a pool by
  size instead of being made each frame. Glasses whose areas nothing in
  between touches are frosted at the same point of the frame, so a bar of
  cells splits the pass once. A changed rectangle draws only the layers
  that reach it.

### Fixed

- A slow spring far from the origin (past 131072, where Stroma puts its
  second monitor's windows) stopped short of its target and asked for
  frames for ever: its steps were lost to f32's spacing there. Springs
  integrate in f64.

- A layer surface taken away (its output gone, or the compositor closing
  it) waits for the renderer to let it go before it is destroyed, as a
  popup and a window already did: a frame still on the render thread sent
  its viewport's size for a destroyed surface, a protocol error, and the
  compositor ended the connection. Bioma on Umbriel died so at a switch to
  another terminal.
- `Renderer::draw_into` (a compositor drawing a monitor's buffer) makes
  frosted glass: it draws in a canvas of its own, which the glass reads,
  and copies the frame into the buffer. It drew with no canvas, so every
  live glass was missing, with what only it showed (Bioma's cells on
  Stroma, on a terminal). An imported target buffer takes copies too.
- A text centred in its parent sat up to a pixel and a half low: the box
  drawn a pixel shorter than its lines (to keep both ends on pixels) and
  the start and the baseline each rounded on its own. Its letters are now
  within half a pixel of the middle.
- An app's held modifiers are cleared when the keyboard leaves it: Ctrl and
  Alt from Ctrl+Alt+F3, released on the other VT, made every key after the
  return a command with no text.
- A snapshot taken by a process that also draws a surface (a compositor's
  screen, in BGRA) no longer stops the render thread: it draws in the
  surface's format and is read back as RGBA.

## 0.1.28 — 2026-11-30

### Added

- `drives:include_fixed(true)`: the internal disks count too, by their
  volumes mounted outside the system (a data disk on `/mnt/data`; never
  `/`, `/home`, `/boot`, `/var`…), each drive marked `fixed`. They are
  never ejected and their rate is not read; their free space is read every
  ten seconds, so a file manager can list them beside the sticks with how
  full they are.

## 0.1.27 — 2026-11-27

### Added

- `files:extract(archive, folder, on_done)` and
  `files:compress(paths, archive, { password }, on_done)`: archives opened
  and made as jobs like a copy (progress, pause, cancel, nothing half made
  left behind), through libarchive, so every format a desktop meets is read
  (zip, tar with any compression, 7z, rar, iso, a lone .gz) and zip, tar.*
  and 7z are written. What one archive holds comes out as itself when it is
  one thing, in a folder named after the archive when it is more, under a
  name nothing has; nothing comes out outside it. A zip can be locked with
  a password (AES-256); a locked archive asks for its password (a
  `"password"` question, answered `files:answer(id, "retry", false,
  password)`). Genoma now links libarchive.

### Changed

- `apps:terminal` and an application that runs in a terminal take, where
  xdg-terminal-exec is not installed, the terminal at the head of
  `$XDG_CONFIG_HOME/xdg-terminals.list` (its desktop entry's command)
  before `$TERMINAL`: the choice a settings page writes is followed even
  without xdg-terminal-exec.

### Fixed

- A player's position after a seek in Firefox or Zen went back to 0 and
  stayed wrong until pause and play: the `PropertiesChanged` that follow a
  seek (the title losing and regaining " - YouTube") read `Position` again,
  which these browsers answer with 0 for long stretches while playing. A
  player's position is now read again only when its state, rate or track
  changes; otherwise it runs on from `Seeked` and the clock, as MPRIS has it.

## 0.1.26 — 2026-11-27

### Added

- `t:cursor().shape`: the cursor's shape the program asked for (DECSCUSR),
  "block", "beam" or "underline"; a hidden one is not `shown`.
- `t.received`: the bytes the program has written, all told; read with
  `t.changed`, how fast it writes.
- The desktop's theme file names two more things for apps to read through
  `theme.desktop()`: `fonts.mono`, what a grid of letters is set in, and
  `terminal` (its sixteen ANSI colours and its selection).

### Fixed

- A path's stroke with a long straight run after a curve (a line that
  rises over a tab and runs on) drew a second, brighter line along part of
  the run: the antialiasing fringe moved a corner of the curve half a pixel
  in, and a long, thin triangle from it to the run's far end tilted with
  it. The triangles along the boundary are now cut short where a corner
  moves, so each move stays near its corner.

## 0.1.25 — 2026-11-26

### Added

- `g.pty`: a program on a pseudo-terminal of its own, as a terminal emulator
  runs a shell: its own session and controlling terminal, resized, read
  without the loop waiting; what is written and cannot go at once waits in
  order. `p:foreground()` and `p:cwd()` say what runs in it and where.
- `g.terminal`: what a `g.pty`'s program writes, read and parsed into a grid
  and its history on a thread of its own (alacritty_terminal 0.26,
  `vendor/`), the loop free to draw meanwhile; lines keep their
  number while the history drops old ones. The shell's marks (OSC 133:
  prompt, command, output, end with its exit code), its folder (OSC 7),
  progress (OSC 9;4), notifications (OSC 777, 9) and the clipboard (OSC 52,
  writing only) reach Luau as callbacks. `t:key` sends a key as the program
  asked: xterm's bytes, or the kitty keyboard protocol's; the composed text
  of dead keys as typed. `t:paste` brackets a paste where it was asked for.
  The shell's marks are followed by id (`t:mark`): a resize that rewraps the
  lines moves them with their text. `t:hide` leaves ranges of lines out of
  the view (a folded output), `t:row`, `t:span` and `t:line_at` say where
  lines are drawn, `t:reveal` scrolls one into view.
  `t:select` / `t:select_to` / `t:selected`: a selection by character, word,
  line or block, drawn tinted. `t:mouse` tells the program the pointer when
  it asked for it (SGR or xterm's form); Shift keeps it for the terminal.
- `g.terminal_view`: a terminal's grid drawn in a monospace font: the
  terminal resized to the cells that fit; each row shaped once while it
  stays the same; backgrounds, underlines, box drawing (rounded corners
  too) and block elements drawn as shapes so they meet from cell to cell.
  Measured against Alacritty in the same compositor: 50 MB of coloured text
  0.50 s (0.42 s), two million lines through `seq` 0.56 s (0.46 s), a key to
  the screen 12.3 ms (12.8 ms), nothing at rest. A cell's
  letters are spaced to fill it exactly (cosmic-text's monospace width
  scales glyphs instead); characters from other fonts sit at their column.
- `@genoma/mime`: what a file is (the shared MIME database: names, then
  magic for what they leave open), what its type is called, its icon, and
  the applications that open it (`mimeapps.list`), with `set_default`.
- `g.directory`: a folder for a file manager, read, sorted and filtered off
  the loop, followed, with each entry's type; handed out a window at a
  time. A folder of 50 000 files: 45 ms to the first rows, none of them on
  the loop, and 7 ms for another order (`g.folder` and a sort in Luau:
  230 ms, all of them on it).
- `@genoma/thumbnails`: small pictures of files in the cache every
  freedesktop program shares: PNG, JPEG, WebP, GIF and SVG made in the
  process, the rest by the thumbnailers installed, in a bubblewrap sandbox
  where there is one; made while something looks at them.
- `@genoma/files`: copy, move, link, delete and trash as jobs: progress,
  pause, cancel, and questions answered from Luau. Nothing is overwritten
  without an answer; a file appears whole or not at all; what moves across
  disks is removed only once its copy is on the disk and only if unchanged.
  Also rename, new folder, new file, and a folder's size. Jobs outlive a
  reload.
- `@genoma/trash`: what was thrown away, on every disk, followed; restore,
  erase, empty.
- `clipboard:offer` (several types, each with its own content) and
  `clipboard:read` (the current copy in any of its types).
- `drag_actions` and `drop_action`: what is dragged or dropped may be moved,
  and a drop says what was agreed (`action`). `drag_files` takes `file://`
  URIs too, and a drop's `files` are byte for byte.
- `on_click` is given which click in a row it is: 2 the second of a double.
- `g.file_uri` and `g.uri_path`.
- `g.dbus.serve`: `path` may be a list, `call` gets the caller's unique name
  after the arguments, and `queue = true` waits for a name that is taken.
- `g.list` takes `count` and `item` instead of `items`: only what comes
  into view is asked for.
- `on_press` and `on_long_press` are told last whether a finger on a screen
  made the press; a long press answered `false` is not taken, and is a click
  still.
- `g.list` takes `reveal_margin`: how clear of its edges a row is brought.
- `g.drag_picture`: what is seen under the pointer while something is dragged
  out of the interface, a tree drawn live.
- `g.directory { deep = true }`: with a filter, what is in the folders below
  too, as it is found, nearest first; `searching`, `capped`, and an entry's
  `within`. A home of 730 000 files: 0.7 s.
- `g.directory { attribute, known, only }`: an extended attribute of each
  entry, read and followed, and only those it says something of;
  `files:set_attribute`.
- `files:facts(path)`: a thing's permissions, owner, times, where a link leads,
  and the room on its disk.
- A window started with an activation token takes the focus with it;
  `g.activate(token)` does so with one passed later.
- `apps:terminal(folder)`: the desktop's terminal, in a folder.
- `files:same_disk`: whether moving things somewhere only changes names.
- `g.field { select = "stem" }` (or `"all"`): what is selected as it takes the
  keys; a file's name without its ending.
- A field leaves Shift+Delete to `on_key` while nothing in it is selected.
- `on_drop` and `on_drop_hover` say whether what is dragged is the interface's
  own.
- `g.pressed_at()`: where the last press was on its surface, for a menu.
- `portal.icon_theme`: the icon theme's name, followed; once it changes,
  `g.icon_path` and `mime:icon` find icons in the new one.
- `g.icon_path` and `mime:icon` take a size: the drawing the icon theme has
  for it.
- `apps:launch` starts an application the menu leaves out (`NoDisplay`)
  too: a file's handler often is one.

### Fixed

- A surface resized while it animates no longer draws more and more frames
  for each one shown. Every configure drew without retiring the frame
  callback already in flight, and both were answered from then on: one more
  chain of frames at each resize, until the render thread fell behind with
  no limit (gigabytes of waiting frames, motion in slow motion and going on
  after its data stopped, old pictures stretched over the new size).
  Only the last frame callback is answered now, it and the size go with the
  frame they were asked for with, and a frame still waiting when the next
  one comes is dropped.
- Files dragged and dropped on the same interface: more of them than a pipe
  holds stopped it for good. A program slow to take what it is dropped no
  longer holds the loop either.
- A node turned (`rotate`, depth) while absent or faded to nothing turned what
  was drawn after it.
- An interface of windows alone starts where there is no wlr-layer-shell
  (GNOME); a `g.surface` there is left out, and the log says so.
- A shape growing from no width or height inside boxes as large as their
  content never grew: nothing around it was seen, so its transition waited
  for ever.
- An icon given by its path is drawn again when its file is rewritten (an
  icon theme made anew under the same names).
- More changes in a watched folder than the kernel keeps (a large archive
  unpacked): the folder is read again, rather than left as it was.

## 0.1.24 — 2026-11-25

### Added

- `g.modifiers()`: the modifiers held now, to read a press or a wheel step
  with; reactive, so a release is seen too.

## 0.1.23 — 2026-11-25

### Fixed

- `@genoma/displays` follows Hyprland: a changed scale or mode is published
  without waiting for a `done` Hyprland (0.57.2) does not send, and a
  monitor's place is read from its output, which is the only one told.

## 0.1.22 — 2026-11-24

### Added

- `compositor:power_monitors(on)` and `compositor.can_power_monitors`:
  every monitor off or back on through DPMS, the session running on —
  niri's `PowerOffMonitors`/`PowerOnMonitors`, Hyprland's `dpms` (in both
  the Lua and the hyprlang dispatch), Umbriel's `dpms-off`/`dpms-on`. niri
  brings the monitors back by itself at the first input; Hyprland and
  Umbriel wait for `power_monitors(true)`. Not through the standard
  protocols: an error there. Screens blanked after a time idle, with
  `@genoma/idle`.

- `@genoma/compositor` says more, on niri, Hyprland and Umbriel alike:
  - a window's `pid`, `floating` and `urgent` (Hyprland's from its
    `urgent` event, until the window is focused);
  - a workspace's `active_window`, the one that has or last had the focus
    there; `compositor:active(output)` now returns the whole workspace;
  - `compositor:layout(id)`: the window's tile on its output — `x`, `y`,
    `w`, `h` in logical units and, where the layout is made of columns
    (niri, Umbriel), `column` and `row` from 1. A signal of its own, so a
    resize does not wake what reads titles. niri places only floating
    windows, so a tiled one has no `x`, `y`;
  - `compositor.overview` (niri, Umbriel), `compositor.casts` (niri, and
    Hyprland's one cast without details), `compositor.screenshot`
    (`count`, `path`: niri's own screenshots).
  - `compositor:step_workspace(output, delta)`: the next or previous
    workspace on an output, focused there; `compositor:center_window()`.
- `compositor.gaps` (`top`, `right`, `bottom`, `left`): how far windows
  stay from the screen's edges, where the compositor says (Hyprland's
  `general:gaps_out`, read again on `configreloaded`; Umbriel's
  `layout.gap` plus its `layout.struts` at each edge, through
  `config-get`, read again on a `theme` event and on `refresh()`, since
  Umbriel says nothing when its configuration reloads); nil elsewhere.
- `compositor:quit()`: the session ends without the compositor asking
  (niri's `Quit`, Hyprland's `exit`, Umbriel's `session-quit` with
  `skip_confirmation`).
- `compositor:refresh()`: Hyprland's state asked again now. Hyprland moves
  and resizes windows without an event, so a window's place read for an
  action is asked for first; its `openlayer` and `closelayer` (a zone
  reserved or let go) now refresh the model too. On Umbriel, its gaps.

- Umbriel's keyboard layouts in `compositor.keyboard` (its
  `keyboard_layout` event: xkb's names and the one on), and
  `compositor:switch_layout` there, as `keyboard-layout-next` repeated.

### Changed

- Umbriel: while a layer surface holds the keyboard (a launcher), the
  focused window is the focused workspace's own, as niri says, instead of
  none. Umbriel's `screencast` events are the portal's target commands,
  not shares, so `compositor.casts` stays empty there: its shares are
  PipeWire nodes named `umbriel-screen-capture`.
- `@genoma/niri`'s model keeps workspace urgency and active window,
  window pid, floating and urgency, and `layouts` apart.

## 0.1.21 — 2026-11-20

### Added

- `agent_colors` and `agent_glow` on a simulation's shader: each agent
  Genoma draws takes its colour from its own four numbers (`data`,
  straight RGBA), and is drawn as a round glowing dot rather than a dash
  along its velocity. A field of lights that fade and brighten each on its
  own (Sinestesia's Nebulosa), without a `shade` looping over them.

## 0.1.20 — 2026-11-19

### Added

- `g.dbus.serve { bus, name, path, interfaces, on_error }`: an object on
  the bus written in Luau — methods (`args`, `returns`, `call`),
  properties (`signature`, `get`, `set`), signals — on a connection of its
  own (the shared one runs zbus's object server for Genoma's services).
  `Introspect` and `Peer` are answered on the bus thread from the
  description; `Properties.Get/GetAll/Set` from the properties; an error
  raised in a method goes back to the caller as
  `org.freedesktop.DBus.Error.Failed`. `obj:emit(interface, signal, …)`,
  `obj:changed(interface, { names })` for `PropertiesChanged`,
  `obj:close()`. MPRIS for a player, FileManager1 for a file manager.

- `g.serve { port, on_request(request) -> response }`: a small HTTP
  server on 127.0.0.1 only, for the browser coming back from an OAuth
  login (`/callback?code=…`) or a local tool. Read on the loop like any
  socket; `server.port` gives the system's choice for port 0; the request
  comes decoded (`path`, `query`, `headers`, `body`). One request a
  connection, answered and closed; 16 KB of headers, 1 MB of body, 10 s
  to finish; a header that would split the answer is dropped.

- `g.http { url, method, headers, body, timeout, on_done(response) }`:
  HTTP and HTTPS run off the loop, answered with `{ status, ok, body,
  headers, error }`. One agent for the process keeps connections open, so
  a run of calls to one server pays for its handshakes once (where a
  `curl` per call paid every time); gzip undone; a 404 is an answer, not
  an error; `:cancel()` lets the answer go unheard. Built on ureq with
  the same TLS as `g.websocket` (now shared, `tls.rs`): rustls and ring,
  no OpenSSL, no aws-lc.

- The stereo image in `@genoma/spectrum`: `spectrum:hold { imaging = true }`
  and each band's `azimuth` (radians, 0 ahead, ±`spectrum.stage` = ±30°
  the speakers), `diffuseness` and `energy`. Sinestesia's
  `ImagingAnalyzer`, figure for figure: the complex cross-spectrum gives
  coherence and the time difference, the level difference the rest, mixed
  by the duplex crossover and placed by the tangent law. `genoma spectrum
  --imaging` writes three blocks more a line; the capture starts again
  with or without it as the holders ask, so the two extra transforms run
  only while something draws the image.

- `g_previous(p)` in a `pass` shader: what that pass drew the time before
  (transparent the first time and after a change of size), read as
  `g_backdrop` reads what is under it. A trail is the old picture faded
  under the new one — Sinestesia's Scia, motion blur. The renderer keeps
  one picture per pass that reads it; the pass is drawn again only while
  its clock runs, so a trail rests when its clock does.

- `g.websocket { url, protocols, headers, on_open, on_message(data,
  binary), on_close(code, reason) }`, `ws://` and `wss://` (rustls with
  ring, the server checked against the system's certificates). The name,
  the connection and the handshakes happen on a thread of their own; once
  open, the socket is non-blocking and read on the loop, so an idle
  connection costs nothing (0 ticks in 10 s, measured). What arrives with
  the handshake (OBS's Hello) is read at once.
- `g.socket` over TCP: `{ host, port, on_open, on_line, on_close }`,
  connected off the loop; `on_close(error)` says why.
- `g.sha256(data)`, `g.base64.encode / decode` (standard, or the URL
  alphabet without padding for PKCE), `g.random_bytes(n)` from the
  kernel's generator.
- `f:write(text, { mode = "600" })`; and a write keeps the permissions of
  the file it replaces, so a private file stays private.

- The desktop's theme: a shell writes its look to
  `$XDG_CONFIG_HOME/genoma/theme.json` (`dark`, `colours` background,
  text, primary and optionally secondary and alert, `sizes`, `fonts`), and
  the kit follows it by itself, as GTK apps follow theirs: every app on
  Genoma looks like the desktop and retints with it, crossing over
  `kit_move` (the first look lands at once). `theme.follow` still wins;
  `theme.follow_desktop(false)` keeps the kit's own tokens;
  `theme.desktop()` reads the rest of the file (its fonts, other sizes).
- `fullscreen` on `g.window` (a boolean, or a function saying when): the
  compositor is asked to put the window on the whole screen, or take it
  off, each time the answer changes; true from the start, it opens there.
  `on_fullscreen(on)` hears the compositor do it on its own (niri's
  Mod+Shift+F, a refusal), so a signal behind `fullscreen` can follow and
  F11 keeps working after either. The showcase takes F11.

### Changed

- A simulation's `agents` changing no longer starts it again. Those there
  stay; fewer, the last go; more, each new one is born a copy of one there
  (agent `i % before`), and for its first step the new `sim.born` (the
  number there before; `sim.agents` on every other step, 0 on the first)
  tells `agent` which they are. `genoma:boids` sets a newborn a little way
  off its parent, turned away from it, so the two part. A grid that
  changes size still starts again.

## 0.1.19 — 2026-11-18

### Added

- `g.contours { src, size, most, shortest, on_done(lines, width, height) }`:
  the outlines in a picture as lines, found on a thread (smoothed, Canny's
  edges walked into chains, simplified and rounded, longest first), each
  `{ x1, y1, … }` from 0 to 1 of the picture. Once per picture: lines for
  something to travel along. A 4412 × 2362 JPEG takes about 45 ms.
- `clock_rate` on a shader: how fast `shader.time` runs while its clock
  does, and a simulation's steps with it; animatable, so a motion quickens
  or slows with a value without its time ever jumping.
- `genoma snapshot --frames`: every frame of the waits drawn, not only the
  last, so a simulation (which steps only as it is drawn, at most eight
  steps a frame) is seen where it has got to.
- `genoma snapshot --pointer "N X Y"`: the pointer brought to a point of
  surface N, logical units. What is under it hears it enter and move, and
  a shader that reads `shader.pointer` is drawn with it there: a light
  that follows the hand can be checked without a compositor.

### Fixed

- A shader that reads `shader.pointer` became what the pointer hits, so
  laid over buttons it took their hover and their press. It still keeps
  its surface taking the pointer, but the hit goes to what is under it: a
  light drawn over a panel's content leaves the content working.
- A shader that reads `shader.pointer` stayed where the pointer first
  came onto it: a move changed nothing the frame's damage looked at, so
  nothing was drawn again until something else moved. The pointer is now
  part of what such a shader draws, and only such a shader is handed it,
  so a move redraws it and nothing else.
- An image reaching well past its surface (a wallpaper spanned over two
  monitors) went black while it moved: only the part on the surface is
  decoded, and that part was measured to the pixel, so every move asked
  for a new decode and drew nothing until it came. The part is now widened
  and snapped to 64 decoded pixels, and while a part that moved is being
  decoded the last one is drawn on.

## 0.1.18 — 2026-11-17

### Added

- `examples/showcase`: the toolkit presented by itself, eighteen slides
  from shapes to services, each with the Luau that draws it (C), playing
  by itself (A), opening on a START. A window, so the compositor's
  fullscreen gives it the screen; drawn for 1920 × 1080, scaled to any
  size.

### Fixed

- A node turned (`rotate`, `rotate_x`/`rotate_y`, `affine`) inside a
  picture Genoma draws apart — a mask, a blur, a pass, a blend, an
  isolated group — was moved into that picture with its matrix the wrong
  way round, so it landed elsewhere or nowhere: a turned mask showed
  nothing. It lands where it is drawn on the surface.
- A picture a group drew and kept (a mask at rest, a blur) was let go by
  the image cache's sweep every 256 uploads, about two seconds of a moving
  surface: for one frame a mask showed its content whole. Group pictures
  now go only when their frame no longer shows them, and an image whose
  mask is not ready is left out for that frame rather than shown unmasked.
- `@genoma/vitals` read the sensors on the event loop: a drive's or a
  radio's hwmon can take tens of milliseconds (an NVMe drive, 40 ms), and
  every two seconds whatever moved stalled for 50 to 150 ms. It samples on
  a thread of its own; the loop only sets the values.
- glibc gave every thread that allocates an arena of its own and kept
  what each freed: a shell grew by the hundreds of megabytes over a day
  (Bioma: 230 MB at start, 380 after thirteen hours, sixteen arenas).
  Genoma bounds them to two before any thread starts, unless
  `MALLOC_ARENA_MAX` says otherwise.
- An image was resized through four floats a pixel and copied whole on
  the way, and a wallpaper spanning the screens was fitted to all of them
  before each screen cut its share: a 4K wallpaper on two screens took
  Bioma to 770 MB for a moment at start. Images are resized eight bits a
  channel (`fast_image_resize`), a photograph keeps its three channels
  until it is the size shown, and a cropped picture resizes only its
  part: Bioma's start peaks at 290 MB, for the same pixels.
- `genoma snapshot` never told `on_ready` and `on_size`: an interface
  that sizes itself from its own size was drawn at the wrong scale. Both
  are told after each frame, as on a screen.

## 0.1.17 — 2026-11-17

### Added

- `g.svg` takes `gradient_top` and `gradient_bottom` (values or bindings):
  currentColor becomes `g.icon`'s 165° gradient across the whole
  document, so an icon drawn by parts looks as the same file drawn by
  `g.icon`.
- `g.svg`'s `width` and `height` may be bindings: the document is fitted
  again as they change.
- A shader takes `fps`: while its `clock` runs it is drawn that many
  times a second instead of at every refresh, and the surface sleeps in
  between. A slow motion reads the same at 30 as at 165, at a fraction of
  the cost.
- A finger on a touchscreen scrolls: dragged inside a `scroll` node or a
  `g.list`, past a few units, the content follows it and is flung when
  it lifts; the row it began on is let go without a click. A node nearer
  the finger that takes the drag itself (`on_drag`, `on_drag_start`,
  `on_swipe`) keeps it. A finger landing on a list still moving stops it,
  and that touch is no click.
- `g.desktop_entries()` gives each entry its `actions` (`Actions=`): id,
  name, icon and its own `exec`, so a shell can start a new window or a
  private one the way it starts the application.
- `genoma snapshot --wheel "ID DX DY"`: a touchpad's movement over a node,
  to see a list scrolled. `--click` and `--wheel` take the node of that id
  that is laid out, where a cell has one on every surface.

### Changed

- `clip` follows a rounded node's corners: children of a clipping capsule,
  or of a box with a `radius`, no longer show past its round corners.
  What reaches into a corner is drawn through the node's shape as a mask
  (kept while the shape stays); what stays clear of the corners is drawn
  as before, at no cost. Under depth the clip is still the rectangle.

### Fixed

- Every `g.file` and `g.folder` is watched through one inotify instance
  instead of one each: a shell watching sixty files held sixty of the
  instances a user is given (128 on many systems, shared with every
  program). A watched folder removed and made again is followed again.
- A node with passes under depth is drawn where it is: its picture was
  drawn already turned, so what it held landed outside it and was not
  seen (a simulation's agents under a pass, on a node pushed back).
- What is started where nothing owns it (a `g.watch` handler, a click, an
  IPC verb) belongs to the load and stops with it: a `g.file`, a timer or
  a process started there was never stopped, and every reload left its
  sources open (an inotify instance for each file, growing with each
  reload).
- A child that reads what is under it (a backdrop, an overlay blend)
  still finds it inside a node whose clip follows round corners.

## 0.1.16 — 2026-11-16

### Changed

- `path` nodes are drawn on the GPU: the outline is tessellated once
  (lyon), a stroke turned into the outline it covers (joins, caps,
  dashes), and the mesh kept by what shapes it, so a colour, an alpha or
  a move redraws without rasterising. Edges are antialiased across one
  pixel; a stroke thinner than a pixel is drawn a pixel wide and that
  much fainter. A path's corner sits on a whole pixel as an image's
  does, and what reaches past its box is drawn (no longer cut there);
  under a transform that enlarges it, it is tessellated at the size it
  is seen. Measured against the rasterised paths: the same coverage within
  half a percent on fills.
- `d` is animatable: with a transition, a path morphs from one outline
  to the next — point by point when their commands match, otherwise
  divided until they do (an approximation).

### Added

- Paths: gradients (`fill_bottom`, `fill_stops`, `fill_angle`,
  `fill_shape`, `fill_across` over the path's box, as on a capsule; or
  exact ones, `fill_paint` / `stroke_paint` with `fill_stops` /
  `stroke_stops`: linear, radial with a focal circle, conic, with pad,
  repeat or reflect, through a matrix from the node's units),
  `trim_start` / `trim_end` (a line drawn on), `dash_offset` (marching
  dashes) and `miter_limit`.
- `g.svg { src | source, width, height, color, parts }`: an SVG document
  read by usvg as a subtree of nodes drawn on the GPU — groups as boxes
  with their transform and opacity, shapes as paths with their fills,
  strokes and gradients, text as outlines — every element with an id a
  part that `parts` gives props, bindings and transitions;
  `currentColor` follows `color`. Clip paths and masks (alpha and
  luminance) become mask children, a group's opacity is laid on it as
  one picture (`isolate`); patterns and embedded images are drawn by
  resvg into a picture in their place, aligned to the pixel grid; a
  plain Gaussian blur of a group is drawn as `blur_radius`, any other
  filter by resvg with its group as one picture (said in the log).
  `examples/svg`: a gauge whose needle follows the processor and whose
  arc is drawn on as far as the memory in use.
- `isolate`: a node's opacity laid on its subtree as one picture, so its
  children do not show through each other where they overlap.
- Nodes: `affine` (a 2D matrix of what a subtree draws), `rotate`
  (degrees about the pivot, animatable), `pivot_at` (the pivot in
  logical units), and `dash_array` on paths (stroke-dasharray of any
  length).

### Added

- `@genoma/accounts`: AccountsService. `me` (uid, login, name, a
  readable `icon` with `~/.face` as fallback, email, language,
  administrator, locked, home, shell, logins), `users` (no system
  accounts, most logged in first: a greeter's list), `available`,
  `error`, `:set_icon(path)` and `:set_name(name)`. Without
  AccountsService `me` comes from `/etc/passwd`.
- `@genoma/portal`: xdg-desktop-portal's appearance settings,
  `color_scheme` ("dark", "light", "default"), `accent` ("#rrggbb" or
  nil), `high_contrast`, `reduced_motion`, followed on `SettingChanged`;
  and the desktop's own file chooser, `:open_file(options, on_chosen)`
  and `:save_file(options, on_chosen)` (title, accept label, multiple,
  folders, filters by pattern or MIME type, starting folder, proposed
  name): the callback gets the paths, or nil when the dialog was
  dismissed. A choice asked for while the interface loads waits for the
  service to start. `:screenshot({ interactive })` takes a picture
  through the portal, for compositors without wlr-screencopy.
- `@genoma/kit/record`: screen recording through wl-screenrec, else
  wf-recorder, for an output or a logical area; `start`, `stop`
  (SIGINT, so the file is finished), `recording()`, `elapsed()`, and
  `on_end` with the path or why it failed.
- Shared modules: `require("@name")` and `require("@name/part")` look in
  the interface's `modules/`, then the user's and the system's
  `genoma/modules`. `genoma module add|install|list|remove` fetches them
  from git and pins each to a commit in `modules.json`.
- `@genoma/notifications`: an image a sender gives only as pixels
  (`image-data`) is written as a PNG and given as `image`, so it can be
  drawn; inline replies (`can_reply`, `reply_placeholder`,
  `:reply(id, text)`, KDE's `NotificationReplied`, capability
  `inline-reply`); `:invoke(id, key, token)` sends specification 1.2's
  `ActivationToken` first, so the sender's window takes the focus;
  `:rules{…}` by application (mute, silent, urgency, timeout); a history
  on request, `:keep{ limit, path }` in memory or on disk with its
  pictures beside the file, `history` and `:forget(key?)`. `at` gives
  each notification's arrival.
- `@genoma/capture`: screenshots through wlr-screencopy, without `grim`.
  `:screenshot({ path, output | area, cursor }, on_taken)` writes a PNG
  of every output, one output, or a logical area across outputs (joined
  at the finest scale among them, uncovered space transparent, output
  transforms undone); `:colour(x, y, on_taken)` reads the colour at a
  logical point. Frames are copied on the loop, encoded on a thread of
  their own.

## 0.1.15 — 2026-11-13

### Added

- `@genoma/drives`: removable drives through udisks2. `list` gives each
  drive's name, device, volumes (label, filesystem, size, mounts, free
  space while mounted), `rate` (bytes a second being written, page cache
  included: not safe to pull above 0), and `busy`/`error` for its
  actions. `:mount(device)`, `:unmount(device)`, `:eject(id)` (every
  volume unmounted, then the power off) go through udisks and polkit;
  `:include_loops(true)` counts the user's loop devices too. udisks is
  read again after its signals; rate and free space once a second, only
  while something is mounted.

## 0.1.14 — 2026-11-13

### Added

- `@genoma/brightness`: the backlight (`/sys/class/backlight`, the one
  on a connected DRM connector first, written through logind's
  `SetBrightness`, no root or helper) and external monitors over DDC/CI
  (`ddcutil`, detected once on a thread of its own, then addressed by
  bus). `displays`, `available`, `detecting`, `error`,
  `:value(connector?)`, `:set(fraction, connector?)` (a value set while
  a monitor is still writing replaces the one waiting) and `:refresh()`.

## 0.1.13 — 2026-11-13

### Added

- `compositor.keyboard` (`layouts`, `current`, `name`) and
  `compositor:switch_layout("next" | "prev" | n)`: the keyboard layouts
  on niri (from its event stream) and Hyprland (its main keyboard, asked
  again on `activelayout`).
- `vitals.sensors`, `vitals.cpu_temp`, `vitals.gpu_temp`: the hwmon
  temperatures (°C), fans (RPM) and power draw (W), with the chip's own
  limits, sampled with the rest of `vitals`. The processor's is the
  package sensor (k10temp, coretemp, zenpower, cpu_thermal), the card's
  the `edge` of the card `vitals.gpu` reads. NVIDIA cards, which have no
  hwmon, report none.

## 0.1.12 — 2026-11-12

### Added

- `@genoma/theme`: a shell's own theme. `theme.new { roles, fixed,
  derive, sizes, unscaled, steps, fonts, type, timing, crossing }` gives
  tokens every node binds to: `t.colour(name)` (a palette role, a fixed
  colour with a dark and a light form, or one derived from the others,
  worked out once per change), `t.size(name)` at the density step
  (`t.step("compact")`), `t.font(style)` and `t.text(style, props)` from
  a type scale, and the timing set given to `g.timing` after `t.speed`
  and `t.instant` (entries marked `fixed` are left alone; `t.seconds`
  for timers). `t.set { primary = … }` changes roles in a crossing, so
  the whole desktop moves to the new palette together; `t.source { path,
  map }` follows a JSON palette file (matugen's, through a template or
  `map`); `t.immediate` makes a palette being edited follow the hand.
  `examples/theme`.
- `g.colour`: Qt's colour arithmetic on "#rrggbb[aa]", `parse`,
  `format`, `hsl`/`hsla`, `hsv`/`hsva`, `alpha`, `mix`, `lighten`,
  `saturate`, `lift` (away from the background's side), `luma`, and
  WCAG `luminance` and `contrast`. Channels round as QColor rounds them.
- `kit.theme.follow(t)`: the kit's controls take their look from a
  shell's theme — each token from the theme's colour or size of that
  name, a near one (accent ← primary, danger ← alert), or worked out from
  its background, text and accent; `map` names them by hand.

- `scroll = "x" | "y" | "both"` on any node: Genoma scrolls its children
  itself, as `g.list` does its rows — the wheel in steps caught up with
  over a few frames, a touchpad followed and flung, shift and the wheel
  sideways. The content's own size is its room; `scroll_x` (new) and
  `scroll_y` say where it is and move it, `on_scroll(x, y)` hears it. A
  scroller takes only its own axes and hands what it cannot use — a
  gesture across it, or one past its end — to the scroller around it.
  Its children are aligned safely: content larger than it starts at its
  start.
- `snap = "start" | "center"` on a scroller: it settles with a child at
  its start or centre; a wheel's step goes to the next child, a fling to
  the child it would have stopped at.
- `flow = true`: children that do not fit go on to the next line (the
  next column, in a column), `gap_lines` apart (`gap` by default).
- `left`, `top`, `right`, `bottom` on an overlay: its distance from its
  parent's edges; pinned to both edges of an axis without a size there,
  it stretches between them. Along an axis it is not pinned, `attach`
  still places it.
- `examples/layout`.
- Touchscreens: the first finger is the pointer — it presses, drags and
  clicks what it touches — and a second makes the two a pinch.
- Touchpad gestures (`zwp_pointer_gestures_v1`): pinch, swipe and hold.
- `on_pinch(scale, rotation, phase, x, y)`: two fingers on a touchpad or
  a screen, scale since they began, turn in degrees, phase `"begin"`,
  `"update"`, `"end"` or `"cancel"`.
- `on_swipe(direction, speed)`: a drag let go moving fast enough, far
  enough, or a touchpad swipe of several fingers.
- `on_long_press(x, y)`: a press held still for the `long_press` timing
  (0.5 s without one); the release after one the interface took is no
  click.
- `on_drag_start(x, y)` and `on_drag_end(vx, vy)`, the speed at release;
  `drag_threshold`, past which a press is a drag (and no click).
- `on_hold(resting)`: fingers resting on a touchpad. Scrollers and
  `g.list` stop a fling on it.
- `require("@genoma/kit/gestures")`: `draggable` (axis, bounds, a throw
  carried on, `snap` points to settle on), `zoomable` (pinch, wheel,
  springing back past `min`/`max`) and `dismissable` (swiped away or
  sprung back), each with `attach` to add its handlers to a node; timings
  `gesture_glide`, `gesture_snap`, `gesture_out`. `examples/gestures`.
- `kit.tree`: items that hold items, virtualised (only the rows in view
  are mounted), a branch's children asked for only once it opens;
  selection by key; `tree.key(view, name)` walks it with the arrows.
- `kit.calendar`: a month's grid, today ringed, `marks` for days with
  something on them, `range` for two days, `min`/`max`, `first_weekday`,
  `names` for another language; the wheel, a swipe and the header turn the
  month; `calendar.key(view, name, mods)`, and `calendar.today`, `add`,
  `stamp`, `days_in`, `weekday` for date arithmetic.
- `kit.color_picker`: saturation and brightness on a field, hue and
  opacity on strips, the hex to type, swatches; dragged, pressed or turned
  with the wheel; `color_picker.button`, a swatch that opens one;
  `color_picker.key(view, name)`.
- `kit.file_picker`: a folder's entries (folders first, sizes, icons from
  the icon theme), the user's folders as places, the path as steps back,
  a typed filter, `filter` patterns, `multiple`, `folders`, `hidden`,
  `preview` of pictures; `file_picker.key(view, name)`.
- `g.folder { hidden = true, details = true }`: dot-files kept, and each
  entry's `size` and `modified` time.
- `examples/components`.
- `g.animated` moves on a spring when its timing entry is one, a
  redirected spring keeping its speed; before, it jumped there.

### Changed

- `on_wheel` and `on_fling` may answer `false`: the event then goes on
  to the node around, as it does when a node has no handler.
- A colour set inside `g.crossing` crosses over the crossing's timing
  even where its node names a `transition` of its own: a control's hover
  fade no longer makes it arrive at a new palette before the rest.

## 0.1.11 — 2026-11-12

### Added

- Post-processing: a `g.shader` child with `pass = true` takes its parent
  and the parent's other children, drawn into a picture, and draws it
  again over its own box, reading it with `g_backdrop(p)`. Passes run in
  the order written, each reading what the last one left; a pass covers
  its parent unless given a size. The picture is drawn again only when
  what is in it, or a pass's numbers, clock or pointer, change.
  `examples/passes`.
- `cache = true`: a node and what it holds drawn once into a picture and
  shown as that until something in it changes.
- Four built-in passes, `genoma:pixelate`, `genoma:chromatic`,
  `genoma:wave` and `genoma:glow` (a bloom), and `kit.effects.pixelate`,
  `chromatic`, `wave` and `glow`, which set `pass = true`.
- Particles over their lives: `color_end` and `size_end`, toward which
  each particle turns and grows or shrinks; `trail`, seconds of its path
  drawn behind it, narrowing and fading.
- Sub-emitters: a `g.emitter` inside an emitter with `sub = true` bursts
  `burst` particles where each of its parent's dies, with its own motion,
  colours, size and trail.
- Forces and walls: `attract` names nodes (or `pointer`) whose middles
  pull an emitter's particles, as hard as `attraction` (negative pushes)
  and as far as `attraction_reach`; `collide` names nodes whose boxes they
  bounce off, keeping `bounce` of their speed. Such an emitter's particles
  are stepped by a compute pass on the GPU; the others stay worked out
  from their age.
- Shared transitions: `morph = "name"` on any node. A node of that name
  shown anew, where another of the same name was drawn a moment ago and
  is no longer shown, starts from that one's rectangle and roundness and
  grows to its own over the `morph` timing (`morph_timing` names
  another; 0.35 s easing out without one), the other's picture fading out
  inside the moving shape and its own children coming in over the second
  half, clipped to it. Nothing is scaled. `examples/morph`.
- Simulations of one's own: `compute` on a `g.shader` names WGSL with
  `fn step(cell: vec2<i32>, me: vec4<f32>) -> vec4<f32>`, a grid's (each
  cell from what the grid held a step before, `g_cell`), and/or
  `fn agent(i: i32, me: Agent) -> Agent`, agents' (each from what all
  were, `g_agent`). They are stepped by a compute pass while the node's
  clock runs, `steps` a second (at most eight a frame), the state kept on
  the GPU in two of each, swapped every step; `grid`, `agents`, and
  `agent_size` for Genoma to draw the agents in the node's `fill`. The
  node's `shade` reads `g_state(p)`, `g_cell` and `g_agent`; without a
  `src`, the file's own `shade` draws it. Built in:
  `genoma:reaction-diffusion`, `genoma:waves`, `genoma:boids`, also as
  `kit.effects.reaction_diffusion`, `waves` and `boids`.
  `examples/simulations` has them and a Game of Life written by hand.
- Sprites: an emitter with an `icon` or a `src` draws each particle as
  that picture, tinted by its colour, turning at up to `spin` degrees a
  second. `examples/particles` shows all of it.

### Fixed

- An emitter whose first step was too short for a particle to be owed
  asked for no frame and never started: it is alive while its `rate` is
  above 0. Inside a node with `clip = true` it never did.
- A picture drawn for a group (blurred, masked, blended, post-processed)
  is let go as soon as its surface no longer shows it. One that moves is a
  new picture every frame, and each was kept until about a thousand
  drawings later.

## 0.1.10 — 2026-11-11

### Fixed

- `on_hover` is being within a node: over a child that takes the pointer,
  its ancestors stay hovered and hear nothing; each is told when the
  pointer leaves it. Before, entering a child told the parent the pointer
  had left, so a container watching its own hover (Bioma's auto-hiding
  membrane, holding out while a cell is hovered) let go as soon as the
  pointer reached a button inside it.

## 0.1.9 — 2026-11-11

### Added

- `@genoma/compositor` on any compositor: where no IPC Genoma knows is
  found (niri, Hyprland, Umbriel), workspaces come from `ext-workspace-v1`
  and windows from `wlr-foreign-toplevel-management`, and
  `compositor.name` is `"wayland"`. `GENOMA_COMPOSITOR=wayland` asks for
  the protocols anyway. Neither protocol places a window on a workspace:
  there a window's `workspace` is nil and a workspace's `vacant` false.
  Tried on niri 26.04, Hyprland 0.57 and Umbriel.
- `compositor:minimize_window(id, minimized)` and `compositor.can_minimize`
  (true only through the protocols; the compositor decides which windows
  it minimizes: Umbriel only floating ones, niri and Hyprland none).
  `compositor:focus_window` brings a minimized window back.
- A window table has `output` (its own, or its workspace's) and
  `minimized`.
- `@genoma/displays`, over `wlr-output-management`: `displays.heads`
  (name, make, model, serial, size in mm, modes, the mode in use, position,
  scale, transform, adaptive sync, on or off), and `displays:apply(changes)`
  / `displays:test(changes)` with changes by display name. Displays not
  named keep their setup (the protocol wants every one in each
  configuration); a size not listed, or a refresh far from a listed one,
  is asked for as a custom mode; mistakes (no such display, every display
  off, a transform with no name, a mode of no size) are errors before
  anything is sent. The compositor's answer comes back as
  `displays.result` (`applied`, `works`, `failed`, `cancelled`). Tried on
  niri 26.04 (nested) and Umbriel's headless outputs.

- Node property `inhibit_idle`: while true on a node that is shown
  (present and given a size), the session does not go idle, through
  `idle-inhibit` on its surface; the compositor adds whether it sees that
  surface. Hidden or turned off, idleness comes back. What
  `@genoma/idle` reports follows it.

- `@genoma/gamma`, over `wlr-gamma-control`: a night light of the
  shell's own. `gamma:set({ temperature, brightness, gamma }, output)`
  for one display or every display, `gamma:get`, `gamma:reset`, and
  `gamma.held` (what each display shows, or `"failed"` when another
  program such as wlsunset holds its ramp). A neutral setting lets go of
  the display and the compositor puts its own ramp back; brightness stops
  at a tenth, so the screen never goes black.

- Charts: `require("@genoma/kit/chart")` gives `chart.line`,
  `chart.area` and `chart.bars`, from a list of numbers (a binding, the
  last 1008 drawn) with `min`, `max`, `color`, `line`, `fill`, `fade`,
  `gap`, `radius` and `inset`. Each is one `g.shader` on the new built-in
  `genoma:chart`, so a history of a thousand points costs one node and is
  drawn on the GPU. `examples/charts`.

- Image filters: `g.image` takes `saturation` (0 grey, 1 as it is),
  `contrast`, `brightness` (a multiplier) and `tint` (the picture in a
  colour's hue, its alpha how much), each animatable and applied on the
  GPU as the picture is drawn, so changing them decodes nothing again.
  With `soften` (a blur at decode) they cover a wallpaper dimmed and
  blurred behind a lock.

- Capsule shadows, glows and outlines: `shadow`, `shadow_blur`,
  `shadow_x`, `shadow_y` and `shadow_spread` draw a shadow as CSS's
  box-shadow does, outside the shape only, so a glass fill does not darken
  over its own shadow (a coloured one with no offset is a glow);
  `inner_shadow`, `inner_blur`, `inner_x`, `inner_y` and `inner_spread`
  an inset one over the fill (an inner glow with no offset); `outline`,
  `outline_width` and `outline_offset` a ring apart from the rim. All
  animatable. Two new shapes in the rect pipeline, no new attribute.
- The kit's slider knob, menu and dialog had asked for capsule shadows
  that were not drawn; they are now.

- Animated images: `g.image` plays an animated GIF, WebP or PNG, every
  frame decoded once (fitted, rounded and softened as a still is) and
  looped in its own times; `playing = false` holds the frame it is on, an
  unseen one waits, and the surface is drawn again only when a frame
  changes. A new `src` starts from the first frame. At most 600 frames or
  256 MB of them are kept.

- Nine-slice images: `slice` on `g.image` (one number or `{ top, right,
  bottom, left }`, in the picture's own pixels, as CSS's
  border-image-slice) draws the picture at its own size as nine parts of
  one texture: corners kept, edges stretched along, the middle both ways;
  a box smaller than two corners shrinks them alike. Raster pictures only.
- A property that takes a list of numbers also takes one number, as a
  list of one.

- Masks: a child with `mask = true` is drawn into its parent's mask
  instead of on screen, and the parent with its other children shows only
  where the mask is opaque, as much as it is: a text revealing a picture,
  a picture fading out in a shape. Content and mask are each drawn into a
  texture over the same rectangle (kept while unchanged) and laid as one
  image; every image now multiplies its alpha by a mask's, one white
  texel when it has none, so nothing else draws differently.

- Blend modes: `blend` (`normal`, `multiply`, `screen`, `add`,
  `overlay`) draws a node and its subtree as one group meeting what is
  under it that way. Multiply, screen and add are the GPU's own blending;
  overlay reads what is under it in a second texture over the same
  rectangle. Kept while it rests.

### Changed

- `shadow_blur` and `shadow_y` are animatable (texts as well).
- Requiring `@genoma/compositor` no longer fails where no IPC is known: it
  falls back on the protocols, and is empty where those are missing too.

### Fixed

- A catching surface leaves the pointer only to full surfaces on its own
  layer or above. A surface on the overlay that catches (a selection
  rectangle) no longer has holes where a panel open on a Top surface
  takes the pointer: there the press went to the panel underneath.

## 0.1.8 — 2026-11-10

### Added

- `genoma snapshot <dir>`: the interface run with no compositor, each
  surface drawn on the GPU into a picture (`<n>-<namespace>.png`) and every
  tree written as JSON (`tree.json`), on one screen of the size and name
  asked for, after `--wait` seconds and the `--ipc` calls given. A shell
  seen and compared in a script or in CI, nothing shown on the desktop.
  After the load, in the order written: `--ipc` calls, `--click <id>`
  presses (a press, a release and a click on that node) and `--sleep`.
  `--mock @genoma/vitals=busy.luau` gives a module of the test's own in
  place of a service. `genoma new` gives its clock an id to press.
  The compositor's blur is not drawn. Bioma's ten surfaces, with a cell
  opened by `--ipc`, in about four seconds.

### Fixed

- `g.file` and `g.folder` on a path whose folder does not exist yet: the
  watch waits on the nearest folder that does and goes down as the rest is
  made, so a file written for the first time later is seen. Before, it was
  never watched (a "no watch" warning), and a shell saw it only when the
  watch was made again.
- A text asking for a weight its font family has no face of is set in
  that family's nearest weight, as CSS chooses (400 takes 500 before 300,
  600 takes 700), or in a variable face spanning it. Before, it fell to
  another family: Orbitron packaged in four static weights (AUR
  `ttf-orbitron`: 300, 500, 700, 900) lost every text at the default 400.

## 0.1.7 — 2026-11-10

### Added

- `genoma new <dir>`: a shell to start from, a bar with a clock that opens
  a popup, written with the kit, with its types in `types/` and a
  `.luaurc` that points `@genoma` at them (luau-analyze passes it in
  strict mode), and a README of the commands. It writes nothing into a
  directory that holds something.
- `@genoma/async`: waiting written straight down. Inside `async.run(f)`,
  `async.process(command)` returns the exit status and the output and
  error lines, `async.sleep(seconds)` waits, `async.call` and `async.get`
  are `g.dbus.call` and `.get` with their reply returned, and
  `async.activation_token` the token; `async.all { … }` runs several side
  by side and returns what each did. A mistake in a task goes to the log
  with its line; waiting outside a task is an error at the caller's line.

## 0.1.6 — 2026-11-10

### Changed

- What is not seen keeps no surface drawing. A transition on a node in
  nothing visible (inside something absent, of no size, or clipped away)
  waits, its clock running, and lands where it should be once seen; a
  node that moves of itself (a pulse, an orbit, a wave, particles, a
  shader's clock) stops while unseen and goes on from where it was. A
  transition on a node growing from nothing still runs, its parent being
  seen. Seen in Bioma: a closed vitals cell's ripples kept its membrane at
  141 frames a second at rest; now 3, and the shell's CPU during a run of
  cells opening and closing went from 4.6 % to 3.1 % of a core, the
  animations drawn the same.

### Added

- `genoma ipc genoma tree` says, for each surface, what is moving and why
  (`moving`: transitions by node and property, nodes that move of
  themselves and how).

## 0.1.5 — 2026-11-10

### Added

- A profiling overlay, `genoma ipc genoma profile on|off` or
  `GENOMA_OVERLAY=1`: over every surface a line with its size, frames a
  second, the last frame's time on the main thread and on the GPU, the
  wait for a buffer when it counts, and how much was drawn again; the
  textures kept and their memory; and an outline round what the last
  frame drew again. A surface at rest draws nothing, and its line says
  what its last frame cost.
- `genoma check [dir]`: every `.wgsl` checked as a `g.shader` compiles it
  (with the prelude and the library) and every `.luau` by the Luau
  compiler, each mistake told with its file and its own line; exit status
  1 when there is one.
- `g.activation_token { app_id, on_token }`: a token from the compositor
  (xdg-activation), asked with the press or key just handled, for a
  program about to start: its window takes the focus where the compositor
  would otherwise refuse it, and a program already running (a browser
  asked for a new window) is raised. `apps:launch` takes it as a fourth
  argument and sets `XDG_ACTIVATION_TOKEN` and `DESKTOP_STARTUP_ID`;
  `g.process` passes it in `env`. nil where the compositor gives none.
  `examples/launcher` uses it.
- Drag and drop (`wl_data_device`), with other programs and within the
  shell. A node with `on_drop` takes what is dropped on it: the files of a
  `text/uri-list` as paths (and the URIs), or the text, and where it fell;
  `on_drop_hover` hears something come over it and leave, and the offer
  is accepted only over such a node. A node with `drag_files` (paths, one
  a line) or `drag_text`, pressed and moved six units, is dragged out as a
  copy, to a file manager, an editor or another node. See
  `examples/dragdrop`.

### Changed

- A `g.shader` whose WGSL does not compile is drawn as a red plate with
  its file and the mistake, at the line in that file, over the node; it
  draws again as soon as the file is saved right. Before, the node stayed
  empty and the mistake went to the log, its line counted in Genoma's
  prelude.

## 0.1.4 — 2026-11-10

### Added

- `g.window { title, app_id, width, height, min, max, present, on_close }`:
  a surface the compositor manages as a program's window (`xdg_toplevel`),
  tiled or floating, in its alt-tab, decorated by it where it decorates.
  Its content is laid out across the size it is given. The title may be a
  function. Asked to close, a window with `on_close` is only told and goes
  when `present` lets it go (a question first); one without closes itself.
  See `examples/window`.
- `move_window` on a node: in a window, pressing it moves the window and
  pressing it twice maximizes it or gives back its size.
- `kit.titlebar { title, on_close }`: a title bar for a window that moves
  it, with a close button.
- A `g.popup` opens from a window as it does from a layer surface (a
  `kit.dropdown` in a window), and closes before its window does.

- `combine_with` names several capsules, separated by spaces: up to five
  shapes drawn as one, each met as `combine` says (three drops and their
  necks). See `examples/shapes`.
- `combine_with` names a text or a path too: the capsule meets its outline
  as a distance field, made once from the outline and kept while it stays
  (a drop taking a label into itself, in `examples/shapes`). A scene that
  names none uses no texture for it.

### Changed

- Inside a `navigate` node, the keyboard's focus walks a whole `g.list`:
  a row it reaches is scrolled into view the least way, so the rows after
  it are mounted for the next step. Before, it reached only the rows
  mounted when it began, then went round to the start.

## 0.1.3 — 2026-11-09

### Changed

- **Breaking:** `genoma pam` needs the PAM service as its first argument,
  `genoma pam <service> [directory]`. It no longer falls back to Bioma's
  `bioma-lock`.
- The notification server reports the program it runs as as its vendor
  (`exec -a myshell genoma …` gives "Myshell"), and "Genoma" when started
  under its own name. It was always "Bioma".
- Property descriptions in `genoma types` no longer refer to Bioma.

### Added

- `fill_angle` and `fill_shape` on capsules: the fill gradient (two colours
  or `fill_stops`) turned to any angle, CSS degrees, or drawn radial or
  conic. `fill_angle` animates and takes bindings. Without either, fills
  are drawn exactly as before. See `examples/gradients`.
- `clipboard.history`: the texts copied, newest first, each once, in
  memory only; a copy a password manager marks secret
  (`x-kde-passwordManagerHint`) is left out. `clipboard:forget(i)`,
  `:clear_history()`, `:keep(n)`; restoring one is `clipboard:set_text`.
- Examples for the rest of a desktop: `examples/dock` (pinned and running
  applications, their windows focused in turn, one tooltip following the
  pointer), `examples/osd` (volume, and `genoma ipc osd show`),
  `examples/notifications` (a notification centre) and `examples/lock`
  (ext-session-lock with PAM, its own PAM file beside it). The kit's
  tooltip says it cannot live in a row of `g.each`, and how a list does
  it instead.
- `@genoma/spectrum`: the sound leaving the machine (or the microphone)
  as 64 logarithmic bands a channel, from Bioma's sinestesia-bands, now
  `genoma spectrum`: a process of its own, started by the first
  `spectrum:hold()` and stopped by the last `:release()`. A shader takes
  the bands as its values; `examples/effects` draws them.
- `backdrop = true` on a `g.shader`: it reads what its surface drew under
  it through `g_backdrop(p)`, 24 logical units beyond its edges too,
  drawn again only when that changes. `genoma:glass` (and
  `effects.glass` in the kit) is a pane that bends it at its rim, the
  colours parting there, frosted, tinted, its top edge lit.
- `backdrop_blur`: frosted glass inside the shell. What the surface drew
  under a flat node shows through it blurred, inside its rounded shape,
  whatever the compositor offers; re-blurred only when what is under it
  changes.
- `blur_radius`: a node and its subtree drawn blurred, after depth, the
  spread in logical units; nothing done at 0, and a blur at rest kept
  rather than drawn again (the subtree's texture is keyed by what it
  draws). See `examples/blur`.
- `shader.pointer` in every `g.shader`: where the pointer is from the
  node's corner, whether it is over the surface and whether a button is
  held. A shader that reads it takes the pointer and is drawn again as it
  moves; the others are not. `examples/effects` has a spotlight.
- `@genoma/session`, logind: `session.can` (each action "yes", "no",
  "challenge" or "na"), `suspend`, `hibernate`, `hybrid_sleep`, `reboot`,
  `power_off`, `preparing_for_sleep` and `preparing_for_shutdown`,
  `lock_requests` (loginctl lock-session), `lock_session`, and inhibitors:
  `session:inhibit(what, why, mode)` held until `:release()`, and the
  list of who holds what. A "delay" inhibitor on "sleep" with
  `preparing_for_sleep` locks before the machine sleeps.
- `@genoma/apps`: the applications the menu offers, read in the user's
  language with their actions; `apps:search` ranks by name, words,
  description and letters in order, the most used rising among equals
  (kept in `$XDG_STATE_HOME/genoma/apps.json`); `apps:launch` expands
  `%f`/`%u`/`%i`/`%c`/`%k`, opens a terminal for those that want one and
  starts them out of the shell's session; `apps:find` names the
  application of a window's class or a process. See `examples/launcher`.
- Keyboard navigation: `navigate = true` on a node lets Tab, Shift+Tab
  and the arrows walk its buttons and sliders, a ring (`focus_color`)
  round the focused one, Return and space press it; a focused slider takes
  Left and Right (the kit's steps by its `step`). Keys the walk leaves go
  to the focused node and up. Opt-in: interfaces without it behave as
  before.
- An inspector: `genoma ipc genoma tree` gives a running interface's
  surfaces and nodes (kind, role, id, text, where drawn, the properties
  set) as JSON, `genoma ipc genoma highlight <surface> <node>` outlines a
  node in magenta, and `examples/inspector` is a panel built on both. The
  IPC target `genoma` is Genoma's own: an interface's `g.ipc("genoma", …)`
  is no longer reached.
- `label_width` on the kit's list: a long label ends in an ellipsis.
- `docs/reference.md`, the API reference, generated by `genoma reference`
  from the node schema and the API's types; a test keeps it current and
  another keeps the types naming everything the runtime registers.
- `genoma types` prints the whole API as Luau types (`g`, every service,
  every node's input handlers), and `genoma types <dir>` writes them as a
  directory to alias `@genoma` to, with the kit's own sources, so
  luau-lsp checks an interface's requires. The kit's components export
  the types of what they take.
- A shader library in every `g.shader`, prefixed `g_`: gradient, simplex,
  cellular and value noise, fbm, smooth min and max, distance fields of
  circles, boxes and segments, antialiased coverage, colour helpers.
  Shaders that define their own names are unaffected.
- Built-in effects, `src = "genoma:noise"`, `"genoma:ripple"`,
  `"genoma:dissolve"`, `"genoma:vignette"` and `"genoma:grain"`, and
  `@genoma/kit/effects` to use them with named parameters. See
  `examples/effects`.
- `g.path`: any outline, from SVG path data (`d`) or a polygon
  (`points`), filled, stroked, dashed, with `join`, `cap` and `even_odd`.
- `combine_with`, `combine` and `combine_soft` on capsules: drawn as one
  shape with another capsule by id, joined (softly: metaballs), with it
  cut out, or where both are. See `examples/shapes`.
- `@genoma/kit`, a component kit with a neutral look: `button`,
  `toggle`, `slider`, `progress`, `menu`, `dropdown`, `tooltip`, `list`,
  `tabs`, `field` (a text field, its rim lit while it has the keys,
  optionally clearable) and `dialog` (a surface of its own, the rest
  dimmed), restyled
  live with `kit.theme.set`. See `examples/kit`.
- A `g.popup` written as a child of a node becomes a surface of its own
  anchored to that node, so a menu is written inside its button. Before,
  every popup had to be returned beside the surfaces with an `anchor`,
  which still works.
- `g.timing_default { … }`, which defines only the timing names not
  defined yet: what a library offers and a shell may retime.
- `g.list`, a keyed list for thousands of items: only the rows in view
  are mounted, every one `row_height` tall. It scrolls by itself (wheel
  steps glided to, touchpad followed and flung), brings a row into view
  with `reveal`, and reports its position to `on_scroll`. See
  `examples/list`, a run prompt over `/usr/bin`.
- `on_wheel` gets a third argument, `steps`: true when the movement came
  from a wheel's steps (a high-resolution wheel's fractions included),
  false for a touchpad's distance.
- `@genoma/compositor`: workspaces, windows and the focused window under
  niri, Hyprland or Umbriel, one model for all three, with
  `focus_workspace`, `focus_window` and `close_window`. Requiring it fails
  where none of them runs. `@genoma/niri` is unchanged.
- `examples/bar`: a classic top bar written against Genoma alone. It runs
  under niri, Hyprland and Umbriel.
- `g.field`, a line of text to type into: caret and selection by key and
  by pointer (double and triple click), word moves (Ctrl+arrows,
  Ctrl+BackSpace), undo and redo (Ctrl+Z, Ctrl+Shift+Z, Ctrl+Y) with typing
  undone a word at a time, Ctrl+A/C/X/V through the clipboard, horizontal
  scrolling under the caret, a placeholder, `secret` (dots, never copied),
  and input methods through `text-input-v3` (composition underlined at the
  caret). Props `placeholder`, `placeholder_color`, `selection_color`,
  `caret_color`, `focused`, `secret`; handlers `on_change(text)` and
  `on_submit(text)`; keys it leaves (Escape, Tab, Up, Down) reach `on_key`.
  `examples/prompt`.
- `keyboard` on `g.surface`: `"none"` (the default: only while a node
  catches), `"on_demand"` (when pressed) or `"exclusive"`.
- `g.popup`, a surface that opens beside a node of another one
  (`xdg_popup`): `anchor` (a node's `id`, or a function giving one), `side`,
  `align`, `gap`, `grab`, `present`, `on_dismiss`. The compositor flips or
  slides it to keep it on screen, and moves it when its anchor moves or its
  content changes size. Opened by a press or a key, it takes the keyboard and
  closes on a press elsewhere. `examples/bar` opens the date from the clock.
- Nodes take an `id` (a string), which is what a popup's anchor names.
- `@genoma/clipboard`, the clipboard without `wl-copy`/`wl-paste`, through
  `ext-data-control-v1`: `types` and `text` of every copy (text up to
  1 MiB), `changed` moving on each copy, the same text twice included;
  `clipboard:set_text(text)` and `clipboard:set(types, path)` to own the
  clipboard, kept after the program that copied before is gone;
  `clipboard:save(type, path)` to write the current copy to a file (a
  history of images); `clipboard:clear()`. `available` is false on a
  compositor without the protocol. The primary selection is not followed.
- This changelog, and a versioning policy in the README.

### Fixed

- `examples/bar` took a battery as charging when its state was
  "fully-charged", which UPower's service never says: "full".
- A full, still capsule (no `level` below 1, no wave) cut off what it drew
  past its own box: the part of a bud's bridge beyond it, by a row of
  pixels, and now a shape combined with another.
- A `full` surface whose `present` was false took the keyboard when a
  node in it caught. Asleep, a surface takes no keys. It goes on drawing,
  as before, so what is closing finishes leaving.
- A `full` surface naming no output was built for a size it did not have
  (its content function got no size) and never built again, so what was
  centred in it could be off screen. It is built again once the
  compositor gives its size.

## 0.1.2 — 2026-11-07

### Fixed

- A tilted subtree's content (rects, images, shaders, particles) turns with
  it. Clip and fade are measured before projection, and shader nodes and
  particle emitters take the subtree's transform.

## 0.1.1 — 2026-11-04

### Changed

- A surface that keeps moving redraws only what changed.
- What barely moves requests no frames.

## 0.1.0 — 2026-11-04

First release: everything Bioma's shell, lock screen and greeter need.

- `on_drag` is measured from where the pressed node was at the press, not
  from where it was last laid out (changed 2026-11-03, before the tag). A
  node that moves with its own drag places itself at press position plus the
  value given.
