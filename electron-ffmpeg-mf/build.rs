// ffmpeg-mf.cjs builds this crate against one exact free ffmpeg.dll: it writes the forwarders (every export of
// that DLL this one doesn't make itself) into a .def file and passes what identifies that DLL, so the proxy can tell at
// run time that ffmpeg_real.dll is the very build its struct offsets were read from. A plain `cargo test` has none of it
// and builds the unit tests only.
fn main() {
    for key in ["FFMPEG_MF_DEF", "FFMPEG_MF_REAL_STAMP", "FFMPEG_MF_REAL_IMAGE_SIZE", "FFMPEG_MF_REAL_SHA256", "FFMPEG_MF_ELECTRON", "FFMPEG_MF_DEBUG_LOGFILE"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    if let Ok(def) = std::env::var("FFMPEG_MF_DEF") {
        println!("cargo:rerun-if-changed={def}");
        println!("cargo:rustc-cdylib-link-arg={}", def.replace('\\', "/"));
    }
    let get = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    println!("cargo:rustc-env=FFMPEG_MF_REAL_STAMP={}", get("FFMPEG_MF_REAL_STAMP", "0"));
    println!("cargo:rustc-env=FFMPEG_MF_REAL_IMAGE_SIZE={}", get("FFMPEG_MF_REAL_IMAGE_SIZE", "0"));
    println!("cargo:rustc-env=FFMPEG_MF_REAL_SHA256={}", get("FFMPEG_MF_REAL_SHA256", "none"));
    println!("cargo:rustc-env=FFMPEG_MF_ELECTRON={}", get("FFMPEG_MF_ELECTRON", "none"));
}
