//! The publisher's helper for updates. It is not part of the program people download.
//!
//!   sql-cron-pipeline-release new-key <key file>
//!       Makes the publisher's secret key and prints the public key to put in app/update.conf.
//!   sql-cron-pipeline-release public-key <key file>
//!       Prints the public key again.
//!   sql-cron-pipeline-release make <key file> <output folder> <windows program> <linux program>
//!       Copies the programs into the output folder under their download names and writes
//!       latest.json, the small file the program reads to learn about a new version.
//!
//! Keep the key file secret and outside this folder. Whoever has it can publish updates.

use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::path::Path;

const VERSION: &str = match option_env!("SQL_PIPELINE_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn load_key(path: &str) -> Result<SigningKey, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("Could not read the key file {}: {}", path, e))?;
    let bytes: [u8; 32] = b64()
        .decode(text.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("{} is not a key file made by this tool.", path))?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn public_text(key: &SigningKey) -> String {
    b64().encode(key.verifying_key().to_bytes())
}

fn real_main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(|a| a.as_str()).collect();
    match words.as_slice() {
        ["new-key", path] => {
            if Path::new(path).exists() {
                return Err(format!("{} already exists. It was left alone.", path));
            }
            let mut secret = [0u8; 32];
            getrandom::getrandom(&mut secret).map_err(|e| e.to_string())?;
            let key = SigningKey::from_bytes(&secret);
            std::fs::write(path, b64().encode(secret)).map_err(|e| format!("Could not write {}: {}", path, e))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
            println!("Secret key saved to {}. Keep it safe and private.", path);
            println!("Put this line in app/update.conf:");
            println!("public_key = {}", public_text(&key));
            Ok(())
        }
        ["public-key", path] => {
            println!("public_key = {}", public_text(&load_key(path)?));
            Ok(())
        }
        ["make", key_path, out, windows, linux] => {
            let key = load_key(key_path)?;
            std::fs::create_dir_all(out).map_err(|e| format!("Could not create {}: {}", out, e))?;
            let mut files = serde_json::Map::new();
            for (platform, source, name) in [
                ("windows-x64", windows, "sql-cron-pipeline-windows-x64.exe"),
                ("linux-x64", linux, "sql-cron-pipeline-linux-x64"),
            ] {
                let data = match std::fs::read(source) {
                    Ok(d) => d,
                    Err(_) => {
                        println!("  Left out {}: {} was not found.", platform, source);
                        continue;
                    }
                };
                let sha256: String = Sha256::digest(&data).iter().map(|b| format!("{:02x}", b)).collect();
                let text = format!("sql-cron-pipeline-update\n{}\n{}\n{}\n{}\n{}", VERSION, platform, name, data.len(), sha256);
                let signature = b64().encode(key.sign(text.as_bytes()).to_bytes());
                std::fs::write(Path::new(out).join(name), &data).map_err(|e| format!("Could not write {}: {}", name, e))?;
                files.insert(
                    platform.to_string(),
                    serde_json::json!({"file": name, "size": data.len(), "sha256": sha256, "signature": signature}),
                );
            }
            if files.is_empty() {
                return Err("Neither program was found, so nothing was made.".to_string());
            }
            let listing = serde_json::json!({"version": VERSION, "files": files});
            let text = serde_json::to_string_pretty(&listing).map_err(|e| e.to_string())?;
            std::fs::write(Path::new(out).join("latest.json"), text).map_err(|e| format!("Could not write latest.json: {}", e))?;
            println!("  Version {} is ready to upload from {}", VERSION, out);
            Ok(())
        }
        _ => Err("Use: new-key <key file> | public-key <key file> | make <key file> <output folder> <windows program> <linux program>".to_string()),
    }
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("{}", e);
        std::process::exit(1);
    }
}
