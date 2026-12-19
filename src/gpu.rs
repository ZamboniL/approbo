// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing the window on the GPU under WSL.
//!
//! WSLg can pass the GPU through to Linux (`/dev/dxg`), and Mesa has a driver for
//! it, `d3d12`, but Mesa often draws with `llvmpipe` on the CPU instead. That makes
//! every frame of the window several times slower. Setting `GALLIUM_DRIVER=d3d12`
//! fixes it where the GPU driver works, and where it doesn't it can stop the window
//! opening at all. So approbo tries it first, out of sight: a copy of approbo
//! starts with `APPROBO_GL_PROBE` set, makes an OpenGL context with no window
//! through `d3d12`, and records in `gpu.json` whether it got the GPU. A crash or a
//! hang only ends that copy. Later runs read the record first thing in `main`,
//! before any thread exists, and set `GALLIUM_DRIVER` when the GPU worked.
//!
//! The record is keyed on the GPU and Mesa driver files, so an update to either
//! tries again. The first window, while the probe runs, still draws on the CPU.
//! Setting `GALLIUM_DRIVER`, `LIBGL_ALWAYS_SOFTWARE` or
//! `MESA_LOADER_DRIVER_OVERRIDE` yourself turns all of this off.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The environment variable that makes approbo run the probe and exit.
const PROBE_VAR: &str = "APPROBO_GL_PROBE";

/// The Mesa driver for WSL's GPU passthrough.
const DRIVER: &str = "d3d12";

/// How long the probe may take before it gives up.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Variables that choose Mesa's driver: when the user set one, approbo doesn't.
const USER_CHOICE: &[&str] = &[
    "GALLIUM_DRIVER",
    "LIBGL_ALWAYS_SOFTWARE",
    "MESA_LOADER_DRIVER_OVERRIDE",
];

/// WSL's GPU libraries, which a Windows GPU driver update replaces.
const WSL_GPU_LIBS: &[&str] = &[
    "/usr/lib/wsl/lib/libd3d12.so",
    "/usr/lib/wsl/lib/libd3d12core.so",
];

/// Where distributions put Mesa's drivers.
const DRI_DIRS: &[&str] = &[
    "/usr/lib/x86_64-linux-gnu/dri",
    "/usr/lib/aarch64-linux-gnu/dri",
    "/usr/lib64/dri",
    "/usr/lib/dri",
];

/// What the probe found, saved as `gpu.json`.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Record {
    /// [`fingerprint`] when the probe ran.
    key: String,
    /// Whether the window can draw through [`DRIVER`].
    gpu: bool,
    /// The OpenGL renderer the probe got, or why it got none.
    renderer: String,
}

fn record_path() -> PathBuf {
    crate::highlight::config_dir().join("gpu.json")
}

fn read_record(path: &Path) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write_record(path: &Path, r: &Record) {
    let Ok(text) = serde_json::to_string_pretty(r) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Through a file of this process's own, so two probes never interleave.
    let tmp = path.with_extension(format!("json.{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Whether this looks like WSL with its GPU passed through.
fn wsl_gpu() -> bool {
    Path::new("/dev/dxg").exists()
}

fn user_chose(has: impl Fn(&str) -> bool) -> bool {
    USER_CHOICE.iter().any(|k| has(k))
}

fn env_set(k: &str) -> bool {
    std::env::var_os(k).is_some_and(|v| !v.is_empty())
}

/// What the probe's answer depends on: this approbo, and the size and time of the
/// GPU and Mesa driver files. `None` without Mesa's `d3d12` driver.
fn fingerprint() -> Option<String> {
    let driver = DRI_DIRS
        .iter()
        .map(|d| Path::new(d).join(format!("{DRIVER}_dri.so")))
        .find(|p| p.exists())?;
    let mut key = format!("approbo {}", env!("CARGO_PKG_VERSION"));
    for p in WSL_GPU_LIBS.iter().map(Path::new).chain([driver.as_path()]) {
        // `metadata` follows the symlink, to the library Mesa really loads.
        let Ok(m) = std::fs::metadata(p) else {
            continue;
        };
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        key.push_str(&format!(";{}:{}:{mtime}", p.display(), m.len()));
    }
    Some(key)
}

/// First thing in `main`: draw on the GPU when the probe found it works. Must run
/// before any other thread exists, since it may set an environment variable.
pub fn apply() {
    if env_set(PROBE_VAR) || !wsl_gpu() || user_chose(env_set) {
        return;
    }
    let Some(key) = fingerprint() else {
        return;
    };
    if read_record(&record_path()).is_some_and(|r| r.gpu && r.key == key) {
        // SAFETY: called first thing in main, before any other thread exists.
        unsafe { std::env::set_var("GALLIUM_DRIVER", DRIVER) };
    }
}

/// When the window opens: if nobody has tried the GPU with these drivers yet,
/// start the probe in the background, for the next window to use.
pub fn probe_in_background() {
    if !wsl_gpu() || user_chose(env_set) {
        return;
    }
    let Some(key) = fingerprint() else {
        return;
    };
    let path = record_path();
    if read_record(&path).is_some_and(|r| r.key == key) {
        return;
    }
    // Recorded as failed until the probe says otherwise, so a probe that crashes
    // isn't started again on every launch.
    write_record(
        &path,
        &Record {
            key,
            gpu: false,
            renderer: "the probe didn't finish".into(),
        },
    );
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let child = std::process::Command::new(exe)
        .env(PROBE_VAR, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        // Reaped once it exits, so it doesn't linger as a zombie.
        let _ = std::thread::Builder::new()
            .name("gpu-probe".into())
            .spawn(move || child.wait());
    }
}

/// In `main`, before anything else: when this is the probe, run it and say to exit.
pub fn run_probe_if_asked() -> bool {
    if !env_set(PROBE_VAR) {
        return false;
    }
    // SAFETY: called first thing in main, before any other thread exists.
    unsafe { std::env::set_var("GALLIUM_DRIVER", DRIVER) };
    std::thread::spawn(|| {
        std::thread::sleep(PROBE_TIMEOUT);
        std::process::exit(1);
    });
    let Some(key) = fingerprint() else {
        return true;
    };
    let (gpu, renderer) = match egl::renderer() {
        Ok(r) => (!software(&r), r),
        Err(e) => (false, e),
    };
    write_record(&record_path(), &Record { key, gpu, renderer });
    true
}

/// Whether an OpenGL renderer draws on the CPU.
fn software(renderer: &str) -> bool {
    let r = renderer.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "swrast", "software"]
        .iter()
        .any(|s| r.contains(s))
}

/// A windowless OpenGL context through EGL, to read which renderer Mesa picked.
mod egl {
    use std::ffi::{CStr, c_char, c_void};

    type Display = *mut c_void;
    type Config = *mut c_void;
    type Context = *mut c_void;

    const PLATFORM_SURFACELESS_MESA: u32 = 0x31DD;
    const SURFACE_TYPE: i32 = 0x3033;
    const PBUFFER_BIT: i32 = 0x0001;
    const RENDERABLE_TYPE: i32 = 0x3040;
    const OPENGL_BIT: i32 = 0x0008;
    const NONE: i32 = 0x3038;
    const OPENGL_API: u32 = 0x30A2;
    const GL_RENDERER: u32 = 0x1F01;

    /// The renderer string of a windowless OpenGL context, or what went wrong.
    pub(super) fn renderer() -> Result<String, String> {
        // SAFETY: libEGL is the system's EGL loader, and every call below follows
        // the EGL 1.5 and OpenGL signatures it exports.
        unsafe {
            let lib = libloading::Library::new("libEGL.so.1").map_err(|e| e.to_string())?;
            macro_rules! sym {
                ($name:literal: $ty:ty) => {
                    *lib.get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| e.to_string())?
                };
            }
            let get_platform_display = sym!("eglGetPlatformDisplay":
                unsafe extern "C" fn(u32, *mut c_void, *const isize) -> Display);
            let initialize =
                sym!("eglInitialize": unsafe extern "C" fn(Display, *mut i32, *mut i32) -> u32);
            let bind_api = sym!("eglBindAPI": unsafe extern "C" fn(u32) -> u32);
            let choose_config = sym!("eglChooseConfig":
                unsafe extern "C" fn(Display, *const i32, *mut Config, i32, *mut i32) -> u32);
            let create_context = sym!("eglCreateContext":
                unsafe extern "C" fn(Display, Config, Context, *const i32) -> Context);
            let make_current = sym!("eglMakeCurrent":
                unsafe extern "C" fn(Display, *mut c_void, *mut c_void, Context) -> u32);
            let get_proc_address =
                sym!("eglGetProcAddress": unsafe extern "C" fn(*const c_char) -> *mut c_void);
            let terminate = sym!("eglTerminate": unsafe extern "C" fn(Display) -> u32);

            let dpy = get_platform_display(
                PLATFORM_SURFACELESS_MESA,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if dpy.is_null() {
                return Err("no surfaceless EGL display".into());
            }
            let (mut major, mut minor) = (0, 0);
            if initialize(dpy, &mut major, &mut minor) == 0 {
                return Err("eglInitialize failed".into());
            }
            let result = (|| {
                if bind_api(OPENGL_API) == 0 {
                    return Err("no OpenGL API".to_owned());
                }
                let attrs = [SURFACE_TYPE, PBUFFER_BIT, RENDERABLE_TYPE, OPENGL_BIT, NONE];
                let mut config: Config = std::ptr::null_mut();
                let mut n = 0;
                if choose_config(dpy, attrs.as_ptr(), &mut config, 1, &mut n) == 0 || n < 1 {
                    return Err("no OpenGL config".to_owned());
                }
                let ctx = create_context(dpy, config, std::ptr::null_mut(), [NONE].as_ptr());
                if ctx.is_null() {
                    return Err("eglCreateContext failed".to_owned());
                }
                if make_current(dpy, std::ptr::null_mut(), std::ptr::null_mut(), ctx) == 0 {
                    return Err("eglMakeCurrent failed".to_owned());
                }
                let get_string = get_proc_address(c"glGetString".as_ptr());
                if get_string.is_null() {
                    return Err("no glGetString".to_owned());
                }
                let get_string: unsafe extern "C" fn(u32) -> *const c_char =
                    std::mem::transmute(get_string);
                let s = get_string(GL_RENDERER);
                if s.is_null() {
                    return Err("no GL_RENDERER".to_owned());
                }
                Ok(CStr::from_ptr(s).to_string_lossy().into_owned())
            })();
            terminate(dpy);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_renderers_are_spotted() {
        assert!(software("llvmpipe (LLVM 19.1.1, 256 bits)"));
        assert!(software("softpipe"));
        assert!(!software("D3D12 (NVIDIA GeForce RTX 4070)"));
    }

    #[test]
    fn the_users_choice_wins() {
        assert!(user_chose(|k| k == "GALLIUM_DRIVER"));
        assert!(user_chose(|k| k == "LIBGL_ALWAYS_SOFTWARE"));
        assert!(!user_chose(|_| false));
    }

    #[test]
    fn records_round_trip() {
        let dir = std::env::temp_dir().join(format!("approbo-gpu-{}", std::process::id()));
        let path = dir.join("gpu.json");
        let r = Record {
            key: "k".into(),
            gpu: true,
            renderer: "D3D12".into(),
        };
        write_record(&path, &r);
        assert_eq!(read_record(&path), Some(r));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
