# P3 Video — plan

*Planned 2026-12-21 with Akusen: GStreamer, not ffmpeg or libmpv. The viewer that comes after it is
called Fitocromo (his choice, the same day).*

Video in a Genoma interface: what the image and video viewer plays, what a preview shows, what an
animated wallpaper would be. It comes before the viewer app (the list, 18 December).

## What was checked first

- GStreamer 1.28 on this machine with `gst-plugin-va`: `vah264dec`, `vah265dec`, `vavp9dec`,
  `vaav1dec`, `vapostproc`, `playbin3`, `appsink`; `gst-libav` for software decoding.
- `vapostproc` hands out frames as **single-plane dmabufs**: `XR24`, `AR24`, `XB24`, `AR30`, with the
  GPU's tiled modifier (`0x0200000000082305` on the RX 9070). Probed with `videotestsrc ! vapostproc
  ! video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=XR24:<modifier>`.
- `genoma-render` already imports single-plane dmabufs of exactly those formats without a copy
  (`external.rs`, `texture_from_dmabuf_fd`), for Stroma's clients. So the zero-copy path needs no
  new import code: the video's colour conversion (YUV → RGB, BT.601/709 matrix and range) happens in
  `vapostproc` on the GPU, and Genoma draws an RGB picture as it draws a window.

## Shape

```
file/URI ─ playbin3 ─┬─ audio: autoaudiosink (PipeWire)
                     └─ video: vapostproc ─ appsink (DMABuf XR24:<modifier>)   ← zero copy
                               or videoconvert ─ appsink (RGBA, system memory) ← fallback
appsink thread ─ sample (dmabuf fd, size, modifier, pts) ─ calloop channel ─ main loop
main loop ─ import once per pool buffer (cached by its dmabuf) ─ External picture ─ draw
```

- **Where it lives**: a `video` module in the `genoma` crate (it needs the renderer's device to
  import into), the pipeline in `genoma-services` (`video.rs`, threads and GStreamer), the Luau
  binding in `genoma-script`. Rust bindings: `gstreamer`, `gstreamer-app`, `gstreamer-video`,
  `gstreamer-allocators` (the dmabuf fd of a memory).
- **The GPU it decodes on is the GPU that draws.** On a machine with two (his: RX 9070 and the 610M
  iGPU) VA must use the render node of Genoma's adapter, or the dmabuf lives on the wrong card. The
  pipeline is given a `GstVaDisplay` for that node (GStreamer names the elements of other nodes
  `varenderD129h264dec`; the context `gst.va.display.handle` chooses).
- **Formats offered** to `vapostproc` are the intersection of what it can write and what the
  renderer samples (`external::formats`, already listed per modifier). Nothing in common, or no VA
  at all (another GPU vendor without VA, a VM): the software path, `videoconvert` to RGBA in memory,
  uploaded as `External::Pixels`. Same API, a copy per frame.
- **Buffers**: a sample is held until the next one has been drawn, then dropped (its buffer returns
  to VA's pool). Each pool buffer is imported once and reused (keyed by the dmabuf's inode); a new
  size or format clears the cache.
- **Timing**: `appsink sync=true` lets the clock decide when a frame is due; the main loop only
  asks for a redraw when one arrives. A paused or hidden video costs nothing; a surface with no
  frame callbacks (not shown) pauses its videos unless told to go on (`background = true`).
- **Colour**: SDR first. HDR (PQ/HLG, `AR30`) later, through the same description path as clients'
  (`Renderer::describe`).

## API (Luau)

```lua
local player = g.player {
    src = "~/Videos/clip.mp4",      -- path or URI, a function to follow
    playing = true, loop = false, muted = false, volume = 1.0, rate = 1.0,
    background = false,             -- keeps playing while not shown
    on_ended = function() end, on_error = function(why) end,
}
player.position   -- seconds, followed while playing (at most 10 times a second)
player.duration   -- seconds, nil until known
player.size       -- { width, height }
player.state      -- "loading" | "playing" | "paused" | "ended" | "error"
player.tracks     -- audio and subtitle tracks, later (phase 3)
player:seek(seconds, { exact = false })   -- keyframe by default, exact for scrubbing a still
player:play() player:pause() player:toggle()

g.video { player = player, fit = "contain" | "cover" | "fill", radius = …, … }  -- a node, like g.image
```

One player can feed several nodes (the viewer's picture and its filmstrip). `g.image` stays for
stills; a video's poster frame for thumbnails comes from the thumbnail service (below).

## Phases

1. **Software path, end to end.** `g.player` + `g.video` on `videotestsrc` and on files, RGBA
   upload, play/pause/seek/loop/ended, position and duration. Headless test: a snapshot of a
   `videotestsrc` pattern at a known time; Luau API in `api.luau`, reference, CHANGELOG.
   *Built 2026-12-21* (`crates/genoma-script/src/video.rs`). Found on the way: `playbin`, not
   `playbin3` (closed while paused, playbin3 1.28 hung in its change to NULL); `videoflip
   video-direction=auto` as playbin's video filter, or a phone's portrait video lies on its side;
   frames reach the renderer through `genoma_render::Pictures` (`Host::pictures`), one buffer per
   player brought again each frame under a new key, the node's `src`
   `genoma:external/KEY/1/0,0,1,1/WxH` (the size lets `fit` place it). Measured: a 4K 30 fps HEVC
   file from a phone took about 1.5 cores in the copying path (debug build). Not yet: pausing a
   video no surface shows (`background`), which comes with phase 2.
2. **Zero copy.** `vapostproc` → dmabuf → the existing import; render-node matching; the format
   intersection; fallback when VA is missing or refuses. Measured: CPU and GPU for a 4K H.265 file,
   zero copy against the software path, on his desktop (both GPUs) and the laptop (NVIDIA: no VA
   in GStreamer's `va` plugin — `nvh264dec` gives CUDA memory, so the software path there unless
   `nvcodec` can export dmabuf; checked then, decided with him).
   *Built 2026-12-21.* Found on the way: the appsink must declare `VideoMeta` in its allocation
   answer or `vapostproc` refuses dmabufs; playbin's own converters must be off (`native-video`);
   `vapostproc video-direction=auto` ignores the file's orientation (1.28), so the tag is read on
   the sink pad and the turn set by name; the decoders of the other GPU are ranked out
   (`prefer_decoders`). A 4K 30 fps HEVC phone file: about 2% of a core without a copy, 180%
   copied (and the copy fell behind real time). A player no `g.video` reads rests
   (`Signal::subscriber_count`), `background = true` keeps it going. Not tried: a machine whose
   drawing GPU has no VA (the NVIDIA laptop), where the copying path is taken; HDR (the phone
   file is HLG and is shown as SDR without tone mapping, on both paths).
3. **Sound and control.** Audio through PipeWire (`autoaudiosink`), volume and mute; exact seek for
   scrubbing; rate; tracks (audio, subtitles) as far as the viewer needs.
   *Built 2026-12-21.* Sound was there from phase 1 (playbin's `autoaudiosink`, PipeWire);
   `rate` seeks again at the new rate (scaletempo keeps voices' pitch); audio and subtitle tracks
   from playbin's `n-audio`/`n-text` and their tags; subtitles through an appsink as `text-sink`,
   their markup taken off, handed to Luau as `subtitle` (playbin's overlay draws in memory and would
   take the frames off the GPU); a `.srt`/`.vtt`/`.ass` beside the video is loaded by itself. A
   setter must let go of the player's userdata before it sets a signal: the effects it wakes read
   the player again ("error borrowing userdata"). Measured, 4K file: 1× 2.08 s in 2 s, 2× 4.11 s.
   Not heard by a person yet (tests muted).
4. **Previews.** The thumbnail service learns videos: a frame at 10% of the length, written to the
   freedesktop thumbnail cache like the others, so Rizoma shows them. Hover-scrub (a frame at the
   pointer's place along the thumbnail) on the same player with exact seeks.
   *Thumbnails built 2026-12-21:* `genoma thumbnail IN OUT SIZE` (first named thumbnail-video) (`video::still`: playbin,
   video only, VA ranked out as the sandbox has no GPU, keyframe at 10%, videoflip auto), run by
   the thumbnail service for 20 video types before installed thumbnailers, in bubblewrap with
   Genoma's binary (when outside /usr) and GStreamer's registry bound read-only. 4K phone file:
   0.7 s; without the registry the sandbox rebuilt it each time (seconds).
   *Hover-scrub built 2026-12-21* in Rizoma (`ui/entry.luau`): one muted paused g.player per window,
   opened on hover, exact seeks spaced 80 ms, a primary line for the place; thumbnails >= 64 px.
5. **Then the app**: Fitocromo, the image and video viewer (its own plan, `Fitocromo/docs/plan.md`: the simple form for
   Rizoma's Space preview, growing into the full viewer; found in launchers as Media player, Image
   viewer, Video player).

## Packaging

`genoma` gains `gstreamer` and `gst-plugins-base` as dependencies, `gst-plugin-va` and `gst-libav`
as optional ones (hardware decoding; codecs outside the base set). Nothing changes for an interface
that does not play video: GStreamer is initialised only by the first `g.player`.

## Open questions for later (not blocking phase 1)

- Bioma: an animated wallpaper is motion with no data behind it — against "Movement means
  something" unless it is the person's own choice of picture. A design question for Bioma, not for
  Genoma.
- NVIDIA zero copy (phase 2).
