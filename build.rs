// SPDX-License-Identifier: GPL-3.0-or-later
//! Give approbo's main thread on Windows the 8 MiB of stack it gets on Linux and
//! macOS. Windows links programs with 1 MiB, and highlighting some grammars
//! (Kotlin, C++) needs more than that in a debug build.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => println!("cargo:rustc-link-arg-bins=/STACK:8388608"),
        Ok("gnu") => println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608"),
        _ => {}
    }
}
