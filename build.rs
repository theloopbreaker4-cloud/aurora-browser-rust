#[cfg(windows)]
fn main() {
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/aurora.ico");
    res.compile().unwrap();

    // Auto-copy EGL DLLs for servo-engine feature
    #[cfg(feature = "servo-engine")]
    copy_egl_dlls();
}

#[cfg(windows)]
#[cfg(feature = "servo-engine")]
fn copy_egl_dlls() {
    use std::path::Path;

    let out_dir = std::env::var("OUT_DIR").unwrap_or_default();
    // OUT_DIR is like: target/debug/build/aurora-xxx/out
    // We want: target/debug/
    let target_dir = Path::new(&out_dir)
        .ancestors()
        .nth(3)
        .map(|p| p.to_path_buf())
        .unwrap_or_default();

    // ANGLE runtime DLLs are vendored in assets/angle (see README there) so a
    // fresh clone runs the Servo engine without any manual copying.
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("angle");
    println!("cargo:rerun-if-changed=assets/angle");

    for dll in &["libEGL.dll", "libGLESv2.dll"] {
        let src = src_dir.join(dll);
        let dst = target_dir.join(dll);
        if !src.exists() {
            println!("cargo:warning=missing {} - Servo engine will not start", src.display());
        } else if !dst.exists() {
            if let Err(e) = std::fs::copy(&src, &dst) {
                println!("cargo:warning=failed to copy {}: {e}", dll);
            }
        }
    }
}

#[cfg(not(windows))]
fn main() {}
