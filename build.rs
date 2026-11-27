// Embed an application manifest for Common Controls v6, and precompile the HLSL shaders with
// fxc.exe so d3dcompiler_47.dll is not loaded at runtime.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' \
         version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
    );
    println!("cargo:rerun-if-changed=src/shader.hlsl");

    let fxc = find_fxc().unwrap_or_else(|| {
        panic!("fxc.exe not found under C:\\Program Files (x86)\\Windows Kits\\10\\bin\\<version>\\x64\\fxc.exe; install the Windows 10/11 SDK")
    });
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    for (entry, target, file) in [("vs", "vs_4_0", "vs.cso"), ("ps", "ps_4_0", "ps.cso")] {
        let status = Command::new(&fxc)
            .args(["/nologo", "/O3", "/T", target, "/E", entry, "/Fo"])
            .arg(out.join(file))
            .arg("src/shader.hlsl")
            .status()
            .unwrap_or_else(|e| panic!("failed to run {}: {e}", fxc.display()));
        assert!(status.success(), "fxc.exe failed compiling {entry} ({target})");
    }
}

fn find_fxc() -> Option<PathBuf> {
    let bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(bin)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let parts: Vec<u32> = name.split('.').map(|s| s.parse().ok()).collect::<Option<_>>()?;
            let fxc = e.path().join("x64").join("fxc.exe");
            fxc.is_file().then_some((parts, fxc))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions.into_iter().next().map(|(_, p)| p)
}
