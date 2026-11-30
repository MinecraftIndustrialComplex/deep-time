// SPDX-License-Identifier: MPL-2.0
//! Compiles a strict C11 translation unit against `include/deeptime.h` to verify header syntax
//! and public ABI struct definitions.

use std::fs;
use std::process::Command;

#[test]
fn c_header_compiles_cleanly_as_strict_c11() {
    let header_dir = format!("{}/include", env!("CARGO_MANIFEST_DIR"));
    let tmp = std::env::temp_dir().join(format!("dt_ffi_hdr_{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let c_src = tmp.join("check.c");
    let obj = tmp.join("check.o");
    fs::write(
        &c_src,
        r#"
#include "deeptime.h"
#include <stddef.h>
int check_sizes(void) {
    DtPlanetSummary s;
    DtColumnQuery c;
    DtPoint3DQuery p;
    return (int)(sizeof(s) + sizeof(c) + sizeof(p));
}
"#,
    )
    .unwrap();

    let compiler = if Command::new("clang").arg("--version").output().is_ok() {
        "clang"
    } else {
        "cc"
    };

    let status = Command::new(compiler)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-c"])
        .arg(format!("-I{header_dir}"))
        .arg(&c_src)
        .arg("-o")
        .arg(&obj)
        .status()
        .expect("failed to invoke C compiler");
    assert!(
        status.success(),
        "deeptime.h failed to compile as strict C11"
    );

    let _ = fs::remove_dir_all(&tmp);
}
