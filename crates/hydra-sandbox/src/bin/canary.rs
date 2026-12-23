//! Stands in for an untrusted program in the route matrix. It writes what it can
//! see as JSON to its output, and to the first folder that it can write.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Sockets below `dir`, without those of the session.
fn sockets(dir: &Path, session: &Path, depth: u32) -> Vec<String> {
    use std::os::unix::fs::FileTypeExt;
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, kind) = (entry.path(), entry.file_type());
        match kind {
            Ok(kind) if kind.is_dir() && depth < 6 && path != session => {
                found.extend(sockets(&path, session, depth + 1));
            }
            Ok(kind) if kind.is_socket() => found.push(path.display().to_string()),
            _ => {}
        }
    }
    found
}

fn main() {
    let namespace =
        |name: &str| fs::metadata(format!("/proc/self/ns/{name}")).map_or(0, |m| m.ino());
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap_or_default().trim().to_string()
    };
    let names = |dir: &Path| -> Vec<String> {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_default();
    let interfaces = fs::read_to_string("/proc/net/dev").unwrap_or_default();
    let capabilities = ["CapEff:", "CapPrm:", "CapInh:", "CapAmb:"].map(field);
    let host_files: Vec<&str> = ["/etc/passwd", "/var/lib", "/home"]
        .into_iter()
        .filter(|path| Path::new(path).is_file() || !names(Path::new(path)).is_empty())
        .collect();
    let report = serde_json::json!({
        "canary": 1,
        "args": std::env::args().collect::<Vec<_>>(),
        "namespaces": {
            "user": namespace("user"), "pid": namespace("pid"), "net": namespace("net"),
            "ipc": namespace("ipc"), "mnt": namespace("mnt"),
        },
        "capabilities": capabilities,
        "no_new_privs": field("NoNewPrivs:"),
        "seccomp": field("Seccomp:"),
        "interfaces": interfaces.lines().skip(2)
            .filter_map(|line| Some(line.split_once(':')?.0.trim().to_string()))
            .filter(|name| name != "lo").collect::<Vec<_>>(),
        "environment": std::env::vars_os()
            .filter_map(|(name, _)| name.into_string().ok()).collect::<Vec<_>>(),
        "home": names(&home),
        "session": names(&runtime),
        "devices": names(Path::new("/dev")),
        "host_files": host_files,
        "run_sockets": sockets(Path::new("/run"), &runtime, 0),
    });
    let text = report.to_string();
    println!("{text}");
    let own = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.to_path_buf()));
    let name = format!("canary-{}.json", std::process::id());
    let _ = std::env::current_dir()
        .into_iter()
        .chain(own)
        .chain([home])
        .find(|dir| fs::write(dir.join(&name), &text).is_ok());
}
