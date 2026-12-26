//! The environment the editor's tools run in — language servers
//! ([`crate::lsp`]), formatters ([`crate::format`]) and the toolchain
//! questions asked about them (`rustc --print sysroot`).
//!
//! They get an allow-listed subset of the app's environment, never all of it:
//! an app started from a shell carries whatever that shell exported, API keys
//! included, and a project's own configuration can make a tool run code
//! (`prettier.config.js`). What they keep is what finding and running a
//! toolchain needs — home, user, locale, temp folder, and the toolchains' own
//! variables (`CARGO_HOME`, `VIRTUAL_ENV`, …). `NODE_OPTIONS` is deliberately
//! not among them: it loads code into every Node program. `PATH` is the
//! search path the editor itself looks for programs on, so a server's
//! `#!/usr/bin/env node` finds the same `node` the editor would.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

/// Variables kept by exact name.
const KEPT: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TMPDIR",
    "TERM",
    // Rust
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    // Python
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "PYENV_ROOT",
    "PYENV_VERSION",
    // Node
    "NVM_DIR",
    "NODE_PATH",
    // Swift and the Apple toolchains
    "DEVELOPER_DIR",
    "SDKROOT",
    "TOOLCHAINS",
    // Others the tables may grow into
    "JAVA_HOME",
    "GOPATH",
    "GOROOT",
    // Windows: where the system, the user's folders and the programs are, and how programs end
    #[cfg(windows)]
    "SYSTEMROOT",
    #[cfg(windows)]
    "SYSTEMDRIVE",
    #[cfg(windows)]
    "WINDIR",
    #[cfg(windows)]
    "COMSPEC",
    #[cfg(windows)]
    "PATHEXT",
    #[cfg(windows)]
    "OS",
    #[cfg(windows)]
    "PROCESSOR_ARCHITECTURE",
    #[cfg(windows)]
    "NUMBER_OF_PROCESSORS",
    #[cfg(windows)]
    "TEMP",
    #[cfg(windows)]
    "TMP",
    #[cfg(windows)]
    "USERNAME",
    #[cfg(windows)]
    "USERPROFILE",
    #[cfg(windows)]
    "HOMEDRIVE",
    #[cfg(windows)]
    "HOMEPATH",
    #[cfg(windows)]
    "APPDATA",
    #[cfg(windows)]
    "LOCALAPPDATA",
    #[cfg(windows)]
    "PROGRAMDATA",
    #[cfg(windows)]
    "PROGRAMFILES",
    #[cfg(windows)]
    "PROGRAMFILES(X86)",
    #[cfg(windows)]
    "PROGRAMW6432",
];

/// Always at the end of `PATH`.
#[cfg(not(windows))]
fn system_path() -> Vec<PathBuf> {
    ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
        .map(PathBuf::from)
        .to_vec()
}

/// Always at the end of `PATH`.
#[cfg(windows)]
fn system_path() -> Vec<PathBuf> {
    let windows = windows_folder();
    vec![windows.join("System32"), windows]
}

/// A folder no user's file can lie in, for a tool that must find no configuration around it.
#[cfg(not(windows))]
pub(crate) fn nobodys_folder() -> PathBuf {
    PathBuf::from("/")
}

/// A folder no user's file can lie in, for a tool that must find no configuration around it. A drive's root is none:
/// everyone may make a folder there.
#[cfg(windows)]
pub(crate) fn nobodys_folder() -> PathBuf {
    windows_folder().join("System32")
}

#[cfg(windows)]
fn windows_folder() -> PathBuf {
    std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

/// Prefixes whose every variable is kept: locale categories, the XDG base
/// folders, OpenSSL's trust store, and what macOS's CoreFoundation injects.
const KEPT_PREFIXES: &[&str] = &["LC_", "XDG_", "SSL_CERT_", "__CF"];

/// The environment for a tool: the kept part of `ambient`, and `PATH` made of
/// `search` followed by the system's own folders. On Windows it also keeps programs from being looked for in the
/// current folder.
pub fn tool_env_from<I>(ambient: I, search: &[PathBuf]) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let mut env: Vec<(OsString, OsString)> = ambient
        .into_iter()
        .filter(|(key, _)| {
            key.to_str().is_some_and(|k| {
                // Windows writes `Path` and `SystemRoot`, and tells names apart without case.
                #[cfg(windows)]
                let k = &*k.to_ascii_uppercase();
                k != "PATH" && (KEPT.contains(&k) || KEPT_PREFIXES.iter().any(|p| k.starts_with(p)))
            })
        })
        .collect();
    // Windows looks for a program in the current folder first, and that is the project's: a `node.cmd` in it would run
    // in place of the real one as soon as a tool's own `.cmd` file asks for `node`.
    #[cfg(windows)]
    env.push(("NoDefaultCurrentDirectoryInExePath".into(), "1".into()));
    // The system's own folders last: a script's `cat`, `sh` or `env` must be found. A folder that is not a whole path
    // would be one in the project.
    let mut path: Vec<PathBuf> = search
        .iter()
        .filter(|dir| dir.is_absolute())
        .cloned()
        .collect();
    for dir in system_path() {
        if !path.contains(&dir) {
            path.push(dir);
        }
    }
    if let Ok(joined) = std::env::join_paths(path) {
        env.push(("PATH".into(), joined));
    }
    env
}

/// Gives `command` the tool environment (see the module docs) in place of the app's own.
pub fn apply(command: &mut Command, search: &[PathBuf]) {
    // No window of its own opens for a tool.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        command,
        windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
    );
    command
        .env_clear()
        .envs(tool_env_from(std::env::vars_os(), search));
}

#[cfg(test)]
mod apply_tests {
    use super::*;

    #[test]
    fn a_tool_gets_this_environment_and_nothing_of_the_app_s() {
        // Cargo sets it for every test, and no tool is to get it.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let mut command = if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/c", "set"]);
            command
        } else {
            Command::new("env")
        };
        apply(&mut command, &[]);
        let out = command.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("PATH="), "{text}");
        assert!(!text.contains("CARGO_MANIFEST_DIR"), "{text}");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        list.iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    #[test]
    fn keeps_what_toolchains_need_and_drops_secrets_and_code_loaders() {
        let ambient = pairs(&[
            ("HOME", "/Users/me"),
            ("LC_ALL", "de_DE.UTF-8"),
            ("CARGO_HOME", "/Users/me/.cargo"),
            ("VIRTUAL_ENV", "/p/.venv"),
            ("OPENROUTER_API_KEY", "sk-secret"),
            ("ANTHROPIC_API_KEY", "sk-secret"),
            ("GITHUB_TOKEN", "ghp_secret"),
            ("NODE_OPTIONS", "--require /tmp/evil.js"),
            ("PATH", "/somewhere/else"),
        ]);
        let search = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/bin"),
            // The project's own folders, whatever they hold.
            PathBuf::from(""),
            PathBuf::from("."),
            PathBuf::from("node_modules/.bin"),
        ];
        let env = tool_env_from(ambient, &search);
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.to_str().unwrap()).collect();
        assert_eq!(
            keys,
            ["HOME", "LC_ALL", "CARGO_HOME", "VIRTUAL_ENV", "PATH"]
        );
        assert_eq!(
            env.last().unwrap().1,
            OsString::from("/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin")
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn names_count_without_case_and_secrets_stay_out() {
        let ambient = [
            ("SystemRoot", r"C:\Windows"),
            ("Path", r"C:\elsewhere"),
            ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
            ("cargo_home", r"C:\cargo"),
            ("Github_Token", "ghp_secret"),
            ("NODE_OPTIONS", "--require evil.js"),
        ]
        .map(|(key, value)| (OsString::from(key), OsString::from(value)));
        let env = tool_env_from(ambient, &[PathBuf::from(r"C:\tools")]);
        let keys: Vec<&str> = env.iter().map(|(key, _)| key.to_str().unwrap()).collect();
        assert_eq!(
            keys,
            [
                "SystemRoot",
                "ProgramFiles(x86)",
                "cargo_home",
                "NoDefaultCurrentDirectoryInExePath",
                "PATH"
            ]
        );
        let path = env.last().unwrap().1.to_str().unwrap();
        assert!(
            path.starts_with(r"C:\tools;") && path.contains("System32"),
            "{path}"
        );
    }
}
