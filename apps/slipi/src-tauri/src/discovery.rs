//! Read installed Steam/Epic manifests. Do not scan entire drives or launch anything.
use crate::features::GameProfile;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn values(text: &str, key: &str) -> Vec<String> {
    let mut output = Vec::new();
    let needle = format!("\"{key}\"");
    for rest in text.split(&needle).skip(1) {
        let rest = rest.trim_start();
        if let Some(rest) = rest.strip_prefix('"') {
            if let Some(value) = rest.split('"').next() {
                output.push(value.replace("\\\\", "\\"));
            }
        }
    }
    output
}

fn executable(folder: &Path, depth: u32, budget: &mut u32, best: &mut Option<(u64, PathBuf)>) {
    if depth > 4 || *budget == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if [
            "unins",
            "redist",
            "crash",
            "anticheat",
            "easyanticheat",
            "helper",
            "setup",
            "report",
        ]
        .iter()
        .any(|word| name.contains(word))
        {
            continue;
        }
        if metadata.is_dir() {
            executable(&path, depth + 1, budget, best);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && best
                .as_ref()
                .is_none_or(|(bytes, _)| metadata.len() > *bytes)
        {
            *best = Some((metadata.len(), path));
        }
    }
}

fn profile(title: String, path: PathBuf) -> Option<GameProfile> {
    if !path.is_file() || !path.extension()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    Some(GameProfile {
        game: path.file_stem()?.to_string_lossy().into_owned(),
        title,
        exe: path.to_string_lossy().into_owned(),
        crosshair: false,
        widget: false,
        replay: false,
        performance: false,
    })
}

fn discover() -> Vec<GameProfile> {
    let mut steam = Vec::new();
    if let Some(programs) = std::env::var_os("ProgramFiles(x86)") {
        steam.push(PathBuf::from(programs).join("Steam"));
    }
    let mut command = Command::new("reg.exe");
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
    if let Ok(output) = command
        .args(["query", "HKCU\\Software\\Valve\\Steam", "/v", "SteamPath"])
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(path) = text
            .lines()
            .find_map(|line| line.split_once("REG_SZ").map(|(_, path)| path.trim()))
        {
            steam.push(PathBuf::from(path));
        }
    }
    let mut libraries = BTreeSet::new();
    for folder in steam {
        libraries.insert(folder.clone());
        if let Ok(text) = fs::read_to_string(folder.join("steamapps/libraryfolders.vdf")) {
            libraries.extend(values(&text, "path").into_iter().map(PathBuf::from));
        }
    }
    let mut found = Vec::new();
    for library in libraries {
        let apps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&apps) else {
            continue;
        };
        for entry in entries.flatten().take(1000) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let Some(directory) = values(&text, "installdir").into_iter().next() else {
                continue;
            };
            // A manifest can identify only a folder inside this Steam library.
            if directory.contains(['/', '\\', ':']) || directory == ".." {
                continue;
            }
            let title = values(&text, "name")
                .into_iter()
                .next()
                .unwrap_or_else(|| directory.clone());
            let mut best = None;
            executable(
                &apps.join("common").join(directory),
                0,
                &mut 6000,
                &mut best,
            );
            if let Some((_, path)) = best {
                if let Some(item) = profile(title, path) {
                    found.push(item);
                }
            }
        }
    }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        let manifests = PathBuf::from(program_data).join("Epic/EpicGamesLauncher/Data/Manifests");
        if let Ok(entries) = fs::read_dir(manifests) {
            for entry in entries.flatten().take(1000) {
                if !entry.path().extension().is_some_and(|ext| ext == "item") {
                    continue;
                }
                let Ok(text) = fs::read_to_string(entry.path()) else {
                    continue;
                };
                let Ok(row) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                let get = |key: &str| row[key].as_str().unwrap_or("").to_owned();
                let directory = PathBuf::from(get("InstallLocation"));
                let path = directory.join(get("LaunchExecutable"));
                if let (Ok(directory), Ok(path)) = (directory.canonicalize(), path.canonicalize()) {
                    if path.starts_with(directory) {
                        if let Some(item) = profile(get("DisplayName"), path) {
                            found.push(item);
                        }
                    }
                }
            }
        }
    }
    found.sort_by_key(|item| item.title.to_lowercase());
    found.dedup_by(|a, b| a.exe.eq_ignore_ascii_case(&b.exe));
    found
}

#[tauri::command]
pub async fn games_discover() -> Result<Vec<GameProfile>, String> {
    tauri::async_runtime::spawn_blocking(discover)
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_manifest_paths_and_escaped_slashes() {
        assert_eq!(
            values(
                "\"path\" \"D:\\\\SteamLibrary\"\n\"path\" \"E:\\\\Games\"",
                "path"
            ),
            vec!["D:\\SteamLibrary", "E:\\Games"]
        );
    }
}
