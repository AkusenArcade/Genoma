-- Genoma's Luau API: `require("@genoma")` and the services under it.
-- Printed by `genoma types` after the node types; `genoma reference` turns
-- it into the API reference. A test checks every name the runtime
-- registers is here.

-- ---- Values ------------------------------------------------------------------

-- What g.signal and g.state give: a value bindings follow.
export type Signal<T> = { value: T }

-- What g.computed gives: a value derived from signals, read as .value.
export type Computed<T> = { read value: T }

-- What g.animated gives: a number or "#rrggbbaa" that moves.
export type Animated = {
    -- Where it is now.
    read value: number | string,
    -- Where it is going.
    read target: number | string,
    -- a:set(value, "theme"): there over that timing entry, its curve or
    -- its spring (one redirected keeps its speed); without one, or with
    -- one that does not move, at once.
    set: (self: Animated, value: number | string, timing: string?) -> (),
}

-- Something running that can be stopped: a timer, a watch.
export type Stoppable = { stop: (self: Stoppable) -> () }

-- ---- Input and output --------------------------------------------------------

-- The part of a picture a g.video shows: fractions of it, and how many of
-- the screen's pixels one of its own takes there.
export type VideoView = { x: number?, y: number?, w: number?, h: number?, scale: number? }

-- A track of a g.player's sound or subtitles.
export type PlayerTrack = { index: number, language: string, title: string, codec: string }

-- What a g.player's file says of itself, each nil until it is known. cover:
-- the picture it carries, as a file's path (gone with the session).
export type PlayerTags = {
    title: string?, artist: string?, album: string?, album_artist: string?, genre: string?,
    track: number?, disc: number?, year: number?, cover: string?,
}

export type PictureTaken = {
    make: string?, model: string?, lens: string?, exposure: number?, aperture: number?,
    iso: number?, focal: number?, when: string?, latitude: number?, longitude: number?,
}

-- A still picture on the GPU (g.picture), shown by g.video nodes: decoded
-- once at its full size (up to the GPU's largest texture, 8192 a side or
-- more), upright and in sRGB, with copies at half, a quarter… down to 512,
-- the one drawn picked by the size it is seen at. Its first frame only, for
-- an animated file (g.image plays them); an SVG drawn 4096 on its longest
-- side.
export type Picture = {
    -- "empty" | "loading" | "ready" | "error".
    read state: string,
    -- Its file's own size, upright and turned, pixels (0 before it is read).
    read width: number,
    read height: number,
    -- Larger than a texture may be: decoded smaller than its own size.
    read reduced: boolean,
    -- More than one frame (GIF, WebP, APNG): only the first is shown here;
    -- g.image plays them.
    read animated: boolean,
    -- How a photograph was taken, from its EXIF: nil when it says nothing.
    -- exposure in seconds, focal in millimetres, when as the camera wrote
    -- it ("2026:08:08 13:25:27 +02:00"), latitude/longitude in degrees.
    read taken: PictureTaken?,
    read error: string,
    -- The file shown ("" when none).
    read src: string,
    -- What a g.video shows: the largest copy's source, nil before it is read.
    read frame: string?,
    -- Quarter turns clockwise, 0 to 3, of the view only: the file is not
    -- touched. Set, it is decoded again turned. `open` puts it back to 0.
    turn: number,
    -- Another file, or "" for none.
    open: (self: Picture, src: string) -> (),
    close: (self: Picture) -> (),
}

-- A place on a PDF's page: points (1/72 of an inch) from its top left
-- corner, as the page is seen.
export type PdfArea = { x: number, y: number, w: number, h: number }

-- Where a link or a line of the outline leads: a page of the document (and
-- how far down it, points, when it says), or an address out of it, as the
-- file writes it: look at what it is before opening it.
export type PdfLink = PdfArea & { page: number?, top: number?, address: string? }
export type PdfEntry = { title: string, level: number, page: number?, top: number?, address: string? }

-- Where the words asked for are on a page: a box for each line they lie on.
export type PdfPlace = { from: number, to: number, areas: { PdfArea } }

-- A PDF open (g.pdf). Pages are counted from 1 and measured in points,
-- turned and cropped as the file asks.
export type Pdf = {
    -- "empty" | "loading" | "ready" | "locked" (it asks for a password:
    -- open it again with one; `error` says when one was wrong) | "error".
    read state: string,
    read error: string,
    read src: string,
    -- How many pages, 0 until it is ready.
    read count: number,
    -- The title its author gave it, nil without one.
    read title: string?,
    -- Its outline in reading order, `level` from 0; empty without one.
    read outline: { PdfEntry },
    open: (self: Pdf, src: string, password: string?) -> (),
    close: (self: Pdf) -> (),
    -- A page's width and height, points (0, 0 until it is ready).
    size: (self: Pdf, page: number) -> (number, number),
    -- A page's source for a g.image, drawn on a thread as if the whole of
    -- it were `width` pixels wide (the screen's: the node's width by its
    -- surface's scale); nil until it is there. Followed: read it in a
    -- binding (`src = function() return pdf:page(3, 800) end`). At a new
    -- width the page as last drawn stands in until it is drawn again, so a
    -- zoom needs no more than the node's size. `part`, fractions of the
    -- page, draws that part alone: a page seen closer than a texture goes
    -- (8192 pixels a side) is drawn in parts, over the whole one.
    page: (self: Pdf, page: number, width: number, part: PdfArea?) -> string?,
    -- A page's links, and its text as a reader would copy it; nil until
    -- the page is read, followed.
    links: (self: Pdf, page: number) -> { PdfLink }?,
    text: (self: Pdf, page: number) -> string?,
    -- The text between two points, and the boxes behind it: `from` left
    -- out is the page's start, `to` its end (a choice over more pages).
    -- `unit` "word" or "line" takes them whole. nil when there is none, or
    -- the page is not read yet (then it is followed).
    select: (self: Pdf, page: number, t: {
        from: { x: number, y: number }?,
        to: { x: number, y: number }?,
        unit: string?,
    }?) -> { text: string, areas: { PdfArea } }?,
    -- Whether there is text under a point: for the pointer's shape.
    over: (self: Pdf, page: number, x: number, y: number) -> boolean,
    -- Looks for words in the whole document, off the loop, page after
    -- page: on_found for each page that has them, on_done with how many
    -- there are. Capitals and accents count for nothing; a line's end is a
    -- space. A new search, or "", ends the one before.
    find: (
        self: Pdf,
        text: string,
        on_found: ((page: number, places: { PdfPlace }) -> ())?,
        on_done: ((count: number) -> ())?
    ) -> (),
}

-- A video played (g.player), shown by g.video nodes.
export type Player = {
    -- "loading" | "playing" | "paused" | "ended" | "error".
    read state: string,
    read playing: boolean,
    -- Seconds, followed while it plays (ten times a second).
    read position: number,
    -- Seconds, nil until known.
    read duration: number?,
    -- The frame's size in pixels, turned as the file says; 0 before the first.
    read width: number,
    read height: number,
    -- Why it failed, when state is "error".
    read error: string,
    -- What a g.video shows: the newest frame, nil before the first.
    read frame: string?,
    muted: boolean,
    -- 1 is as loud as the file.
    volume: number,
    loop: boolean,
    -- 0.25 to 4; voices keep their pitch.
    rate: number,
    -- The file's own words: a song's title, artist, album, cover.
    read tags: PlayerTags,
    -- The tracks of sound, as their tags name them (from 1), and the one
    -- heard (0 before any is known).
    read audio_tracks: { PlayerTrack },
    audio_track: number,
    -- Subtitles: the file's own, or a file beside it named as it is
    -- (film.mkv, film.srt), or `subtitles` given; subtitle_track 0 is off.
    read subtitle_tracks: { PlayerTrack },
    subtitle_track: number,
    -- The subtitle line due now, as text ("" between lines): drawn by the
    -- interface, in its own type, over the picture.
    read subtitle: string,
    play: (self: Player) -> (),
    pause: (self: Player) -> (),
    toggle: (self: Player) -> (),
    -- p:seek(seconds, { exact = true }): to the keyframe before by default
    -- (fast); exact reaches the very frame (scrubbing a still).
    seek: (self: Player, seconds: number, options: { exact: boolean? }?) -> (),
    -- n frames on (1 by default), or back when negative: paused there.
    step: (self: Player, n: number?) -> (),
    -- The frame shown, written to `path` as a PNG (decoded again on a
    -- thread); done(why) after, why nil when it was written.
    still: (self: Player, path: string, done: ((why: string?) -> ())?) -> (),
    -- p:open(src, { subtitles = path }): another video in the same player.
    open: (self: Player, src: string, options: { subtitles: string? }?) -> (),
    -- p:queue(src): what plays after this one with no silence between, an
    -- album's next song; nil for nothing. Taken a little before the end
    -- (then it can no longer be changed), and told by on_next(src) when it
    -- is heard: tags, position and duration are its own from there.
    -- on_ended comes only when nothing was queued. Not with `loop`.
    queue: (self: Player, src: string?) -> (),
    -- p:close(): stopped and its frames let go; open plays again.
    close: (self: Player) -> (),
}

export type Process = {
    read running: boolean,
    -- The exit status once it has ended, else nil.
    read exit_code: number?,
    -- p:write("text"): to its standard input, as given.
    write: (self: Process, text: string) -> (),
    -- p:close_input(): its standard input ends.
    close_input: (self: Process) -> (),
    -- p:kill(): the exit still comes through on_exit.
    kill: (self: Process) -> (),
    -- p:signal(2): a signal by number, for a program that ends cleanly on
    -- one. The exit still comes through on_exit.
    signal: (self: Process, number: number) -> (),
    -- p:stop(): its lines and its exit are no longer heard.
    stop: (self: Process) -> (),
}

export type WatchedFile = {
    -- The content, nil while the file does not exist; a binding that reads
    -- it follows the file.
    read text: string?,
    read path: string,
    -- f:write(text, { mode = "600" }): atomically, through a file beside it
    -- and a rename. It keeps the permissions of the file it replaces (a
    -- private file stays private); `mode`, octal, sets them.
    write: (self: WatchedFile, text: string, options: { mode: string? }?) -> (),
    -- f:read(): read again now, and the content: /proc and /sys say
    -- nothing when they change, so a sampler asks.
    read: (self: WatchedFile) -> string?,
    stop: (self: WatchedFile) -> (),
}

-- size (bytes) and modified (seconds since 1970) with `details = true`.
export type FolderEntry = { name: string, path: string, dir: boolean, size: number?, modified: number? }

export type Folder = {
    -- By name, hidden ones left out; empty while the folder does not exist.
    -- A binding that reads it follows the folder.
    read entries: { FolderEntry },
    read path: string,
    stop: (self: Folder) -> (),
}

export type DirectoryEntry = {
    -- For showing; a name that is not UTF-8 has its odd bytes replaced.
    name: string,
    -- Byte for byte, for opening.
    path: string,
    -- Found below the folder (`deep`): the way to it from there ("a/b").
    within: string?,
    -- What the attribute asked for says of it.
    attribute: string?,
    dir: boolean,
    -- A symbolic link; the rest is what it points at.
    link: boolean,
    -- A link to nothing.
    broken: boolean,
    hidden: boolean,
    executable: boolean,
    -- Bytes; 0 for a folder.
    size: number,
    -- Seconds since 1970.
    modified: number,
    -- "image/png", as @genoma/mime has it. What the name leaves open is
    -- told from the content a moment after the folder is shown.
    mime: string,
}

export type Directory = {
    -- How many entries are shown. A binding that reads it follows the
    -- folder, a rename too.
    read count: number,
    -- How many there are, the hidden and the filtered out too.
    read total: number,
    -- The folder shown: the one asked for, once it is read.
    read path: string,
    -- The folder asked for is being read; the one before is shown still.
    read loading: boolean,
    -- Being read again, asked by `reload`: over a network it can take long.
    read refreshing: boolean,
    -- Why it could not be read, in words ("not found", "permission
    -- denied", "not a folder"), or nil.
    read error: string?,
    -- With `deep`: the folders below are being looked in still; more was
    -- found there than is kept (10 000).
    read searching: boolean,
    read capped: boolean,
    -- The entry at a place, from 1, or nil.
    at: (self: Directory, index: number) -> DirectoryEntry?,
    slice: (self: Directory, first: number, last: number) -> { DirectoryEntry },
    -- The paths from a place to another; all of them.
    paths: (self: Directory, first: number?, last: number?) -> { string },
    -- An entry's place, or nil when it is not shown.
    index: (self: Directory, path: string) -> number?,
    -- Read whole again: for a filesystem that tells nobody when it changes.
    reload: (self: Directory) -> (),
    stop: (self: Directory) -> (),
}

export type Socket = {
    read connected: boolean,
    -- s:send("text\n"): as given; a line-delimited peer wants the newline.
    send: (self: Socket, text: string) -> (),
    close: (self: Socket) -> (),
}

export type HttpRequest = {
    -- r:cancel(): its answer goes unheard. A request already sent still
    -- reaches the server.
    cancel: (self: HttpRequest) -> (),
}

export type HttpResponse = {
    -- The status, or 0 when there was no answer (see `error`).
    status: number,
    -- 2xx.
    ok: boolean,
    -- The body's bytes (g.json.decode(r.body) for JSON).
    body: string,
    -- By lower-case name; several of one name joined with ", ".
    headers: { [string]: string },
    -- Why there is no answer: the name not found, refused, timed out, TLS.
    error: string?,
}

export type Server = {
    -- The port listened on: the system's choice when asked for 0.
    read port: number,
    close: (self: Server) -> (),
}

export type ServedRequest = {
    method: string,
    -- Decoded: "/callback".
    path: string,
    -- The query's pairs, decoded ("+" a space).
    query: { [string]: string },
    -- By lower-case name.
    headers: { [string]: string },
    body: string,
}

-- What a `later = true` method's `call` gets last (g.dbus.serve): the
-- answer it gives when it can, once.
export type DbusAnswer = {
    -- answer:reply(…): the values, in the signature `returns` gives.
    reply: (self: DbusAnswer, ...any) -> (),
    -- answer:fail(name, message): an error back to the caller.
    fail: (self: DbusAnswer, name: string, message: string?) -> (),
    -- answer:answered(): whether it was replied to or failed.
    answered: (self: DbusAnswer) -> boolean,
}

export type Served = {
    -- obj:emit(interface, signal, …): the arguments in the signature the
    -- description gives that signal.
    emit: (self: Served, interface: string, signal: string, ...any) -> (),
    -- obj:changed(interface, { "PlaybackStatus", … }): PropertiesChanged,
    -- with each one's value now.
    changed: (self: Served, interface: string, names: { string }) -> (),
    -- obj:close(): off the bus, its name let go.
    close: (self: Served) -> (),
}

export type WebSocket = {
    -- "connecting", "open", "closing" or "closed".
    read state: string,
    -- ws:send(text), or ws:send(bytes, { binary = true }).
    send: (self: WebSocket, data: string, options: { binary: boolean? }?) -> (),
    -- ws:close(code, reason): the closing handshake (1000 by default);
    -- on_close follows once the other side answers.
    close: (self: WebSocket, code: number?, reason: string?) -> (),
}

export type Pty = {
    read pid: number,
    read running: boolean,
    -- The exit code once it has ended (128 plus the signal for one killed
    -- by a signal).
    read exit_code: number?,
    -- p:write(bytes): as typed or pasted; what the terminal cannot take at
    -- once waits, in order.
    write: (self: Pty, data: string) -> (),
    -- p:resize { cols, rows, width, height }: the program is told.
    resize: (self: Pty, size: { cols: number, rows: number, width: number?, height: number? }) -> (),
    -- p:foreground(): the program the terminal is given to now.
    foreground: (self: Pty) -> { pid: number, name: string? }?,
    -- p:cwd(): its folder, else the shell's.
    cwd: (self: Pty) -> string?,
    -- p:signal(2): to the program in the foreground.
    signal: (self: Pty, number: number) -> (),
    -- p:stop(): hung up, as a closed terminal window is.
    stop: (self: Pty) -> (),
}

export type Terminal = {
    -- Grows whenever the screen may have changed: a binding that reads it
    -- follows the screen.
    read changed: number,
    -- The bytes the program has written, all told: read with `changed`,
    -- how fast it writes.
    read received: number,
    read cols: number,
    read rows: number,
    -- Lines are counted from the grid's first, and keep their number while
    -- the history grows and drops old ones: the first still kept, the
    -- screen's first and its last.
    read first_line: number,
    read screen_line: number,
    read last_line: number,
    -- t:line(n): its text without the blanks at its end; nil once dropped.
    line: (self: Terminal, n: number) -> string?,
    lines: (self: Terminal, first: number, last: number) -> { string },
    -- t:wrapped(n): the line goes on into the next (cut by the width).
    wrapped: (self: Terminal, n: number) -> boolean,
    -- t:cursor(): where it is, whether it is shown, and the shape the program
    -- asked for (DECSCUSR): "block", "beam" or "underline"; the character it
    -- is on ("" on a blank) and whether that takes two columns. Read with
    -- t.changed to follow it.
    cursor: (self: Terminal) -> { line: number, column: number, shown: boolean, shape: string, text: string, wide: boolean },
    -- t:mark(id): the line a mark (on_mark's id) is on now: it moves with
    -- its text when the lines rewrap; nil once it has left the history.
    mark: (self: Terminal, id: number) -> number?,
    forget: (self: Terminal, id: number) -> (),
    -- t:row(n): the view's row line n is drawn on, from 0; nil out of view.
    row: (self: Terminal, n: number) -> number?,
    -- t:span(first, last): the top and bottom rows of the part of those
    -- lines in view; nil when none is.
    span: (self: Terminal, first: number, last: number) -> (number?, number?),
    -- t:line_at(row): the line a row of the view shows.
    line_at: (self: Terminal, row: number) -> number?,
    -- t:hide { { first, last }, … }: lines the view leaves out (a folded
    -- output); the rows above take their place.
    hide: (self: Terminal, ranges: { { number } }) -> (),
    -- t:reveal(n): the view scrolled so line n is in it.
    reveal: (self: Terminal, n: number) -> (),
    -- What the view shows: the line at its top, how far back it is
    -- scrolled, a cell's size in logical units, the cells.
    view: (self: Terminal) -> { first: number, offset: number, cell_width: number, cell_height: number, cols: number, rows: number },
    -- t:scroll(lines): back into the history (positive) or forward;
    -- t:scroll() to the bottom.
    scroll: (self: Terminal, lines: number?) -> (),
    -- What the program asked of the terminal: alt_screen, show_cursor,
    -- app_cursor, bracketed_paste, focus_in_out, the mouse's and the kitty
    -- keyboard protocol's modes.
    modes: (self: Terminal) -> { [string]: boolean },
    -- t:key(name, text, mods): a key from on_key, sent as the program asked
    -- (xterm's bytes or the kitty protocol's); false when it sends nothing.
    key: (self: Terminal, name: string, text: string?, mods: { [string]: boolean }?) -> boolean,
    focus: (self: Terminal, on: boolean) -> (),
    -- t:select(kind, column, row, right): a selection begun at a cell of
    -- the view, kind "char", "word", "line" or "block"; `right`: on the
    -- cell's right half. t:select(nil) takes it away.
    select: (self: Terminal, kind: string?, column: number?, row: number?, right: boolean?) -> (),
    select_to: (self: Terminal, column: number, row: number, right: boolean?) -> (),
    -- The selection's text; nil with nothing selected.
    selected: (self: Terminal) -> string?,
    -- t:mouse(event, button, column, row, mods): a pointer event at a cell
    -- of the view ("press", "release", "move", "wheel"; button 0 left,
    -- 1 middle, 2 right, 3 none, 64/65 the wheel), told to the program when
    -- it asked for them (SGR's form, else xterm's). False when it did not,
    -- or Shift is held: the pointer is the terminal's then.
    mouse: (self: Terminal, event: string, button: number, column: number, row: number, mods: { [string]: boolean }?) -> boolean,
    write: (self: Terminal, data: string) -> (),
    -- t:paste(text): inside the program's brackets when it asked for them.
    paste: (self: Terminal, text: string) -> (),
    -- t:resize { cols, rows, width, height }: a view resizes it by itself.
    resize: (self: Terminal, size: { cols: number, rows: number, width: number?, height: number? }) -> (),
    -- t:palette { colours = { 16 }, foreground, background, cursor,
    -- selection, selection_alpha }: what programs are told when they ask,
    -- and what the selection is tinted with.
    palette: (self: Terminal, p: { colours: { string }?, foreground: string?, background: string?, cursor: string?, selection: string?, selection_alpha: number? }) -> (),
}

export type Output = {
    name: string,
    description: string,
    make: string,
    model: string,
    -- Logical units, once the compositor has said.
    width: number?,
    height: number?,
}

export type DesktopEntry = {
    id: string,
    name: string,
    generic_name: string?,
    comment: string?,
    icon: string?,
    exec: string?,
    startup_class: string?,
    path: string?,
    terminal: boolean,
    keywords: { string },
    categories: { string },
    -- What it offers beside starting (`Actions=`), each with its command.
    actions: { { id: string, name: string, icon: string, exec: string } },
    file: string,
}

-- ---- Sessions: PAM and greetd ------------------------------------------------

export type Auth = {
    -- auth:respond(text): the answer to the prompt PAM is waiting on.
    respond: (self: Auth, text: string) -> (),
    -- auth:cancel(): ends it at the prompt it waits on.
    cancel: (self: Auth) -> (),
}

export type Greetd = {
    -- Whether greetd is there to talk to: a greeter run outside greetd has
    -- no $GREETD_SOCK.
    read available: boolean,
    -- greetd:create_session("user"): the login begins; auth messages follow.
    create_session: (self: Greetd, user: string) -> (),
    -- greetd:respond(text): the answer to the last auth message; nil only
    -- acknowledges an informational one.
    respond: (self: Greetd, text: string?) -> (),
    -- greetd:start_session({ "niri-session" }, { "XDG_SESSION_TYPE=wayland" })
    start_session: (self: Greetd, command: { string }, env: { string }?) -> (),
    cancel_session: (self: Greetd) -> (),
    close: (self: Greetd) -> (),
}

-- ---- The surfaces ------------------------------------------------------------

export type Edge = "top" | "bottom" | "left" | "right"

-- g.surface { … }: a layer surface and the node it shows. The content is a
-- node, or a function(output, size) giving one for each output.
export type Surface = {
    -- The edges it is held to; none centres it.
    anchor: (Edge | { Edge })?,
    margin: { top: number?, right: number?, bottom: number?, left: number? }?,
    -- "lock": a lock screen's, made per output while @genoma/lock holds the
    -- session.
    layer: ("background" | "bottom" | "top" | "overlay" | "lock")?,
    -- One output by name; outputs = "all" makes one on each.
    output: string?,
    outputs: "all"?,
    -- Keep windows clear of it: true for its size, a number for a strip.
    reserve: (boolean | number | (() -> boolean | number) | ((output: string?) -> boolean | number))?,
    -- Its output's size whatever its content.
    full: boolean?,
    -- Over what other surfaces keep for themselves.
    above_zones: boolean?,
    namespace: string?,
    -- When it takes the keyboard without a node catching.
    keyboard: ("none" | "on_demand" | "exclusive")?,
    -- Whether it is there now, on each output.
    present: ((() -> boolean) | ((output: string?) -> boolean))?,
    fluid: boolean?,
    [number]: any,
}

-- g.popup { … }: a surface beside a node of another one, over everything.
-- Written as a child of a node, it opens beside that node.
export type Popup = {
    -- The node it opens beside, by id (or a function giving one).
    anchor: (string | () -> string)?,
    -- "top", "bottom" (the default), "left" or "right".
    side: string?,
    -- "start", "center" (the default) or "end".
    align: string?,
    gap: number?,
    -- Whether it takes the keyboard and closes on a press outside.
    grab: boolean?,
    -- Moved from where its side and alignment put it, { x, y } logical
    -- units right and down (or a function giving it). A `move_window`
    -- node inside lets the hand drag it further, until it closes.
    offset: ({ x: number, y: number } | () -> { x: number, y: number })?,
    present: (() -> boolean)?,
    -- A press outside, or the compositor closing it.
    on_dismiss: (() -> ())?,
    [number]: any,
}

-- g.drag_picture { … }: what is seen under the pointer while something is
-- dragged out of the interface (`drag_files`, `drag_text`); one of them,
-- beside the surfaces. Its content is drawn live.
export type DragPicture = {
    -- Where its corner is, from the pointer, logical units (12, 12).
    x: number?,
    y: number?,
    [number]: any,
}

export type WindowSurface = {
    -- Its title, or a function giving it as it changes.
    title: (string | () -> string)?,
    -- What the compositor's rules match, as a program's id ("genoma").
    app_id: string?,
    -- The size it asks for first (640 × 480); the compositor may give
    -- another, and its content is laid out across what it gives.
    width: number?,
    height: number?,
    -- What it adds to its own size now, { w, h } (a keypad opened under its
    -- content): followed as it changes, over the size it has, by hand or
    -- its own; nil leaves the size as it is. Only a floating window's size
    -- is its own, and not every compositor tells a window it is tiled:
    -- answer nil while compositor.windows says it does not float, and lay
    -- the content out inside. Never while it is maximized or on the whole
    -- screen: Hyprland says so of every window, and so keeps its size.
    extend: (() -> { w: number?, h: number? }?)?,
    -- { width, height }
    min: { number }?,
    max: { number }?,
    present: (() -> boolean)?,
    -- The compositor asks to close it. With this, it is only told, and
    -- goes when `present` lets it go; without, it closes itself for good.
    on_close: (() -> ())?,
    -- On the whole screen, or a function saying when: asked of the
    -- compositor each time the answer changes (true before it opens, it
    -- opens there). The compositor may refuse or end it on its own.
    fullscreen: (boolean | () -> boolean)?,
    -- The compositor put it on the whole screen or took it off (its own
    -- key, a refusal): `fullscreen` follows it here, or it is asked again
    -- only when its own answer next changes.
    on_fullscreen: ((on: boolean) -> ())?,
    -- How many of the screen's pixels a logical unit is (1, 1.25, 2): told
    -- as it opens and whenever that changes. For what is drawn at a size
    -- of one's own: a g.pdf's page.
    on_scale: ((scale: number) -> ())?,
    -- Another program's window it opens over, by the handle that program
    -- exported ("wayland:<handle>", as a portal is given it): named
    -- before its first commit (xdg-foreign). `x11:` handles are ignored.
    -- A function is read each time the window opens: one window, shown
    -- again and again, can belong to a different program each time.
    parent: (string | () -> string?)?,
    -- A dialog (xdg-dialog-v1): floated by the compositors that read it,
    -- with a parent or without; `modal`, its parent waits on it.
    dialog: boolean?,
    modal: boolean?,
    [number]: any,
}

-- ---- g -----------------------------------------------------------------------

-- g.colour: arithmetic on "#rrggbb[aa]", as Qt does it (HSL, HSV,
-- rounding), so a theme derives its colours once and in one way. Every
-- colour it gives back is "#rrggbbaa".
export type Colour = {
    -- g.colour.parse("#7aa2f7") → { r, g, b, a }, 0 to 1; nil if not a colour.
    parse: (hex: string) -> { r: number, g: number, b: number, a: number }?,
    -- g.colour.format(r, g, b, a?) or g.colour.format({ r, g, b, a }).
    format: (r: number | { r: number, g: number, b: number, a: number? }, g: number?, b: number?, a: number?) -> string,
    -- g.colour.hsl("#…") → hue (-1 for a grey), saturation, lightness, alpha; 0 to 1.
    hsl: (hex: string) -> (number, number, number, number),
    hsla: (h: number, s: number, l: number, a: number?) -> string,
    -- g.colour.hsv("#…") → hue (-1 for a grey), saturation, value, alpha.
    hsv: (hex: string) -> (number, number, number, number),
    hsva: (h: number, s: number, v: number, a: number?) -> string,
    -- g.colour.alpha("#…", 0.5): the same colour at that opacity.
    alpha: (hex: string, a: number) -> string,
    -- g.colour.mix(a, b, 0.25): a quarter of the way from a to b.
    mix: (a: string, b: string, t: number) -> string,
    -- Lightness or saturation moved by an amount, negative to lower it.
    lighten: (hex: string, amount: number) -> string,
    saturate: (hex: string, amount: number) -> string,
    -- g.colour.lift("#…", 0.05, dark): away from the background's side,
    -- lighter on a dark theme (the default), darker on a light one.
    lift: (hex: string, amount: number, dark: boolean?) -> string,
    -- Rec. 709 weights on the encoded channels: below 0.5 reads as dark.
    luma: (hex: string) -> number,
    -- WCAG relative luminance, and the contrast ratio of two colours (1 to 21).
    luminance: (hex: string) -> number,
    contrast: (a: string, b: string) -> number,
}

export type Timing = {
    duration: number?,
    curve: { number }?,
    delay: number?,
    spring: { stiffness: number?, damping: number?, mass: number? }?,
}

export type G = {
    -- Lays its children out in a row or a column; draws nothing itself.
    box: (t: Node) -> Node,
    -- A box that draws: fill, rim, shadow, gradients, radius, blur.
    capsule: (t: Node) -> Node,
    -- A text in a font, size, weight and colour; wraps or ends in an ellipsis.
    text: (t: Node) -> Node,
    -- An SVG icon by name (looked up in g.icon_dir) or by path, painted in `color`.
    icon: (t: Node) -> Node,
    -- A picture from a file, fitted to its box.
    image: (t: Node) -> Node,
    -- A g.player's frames or a g.picture (`player`), fitted to its box:
    -- `fit` is "contain" unless said. One can be shown by several. `view`
    -- (a table, or a function giving one) is the part seen, fractions of
    -- the picture (x, y, w, h; the whole by default): zoom and pan are a
    -- view, never decoded again. Its `scale`, how many of the screen's
    -- pixels one of the picture's takes, picks a g.picture's copy; without
    -- it, a box of numbers says it.
    video: (t: Node & { player: Player | Picture, view: (VideoView | () -> VideoView)? }) -> Node,
    -- A quadratic Bézier with a width, grown along its length.
    thread: (t: Node) -> Node,
    -- Particles born at a rate, toward a heading or to a point.
    emitter: (t: Node) -> Node,
    -- A rectangle drawn by a WGSL `shade` of one's own (`src`), or a
    -- built-in effect (`src = "genoma:noise"`).
    shader: (t: Node) -> Node,
    -- A line of text to type into.
    field: (t: Node) -> Node,
    -- Any outline: `d` (SVG path data) or `points`, drawn on the GPU.
    path: (t: Node) -> Node,
    -- A terminal's grid (`terminal`, a g.terminal) in a monospace `font`
    -- at `size`: as many cells as fit its box, the terminal resized to
    -- them; backgrounds, box drawing and blocks drawn as shapes; each row
    -- shaped once while it stays the same.
    terminal_view: (t: Node) -> Node,
    -- An SVG document as nodes: `src` (a file, relative to the interface)
    -- or `source` (the text), fitted into `width` × `height` (its own size
    -- by default; numbers or bindings) with its aspect kept; `color` is what currentColor
    -- becomes (a value or a binding), or with `gradient_top` and
    -- `gradient_bottom` the 165° gradient `g.icon` paints, across the whole
    -- document; `parts` gives the elements with those ids props of their
    -- own (values, bindings, `transition`).
    -- Groups are boxes with `affine` and `opacity`, shapes `path` nodes.
    -- Other keys are the root box's.
    svg: (t: Node & { src: string?, source: string?, parts: { [string]: Node }? }) -> Node,
    -- A row per item, kept by key.
    each: <T>(t: Each<T>) -> Node,
    -- A keyed list that scrolls, mounting only the rows in view.
    list: <T>(t: List<T>) -> Node,
    surface: (t: Surface) -> Surface,
    popup: (t: Popup) -> Popup,
    drag_picture: (t: DragPicture) -> DragPicture,
    -- A window the compositor manages as a program's: tiled, in alt-tab.
    window: (t: WindowSurface) -> WindowSurface,

    -- g.signal(value): a value bindings follow, made anew by each load.
    signal: <T>(value: T) -> Signal<T>,
    -- g.state("key", initial): a signal kept across reloads by its key.
    state: <T>(key: string, initial: T) -> Signal<T>,
    -- g.computed(fn): a value derived from what fn reads, read as .value.
    computed: <T>(f: () -> T) -> Computed<T>,
    -- g.animated(value): a number or colour moved by :set over a timing.
    animated: (value: number | string) -> Animated,
    -- g.effect(fn): runs now and whenever what it read changes; stopped
    -- with the load.
    effect: (f: () -> ()) -> (),
    -- g.watch(source, handler): handler(value) now and whenever what source
    -- read changes. Only the source is tracked.
    watch: <T>(source: () -> T, handler: (value: T) -> ()) -> (),
    -- g.untracked(fn): its results, all of them, without what it read
    -- becoming a dependency of the binding around it.
    untracked: <T...>(f: () -> T...) -> T...,
    -- g.batch(fn): the signals fn sets are heard once it returns.
    batch: (f: () -> ()) -> (),
    -- g.lasting(fn): what fn makes belongs to the load, not to the binding
    -- or effect running now.
    lasting: <T>(f: () -> T) -> T,
    -- g.cleanup(fn): fn runs when what is being made now is disposed.
    cleanup: (f: () -> ()) -> (),
    -- g.map(items, key, make): things made once per key.
    map: <T, U>(items: () -> { T }, key: (T) -> string | number, make: (item: () -> T, index: () -> number) -> U) -> () -> { U },

    -- g.timing { name = { duration, curve, delay } or { spring }, … }: the
    -- one place a duration is written.
    timing: (set: { [string]: Timing }) -> (),
    -- g.timing_default { … }: only the names not defined yet.
    timing_default: (set: { [string]: Timing }) -> (),
    -- g.crossing("theme", fn): what fn changes reaches every binding once,
    -- and the colours they set cross over that timing.
    crossing: (timing: string, f: () -> ()) -> (),

    -- g.timer { every = seconds, on_tick = fn }. With `beat = true` the ticks
    -- fall on the beat `fps` keeps, at most sixty a second: for a simulation
    -- stepped by the script, whose motion is then drawn evenly and in the
    -- same frames as the rest.
    timer: (t: { every: number, beat: boolean?, on_tick: () -> () }) -> Stoppable,
    -- g.after(seconds, fn): once, later.
    after: (seconds: number, f: () -> ()) -> Stoppable,
    -- g.now(): seconds since the interface loaded.
    now: () -> number,
    -- g.process { command, on_line, on_error_line, on_exit, env, cwd }.
    process: (t: {
        command: { string },
        on_line: ((line: string) -> ())?,
        on_error_line: ((line: string) -> ())?,
        on_exit: ((code: number) -> ())?,
        env: { [string]: string }?,
        cwd: string?,
    }) -> Process,
    -- g.player { src, playing = true, loop, muted, volume, rate, subtitles,
    -- background, on_ended, on_error }: a video (a path, `~/` and `$NAME/` expanded, or
    -- a URI) played by GStreamer with its sound, turned as the file says.
    -- Decoded on the GPU that draws and read there without a copy where
    -- VA can; else copied. Paused, its first frame is shown. While no
    -- g.video shows it, it rests where it was (its state unchanged) unless
    -- `background` keeps it playing for its sound. Stopped with the block
    -- that made it.
    -- g.picture { src, turn }: a still picture on the GPU, decoded on a
    -- thread of its own (a path, `~/` and `$NAME/` expanded, or a file://
    -- URI): PNG, JPEG, WebP, GIF, TIFF, BMP, JPEG XL, HEIC, AVIF, SVG, cameras' raw files. Let go
    -- with the block that made it.
    picture: (t: { src: string?, turn: number? }) -> Picture,
    -- g.pdf { src, password, keep = 128 }: a PDF, read and drawn on threads
    -- of its own (a path, `~/` and `$NAME/` expanded, or a file:// URI).
    -- Pages no longer looked at stay on the GPU up to `keep` megabytes. Let
    -- go with the block that made it. Reading only: forms, signatures and
    -- writing are not here.
    pdf: (t: { src: string?, password: string?, keep: number? }) -> Pdf,
    player: (t: {
        src: string?,
        playing: boolean?,
        loop: boolean?,
        muted: boolean?,
        volume: number?,
        rate: number?,
        subtitles: string?,
        background: boolean?,
        on_ended: (() -> ())?,
        on_next: ((src: string) -> ())?,
        on_error: ((why: string) -> ())?,
    }) -> Player,
    -- g.file { path, watch = true }: read now and whenever it changes.
    file: (t: { path: string, watch: boolean? }) -> WatchedFile,
    -- g.folder { path, watch = true, hidden = false, details = false }: what
    -- is in a folder, followed; hidden keeps dot-files, details adds size
    -- and modified to each entry.
    folder: (t: { path: string, watch: boolean?, hidden: boolean?, details: boolean? }) -> Folder,
    -- g.directory { path, sort = "name", … }: a folder for a file manager:
    -- read, sorted and filtered off the loop, followed, and handed out a
    -- window at a time (g.list's count and item). Each option is a value
    -- or a function, followed: path moves it to another folder, the others
    -- show the same one differently. Names sort as people do (no case, no
    -- accents, "2" before "10"), the hidden ones together before the others.
    directory: (t: {
        path: string | () -> string,
        hidden: (boolean | () -> boolean)?,
        sort: ("name" | "size" | "modified" | "type" | () -> string)?,
        descending: (boolean | () -> boolean)?,
        -- true
        folders_first: (boolean | () -> boolean)?,
        -- Only names containing it.
        filter: (string | () -> string)?,
        -- With a filter, what is in the folders below too, as it is found:
        -- this folder's own first, then the nearest. Links are not followed,
        -- hidden folders only with `hidden`, networks not gone into.
        deep: (boolean | () -> boolean)?,
        -- A user extended attribute read with each entry ("user.app.label"),
        -- followed too; not on a network.
        attribute: (string | () -> string)?,
        -- What is known of those that have none, by path: for disks without
        -- attributes.
        known: ({ [string]: string } | () -> { [string]: string })?,
        -- Only what the attribute says this of; with `deep`, below too.
        only: (string | () -> string?)?,
        -- Only files of these kinds, as a file chooser's filter names them:
        -- globs ("*.png", without case) and MIME types ("image/png", which
        -- takes its subtypes too, or "image/*"). Folders always show.
        kinds: ({ string } | () -> { string }?)?,
        -- true: followed as it changes.
        watch: boolean?,
    }) -> Directory,
    -- g.socket { path, on_line, on_close }: a Unix socket, its input as
    -- lines. g.socket { host, port, on_open, on_line, on_close }: the same
    -- over TCP, connected off the loop; on_close(error) says why, when it
    -- never opened or broke.
    socket: (t: {
        path: string?,
        host: string?,
        port: number?,
        on_open: (() -> ())?,
        on_line: ((line: string) -> ())?,
        on_close: ((error: string?) -> ())?,
    }) -> Socket,
    -- g.websocket { url, protocols, headers, on_open, on_message, on_close }:
    -- ws:// or wss:// (the server checked against the system's
    -- certificates). The name, the connection and the handshakes happen
    -- off the loop; once open it is read on the loop like any socket.
    -- on_message(data, binary); on_close(code, reason): the other side's,
    -- or 1006 and why when it never opened or broke.
    websocket: (t: {
        url: string,
        protocols: { string }?,
        headers: { [string]: string }?,
        on_open: (() -> ())?,
        on_message: ((data: string, binary: boolean) -> ())?,
        on_close: ((code: number, reason: string) -> ())?,
    }) -> WebSocket,
    -- g.pty { command, cwd, env, cols, rows, width, height, on_data,
    -- on_exit }: a program on a pseudo-terminal of its own, as a terminal
    -- emulator runs a shell (the user's $SHELL when no command is given).
    -- It leads a session whose controlling terminal this is; it gets
    -- TERM=xterm-256color and COLORTERM=truecolor, and not GENOMA_IPC or
    -- GENOMA_NO_RELOAD.
    -- on_data(bytes) as it writes them, read without the loop waiting;
    -- on_exit(code) after the last of them.
    pty: (t: {
        command: { string }?,
        cwd: string?,
        env: { [string]: string }?,
        cols: number?,
        rows: number?,
        width: number?,
        height: number?,
        on_data: ((data: string) -> ())?,
        on_exit: ((code: number) -> ())?,
    }) -> Pty,
    -- g.terminal { pty, cols, rows, history, on_title, on_bell,
    -- on_clipboard, on_mark, on_cwd, on_progress, on_notify }: what a
    -- g.pty's program writes, parsed (alacritty_terminal) into a grid and
    -- its history, in Rust: the bytes never reach Luau. on_mark(kind, id, line,
    -- column, code): OSC 133, kind "prompt", "command", "output" or "done"
    -- (with the exit code), `id` what t:mark follows it by; on_cwd(path): OSC 7; on_progress(state, value):
    -- OSC 9;4; on_notify(title, body): OSC 777 and 9; on_clipboard(text):
    -- OSC 52 (reading the clipboard is never granted).
    terminal: (t: {
        pty: Pty,
        cols: number?,
        rows: number?,
        history: number?,
        on_title: ((title: string) -> ())?,
        on_bell: (() -> ())?,
        on_clipboard: ((text: string) -> ())?,
        on_mark: ((kind: string, id: number, line: number, column: number, code: number?) -> ())?,
        on_cwd: ((path: string) -> ())?,
        on_progress: ((state: number, value: number) -> ())?,
        on_notify: ((title: string, body: string) -> ())?,
    }) -> Terminal,
    -- g.http { url, method, headers, body, timeout, on_done(response) }:
    -- an HTTP or HTTPS request (the server checked against the system's
    -- certificates), run off the loop. The method is GET, or POST with a
    -- body; the timeout 30 seconds. One agent for the whole process keeps
    -- connections open, so calls to the same server after the first skip
    -- the TCP and TLS handshakes. A 404 is an answer (status, ok = false),
    -- not an error; gzip is undone.
    http: (t: {
        url: string,
        method: string?,
        headers: { [string]: string }?,
        body: string?,
        timeout: number?,
        on_done: ((response: HttpResponse) -> ())?,
    }) -> HttpRequest,
    -- g.serve { port = 0, on_request(request) -> { status, headers, body } }:
    -- a small HTTP server on 127.0.0.1 only, read on the loop: where the
    -- browser comes back from an OAuth login. One request a connection,
    -- answered and closed; nil from on_request answers 204. Headers up to
    -- 16 KB, a body up to 1 MB; a connection that has not finished its
    -- request in 10 seconds is closed.
    serve: (t: {
        port: number?,
        on_request: (request: ServedRequest) -> { status: number?, headers: { [string]: string }?, body: string? }?,
    }) -> Server,
    -- g.file_uri("/a b") → "file:///a%20b".
    file_uri: (path: string) -> string,
    -- g.uri_path("file:///a%20b") → "/a b", byte for byte; nil for a URI
    -- that is no file's.
    uri_path: (uri: string) -> string?,
    -- g.sha256(data): the digest, 32 bytes (a Luau string carries bytes).
    sha256: (data: string) -> string,
    base64: {
        -- g.base64.encode(data, { url = true }): standard with padding, or
        -- the URL alphabet without (OAuth's PKCE).
        encode: (data: string, options: { url: boolean? }?) -> string,
        -- g.base64.decode(text, { url = true }): the bytes, nil if it is not
        -- base64 of that alphabet.
        decode: (text: string, options: { url: boolean? }?) -> string?,
    },
    -- g.random_bytes(n): n bytes from the kernel's generator (at most
    -- 4096), fit for keys and verifiers.
    random_bytes: (n: number) -> string,
    json: {
        -- g.json.decode(text) → the value; an error when it is not JSON.
        decode: (text: string) -> any,
        -- g.json.encode(value, pretty) → text.
        encode: (value: any, pretty: boolean?) -> string,
        -- g.json.set(text, path, value) or
        -- g.json.set(text, { { path, value } }): the document with those
        -- keys set, as two-space JSON.
        set: (text: string?, path: string | { { any } }, value: any?) -> string,
        -- g.json.read("~/.config/…/file.json"): a data file read at load,
        -- only from the user's configuration directory.
        read: (path: string) -> any,
    },
    -- Old name of g.json.decode, until 1.0.
    parse_json: (text: string) -> any,
    -- Old name of g.json.encode, until 1.0.
    to_json: (value: any, pretty: boolean?) -> string,
    -- Old name of g.json.set, until 1.0.
    json_set: (text: string?, path: string | { { any } }, value: any?) -> string,
    -- g.array(t): t marked as a list, so empty it is written as [].
    array: <T>(t: { T }) -> { T },
    -- g.env("NAME") → its value or nil.
    env: (name: string) -> string?,
    -- Colour arithmetic: g.colour.lift, .mix, .contrast, …
    colour: Colour,
    -- The interface's directory.
    dir: string,
    -- g.outputs() → the outputs the compositor has.
    outputs: () -> { Output },
    -- Old name of apps.list (@genoma/apps), until 1.0: read at each call.
    desktop_entries: () -> { DesktopEntry },
    -- g.icon_dir(dir, …): where icon names are looked up, first match wins.
    icon_dir: (...string) -> (),
    -- g.icon_path("firefox", size) → the file the icon theme gives, or nil;
    -- with a size (logical units), the one it draws for that size. A binding
    -- that reads portal.icon_theme too finds it again in another theme.
    icon_path: (name: string, size: number?) -> string?,
    -- g.app_icon("firefox") → an application's icon file, or nil.
    app_icon: (app_id: string) -> string?,
    -- g.text_width { text, font, size, weight, italic, tabular, tracking }:
    -- logical units, as the text would be drawn.
    text_width: (t: { text: string, size: number, font: string?, weight: number?, italic: boolean?, tabular: boolean?, tracking: number? }) -> number,
    -- g.text_height { …, width, runs }: logical units, wrapped within width.
    text_height: (t: { text: string, size: number, width: number, font: string?, weight: number?, italic: boolean?, tabular: boolean?, tracking: number?, runs: { any }? }) -> number,
    -- g.ipc("target", { name = function(…) … end }): what
    -- `genoma ipc <target> <name> [arguments…]` calls; its return is the reply.
    ipc: (target: string, functions: { [string]: (...string) -> any }) -> (),
    -- g.quit(code): the interface is done and the process ends.
    quit: (code: number?) -> (),

    -- The modifiers held now, to read a press or a wheel step with: none
    -- while the keyboard is on no surface of the interface's. Reactive.
    modifiers: () -> { ctrl: boolean, shift: boolean, alt: boolean, logo: boolean },
    -- The glass under the blurred shapes, for a compositor that draws the
    -- shell's surfaces itself (Stroma, stroma-scene-v1); elsewhere the
    -- compositor's own settings say and this does nothing. `blur` in logical
    -- units (0: the compositor's own); saturation, contrast and brightness
    -- 1 change nothing; `noise` is grain against banding (0 none).
    glass: (glass: { blur: number?, saturation: number?, contrast: number?, brightness: number?, noise: number? }) -> (),
    -- Old name of compositor:windows_look (@genoma/compositor), until 1.0.
    windows_look: (look: { ring_from: string, ring_to: string, ring: string, ring_width: number?, ring_angle: number?, radius: number?, tint: string?, tissue_opacity: number?, tissue_padding: number? }) -> (),
    -- Old name of compositor:windows_soften (@genoma/compositor), until 1.0.
    windows_soften: (output: string, blur: number) -> (),

    -- Where on its surface the last press was, the pointer's or a finger's:
    -- where a menu opens.
    pressed_at: () -> (number, number),

    -- The keyboard's way through the open surface's buttons and sliders.
    focus: {
        -- g.focus.move(1): to the next; -1 to the one before.
        move: (by: number) -> (),
        -- The one that has it is pressed.
        press: () -> (),
        clear: () -> (),
        -- g.focus.held(): whether one has it.
        held: () -> boolean,
    },
    -- Old names of g.focus.move, press, clear and held, until 1.0.
    focus_move: (by: number) -> (),
    focus_press: () -> (),
    focus_clear: () -> (),
    has_focus: () -> boolean,
    -- A token from the compositor for a program about to start, in answer
    -- to the press or key just handled: given to it (apps:launch's token, or
    -- XDG_ACTIVATION_TOKEN in g.process's env), its window takes the focus.
    -- nil where the compositor gives none.
    activation_token: (t: { app_id: string?, on_token: (token: string?) -> () }) -> (),
    -- The interface's window given the focus with a token another program
    -- passed (a D-Bus call's startup id), now or as soon as it is open. The one
    -- it was itself started with ($XDG_ACTIVATION_TOKEN) is used by itself.
    activate: (token: string) -> (),

    dbus: {
        -- g.dbus.call { bus, destination, path, interface, method,
        -- signature, args, reply = function(ok, …) end }.
        call: (t: { bus: ("session" | "system")?, destination: string, path: string, interface: string, method: string, signature: string?, args: { any }?, reply: ((ok: boolean, ...any) -> ())? }) -> (),
        -- g.dbus.get { bus, destination, path, interface, property, reply }.
        get: (t: { bus: ("session" | "system")?, destination: string, path: string, interface: string, property: string, reply: ((ok: boolean, value: any) -> ())? }) -> (),
        -- g.dbus.set { bus, destination, path, interface, property,
        -- signature, value, reply }.
        set: (t: { bus: ("session" | "system")?, destination: string, path: string, interface: string, property: string, signature: string, value: any, reply: ((ok: boolean, ...any) -> ())? }) -> (),
        -- g.dbus.watch { bus, sender, path, interface, member, on_signal }.
        watch: (t: { bus: ("session" | "system")?, sender: string?, path: string?, interface: string?, member: string?, on_signal: (...any) -> () }) -> Stoppable,
        -- g.dbus.variant("y", 2): a value with the type it takes in a `v`.
        variant: (signature: string, value: any) -> any,
        -- g.dbus.serve { bus, name, path, interfaces, queue, on_error }: an object
        -- on the bus (MPRIS, FileManager1), on a connection of its own.
        -- interfaces = { ["org.x.Y"] = { methods = { Name = { args = "s",
        -- returns = "su", call = fn } }, properties = { Name = { signature
        -- = "d", get = fn, set = fn? } }, signals = { Name = "x" } } }.
        -- Introspect, Ping and the Properties interface are answered from
        -- it; an error raised in `call` goes back to the caller. `call`
        -- gets the arguments, then the caller's unique name. A method with
        -- `later = true` answers when it can (a dialog's choice): `call`
        -- also gets an answer, last, whose `:reply(…)` sends the values in
        -- `returns` and `:fail(name, message)` an error, once; collected
        -- unanswered, the caller gets NoReply. `path` may be
        -- a list: the same object under each. `queue = true` waits for a
        -- name that is taken, as it is for a moment at each reload.
        serve: (t: {
            bus: ("session" | "system")?,
            name: string?,
            path: string | { string },
            interfaces: { [string]: {
                methods: { [string]: { args: string?, returns: string?, later: boolean?, call: (...any) -> ...any } }?,
                properties: { [string]: { signature: string, get: () -> any, set: ((value: any) -> ())? } }?,
                signals: { [string]: string }?,
            } },
            queue: boolean?,
            on_error: ((why: string) -> ())?,
        }) -> Served,
    },
    pam: {
        -- g.pam.start { service, directory, user, on_prompt(message, echo),
        -- on_message(message, error), on_done(result) }.
        start: (t: { [string]: any }) -> Auth,
    },
    -- g.contours { src, size, most, shortest, on_done(lines, width, height) }:
    -- the outlines in a picture, found off the frame. Each line is
    -- { x1, y1, x2, y2, … } from 0 to 1 of the picture, longest first;
    -- width and height its own size in pixels; nil for a picture that
    -- cannot be read. Read once per picture: a wallpaper's lines for
    -- something to travel along.
    contours: (t: { [string]: any }) -> (),
    -- g.palette { src, size, colours, on_done(colours, width, height) }:
    -- the colours of a picture, found off the frame (k-means in Oklab), the
    -- most used first, each { l, a, b, share, colour }: Oklab lightness and
    -- axes, the share of the picture's pixels nearest to it, "#rrggbb".
    -- size is the long side it is read at (256), colours how many at most
    -- (16). nil for a picture that cannot be read. Read once per picture: a
    -- wallpaper's colours, to cycle them or to theme with them.
    palette: (t: { [string]: any }) -> (),
    -- g.tags { files, on_file(path, tags), on_done() }: what sound files say
    -- of themselves, read on a few threads without playing them: a folder's
    -- songs, to be put in their album's order. Each is told as it is read,
    -- in no order: { title, artist, album, album_artist, genre, track, disc,
    -- year, duration (seconds) }, each nil when the file does not say; no
    -- tags at all (nil) for a file that cannot be read. The cover comes from
    -- a g.player's own `tags`.
    tags: (t: { files: { string }, on_file: ((path: string, tags: { [string]: any }?) -> ())?, on_done: (() -> ())? }) -> (),
    -- g.render { path, width, height, node, on_done(error) }: nodes drawn
    -- once into a PNG of that many pixels, a logical unit each, with no
    -- surface: an editor's work saved as it is seen. The node, or a function
    -- giving it (nil, { width, height }), is built, drawn and let go in the
    -- call: a g.picture already shown is drawn (`g.video`), a `g.image`,
    -- which loads later, is not. A file already there is replaced whole.
    -- on_done is given nil, or what went wrong.
    render: (t: { [string]: any }) -> (),
    -- g.greetd { on_auth_message(message, kind), on_ready, on_launched,
    -- on_failure(description), on_error }.
    greetd: (t: { [string]: any }) -> Greetd,
}

-- ---- Services: require("@genoma/<name>") ------------------------------------

-- @genoma/clock
export type Clock = {
    read hour: number,
    read minute: number,
    read second: number,
}

-- @genoma/vitals: sampled every two seconds.
export type Vitals = {
    -- 0…1 of all cores.
    read cpu: number,
    -- 0…1 of the memory.
    read ram: number,
    -- 0…1, or nil where the card does not say.
    read gpu: number?,
    -- Where the card's clock sits between its lowest and highest, 0…1.
    read gpu_clock: number,
    -- The processor's clock between its lowest and highest, 0…1.
    read cpu_clock: number,
    -- °C, whole degrees: the processor package (k10temp, coretemp,
    -- zenpower, cpu_thermal) and the card `gpu` reads (its edge); nil where
    -- the machine does not say.
    read cpu_temp: number?,
    read gpu_temp: number?,
    -- Every hwmon temperature (°C), fan (RPM, to ten) and power draw (W),
    -- in the kernel's order. A temperature input with nothing on it is
    -- left out.
    read sensors: { {
        kind: "temperature" | "fan" | "power",
        -- The driver: "k10temp", "amdgpu", "nvme", "nct6799"…
        chip: string,
        -- The chip's label ("Tctl", "edge"), or the input's ("fan2").
        label: string,
        value: number,
        -- Where the chip says it runs hot, and where it is in danger.
        high: number?,
        critical: number?,
    } },
}

export type Window = {
    id: string,
    title: string?,
    app_id: string?,
    -- nil through the standard protocols, which do not say.
    workspace: string?,
    output: string?,
    -- Only the standard protocols report it.
    minimized: boolean,
    -- The program's process: niri, Hyprland and Umbriel say.
    pid: number?,
    floating: boolean,
    -- Asking for attention.
    urgent: boolean,
}
-- Where a window is laid out: its tile on its output, logical units.
export type WindowLayout = {
    -- The corner in the output's own coordinates; nil where the compositor
    -- does not say (niri says it of floating windows only: a tiled one is
    -- placed by its column and row).
    x: number?,
    y: number?,
    w: number,
    h: number,
    -- Column and row from 1, where the layout is made of columns (niri,
    -- Umbriel); nil when floating, and on Hyprland.
    column: number?,
    row: number?,
}
-- A screen being captured. Hyprland says only that one is.
export type Cast = {
    id: string,
    active: boolean,
    -- The program receiving it, and its PipeWire node, where said.
    pid: number?,
    node: number?,
    -- What is captured: an output by name, or a window by id.
    output: string?,
    window: string?,
}
export type Workspace = {
    id: string,
    index: number,
    -- Old name of index, until 1.0.
    idx: number,
    name: string?,
    output: string?,
    active: boolean,
    focused: boolean,
    -- Always false through the standard protocols, which do not say.
    vacant: boolean,
    urgent: boolean,
    -- The window that has, or last had, the focus on it.
    active_window: string?,
    -- The preset that divides it into zones: Stroma's.
    preset: string?,
    -- How it lays out its windows (its zone with the focus): Stroma's
    -- "scrolling", "dwindle", "monocle".
    layout: string?,
}

-- @genoma/compositor: niri, Hyprland or Umbriel, whichever runs; any other
-- through ext-workspace-v1 and wlr-foreign-toplevel-management.
export type Compositor = {
    -- "niri", "hyprland", "umbriel", "stroma" or "wayland".
    read name: string,
    -- Whether minimize_window does anything: only through the protocols.
    read can_minimize: boolean,
    -- Whether power_monitors does anything: niri, Hyprland and Umbriel.
    read can_power_monitors: boolean,
    -- The focused window's title, or nil.
    read title: string?,
    -- Where a shortcut means.
    read focused_output: string?,
    read focused: Window?,
    read windows: { Window },
    -- The keyboard layouts, niri's, Hyprland's and Umbriel's; empty
    -- elsewhere. niri and Umbriel name them as xkb describes them
    -- ("English (US)"), Hyprland by code ("us"); `name` is the one in use,
    -- in full, on all three. `latched` and `locked`: sticky keys' modifiers
    -- ("shift", "ctrl", "alt", "super", "altgr", "level5") kept for the next
    -- key, and until they are pressed again: Stroma's, empty elsewhere.
    read keyboard: { layouts: { string }, current: number?, name: string?, latched: { string }, locked: { string } },
    -- The compositor's overview is open: niri and Umbriel.
    read overview: boolean,
    -- The screen being captured now: niri and Hyprland. Umbriel's IPC
    -- says only which target its portal is to share, not that a share
    -- runs: its casts are PipeWire nodes named "umbriel-screen-capture".
    read casts: { Cast },
    -- The screenshots the compositor took itself (niri's own), counted
    -- since the start, and the path the last was saved to.
    read screenshot: { count: number, path: string? },
    -- How far windows stay from each edge of the screen, logical units,
    -- where the compositor says (Hyprland's gaps_out, Umbriel's layout.gap
    -- plus its struts); nil elsewhere.
    read gaps: { top: number, right: number, bottom: number, left: number }?,
    -- Programs waiting to copy the screen (power "capture") or to type and
    -- move the pointer ("input") until the shell answers, oldest first:
    -- Stroma's [permissions]; empty elsewhere.
    read permissions: { { id: number, power: string, program: string, path: string, pid: number } },
    -- A program waiting for a source to share, chosen in Stroma's overview
    -- (what it takes: monitors, windows); nil when none is.
    read picking: { app_id: string, monitors: boolean, windows: boolean }?,
    -- The outputs whose picture is shown larger, and how many times
    -- ({ ["DP-1"] = 2.5 }); empty when none is, nil where the compositor
    -- has no zoom it tells of (only Stroma has).
    read zoom: { [string]: number }?,
    -- Whether the pointer is lit for who watches the screen (a disc under
    -- it, a wave at each press: toggle_pointer_halo); nil where the
    -- compositor has no such light (only Stroma has).
    read pointer_halo: boolean?,
    -- The compositor's configuration as last read: how many times since it
    -- started (0: as it started), why the last reading failed, its first
    -- line (nil: it worked), and the files whose change it was read for, by
    -- name (empty when asked, or at the start). Stroma's; nil elsewhere.
    read config: { reloads: number, error: string?, changed: { string } }?,
    -- The last combination pressed while the shell shows them (show_keys):
    -- n counted since the compositor started, so the same one twice is
    -- two; keys the modifiers held (Super, Ctrl, Alt, Shift) then the key's
    -- xkb name ("t", "Return"), a button ("MouseLeft") or the wheel
    -- ("WheelUp"). Only with Super, Ctrl or Alt held, never while locked.
    -- Stroma's; nil elsewhere.
    read combo: { n: number, keys: { string } }?,
    -- The second just gone of the window followed (watch_frames), told once
    -- a second: n counted so each second is heard; frames each of its new
    -- pictures on screen as the time since the one before, inputs the time
    -- from an input it took to the first picture after it on screen (a
    -- floor: device and panel not counted; controllers never seen), refresh
    -- its monitor's interval, made each of its new pictures as it came,
    -- shown or not (the rate it makes them at, as an in-game counter
    -- reads it; empty from a Stroma before it); all in microseconds.
    -- Stroma's; nil elsewhere.
    read frames: { n: number, window: string, frames: { number }, inputs: { number }, refresh: number, made: { number } }?,
    -- compositor:workspaces("DP-1"), every output's without one, in order.
    workspaces: (self: Compositor, output: string?) -> { Workspace },
    -- compositor:active("DP-1") → the workspace shown there.
    active: (self: Compositor, output: string) -> Workspace?,
    -- compositor:layout(id) → where the window is laid out, or nil. Apart
    -- from windows: it changes on every frame of a resize.
    layout: (self: Compositor, id: string | number) -> WindowLayout?,
    -- compositor:focused_on("DP-1") → the focused window if it is there.
    focused_on: (self: Compositor, output: string) -> Window?,
    focus_workspace: (self: Compositor, id: string | number) -> (),
    focus_window: (self: Compositor, id: string | number) -> (),
    close_window: (self: Compositor, id: string | number) -> (),
    -- compositor:answer_permission(id, "once" | "always" | "deny"): a
    -- program's question answered. Stroma takes it only from the shell.
    answer_permission: (self: Compositor, id: number, answer: string) -> (),
    -- compositor:showing_permission(id): the shell shows this question,
    -- so Stroma does not draw its own.
    showing_permission: (self: Compositor, id: number) -> (),
    -- compositor:showing_pick(): the shell shows what is being chosen to
    -- share, so Stroma's overview drops its own field.
    showing_pick: (self: Compositor) -> (),
    -- compositor:zoom_to(2.5, "DP-1"): the output's picture that many times
    -- larger, around the pointer (the pointer's output without one); 1 is
    -- out. Stroma's: an error elsewhere.
    zoom_to: (self: Compositor, times: number, output: string?) -> (),
    -- compositor:toggle_pointer_halo(): the pointer lit, or no longer
    -- (compositor.pointer_halo). Stroma's: an error elsewhere.
    toggle_pointer_halo: (self: Compositor) -> (),
    -- compositor:show_keys(true): the combinations pressed told to the shell
    -- (compositor.combo) until show_keys(false). Stroma's: an error
    -- elsewhere, and from a program that is not the shell.
    show_keys: (self: Compositor, on: boolean) -> (),
    -- compositor:watch_frames(id): the window's pictures told to the shell
    -- once a second (compositor.frames) until watch_frames(nil); another
    -- id follows that window instead. Stroma's: an error elsewhere, and
    -- from a program that is not the shell.
    watch_frames: (self: Compositor, id: string?) -> (),
    -- compositor:cancel_pick(): nothing is shared, the choice cancelled.
    cancel_pick: (self: Compositor) -> (),
    -- The workspace delta places down (negative: up) from the one shown on
    -- output (the focused output when nil), focused; past the first or the
    -- last nothing happens.
    step_workspace: (self: Compositor, output: string?, delta: number) -> (),
    -- The focused window centred on its screen (Hyprland: a floating one).
    center_window: (self: Compositor) -> (),
    -- The state asked again now: Hyprland moves and resizes windows without
    -- saying so, so a window's place read for an action is asked first.
    -- Umbriel's gaps are asked again: it does not say when they change.
    refresh: (self: Compositor) -> (),
    -- The session ends: the compositor quits, without asking.
    quit: (self: Compositor) -> (),
    -- Minimizes (or, with false, brings back) a window.
    minimize_window: (self: Compositor, id: string | number, minimized: boolean?) -> (),
    -- "next", "prev", or a place in keyboard.layouts, from 1.
    switch_layout: (self: Compositor, to: "next" | "prev" | number) -> (),
    -- How a compositor that draws the windows itself (Stroma,
    -- stroma-scene-v1 version 3) is to draw them: a ring inside each
    -- window's edge, `ring_width` logical units wide (2); the focused
    -- window's lit from `ring_from` to `ring_to` along `ring_angle` (165,
    -- degrees as CSS turns a gradient), mixed in sRGB as niri mixes its
    -- border; every other window's in `ring`. Colours are `#rrggbb` or
    -- `#rrggbbaa`; `radius` is the windows' corner radius (20). `tint`
    -- (version 4) is a colour the compositor's own glass, its scratchpad's
    -- plate, takes a light hint of. `tissue_opacity` and `tissue_padding`
    -- (version 6) are the shell's tissues, for the compositor's tissues of
    -- windows: the tray's fill (0.5) and the margin its windows are drawn
    -- in by (2). Told with the next list sent, and again when it changes;
    -- elsewhere it does nothing.
    windows_look: (self: Compositor, look: { ring_from: string, ring_to: string, ring: string, ring_width: number?, ring_angle: number?, radius: number?, tint: string?, tissue_opacity: number?, tissue_padding: number? }) -> (),
    -- compositor:windows_soften("DP-1", 3): how far out of focus a compositor that
    -- draws the windows itself (Stroma, stroma-scene-v1 version 5) takes
    -- the windows on a monitor, logical units, while something of the
    -- interface stands open in front of them; 0 brings them back. It moves
    -- there on the interface's `soften` timing, and a fullscreen window is
    -- left as it is. Told with the next list sent; elsewhere it does nothing.
    windows_soften: (self: Compositor, output: string, blur: number) -> (),
    -- Every monitor off (false) or back on (true), through DPMS, the session
    -- running on. niri brings them back by itself at the first input;
    -- Hyprland and Umbriel wait for power_monitors(true).
    power_monitors: (self: Compositor, on: boolean) -> (),
}

-- @genoma/niri: niri's own model, with niri's numeric ids. It goes with 1.0:
-- @genoma/compositor answers the same on every compositor.
export type Niri = {
    read title: string?,
    read focused_output: string?,
    read focused: { title: string?, app_id: string? }?,
    workspaces: (self: Niri, output: string) -> { { id: number, idx: number, name: string?, active: boolean } },
    active: (self: Niri, output: string) -> { idx: number, name: string? }?,
    focused_on: (self: Niri, output: string) -> { title: string?, app_id: string? }?,
    focus_workspace: (self: Niri, id: number) -> (),
}

-- @genoma/power: UPower and power-profiles-daemon.
export type Power = {
    -- The display device as UPower sums it.
    read battery: {
        present: boolean,
        laptop: boolean,
        -- 0…1.
        level: number,
        -- "charging", "discharging", "empty", "full", "pending-charge",
        -- "pending-discharge" or "unknown".
        state: string,
        -- Seconds; 0 when UPower does not know.
        time_to_empty: number,
        time_to_full: number,
        -- Watts going in or out; 0 while it is still measuring.
        energy_rate: number,
    },
    read on_battery: boolean,
    -- "power-saver", "balanced", "performance", or "".
    read profile: string,
    read profiles: { string },
    -- Why performance is held back, or "".
    read degraded: string,
    -- The daemon's answer comes back as power.profile.
    set_profile: (self: Power, profile: string) -> (),
}

-- @genoma/network: NetworkManager.
export type Network = {
    read available: boolean,
    -- "unknown", "none", "portal", "limited", "full"
    read connectivity: string,
    -- Whether NetworkManager may check connectivity now.
    read can_check: boolean,
    read wifi_enabled: boolean,
    read wifi_hardware: boolean,
    -- The last failed call's error, or "".
    read error: string,
    -- Old name of error, until 1.0.
    read failure: string,
    -- The connected ones first.
    read devices: { { interface: string, kind: string, state: string, connected: boolean, carrier: boolean, speed: number, connection: string? } },
    -- The connected one first, then by strength.
    read networks: { { ssid: string, strength: number, secured: boolean, connected: boolean, frequency: number, known: boolean } },
    -- Every network a saved profile knows, in range or not, by name.
    read saved: { string },
    set_wifi_enabled: (self: Network, on: boolean) -> (),
    -- network:set_scanning(true) while a list is on screen, false after.
    set_scanning: (self: Network, on: boolean) -> (),
    check_connectivity: (self: Network) -> (),
    -- Through its saved profile, or with a password a new one.
    join: (self: Network, ssid: string, password: string?) -> (),
    -- The Wi-Fi network joined now.
    leave: (self: Network) -> (),
    forget: (self: Network, ssid: string) -> (),
}

-- A player on the bus; name is what every method takes.
export type MediaPlayer = {
    name: string,
    identity: string,
    desktop_entry: string,
    -- "Playing", "Paused" or "Stopped".
    status: string,
    title: string,
    artist: string,
    album: string,
    album_artist: string,
    art_url: string,
    -- Seconds.
    length: number,
    track_id: string,
    rate: number,
    can_play: boolean,
    can_pause: boolean,
    can_go_next: boolean,
    can_go_previous: boolean,
    can_seek: boolean,
    can_control: boolean,
    position_supported: boolean,
}

-- @genoma/media: MPRIS players.
export type Media = {
    read players: { MediaPlayer },
    play_pause: (self: Media, name: string) -> (),
    play: (self: Media, name: string) -> (),
    pause: (self: Media, name: string) -> (),
    stop: (self: Media, name: string) -> (),
    next: (self: Media, name: string) -> (),
    previous: (self: Media, name: string) -> (),
    -- Seconds now, carried forward at the rate; not a signal.
    position: (self: Media, name: string) -> number?,
    -- Forward or back by seconds.
    seek: (self: Media, name: string, by: number) -> (),
    set_position: (self: Media, name: string, at: number) -> (),
}

export type AudioNode = {
    id: number,
    name: string,
    description: string,
    nickname: string,
    media_class: string,
    -- "sink", "source", "output-stream", "input-stream", "video-source",
    -- "video-stream" or "other".
    kind: string,
    -- The node's own, as PipeWire keeps them ("application.name").
    properties: { [string]: string },
    has_volume: boolean,
    volume: number,
    channels: number,
    muted: boolean,
}

-- @genoma/audio: PipeWire.
export type Audio = {
    read nodes: { AudioNode },
    -- From the output node to the input node.
    read links: { { id: number, output: number, input: number, active: boolean } },
    -- The defaults by node.name.
    read default_sink: string,
    read default_source: string,
    set_volume: (self: Audio, id: number, volume: number) -> (),
    set_mute: (self: Audio, id: number, muted: boolean) -> (),
    -- A sink or a source, by its kind.
    set_default: (self: Audio, id: number) -> (),
}

export type BluetoothDevice = {
    address: string,
    name: string,
    device_name: string,
    icon: string,
    paired: boolean,
    trusted: boolean,
    connected: boolean,
    blocked: boolean,
    -- 0 to 1, nil when it does not say.
    battery: number?,
    -- "connecting", "disconnecting", "pairing", or "" when it is not.
    busy: string,
}

-- @genoma/bluetooth: BlueZ.
export type Bluetooth = {
    read adapter: { name: string, address: string, powered: boolean, discovering: boolean, discoverable: boolean, pairable: boolean }?,
    read devices: { BluetoothDevice },
    -- The last failed call.
    read error: { address: string, error: string }?,
    -- Old name of error, until 1.0.
    read failure: { address: string, error: string }?,
    -- Whether this program answers BlueZ's pairing questions (serve_agent).
    read agent: boolean,
    -- The question the pairing agent waits on. kind: "confirm" (does
    -- `code` match the device's), "display" (type `code` on the device;
    -- nothing to answer), "pin" or "passkey" (typed here), "authorize"
    -- (may it pair, or use `service`, a UUID).
    read prompt: { id: number, address: string, name: string, kind: string, code: string, service: string }?,
    -- Answers BlueZ's pairing questions from here on, as the default agent.
    -- One program on a desktop should.
    serve_agent: (self: Bluetooth) -> (),
    -- Yes to the question, with what was typed for "pin" and "passkey".
    accept: (self: Bluetooth, id: number, text: string?) -> (),
    reject: (self: Bluetooth, id: number) -> (),
    set_powered: (self: Bluetooth, on: boolean) -> (),
    -- bluetooth:set_discovering(true) while a list is open, false after.
    set_discovering: (self: Bluetooth, on: boolean) -> (),
    connect: (self: Bluetooth, address: string) -> (),
    disconnect: (self: Bluetooth, address: string) -> (),
    pair: (self: Bluetooth, address: string) -> (),
    cancel_pair: (self: Bluetooth, address: string) -> (),
    forget: (self: Bluetooth, address: string) -> (),
    set_trusted: (self: Bluetooth, address: string, on: boolean) -> (),
}

-- @genoma/idle: ext-idle-notify.
export type Idle = {
    read available: boolean,
    -- No input for the seconds `after` asked, and nothing inhibiting idle.
    read idle: boolean,
    -- 0 stops asking.
    after: (self: Idle, seconds: number) -> (),
    -- A timeout of its own, beside the others; 0 stops asking.
    watch: (self: Idle, name: string, seconds: number) -> (),
    is_idle: (self: Idle, name: string) -> boolean,
}

-- @genoma/lock: ext-session-lock.
export type Lock = {
    read available: boolean,
    -- Every output is covered.
    read locked: boolean,
    -- The compositor refused the lock, or ended it on its own.
    read finished: boolean,
    -- The session is locked and the interface's "lock" surfaces are made.
    lock: (self: Lock) -> (),
    unlock: (self: Lock) -> (),
}

-- @genoma/clipboard: ext-data-control.
export type Clipboard = {
    read available: boolean,
    -- What the current copy is offered as; empty with nothing copied.
    read types: { string },
    -- The current copy as text, up to 1 MiB; "".
    read text: string,
    -- Moves on every copy.
    read changed: number,
    -- The texts copied, newest first, each once; in memory only, a copy a
    -- password manager marks secret left out. `at` is seconds since the epoch.
    read history: { { text: string, at: number } },
    -- The history's entry i (from 1) taken out.
    forget: (self: Clipboard, index: number) -> (),
    clear_history: (self: Clipboard) -> (),
    -- How many texts the history keeps (50).
    keep: (self: Clipboard, count: number) -> (),
    set_text: (self: Clipboard, text: string) -> (),
    -- clipboard:set("image/png", "~/…/shot.png"): a file's content, offered
    -- as the type (or types) given.
    set: (self: Clipboard, types: string | { string }, path: string) -> (),
    -- clipboard:offer({ ["text/uri-list"] = uris, ["text/plain"] = paths }):
    -- as many types as given, each with its own content.
    offer: (self: Clipboard, content: { [string]: string }) -> (),
    -- clipboard:read("text/uri-list", function(data) … end): the current
    -- copy in one of its `types`, up to 16 MiB; nil when it is not offered
    -- in it or is larger.
    read: (self: Clipboard, type: string, on_read: (data: string?) -> ()) -> (),
    clear: (self: Clipboard) -> (),
    -- clipboard:save("image/png", "~/…/1.png") → true when the copy is
    -- offered in that type.
    save: (self: Clipboard, type: string, path: string) -> boolean,
}

-- @genoma/toplevels: ext-foreign-toplevel-list.
export type Toplevels = {
    read available: boolean,
    read list: { { identifier: string, title: string?, app_id: string? } },
}

export type DisplayMode = { width: number, height: number, refresh: number, preferred: boolean }

export type Display = {
    -- The connector, as g.outputs() names it: "DP-1".
    name: string,
    description: string,
    make: string,
    model: string,
    serial: string,
    -- 0 when unknown.
    width_mm: number,
    height_mm: number,
    enabled: boolean,
    modes: { DisplayMode },
    -- The mode in use; nil when off.
    mode: DisplayMode?,
    x: number,
    y: number,
    scale: number,
    -- "normal", "90", "180", "270", "flipped", "flipped-90", "flipped-180"
    -- or "flipped-270".
    transform: string,
    -- nil when the compositor does not say.
    adaptive_sync: boolean?,
}

-- What one display changes; what is left out stays. `mode` takes a
-- DisplayMode or { width, height, refresh? } (a size not listed, or a
-- refresh not near a listed one, is asked for as a custom mode);
-- `position` takes { x = , y = } or { x, y }.
export type DisplayChange = {
    enabled: boolean?,
    mode: { [any]: number }?,
    position: { [any]: number }?,
    scale: number?,
    transform: string?,
    adaptive_sync: boolean?,
}

-- @genoma/displays: wlr-output-management, the displays and their setup.
export type Displays = {
    read available: boolean,
    read list: { Display },
    -- Old name of list, until 1.0.
    read heads: { Display },
    -- The compositor's answer to the latest configuration: status
    -- "applied", "works" (a test), "failed", or "cancelled" (the displays
    -- changed meanwhile).
    read result: { id: number, test: boolean, status: string }?,
    -- displays:apply({ ["DP-1"] = { scale = 1.25 } }) → its id. Displays not
    -- named keep their setup; a mistake (no such display, every display
    -- off, a transform with no name) is an error before anything is sent.
    apply: (self: Displays, changes: { [string]: DisplayChange }) -> number,
    -- The same, only asking whether it would work.
    test: (self: Displays, changes: { [string]: DisplayChange }) -> number,
}

-- A colour ramp: Kelvin (1000…10000, 6500 changes nothing), brightness
-- (0.1…1) and gamma (1 is the display's own).
export type GammaSetting = { temperature: number, brightness: number, gamma: number }

-- @genoma/gamma: wlr-gamma-control, a night light of the shell's own. One
-- program at a time holds a display's ramp; a neutral setting lets go and
-- the compositor restores its own.
export type Gamma = {
    read available: boolean,
    -- The displays whose ramp is ours (their setting), or held by another
    -- program ("failed"); a display at its own ramp is not listed.
    read held: { [string]: GammaSetting | string },
    -- What a display is asked to show; every display's without one.
    get: (self: Gamma, output: string?) -> GammaSetting,
    -- What is left out stays; without an output, every display without
    -- its own setting.
    set: (self: Gamma, setting: { temperature: number?, brightness: number?, gamma: number? }, output: string?) -> (),
    -- An output back to every display's setting; with none, every display
    -- back to its own ramp.
    reset: (self: Gamma, output: string?) -> (),
}

export type TrayItem = {
    key: string,
    id: string,
    title: string,
    status: string,
    category: string,
    icon_name: string,
    icon_theme_path: string,
    attention_icon_name: string,
    has_pixmap: boolean,
    pixmap: string,
    tooltip_title: string,
    tooltip_description: string,
    only_menu: boolean,
    has_menu: boolean,
}

-- An entry of an item's menu, and the menu itself: the entry at its root.
export type TrayMenu = {
    id: number,
    label: string,
    enabled: boolean,
    visible: boolean,
    separator: boolean,
    -- "checkmark", "radio" or "".
    toggle_type: string,
    toggle_state: number,
    icon_name: string,
    children: { TrayMenu },
}

-- @genoma/tray: StatusNotifierItem with DBusMenu.
export type Tray = {
    read items: { TrayItem },
    -- Whether Genoma serves the watcher itself.
    read serving_watcher: boolean,
    -- The opened menu's tree, or nil before open_menu has read it.
    menu: (self: Tray, key: string) -> TrayMenu?,
    open_menu: (self: Tray, key: string) -> (),
    close_menu: (self: Tray, key: string) -> (),
    menu_click: (self: Tray, key: string, id: number) -> (),
    -- Its first and second action, and its own menu where it draws one, at a
    -- place on the screen.
    activate: (self: Tray, key: string, x: number?, y: number?) -> (),
    secondary_activate: (self: Tray, key: string, x: number?, y: number?) -> (),
    context_menu: (self: Tray, key: string, x: number?, y: number?) -> (),
    -- By delta steps, "vertical" or "horizontal".
    scroll: (self: Tray, key: string, delta: number, orientation: string?) -> (),
}

export type PolkitRequest = {
    cookie: string,
    action_id: string,
    message: string,
    icon_name: string,
    user: string,
    prompt: string,
    -- The answer may be seen as it is typed.
    echo: boolean,
    failed: boolean,
    info: string,
}

-- @genoma/polkit: an authentication agent.
export type Polkit = {
    read registered: boolean,
    -- Why it is not registered, or "".
    read error: string,
    read request: PolkitRequest?,
    -- Registers again, after another agent has let the session go.
    retry: (self: Polkit) -> (),
    respond: (self: Polkit, cookie: string, password: string) -> (),
    cancel: (self: Polkit, cookie: string) -> (),
}

export type Notification = {
    id: number,
    app_name: string,
    app_icon: string,
    summary: string,
    body: string,
    -- An inline reply is not among them (can_reply).
    actions: { { key: string, label: string } },
    -- 0 low, 1 normal, 2 critical.
    urgency: number,
    expire_timeout: number,
    desktop_entry: string,
    category: string,
    image_path: string,
    has_image: boolean,
    -- The sender's pixels as a PNG.
    image: string?,
    resident: boolean,
    transient: boolean,
    value: number?,
    sound_name: string,
    sound_file: string,
    suppress_sound: boolean,
    replaced: boolean,
    can_reply: boolean,
    reply_placeholder: string,
    -- Unix seconds.
    at: number,
}

-- @genoma/notifications: an org.freedesktop.Notifications server.
export type Notifications = {
    -- Whether Genoma owns the session's notification name.
    read serving: boolean,
    -- Why it does not, or "".
    read error: string,
    -- What is open, in arrival order.
    read list: { Notification },
    -- What has been said, newest first, once `keep` asks for it.
    read history: { NotificationKept },
    -- notifications:close(id, "expired" | "dismissed")
    close: (self: Notifications, id: number, reason: string?) -> (),
    -- The action; then dismissed unless the notification is resident. A
    -- token from g.activation_token lets the sender's window take the
    -- focus.
    invoke: (self: Notifications, id: number, key: string, token: string?) -> (),
    -- The typed answer to one that can_reply (KDE's inline reply); then
    -- dismissed unless resident.
    reply: (self: Notifications, id: number, text: string) -> (),
    -- Rules by application name or desktop entry (case aside), the first
    -- that matches: mute (closed as it comes, not kept), silent (no
    -- sound), urgency, timeout (milliseconds). They apply from now on.
    rules: (self: Notifications, rules: { { app: string, mute: boolean?, silent: boolean?, urgency: number?, timeout: number? } }) -> (),
    -- Keeps a history of up to `limit` (100), transient ones left out; with
    -- a path ("~/" expanded), on disk, read back now, its pictures copied
    -- beside the file.
    keep: (self: Notifications, options: { limit: number?, path: string? }?) -> (),
    -- One history entry by key, or all of them.
    forget: (self: Notifications, key: string?) -> (),
}

export type NotificationKept = {
    -- Unique across runs, unlike id.
    key: string,
    id: number,
    app_name: string,
    app_icon: string,
    desktop_entry: string,
    summary: string,
    body: string,
    image_path: string,
    image: string?,
    urgency: number,
    at: number,
}

export type AppAction = { id: string, name: string, icon: string }

export type AppEntry = {
    -- The desktop file's name without .desktop: "org.gnome.Nautilus".
    id: string,
    -- In the user's language where the file has it.
    name: string,
    generic_name: string,
    comment: string,
    icon: string,
    exec: string,
    -- The folder it asks to start in, or "".
    path: string,
    terminal: boolean,
    startup_class: string,
    keywords: { string },
    categories: { string },
    file: string,
    -- What it offers beside starting: a new window, a private one.
    actions: { AppAction },
}

-- @genoma/apps: the applications the menu offers, found, ranked by use, started.
export type Apps = {
    -- Every application, by name; read the first time it is asked for.
    read list: { AppEntry },
    -- The best matches first: the name, its words, what else describes it,
    -- letters in order; the most used rise among equals. With nothing
    -- typed, the most used first. A limit of 0 is all of them.
    search: (self: Apps, query: string, limit: number?) -> { AppEntry },
    -- The application a window's app_id or class, or a process's name,
    -- belongs to, or nil.
    find: (self: Apps, name: string) -> AppEntry?,
    -- Started out of the shell's session (an action by its id, files for
    -- its %f and %u), in a terminal when it asks for one, and counted.
    -- token: from g.activation_token, so its window takes the focus.
    launch: (self: Apps, id: string, action: string?, files: { string }?, token: string?) -> (),
    -- The desktop's terminal opened in a folder: xdg-terminal-exec, else
    -- $TERMINAL, else the first of the usual ones; an error with none.
    terminal: (self: Apps, folder: string, token: string?) -> (),
    -- How often and when last it was started from here (seconds since the
    -- epoch), kept in $XDG_STATE_HOME/genoma/apps.json.
    usage: (self: Apps, id: string) -> { count: number, last: number },
    -- Read again, after an installation.
    refresh: (self: Apps) -> (),
}

-- An inhibitor this interface holds.
export type Inhibition = {
    -- Whether logind has given it and it is not let go.
    read held: boolean,
    release: (self: Inhibition) -> (),
}

-- @genoma/brightness: the backlight (written through logind) and external
-- monitors over DDC/CI (through ddcutil, when installed and /dev/i2c-* may
-- be opened). DDC answers seconds after the start; nothing polls after.
export type Brightness = {
    -- The backlight first, then the monitors DDC found.
    read displays: { {
        kind: "backlight" | "ddc",
        -- "eDP-1", "DP-2"; "display-<n>" where nothing says.
        connector: string,
        -- Over DDC, the monitor's model; "" for a backlight.
        model: string,
        -- 0…1, nil until the display has answered.
        value: number?,
        -- The hardware's top step.
        max: number,
    } },
    -- Some display can be dimmed.
    read available: boolean,
    -- DDC detection is under way: more displays may come.
    read detecting: boolean,
    -- The last write's failure, or "".
    read error: string,
    -- 0…1 or nil: that connector's, the first display's without one.
    value: (self: Brightness, connector: string?) -> number?,
    -- Moves at once; the hardware follows. A dragged control sends every
    -- step: only the latest waits for a slow monitor.
    set: (self: Brightness, fraction: number, connector: string?) -> (),
    -- Reads every display again, after a change made elsewhere.
    refresh: (self: Brightness) -> (),
}

export type Volume = {
    -- "/dev/sdb1".
    device: string,
    label: string,
    -- The filesystem: "vfat", "exfat", "ext4"…
    kind: string,
    -- Bytes.
    size: number,
    mounts: { string },
    -- Bytes left, while mounted.
    free: number?,
}

-- @genoma/drives: removable drives through udisks2. Read again after any
-- udisks signal; the rate and free space once a second, only while a
-- volume is mounted (an internal disk's free space every ten).
export type Drives = {
    -- Plugged in, with at least one volume; by device.
    read list: { {
        -- Stable while plugged in: what eject takes.
        id: string,
        -- Vendor and model, else the first label, else the device.
        name: string,
        -- The whole disk, "/dev/sdb".
        device: string,
        can_power_off: boolean,
        is_loop: boolean,
        -- An internal disk (`include_fixed`): never ejected, its rate 0.
        fixed: boolean,
        -- Bytes a second being written now, page cache included: not
        -- safe to pull while it is above 0.
        rate: number,
        -- "mounting", "unmounting", "ejecting" or "".
        busy: string,
        -- Why the last action failed, in words, or "".
        error: string,
        volumes: { Volume },
    } },
    mount: (self: Drives, device: string) -> (),
    unmount: (self: Drives, device: string) -> (),
    -- Unmounts every volume (waiting for the writing to end), then powers
    -- the drive off; a loop device is deleted.
    eject: (self: Drives, id: string) -> (),
    -- Loop devices this user set up count as drives: a stick made of a file.
    include_loops: (self: Drives, on: boolean) -> (),
    -- Internal disks count too, by their volumes mounted outside the
    -- system (a data disk on /mnt/data; never /, /home, /boot): what a file
    -- manager lists beside the sticks. Their free space every ten seconds.
    include_fixed: (self: Drives, on: boolean) -> (),
}

-- @genoma/processes: the machine's processes, read from /proc on a thread of
-- its own, only between watch(true) and watch(false).
export type RunningProcess = {
    pid: number,
    parent: number,
    uid: number,
    -- The kernel's name for it, fifteen letters at most.
    name: string,
    -- Its arguments apart; empty for a kernel thread.
    command: { string },
    -- nil for another user's.
    exe: string?,
    -- "R" running, "S" sleeping, "D" waiting for a disk, "T" stopped, "Z"
    -- ended and not collected, "I" an idle kernel thread.
    state: string,
    -- One of the kernel's own threads.
    kernel: boolean,
    threads: number,
    -- When it started, in ticks since the boot: with the pid, which process
    -- this is. What `signal` takes.
    started: number,
    -- Processor time, 1 being one whole core.
    cpu: number,
    -- Bytes of its own: resident, less what it shares.
    memory: number,
    -- Share of the graphics card's time (its busiest engine), 0…1, and bytes
    -- of video memory; nil for another user's. 0 under NVIDIA's own driver,
    -- which does not say.
    gpu: number?,
    vram: number?,
    -- Bytes a second from and to the disks; nil for another user's.
    read: number?,
    written: number?,
    -- Its place in the unified hierarchy: "/user.slice/…/app-x.scope".
    cgroup: string,
}
export type Processes = {
    -- By pid; empty while nobody watches. Made anew each time it is asked
    -- for: read it in one g.computed. The first list of a watch has no
    -- rates (all 0), and the second follows it at once.
    read list: { RunningProcess },
    -- Whose this interface is.
    read uid: number,
    -- Reads every `interval` seconds (2, and never under 0.25), or stops.
    watch: (self: Processes, on: boolean, interval: number?) -> (),
    -- Sends a signal to the process `pid` that started at `started`, never to
    -- another that was given its pid since. true, or false and why.
    signal: (self: Processes, pid: number, started: number, name: "term" | "kill" | "stop" | "continue" | "interrupt" | "hangup") -> (boolean, string?),
}

-- @genoma/shares: folders on other machines, mounted for the user through
-- gvfs: Windows shares (SMB, with its part `gvfs-smb`) and SFTP. No root;
-- the passwords are kept in the keyring by gvfs; each mount is a folder
-- every program can read. An address is a URI as `parse` gives it.
export type Share = {
    -- Its folder while it is mounted, else nil.
    path: string?,
    -- "connecting", "disconnecting" or "".
    busy: string,
    -- Why the last attempt failed: "password" (it wants one), "refused"
    -- (the one given is wrong), "unreachable", "missing" (gvfs or its part
    -- for this kind is not installed), "busy" (files open on it),
    -- "failed", or ""; and in words.
    error: string,
    message: string,
    -- Asked while it connects (an SSH host not seen before): `answer` it,
    -- or `cancel`.
    question: { message: string, choices: { string } }?,
    -- Bytes left and in all, read when it is mounted and by `measure`.
    free: number?,
    size: number?,
}

export type Shares = {
    -- Every share mounted, by other programs too.
    read list: { { uri: string, name: string, kind: string, path: string } },
    -- What a person types (\\nas\films, smb://me@nas/films,
    -- sftp://me@host/srv) understood, or nil and why not. A password in it
    -- is dropped.
    parse: (self: Shares, typed: string) -> ({ uri: string, name: string, kind: string, host: string, user: string? }?, string?),
    -- How an address stands; a binding that reads it follows it.
    at: (self: Shares, uri: string) -> Share,
    -- Mounts it, unless it is. With no password the keyring's is used, if
    -- there is one. Returns the address with the user in it: the one its
    -- state is under.
    connect: (self: Shares, uri: string, login: { user: string?, password: string?, remember: boolean? }?) -> string,
    -- Gives up an attempt, or puts away the last one's error.
    cancel: (self: Shares, uri: string) -> (),
    -- The choice, from 1, to its question.
    answer: (self: Shares, uri: string, choice: number) -> (),
    -- Unmounts it; with `force`, with files open on it too.
    disconnect: (self: Shares, uri: string, force: boolean?) -> (),
    measure: (self: Shares, uri: string) -> (),
    -- Takes its password out of the keyring.
    forget: (self: Shares, uri: string) -> (),
}

export type GamepadButton =
    "south" | "east" | "west" | "north"
    | "left_bumper" | "right_bumper" | "left_trigger" | "right_trigger"
    | "select" | "start" | "guide" | "left_stick" | "right_stick"
    | "up" | "down" | "left" | "right"

-- @genoma/gamepad: the game controllers. Requiring it is enough for one to
-- walk a `navigate` node: the cross and the left stick are the arrows (held,
-- they go on), the south button is Return and the east one Escape (the other
-- way round on Nintendo's), wherever the keyboard's keys would go.
--
-- No compositor routes a controller: a game in front and an interface behind
-- it both hear every button. So it is heard only while a surface of this
-- interface has the keyboard, unless `listen` says otherwise.
export type Gamepad = {
    -- Those connected. `kind` is whose letters are on the buttons.
    read pads: { { id: number, name: string, kind: "xbox" | "playstation" | "nintendo" | "steam" | "other" } },
    -- The id of the one used last, whose letters to show; nil without one.
    read used: number?,
    -- Sticks from -1 to 1, right and down positive, 0 near their middle;
    -- triggers from 0 to 1. The one used last without a pad.
    axes: (self: Gamepad, pad: number?) -> {
        left_x: number, left_y: number, right_x: number, right_y: number, left_trigger: number, right_trigger: number,
    },
    -- Every button pressed (down) and let go from now on, named by its
    -- place. Those that walk are told here too.
    on_button: (self: Gamepad, handler: (button: GamepadButton, down: boolean, pad: number) -> ()) -> (),
    -- "focused", the default; "always", which hears the buttons (never the
    -- sticks) of whoever is playing too; "never".
    listen: (self: Gamepad, when: "focused" | "always" | "never") -> (),
    -- false: nothing goes where the keys do, all is left to on_button.
    navigate: (self: Gamepad, on: boolean) -> (),
}

-- What a field somewhere says of itself while it wants text.
export type Wanted = {
    purpose: "normal" | "digits" | "number" | "phone" | "url" | "email" | "name"
        | "password" | "pin" | "date" | "time" | "datetime" | "terminal",
    -- Not to be shown, kept or guessed from.
    secret: boolean,
    multiline: boolean,
    -- The text around its caret and what is selected, as much as its
    -- program tells; "" from one that does not.
    before: string,
    selected: string,
    after: string,
}

-- @genoma/typing: into other programs, as a keyboard on the screen or a
-- dictation does. Text goes to the field that wants it, as text, while
-- fields are followed; else it is typed, key by key, into whatever window
-- has the keyboard. The interface's own surface must leave the keyboard
-- where it is (keyboard = "none", the default). Compositors ask first, or
-- not at all: Stroma does. Umbriel has neither way.
export type Typing = {
    -- What the compositor offers: fields to follow, keys to press.
    read can_follow: boolean,
    read can_press: boolean,
    -- Follows the fields that want text: one program a session may, so with
    -- fcitx or ibus running it is "taken", and with this on they are shut
    -- out. Off until asked.
    follow: (self: Typing, on: boolean) -> (),
    read following: "no" | "yes" | "taken",
    -- The field that wants text now; nil without one, or not following.
    read wanted: Wanted?,
    -- Whatever the keyboard's layout; a line's end is Return.
    text: (self: Typing, text: string) -> (),
    -- Text shown in the field, underlined, as not decided yet; the next
    -- text takes its place, "" takes it out. Only while a field wants text.
    compose: (self: Typing, text: string) -> (),
    -- So many characters before the caret (1), or what is selected.
    erase: (self: Typing, characters: number?) -> (),
    -- A key by xkb's name ("Return", "BackSpace", "Left") or its character,
    -- pressed and let go. With down = true it stays down, repeating in the
    -- program as a held key does, until down = false.
    key: (self: Typing, name: string, how: { ctrl: boolean?, shift: boolean?, alt: boolean?, logo: boolean?, down: boolean? }?) -> (),
}

-- @genoma/localsend: files to and from the devices nearby, in LocalSend's
-- protocol (v2), with no LocalSend program: a phone with the LocalSend app
-- open sees this machine and this machine sees it. Nothing touches the
-- network until `start`. Port 53317, TCP and UDP, must be open in a firewall.
export type LocalSendDevice = {
    -- Its fingerprint: the key it is known by.
    id: string,
    alias: string,
    model: string,
    -- "mobile", "desktop", "web", "headless" or "server".
    type: string,
    address: string,
    port: number,
}
export type LocalSendTransfer = {
    id: number,
    outgoing: boolean,
    peer: LocalSendDevice,
    -- "asking" (coming in, waiting for `answer`), "waiting" (going out,
    -- waiting for the other side), "pin" (going out: the other side wants a
    -- PIN, waiting for `pin`), "moving", "done", "declined", "busy"
    -- (the other side has another transfer), "cancelled", "failed".
    stage: string,
    -- Past moving: done, declined, busy, cancelled or failed.
    over: boolean,
    -- Bytes, all of them and those moved so far; and bytes a second.
    total: number,
    moved: number,
    rate: number,
    -- Why it failed, in words; in "pin", what was wrong with the last one.
    error: string,
    -- Where what comes in is written.
    folder: string?,
    -- Each file as sent ("Trip/1.jpg" for a folder's), and where it is or,
    -- received and whole, where it was written.
    files: { { name: string, size: number, type: string, path: string? } },
}
export type LocalSend = {
    read running: boolean,
    -- Why it does not run ("port 53317 is taken (is the LocalSend app
    -- open?)"), or "".
    read error: string,
    -- This machine's, as the others know it.
    read fingerprint: string,
    -- Those heard from in the last minute and a quarter.
    read devices: { LocalSendDevice },
    -- Those of this run, until forgotten.
    read transfers: { LocalSendTransfer },
    -- The devices whose PIN is kept, by name. The PINs themselves stay in
    -- the state folder, readable by their owner alone.
    read remembered: { { id: string, alias: string } },
    -- Serves and says this machine is here; running, takes a new alias,
    -- folder or receive, and starts again for a new port. `alias` defaults
    -- to the host's name, `folder` to the XDG downloads folder, `receive` to
    -- true, `port` (TCP) to 53317. Devices are looked for on 53317 whatever
    -- the port, so they still find this machine; `discovery` (another UDP
    -- port, or false for none) and `state` are for tests.
    start: (self: LocalSend, options: { alias: string?, folder: string?, receive: boolean?, port: number?, discovery: (number | boolean)?, state: string? }?) -> (),
    stop: (self: LocalSend) -> (),
    -- Says this machine is here now: the others answer.
    scan: (self: LocalSend) -> (),
    -- Files and folders to a device, by id: the transfer's id, or nil and why not.
    send: (self: LocalSend, device: string, paths: { string }) -> (number?, string?),
    -- Yes or no to a transfer asking.
    answer: (self: LocalSend, id: number, yes: boolean) -> (),
    -- The PIN a transfer in "pin" waits for. Right, and with `remember`, it
    -- is kept for that device and not asked for again until it is refused.
    pin: (self: LocalSend, id: number, pin: string, remember: boolean?) -> (),
    -- Forgets the PIN kept for a device, by id.
    forget_pin: (self: LocalSend, id: string) -> (),
    -- Stops a transfer, either way; for one asking, no.
    cancel: (self: LocalSend, id: number) -> (),
    -- Takes an ended transfer off the list.
    forget: (self: LocalSend, id: number) -> (),
}

-- @genoma/capture: screenshots through wlr-screencopy, taken on the
-- compositor's side and written apart from the loop. Areas are in the
-- compositor's logical coordinates, the space outputs are laid out in.
export type Capture = {
    -- Whether the compositor offers wlr-screencopy.
    read available: boolean,
    -- A PNG at `path` ("~/" and "$NAME" expanded, its folder made): every
    -- output as laid out, one `output` by name, or a logical `area` across
    -- outputs, at the finest scale among them; what no output covers is
    -- transparent. The callback gets the path, or nil and why.
    screenshot: (
        self: Capture,
        options: { path: string, output: string?, area: { x: number, y: number, w: number, h: number }?, cursor: boolean? },
        on_taken: (path: string?, error: string?) -> ()
    ) -> (),
    -- The colour on screen at a logical point, "#rrggbb": a colour picker.
    colour: (self: Capture, x: number, y: number, on_taken: (hex: string?, error: string?) -> ()) -> (),
}

-- @genoma/portal: xdg-desktop-portal, what the desktop asks of every
-- application, followed as it changes.
export type Portal = {
    -- Whether a portal answers.
    read available: boolean,
    -- org.freedesktop.appearance: "dark", "light" or "default".
    read color_scheme: "dark" | "light" | "default",
    -- "#rrggbb", or nil where the desktop sets none.
    read accent: string?,
    read high_contrast: boolean,
    read reduced_motion: boolean,
    -- The icon theme's name, "" until it is known; once it changes, icons
    -- are found in the new one.
    read icon_theme: string,
    -- The desktop's own file chooser, the dialog applications show. The
    -- callback runs once it closes: paths nil when it was dismissed, error
    -- set when it could not be shown.
    open_file: (self: Portal, options: ChooserOptions?, on_chosen: (paths: { string }?, error: string?) -> ()) -> (),
    -- `name` is the name it proposes; `multiple` and `folders` do not apply.
    save_file: (self: Portal, options: ChooserOptions?, on_chosen: (path: string?, error: string?) -> ()) -> (),
    -- A picture of the screen, saved by the desktop where it keeps them;
    -- `interactive` lets the person choose what. For a compositor without
    -- wlr-screencopy (@genoma/capture); nil when it was dismissed. A
    -- backend that fails without answering leaves the callback uncalled:
    -- xdg-desktop-portal-gnome on niri with more than one output does.
    screenshot: (self: Portal, options: { interactive: boolean? }?, on_taken: (path: string?, error: string?) -> ()) -> (),
}

-- @genoma/mime: what a file is and what opens it: the shared MIME database
-- and mimeapps.list, as every freedesktop program reads them. Read again
-- when they change.
export type Mime = {
    -- A file's type ("image/png", "inode/directory"): by its name, its
    -- beginning read only when the name leaves it open.
    of: (self: Mime, path: string) -> string,
    -- What a name alone says, or nil; of several types, the likeliest.
    of_name: (self: Mime, name: string) -> string?,
    -- What a type is called, in the user's language: "PNG image".
    description: (self: Mime, mime: string) -> string,
    -- The icons that stand for it, the most precise first.
    icon_names: (self: Mime, mime: string) -> { string },
    -- The first of them the icon theme has, as a file (with a size, the one
    -- drawn for it), or nil.
    icon: (self: Mime, mime: string, size: number?) -> string?,
    -- Whether a type is a kind of another: every source file is text/plain.
    is_a: (self: Mime, mime: string, parent: string) -> boolean,
    -- What opens it, the default first, then what opens what it is a kind
    -- of; apps:launch(app.id, nil, { path }) opens a file with one.
    apps: (self: Mime, mime: string) -> { AppEntry },
    -- What opens it when nobody chooses, or nil.
    default: (self: Mime, mime: string) -> AppEntry?,
    -- The default from now on for every program, in the user's own
    -- mimeapps.list; an error when the application does not exist.
    set_default: (self: Mime, mime: string, id: string) -> (),
}

-- @genoma/thumbnails: small pictures of files, in the cache every
-- freedesktop program shares. Made a few at a time, off the loop, while a
-- binding looks at them: a row scrolled away before its turn is not made.
export type Thumbnails = {
    -- A file's thumbnail, a PNG for g.image: nil until it is made, or when
    -- it has none. `size` is the longest side at most ("normal" 128,
    -- "large" 256, the default, "x-large" 512, "xx-large" 1024). Give the
    -- entry's `modified` and a file that changes is pictured again, and one
    -- that has not is not looked at; its `mime` saves finding it out. Not
    -- made of what is on a network, only shown when it is there already.
    -- A video's is Genoma's own: a frame a tenth of the way in, upright.
    of: (self: Thumbnails, path: string, options: { size: ("normal" | "large" | "x-large" | "xx-large")?, modified: number?, mime: string? }?) -> string?,
    -- Whether files of a type can have one.
    can: (self: Thumbnails, mime: string) -> boolean,
}

export type FileSeen = { dir: boolean, size: number, modified: number }

-- What only a person can say. `answers` are the ones it takes.
export type FileQuestion = {
    -- "exists": the name is taken; "failed": it could not be done;
    -- "space": more than fits; "password": an archive is locked, answered
    -- "retry" with the password (files:answer's fourth) or "cancel".
    kind: "exists" | "failed" | "space" | "password",
    -- "replace", "merge" (a folder into the one there), "keep_both",
    -- "skip", "retry", "cancel". To "space", "skip" goes on anyway.
    answers: { string },
    path: string,
    -- Of "exists": what is there.
    to: string?,
    source: FileSeen?,
    target: FileSeen?,
    -- Of "failed": why, in words.
    error: string?,
    -- Of "space", bytes.
    needed: number?,
    available: number?,
    -- Of "password": the one given was not it.
    wrong: boolean?,
}

export type FileJob = {
    id: number,
    kind: "copy" | "move" | "link" | "delete" | "trash" | "restore" | "erase" | "extract" | "compress",
    -- "waiting" for the ones before it; "finishing": the disk is writing
    -- the last of it.
    state: "waiting" | "preparing" | "running" | "paused" | "asking" | "finishing",
    -- How many things were asked for, and the folder they go to.
    count: number,
    to: string?,
    bytes: number,
    total_bytes: number,
    files: number,
    total_files: number,
    current: string,
    -- Bytes a second, lately; across disks, as the disk takes them.
    rate: number,
    -- Seconds, as far as can be told.
    remaining: number?,
    question: FileQuestion?,
}

-- What came of a job: where each thing is now, what was left out (by an
-- answer, or for what it is: a pipe, a device), and what a copy could not
-- keep ("permissions", "times", "attributes", "changes" made meanwhile).
export type FileResult = { cancelled: boolean, made: { string }, skipped: { string }, lost: { string } }

export type FileMeasure = {
    bytes: number,
    -- Less where there are holes, more for small files.
    on_disk: number,
    files: number,
    folders: number,
    -- Folders that could not be read.
    unread: number,
}

-- @genoma/files: what is done to files, as jobs. Nothing is overwritten
-- without an answer, a file appears whole under its name or not at all, and
-- what moves across disks is removed only once its copy is on the disk. One
-- copies at a time, in the order asked; what only changes names does not
-- wait. Jobs outlive a reload. Paths are absolute, byte for byte.
export type Files = {
    -- What is being done and what waits; one that ended is told to its
    -- on_done and gone from here. A binding that reads it follows it all,
    -- a few times a second while something is done.
    read jobs: { FileJob },
    -- Into a folder, each under its own name; copied into the folder it is
    -- in, a thing becomes "name (2)". Gives the job's id.
    copy: (self: Files, paths: { string }, to: string, on_done: ((result: FileResult) -> ())?) -> number,
    move: (self: Files, paths: { string }, to: string, on_done: ((result: FileResult) -> ())?) -> number,
    -- Symbolic links to them.
    link: (self: Files, paths: { string }, to: string, on_done: ((result: FileResult) -> ())?) -> number,
    -- For good: ask first.
    delete: (self: Files, paths: { string }, on_done: ((result: FileResult) -> ())?) -> number,
    trash: (self: Files, paths: { string }, on_done: ((result: FileResult) -> ())?) -> number,
    -- What an archive holds (zip, tar with any compression, 7z, rar, iso, a
    -- lone .gz…), into a folder: one thing alone as itself, more in a folder
    -- named after the archive, either under a name nothing has; never
    -- outside it. A locked one asks for its password. `made` is where it
    -- came out.
    extract: (self: Files, archive: string, to: string, on_done: ((result: FileResult) -> ())?) -> number,
    -- A new archive of `paths`, each under its own name, of the kind its
    -- name says (.zip, .tar.xz, .7z, .tar.gz, .tar.zst…), never over
    -- another: "name (2).zip" then. A password locks a zip (AES-256).
    compress: (self: Files, paths: { string }, archive: string, options: { password: string? }?, on_done: ((result: FileResult) -> ())?) -> number,
    pause: (self: Files, id: number) -> (),
    resume: (self: Files, id: number) -> (),
    -- What is whole stays, what is half made is taken away.
    cancel: (self: Files, id: number) -> (),
    -- `for_all`: and to every question of that kind this job asks; `text`,
    -- the password a "password" question is answered "retry" with.
    answer: (self: Files, id: number, answer: string, for_all: boolean?, text: string?) -> (),
    -- At once, and never over another; the new path, or why not.
    rename: (self: Files, path: string, name: string, on_done: ((path: string?, error: string?) -> ())?) -> (),
    make_folder: (self: Files, folder: string, name: string, on_done: ((path: string?, error: string?) -> ())?) -> (),
    make_file: (self: Files, folder: string, name: string, on_done: ((path: string?, error: string?) -> ())?) -> (),
    -- What a properties panel says of one thing, of itself (a link's are the
    -- link's); nil when it is not there. Found out off the loop. `mode` is its
    -- permission bits; `created` is nil where the disk does not keep it; `free`
    -- and `total` are its disk's, bytes.
    facts: (self: Files, path: string, on_told: (facts: {
        mode: number,
        owner: string,
        group: string,
        created: number?,
        modified: number,
        accessed: number,
        target: string?,
        links: number,
        free: number,
        total: number,
    }?) -> ()) -> (),
    -- A user extended attribute of each set, or taken off (nil): of the thing
    -- itself, so never a link's. Told those it could not be done to.
    set_attribute: (self: Files, paths: { string }, name: string, value: string?, on_done: ((failed: { string }) -> ())?) -> (),
    -- Whether moving them into a folder only changes names: they are on
    -- its disk. Found out off the loop.
    same_disk: (self: Files, paths: { string }, to: string, on_told: (same: boolean) -> ()) -> (),
    -- Why nothing can be called that, or nil: told as it is typed.
    check_name: (self: Files, name: string) -> string?,
    -- What is in them, counted off the loop; told of as it grows, then whole.
    measure: (self: Files, paths: { string }, on_measured: (total: FileMeasure, whole: boolean) -> ()) -> Stoppable,
}

-- @genoma/trash: what was thrown away, in the home's trash and each disk's
-- own, as every freedesktop file manager shares it; followed. files:trash
-- puts things there.
export type Trash = {
    -- The latest first. `path` is where it was, `file` where it is and
    -- what the rest here go by, `deleted` seconds since 1970.
    read items: { { name: string, path: string, file: string, deleted: number, dir: boolean, size: number, mime: string } },
    read count: number,
    read loading: boolean,
    -- Back where they were, their folder made again if it went too; a job
    -- of @genoma/files.
    restore: (self: Trash, files: { string }, on_done: ((result: FileResult) -> ())?) -> number,
    -- For good: ask first.
    erase: (self: Trash, files: { string }, on_done: ((result: FileResult) -> ())?) -> number,
    empty: (self: Trash, on_done: ((result: FileResult) -> ())?) -> number,
    -- Looked for again: a disk was plugged in.
    reload: (self: Trash) -> (),
}

export type ChooserOptions = {
    -- Defaults to "Open File", "Open Folder" or "Save File".
    title: string?,
    -- The label of the button that accepts.
    accept: string?,
    -- More than one file.
    multiple: boolean?,
    -- Folders rather than files.
    folders: boolean?,
    -- The groups it can be narrowed to, the first chosen at the start.
    filters: { { name: string, patterns: { string }?, mime: { string }? } }?,
    -- The folder it starts in; "~/" and "$NAME" are expanded.
    folder: string?,
    -- Save: the name it proposes.
    name: string?,
}

export type User = {
    uid: number,
    login: string,
    -- The real name, or the login when there is none.
    name: string,
    -- A picture that can be read (AccountsService's, else ~/.face), or nil.
    icon: string?,
    email: string,
    language: string,
    administrator: boolean,
    locked: boolean,
    home: string,
    shell: string,
    -- How many times they logged in.
    logins: number,
}

-- @genoma/accounts: AccountsService. Without it, `me` still comes from
-- /etc/passwd and ~/.face, and nothing can be set.
export type Accounts = {
    read available: boolean,
    -- This session's user.
    read me: User,
    -- The people (no system accounts), most logged in first: a greeter's.
    read users: { User },
    -- The last change's failure, or "".
    read error: string,
    -- A new picture, copied where the greeter and the lock read it.
    set_icon: (self: Accounts, path: string) -> (),
    set_name: (self: Accounts, name: string) -> (),
}

-- @genoma/session: logind. What the machine can do and doing it, the moment before sleep, inhibitors.
export type Session = {
    -- Whether logind answers.
    read available: boolean,
    -- Each "yes", "no", "challenge" (a password, through polkit) or "na".
    read can: { suspend: string, hibernate: string, hybrid_sleep: string, reboot: string, power_off: string },
    -- True from logind's PrepareForSleep(true) to (false): the moment to
    -- lock, held open by a "delay" inhibitor on "sleep".
    read preparing_for_sleep: boolean,
    read preparing_for_shutdown: boolean,
    -- Moves on each request to lock this session (loginctl lock-session).
    read lock_requests: number,
    -- Moves on each request to unlock it.
    read unlock_requests: number,
    read inhibitors: { { what: string, who: string, why: string, mode: string, uid: number, pid: number } },
    suspend: (self: Session) -> (),
    hibernate: (self: Session) -> (),
    hybrid_sleep: (self: Session) -> (),
    reboot: (self: Session) -> (),
    power_off: (self: Session) -> (),
    -- logind asked to lock this session: every listener hears it.
    lock_session: (self: Session) -> (),
    -- session:inhibit("sleep", "Locking first", "delay"): what ("sleep",
    -- "shutdown", "idle", "handle-lid-switch", joined by ':'), why, and the
    -- mode, "block" (the default) or "delay".
    inhibit: (self: Session, what: string, why: string, mode: string?) -> Inhibition,
}

-- A hold on the spectrum: the capture runs while any is held.
export type SpectrumHold = {
    release: (self: SpectrumHold) -> (),
}

-- @genoma/spectrum: the sound as bands, captured by `genoma spectrum` only while held.
export type Spectrum = {
    -- Each channel's 64 bands, low to high (30 Hz to 16 kHz, logarithmic),
    -- 0…1; empty while nobody holds it. A shader's values take them as
    -- they are.
    read left: { number },
    read right: { number },
    -- The loudest band of either.
    read level: number,
    -- Whether the capture runs.
    read running: boolean,
    -- The stereo image, while a hold asked for it (Sinestesia's Imaging):
    -- each band's direction in radians, 0 straight ahead, +stage the right
    -- speaker and -stage the left (the front arc only, within the stage);
    -- how diffuse it is, 0 a localised source, 1 a field with no
    -- direction; its energy, 0…1. Empty otherwise.
    read azimuth: { number },
    read diffuseness: { number },
    read energy: { number },
    -- Half the stereo stage, radians (π/6: the speakers at ±30°).
    read stage: number,
    -- spectrum:hold(), or spectrum:hold { imaging = true } for the stereo
    -- image too (two transforms more while held).
    hold: (self: Spectrum, options: { imaging: boolean? }?) -> SpectrumHold,
    -- "output" (what leaves the machine, the default) or "input" (the
    -- microphone), from the next start.
    listen_to: (self: Spectrum, source: string) -> (),
}
