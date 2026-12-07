//! Положить файлы в шифрованный том образа диска.
//!
//! Запускается при сборке на машине разработчика:
//! `domovoy-install образ.img имя=путь [имя=путь ...]`.
//! Пользуется той же библиотекой тома, что и файловая служба системы.
//! Если тома в образе ещё нет, создаёт его.

use domovoy_volume::{Blocks, Volume, DEVELOPMENT_PASSWORD, SECTOR};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::ExitCode;

/// Образ диска в обычном файле.
struct Image(File);

impl Blocks for Image {
    fn read(&mut self, sector: u64, data: &mut [u8; SECTOR]) -> bool {
        self.0.seek(SeekFrom::Start(sector * SECTOR as u64)).is_ok() && self.0.read_exact(data).is_ok()
    }

    fn write(&mut self, sector: u64, data: &[u8; SECTOR]) -> bool {
        self.0.seek(SeekFrom::Start(sector * SECTOR as u64)).is_ok() && self.0.write_all(data).is_ok()
    }
}

fn random() -> Option<[u8; 16]> {
    let mut salt = [0u8; 16];
    File::open("/dev/urandom").ok()?.read_exact(&mut salt).ok()?;
    Some(salt)
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let Some((image, files)) = arguments.split_first() else {
        eprintln!("usage: domovoy-install IMAGE NAME=PATH...");
        return ExitCode::FAILURE;
    };
    let file = match OpenOptions::new().read(true).write(true).open(image) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("{image}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut volume = match Volume::open(Image(file), DEVELOPMENT_PASSWORD, random) {
        Ok((volume, _)) => volume,
        Err(error) => {
            eprintln!("{image}: cannot open the volume: {error:?}");
            return ExitCode::FAILURE;
        }
    };
    for entry in files {
        let Some((name, path)) = entry.split_once('=') else {
            eprintln!("{entry}: expected NAME=PATH");
            return ExitCode::FAILURE;
        };
        let content = match std::fs::read(path) {
            Ok(content) => content,
            Err(error) => {
                eprintln!("{path}: {error}");
                return ExitCode::FAILURE;
            }
        };
        // Том первой версии не возвращает место, поэтому неизменившийся файл не трогаем.
        let mut current = vec![0u8; content.len()];
        if volume.read_file(name.as_bytes(), &mut current) == Some(content.len()) && current == content {
            continue;
        }
        if !volume.write_file(name.as_bytes(), &content) {
            eprintln!("{name}: cannot write to the volume");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
