// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-link-lib=framework=Metal");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=dylib=objc");
    // Programs find the library through their own rpath, not through the path of this build.
    println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/libbinkr.dylib");
}
