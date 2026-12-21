//! `cargo run -p genoma-picture --example read IN OUT.png [MOST]`: a
//! picture as Genoma reads it, upright and in sRGB, written as a PNG.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, rest @ ..] = args.as_slice() else {
        eprintln!("read IN OUT.png [MOST]");
        std::process::exit(2);
    };
    let most = rest.first().and_then(|m| m.parse().ok());
    let started = std::time::Instant::now();
    match genoma_picture::read(std::path::Path::new(input), most) {
        Ok(p) => {
            println!("{input}: {}x{} in {:.0} ms, size {:?}", p.width(), p.height(), started.elapsed().as_secs_f64() * 1000.0, genoma_picture::size(std::path::Path::new(input)));
            p.save(output).unwrap();
            if let Some(t) = genoma_picture::taken(std::path::Path::new(input)) {
                println!("{t:?}");
            }
        }
        Err(e) => {
            eprintln!("{input}: {e}");
            std::process::exit(1);
        }
    }
}
