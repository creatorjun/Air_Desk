use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/AirDesk.rc");
    println!("cargo:rerun-if-changed=assets/AirDesk.ico");
    println!("cargo:rerun-if-env-changed=RC");

    let rc = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(|| {
            let sdk = find_msvc_tools::find_windows_sdk(env::consts::ARCH)?;
            sdk.path()
                .map(|dir| dir.join("rc.exe"))
                .find(|p| p.is_file())
        })
        .expect("Install the Windows SDK or set RC to the path of rc.exe");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("AirDesk.res");
    let status = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&output)
        .arg("assets/AirDesk.rc")
        .status()
        .expect("Could not start the Windows resource compiler");
    assert!(status.success(), "Failed to compile assets/AirDesk.rc");
    println!("cargo:rustc-link-arg-bin=air-desk={}", output.display());
}
