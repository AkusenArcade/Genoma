//! `genoma snapshot <dir>`: an interface run without a compositor, each of
//! its surfaces drawn into a picture and its tree written as JSON. A shell
//! seen and checked by a script or in CI, on a machine with a GPU but no
//! desktop, and a change compared with the picture before it.
//!
//!   genoma snapshot <dir> [--out DIR] [--size WxH] [--output NAME] [--wait SECONDS] [--frames]
//!                         [--entry FILE] [--mock @genoma/NAME=FILE]…
//!                         [--ipc "TARGET FUNCTION ARGS…" | --click ID | --wheel "ID DX DY"
//!                          | --pointer "N X Y" | --sleep SECONDS]…
//!
//! The interface gets one screen of that size and name (1920×1080, "SNAP"
//! unless told), its services as they are on this machine, and `--wait`
//! seconds (1 by default) for its timers and animations. After the load, in
//! the order written, each `--ipc` is a call as `genoma ipc` makes it
//! (`--ipc "cell toggle clock"`), each `--click` a press and release on the
//! node of that id, each `--wheel` a touchpad's movement over it (logical
//! units, down and right positive, as a finger dragged up and left moves a
//! list), each `--pointer` the pointer brought to that point of surface N
//! (the number its picture is named with), logical units: what is under
//! hears it enter and move, and a shader reading the pointer sees it
//! there. Each `--sleep` is time going by. `--frames` draws every frame of
//! the waits, not only the last: a simulation steps only as it is drawn. A `--mock` gives a module
//! of the test's own for a service (`--mock @genoma/vitals=busy.luau`, a
//! table with the readings a cell is to be seen with). Into `--out`
//! (`snapshot/` by default) go `<n>-<namespace>.png` for each surface
//! present and `tree.json`.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use genoma_render::{Renderer, cosmic_text::FontSystem};
use genoma_scene::Scene;
use genoma_script::{OutputInfo, Script, SurfaceSpec};
use smithay_client_toolkit::reexports::calloop::EventLoop;

#[derive(Debug)]
struct Options {
    dir: PathBuf,
    out: PathBuf,
    size: (u32, u32),
    output: String,
    wait: f64,
    entry: Option<String>,
    mocks: Vec<(String, PathBuf)>,
    steps: Vec<Step>,
    /// Every frame of the waits drawn, not only the last: a simulation
    /// steps only as it is drawn, at most eight steps a frame.
    frames: bool,
}

/// What is done after the load, in the order written.
#[derive(Debug, PartialEq)]
enum Step {
    Ipc(Vec<String>),
    Click(String),
    Wheel(String, f64, f64),
    Pointer(usize, f32, f32),
    Sleep(f64),
}

fn options(args: Vec<String>) -> Result<Options, String> {
    let mut it = args.into_iter();
    let mut o = Options {
        dir: PathBuf::new(),
        out: PathBuf::from("snapshot"),
        size: (1920, 1080),
        output: "SNAP".into(),
        wait: 1.0,
        entry: None,
        mocks: Vec::new(),
        steps: Vec::new(),
        frames: false,
    };
    let mut dir = None;
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--out" => o.out = PathBuf::from(value("--out")?),
            "--size" => {
                let v = value("--size")?;
                let (w, h) = v.split_once(['x', '×']).ok_or("--size is WIDTHxHEIGHT")?;
                o.size = (w.parse().map_err(|_| "--size: a width")?, h.parse().map_err(|_| "--size: a height")?);
            }
            "--output" => o.output = value("--output")?,
            "--frames" => o.frames = true,
            "--wait" => o.wait = value("--wait")?.parse().map_err(|_| "--wait: seconds")?,
            "--entry" => o.entry = Some(value("--entry")?),
            "--ipc" => o.steps.push(Step::Ipc(value("--ipc")?.split_whitespace().map(str::to_owned).collect())),
            "--click" => o.steps.push(Step::Click(value("--click")?)),
            "--wheel" => {
                let v = value("--wheel")?;
                let w: Vec<&str> = v.split_whitespace().collect();
                let number = |s: &str| s.parse::<f64>().map_err(|_| "--wheel is \"ID DX DY\"".to_owned());
                let [id, dx, dy] = w.as_slice() else { return Err("--wheel is \"ID DX DY\"".into()) };
                o.steps.push(Step::Wheel((*id).to_owned(), number(dx)?, number(dy)?));
            }
            "--pointer" => {
                let v = value("--pointer")?;
                let parts: Vec<&str> = v.split_whitespace().collect();
                let [n, x, y] = parts.as_slice() else { return Err("--pointer is \"N X Y\"".into()) };
                let n = n.parse::<usize>().map_err(|_| format!("--pointer: {n} is not a surface's number"))?;
                let at = |f: &str| f.parse::<f32>().map_err(|_| format!("--pointer: {f} is not a number"));
                o.steps.push(Step::Pointer(n, at(x)?, at(y)?));
            }
            "--sleep" => o.steps.push(Step::Sleep(value("--sleep")?.parse().map_err(|_| "--sleep: seconds")?)),
            "--mock" => {
                let v = value("--mock")?;
                let (name, path) = v.split_once('=').ok_or("--mock is @genoma/NAME=FILE")?;
                o.mocks.push((name.to_owned(), PathBuf::from(path)));
            }
            other if dir.is_none() && !other.starts_with("--") => dir = Some(PathBuf::from(other)),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    o.dir = dir.ok_or("genoma snapshot <dir>: the interface to draw")?;
    Ok(o)
}

/// Whether a surface description is drawn on the one screen.
fn on_screen(spec: &SurfaceSpec, output: &str) -> bool {
    match (&spec.outputs, &spec.output) {
        _ if spec.all_outputs => true,
        (Some(list), _) => list.iter().any(|o| o == output),
        (None, Some(o)) => o == output,
        (None, None) => true,
    }
}

/// The size a surface is laid out at, as the compositor would give it: a
/// window its own, a full or lock surface the screen's, one that spans an
/// edge the screen's width, anything else what its content asks for.
fn bounds(spec: &SurfaceSpec, screen: (u32, u32)) -> (Option<f32>, Option<f32>) {
    let (w, h) = (screen.0 as f32, screen.1 as f32);
    if let Some(window) = &spec.window {
        return (Some(window.size.0 as f32), Some(window.size.1 as f32));
    }
    let has = |edge: &str| spec.anchor.iter().any(|a| a == edge);
    if spec.full || spec.layer == "lock" {
        return (Some(w), Some(h));
    }
    (
        (has("left") && has("right")).then_some(w),
        (has("top") && has("bottom")).then_some(h),
    )
}

pub fn run(args: Vec<String>) -> i32 {
    match snapshot(args) {
        Ok(n) => {
            println!("{n} surfaces drawn");
            0
        }
        Err(e) => {
            eprintln!("genoma snapshot: {e}");
            1
        }
    }
}

fn snapshot(args: Vec<String>) -> Result<usize, String> {
    let o = options(args)?;
    let dir = o.dir.canonicalize().map_err(|e| format!("{}: {e}", o.dir.display()))?;
    std::fs::create_dir_all(&o.out).map_err(|e| format!("{}: {e}", o.out.display()))?;
    let fonts = Arc::new(Mutex::new(FontSystem::new()));
    let renderer = Renderer::spawn(None, fonts.clone()).map_err(|e| e.to_string())?;
    let mut event_loop: EventLoop<'static, ()> = EventLoop::try_new().map_err(|e| e.to_string())?;
    let handle = event_loop.handle();

    let (services, streams) = crate::services();
    let host: genoma_script::io::HostRef = Rc::new(crate::LoopHost(handle.clone(), fonts.clone(), Some(renderer.pictures())));
    let script = Rc::new(RefCell::new(Script::new(&dir, services.clone(), host)));
    if let Some(entry) = &o.entry {
        script.borrow_mut().set_entry(entry);
    }
    for (name, path) in &o.mocks {
        let path = path.canonicalize().map_err(|e| format!("--mock {name}: {}: {e}", path.display()))?;
        script.borrow_mut().mock(name, path);
    }
    script.borrow_mut().set_outputs(vec![OutputInfo {
        name: o.output.clone(),
        description: "genoma snapshot".into(),
        make: String::new(),
        model: String::new(),
        size: Some(o.size),
    }]);
    let specs = script.borrow_mut().evaluate()?;
    let mut targets = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        if !on_screen(spec, &o.output) {
            continue;
        }
        let area = spec.window.as_ref().map(|w| w.size).or(Some(o.size));
        targets.push((i, Some(o.output.clone()), Rc::new(RefCell::new(Scene::new(fonts.clone()))), area));
    }
    script.borrow_mut().mount(&targets)?;
    let mut sources = crate::Sources { services, streams, bus: None, started: Vec::new() };
    sources.start(|s| script.borrow().wants(s), &handle);
    // The interface's own time: timers, services and animations, with every
    // scene advanced as frames would advance it.
    let mut pass = |seconds: f64| -> Result<(), String> {
        let started = Instant::now();
        loop {
            event_loop.dispatch(Some(Duration::from_millis(16)), &mut ()).map_err(|e| e.to_string())?;
            for (t, (spec, _, scene, _)) in targets.iter().enumerate() {
                let (w, h) = bounds(&specs[*spec], o.size);
                let (ready, sized, news) = {
                    let mut s = scene.borrow_mut();
                    let _ = s.advance(Instant::now(), 1.0);
                    let size = s.layout(w, h);
                    let list = s.draw_list(1.0);
                    if o.frames {
                        let (pw, ph) = (size.0.ceil().max(1.0) as u32, size.1.ceil().max(1.0) as u32);
                        renderer.snapshot(pw, ph, list)?;
                    }
                    (s.take_ready(), s.take_sized(), s.take_field_news())
                };
                // Told after the frame, as the runtime tells them: a node
                // that sizes itself from its own size (a stage scaled to
                // its window) is drawn here as it is on a screen.
                for node in ready {
                    script.borrow().dispatch(t, node, genoma_script::Input::Ready);
                }
                for (node, w, h) in sized {
                    script.borrow().dispatch(t, node, genoma_script::Input::Size(w, h));
                }
                for (node, news) in news {
                    if let Some(c) = news.caret {
                        script.borrow().dispatch(t, node, genoma_script::Input::Caret(c));
                    }
                    if let Some(s) = news.scroll {
                        script.borrow().dispatch(t, node, genoma_script::Input::Scrolled(s));
                    }
                }
            }
            if started.elapsed().as_secs_f64() >= seconds {
                return Ok(());
            }
        }
    };
    // Laid out once before anything is pressed: a node is found where it
    // was drawn.
    pass(0.05)?;
    for step in &o.steps {
        match step {
            Step::Ipc(call) => {
                let [target, function, rest @ ..] = call.as_slice() else { return Err(format!("--ipc {call:?}: a target and a function")) };
                let said = script.borrow().ipc(target, function, rest)?;
                log::info!("ipc {target} {function}: {said}");
            }
            Step::Click(id) => {
                let (t, node) = shown(&targets, id).ok_or_else(|| format!("--click {id}: no node with that id is shown"))?;
                let [_, _, w, h] = targets[t].2.borrow().extent(node).unwrap_or([0.0; 4]);
                let (x, y) = (w / 2.0, h / 2.0);
                for input in [genoma_script::Input::Press(0x110, x, y, false), genoma_script::Input::Release(0x110, x, y), genoma_script::Input::Click(0x110, x, y, 1)] {
                    script.borrow().dispatch(t, node, input);
                }
            }
            Step::Wheel(id, dx, dy) => {
                let (t, node) = shown(&targets, id).ok_or_else(|| format!("--wheel {id}: no node with that id is shown"))?;
                script.borrow().dispatch(t, node, genoma_script::Input::Wheel(*dx, *dy, false));
            }
            &Step::Pointer(t, x, y) => {
                let scene = targets.get(t).ok_or_else(|| format!("--pointer {t}: there is no surface {t}"))?.2.clone();
                scene.borrow_mut().set_pointer(Some((x, y, false)));
                // As the runtime tells it: the node under the pointer and
                // each of its ancestors entered, outermost first, then the
                // move to the one under it.
                let hit = scene.borrow().hit_test(x, y);
                if let Some(hit) = hit {
                    let mut chain = vec![hit];
                    while let Some(up) = scene.borrow().parent(*chain.last().unwrap()) {
                        chain.push(up);
                    }
                    for n in chain.iter().rev() {
                        script.borrow().dispatch(t, *n, genoma_script::Input::Hover(true));
                    }
                    script.borrow().dispatch(t, hit, genoma_script::Input::Move(x, y));
                }
            }
            Step::Sleep(seconds) => pass(*seconds)?,
        }
        pass(0.05)?;
    }
    pass(o.wait)?;

    let wishes = script.borrow().take_wishes().unwrap_or_default();
    let mut tree = Vec::new();
    let mut drawn = 0;
    for (n, (spec_index, _, scene, _)) in targets.iter().enumerate() {
        let spec = &specs[*spec_index];
        let present = wishes.get(n).is_none_or(|w| w.present);
        let (w, h) = bounds(spec, o.size);
        let mut s = scene.borrow_mut();
        let _ = s.advance(Instant::now(), 1.0);
        let size = s.layout(w, h);
        let list = s.draw_list(1.0);
        let (pw, ph) = (size.0.ceil().max(1.0) as u32, size.1.ceil().max(1.0) as u32);
        let name = format!("{n}-{}", spec.namespace);
        let mut picture = serde_json::Value::Null;
        if present {
            let rgba = renderer.snapshot(pw, ph, list)?;
            let path = o.out.join(format!("{name}.png"));
            write_png(&path, pw, ph, &rgba)?;
            picture = serde_json::Value::String(path.display().to_string());
            drawn += 1;
        }
        let nodes: Vec<serde_json::Value> = s
            .inspect()
            .into_iter()
            .map(|n| {
                serde_json::json!({
                    "node": n.node, "parent": n.parent, "depth": n.depth, "kind": n.kind, "role": n.role,
                    "name": n.name, "id": n.id, "text": n.text, "bounds": n.bounds, "present": n.present, "props": n.props,
                })
            })
            .collect();
        tree.push(serde_json::json!({
            "surface": n, "namespace": spec.namespace, "present": present, "size": [pw, ph],
            "picture": picture, "nodes": nodes,
        }));
    }
    let json = serde_json::to_string_pretty(&tree).map_err(|e| e.to_string())?;
    std::fs::write(o.out.join("tree.json"), json + "\n").map_err(|e| e.to_string())?;
    Ok(drawn)
}

/// The node of that id a hand could reach: in the first tree where it is
/// laid out with a size (a cell has a node on every surface it could be on),
/// else the first found.
type Target = (usize, Option<String>, Rc<RefCell<Scene>>, Option<(u32, u32)>);

fn shown(targets: &[Target], id: &str) -> Option<(usize, genoma_scene::NodeId)> {
    let found: Vec<(usize, genoma_scene::NodeId)> =
        targets.iter().enumerate().filter_map(|(t, (_, _, scene, _))| scene.borrow().find(id).map(|n| (t, n))).collect();
    found
        .iter()
        .find(|(t, n)| targets[*t].2.borrow().extent(*n).is_some_and(|[_, _, w, h]| w > 0.0 && h > 0.0))
        .or(found.first())
        .copied()
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(anchor: &[&str], full: bool) -> SurfaceSpec {
        SurfaceSpec {
            anchor: anchor.iter().map(|a| (*a).to_owned()).collect(),
            margin: [0; 4],
            layer: "top".into(),
            output: None,
            reserve: false,
            reserve_strip: None,
            full,
            above_zones: false,
            outputs: None,
            all_outputs: false,
            namespace: "t".into(),
            popup: None,
            window: None,
            picture: None,
            keyboard: "none".into(),
        }
    }

    #[test]
    fn a_surface_is_laid_out_as_the_compositor_would_give_it() {
        let screen = (1920, 1080);
        assert_eq!(bounds(&spec(&["top", "left", "right"], false), screen), (Some(1920.0), None), "a bar spans its edge");
        assert_eq!(bounds(&spec(&["top"], false), screen), (None, None), "a corner piece is its content");
        assert_eq!(bounds(&spec(&[], true), screen), (Some(1920.0), Some(1080.0)), "a full one is the screen");
    }

    #[test]
    fn options_read_as_written() {
        let o = options(["shell", "--size", "800x600", "--ipc", "cell toggle clock", "--wait", "0.5"].map(String::from).to_vec()).unwrap();
        assert_eq!((o.dir, o.size, o.wait), (PathBuf::from("shell"), (800, 600), 0.5));
        assert_eq!(o.steps, vec![Step::Ipc(vec!["cell".to_owned(), "toggle".into(), "clock".into()])]);
        let o = options(["s", "--click", "ok", "--wheel", "list 0 120", "--sleep", "1", "--mock", "@genoma/vitals=v.luau"].map(String::from).to_vec()).unwrap();
        let h = options(["s", "--pointer", "0 120 18.5"].map(String::from).to_vec()).unwrap();
        assert_eq!(h.steps, vec![Step::Pointer(0, 120.0, 18.5)]);
        assert_eq!(o.steps, vec![Step::Click("ok".into()), Step::Wheel("list".into(), 0.0, 120.0), Step::Sleep(1.0)]);
        assert_eq!(o.mocks, vec![("@genoma/vitals".to_owned(), PathBuf::from("v.luau"))]);
        assert!(options(vec!["--size".into()]).is_err());
        assert!(options(vec![]).unwrap_err().contains("the interface"));
        assert!(!on_screen(&SurfaceSpec { output: Some("DP-1".into()), ..spec(&[], false) }, "SNAP"));
    }
}
