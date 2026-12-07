//! Перед сборкой ядра собираем программы из `../user`: ядро включает их
//! готовые файлы в свой образ, пока в системе нет диска и файловой системы.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let user = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../user");
    println!("cargo:rerun-if-changed={}", user.join("src").display());
    println!("cargo:rerun-if-changed={}", user.join("Cargo.toml").display());

    let mut cargo = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cargo.current_dir(&user).args(["build", "--release"]);
    // Настройки сборки ядра (цель, флаги) не должны протечь в сборку программ.
    for (name, _) in std::env::vars() {
        if name.starts_with("CARGO") || name.starts_with("RUST") && !name.starts_with("RUSTUP") {
            cargo.env_remove(name);
        }
    }
    let status = cargo.status().expect("не удалось запустить cargo для ../user");
    assert!(status.success(), "сборка программ из ../user не удалась");
}
