use std::{env, fs::File, io, path::PathBuf};

use flate2::{write::ZlibEncoder, Compression};

fn main() -> io::Result<()> {
    const FONT: &str = "assets/VelmiraCJK-Regular.ttf";

    println!("cargo:rerun-if-changed={FONT}");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
    let mut asset = File::open(FONT)?;
    let mut compressed = ZlibEncoder::new(
        File::create(output.join("VelmiraCJK-Regular.ttf.zlib"))?,
        Compression::best(),
    );
    io::copy(&mut asset, &mut compressed)?;
    compressed.finish()?;
    Ok(())
}
