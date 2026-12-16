use std::env;
use std::path::PathBuf;
use std::process::Command;

fn resource_compiler() -> PathBuf {
    if let Some(compiler) = env::var_os("RC") {
        return compiler.into();
    }
    // A regular PowerShell session may have the SDK installed without rc.exe on PATH.
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("ProgramFiles(x86)").expect("Windows SDK required"))
                .join("Windows Kits/10")
        });
    let mut versions: Vec<_> = sdk
        .join("bin")
        .read_dir()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("x64/rc.exe"))
        .filter(|path| path.is_file())
        .collect();
    versions.sort();
    versions.pop().unwrap_or_else(|| "rc.exe".into())
}

fn main() {
    println!("cargo:rerun-if-changed=assets/lucent.ico");
    println!("cargo:rerun-if-changed=assets/lucent.rc");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    let resource = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("lucent.res");
    let status = Command::new(resource_compiler())
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg("assets/lucent.rc")
        .status()
        .expect("Install the Windows SDK or set RC to the path of rc.exe");
    assert!(status.success(), "Could not compile the Lucent Rust icon");
    println!(
        "cargo:rustc-link-arg-bin=lucent-rust={}",
        resource.display()
    );
}
