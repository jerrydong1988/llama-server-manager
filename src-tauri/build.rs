fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        build_installer_hooks();
    }
    tauri_build::build();
}

fn build_installer_hooks() {
    use std::{env, fs, path::PathBuf, process::Command};
    for file in [
        "windows/installer.rs",
        "windows/desktop_exit.rs",
        "windows/host_events.rs",
        "windows/host_files.rs",
        "src/runtime_service/compatibility.rs",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        arch => panic!("unsupported Windows architecture: {arch}"),
    };
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("gen/live-upgrade")
        .join(arch);
    fs::create_dir_all(&dir).expect("create installer helper directory");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (kind, file) in [
        ("cdylib", "lsm-msi-handoff.dll"),
        ("bin", "lsm-handoff.exe"),
    ] {
        let mut cmd = Command::new(env::var_os("RUSTC").unwrap());
        cmd.args([
            "--edition=2021",
            "--crate-type",
            kind,
            "--target",
            &env::var("TARGET").unwrap(),
            "-C",
            "opt-level=s",
            "-C",
            "panic=abort",
        ]);
        if kind == "cdylib" {
            cmd.args(["--cfg", "msi_dll"]);
        }
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            cmd.args(["-C", "link-arg=/Brepro", "-C", "link-arg=/DEBUG:NONE"]);
        }
        let status = cmd
            .arg("windows/installer.rs")
            .arg("-o")
            .arg(out.join(file))
            .status()
            .expect("compile Windows installer helper");
        assert!(status.success(), "could not build {file}");
        let destination = dir.join(file);
        let image = fs::read(out.join(file)).expect("read installer helper");
        if fs::read(&destination).ok().as_deref() != Some(image.as_slice()) {
            let temp = dir.join(format!("{file}.{}.tmp", std::process::id()));
            fs::write(&temp, image).expect("stage installer helper");
            fs::rename(temp, destination).expect("publish complete installer helper");
        }
    }
}
