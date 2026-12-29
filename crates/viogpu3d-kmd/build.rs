use std::env;
use std::path::PathBuf;

fn find_wdk_km_lib_dir() -> Option<PathBuf> {
    if let Ok(dir) = env::var("WDK_LIB_DIR") {
        let p = PathBuf::from(dir);
        if p.join("displib.lib").exists() {
            return Some(p);
        }
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir.parent().and_then(|p| p.parent())?;

    let local_wdk = repo_root
        .join(".wdk")
        .join("10.0.26100.6584")
        .join("c")
        .join("Lib")
        .join("10.0.26100.0")
        .join("km")
        .join("x64");
    if local_wdk.join("displib.lib").exists() {
        return Some(local_wdk);
    }

    let sys_wdk = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\Lib\10.0.26100.0\km\x64");
    if sys_wdk.join("displib.lib").exists() {
        return Some(sys_wdk);
    }

    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=WDK_LIB_DIR");

    let wdk_lib = match find_wdk_km_lib_dir() {
        Some(p) => p,
        None => {
            panic!(
                "Could not locate WDK km\\x64 libraries (displib.lib). Run scripts/setup-wdk.ps1 or set WDK_LIB_DIR."
            );
        }
    };

    // Emit native Windows kernel driver linker flags for the `viogpu3d` binary (packaged as viogpu3d.sys).
    println!("cargo:rustc-link-arg-bin=viogpu3d=/LIBPATH:{}", wdk_lib.display());
    println!("cargo:rustc-link-arg-bin=viogpu3d=/DRIVER");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/SUBSYSTEM:NATIVE");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/ENTRY:DriverEntry");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/NODEFAULTLIB");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/MANIFEST:NO");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/INTEGRITYCHECK");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/OPT:REF");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/OPT:ICF");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/MERGE:.edata=.rdata");
    println!("cargo:rustc-link-arg-bin=viogpu3d=/MERGE:.rustc=.data");
    println!("cargo:rustc-link-arg-bin=viogpu3d=displib.lib");
    println!("cargo:rustc-link-arg-bin=viogpu3d=ntoskrnl.lib");
    println!("cargo:rustc-link-arg-bin=viogpu3d=hal.lib");
    println!("cargo:rustc-link-arg-bin=viogpu3d=BufferOverflowFastFailK.lib");
}
