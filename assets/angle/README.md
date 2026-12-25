# ANGLE runtime (Windows x64)

`libEGL.dll` / `libGLESv2.dll` — ANGLE 2.1.27283 (git 401e94882e22), required at
runtime by the Servo engine (surfman renders through EGL). `build.rs` copies them
next to `aurora.exe` when the `servo-engine` feature is on.

They are vendored because current Chrome/Edge builds no longer ship them as
separate DLLs. ANGLE is BSD-3-Clause licensed: https://chromium.googlesource.com/angle/angle
