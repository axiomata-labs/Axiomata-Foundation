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

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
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
    RUSTUP_TOOLCHAIN,
    // Who turned it off wants no project to have a toolchain downloaded.
    "RUSTUP_AUTO_INSTALL",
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

/// The variable by which rustup is told a toolchain; it then reads no file for one.
const RUSTUP_TOOLCHAIN: &str = "RUSTUP_TOOLCHAIN";

/// Has `command`, which starts `program` in the folder `cwd`, run with the Rust toolchain the project there names,
/// and with none it brings along. For whoever starts `cargo`, `rustfmt`, `rust-analyzer` or another of Rust's tools
/// in a project; for a program of any other name it does nothing.
///
/// Under rustup these are all rustup itself, which reads a `rust-toolchain.toml` from `cwd` up and starts the program
/// of the toolchain it names. That can be a folder, so any program at all. Here the file is read first, and the name
/// in it is set as `RUSTUP_TOOLCHAIN`, which rustup takes over any file. A file that leaves the toolchain to the user
/// sets nothing.
///
/// What the caller sees to:
///
/// - `command` has its environment already, from [`apply`]: a `RUSTUP_TOOLCHAIN` set there stays, as it counts before
///   the file for rustup too. One that `command` would only inherit is not seen here, and the project's replaces it,
///   as it replaces one the user set for a folder (`rustup override set`).
/// - `cwd` is the folder the tool starts in, by a path that leads to it here, as the files are read from this machine's
///   disk. Where a sandbox shows the tool the project in another place, it is still the folder here.
/// - `program` is Rust's tool itself. Where `command` starts something else that starts the tool, such as a sandbox,
///   it is still the tool that is named here, and the environment has to reach it.
///
/// It answers for the start of the tool, not for what the tool does then: `cargo` and `rust-analyzer` build the
/// project, and a build runs the project's code.
///
/// # Errors
///
/// Why the program must not be started, to be shown: the file names a toolchain by a path, or cannot be read as one
/// that does not, or the way to `cwd` cannot be followed or leads to another machine.
pub fn set_toolchain(command: &mut Command, program: &Path, cwd: &Path) -> Result<(), String> {
    let named = toolchain(program, cwd)?;
    let is_set = command
        .get_envs()
        .any(|(name, value)| is_rustup_toolchain(name) && value.is_some_and(|v| !v.is_empty()));
    if let Some(named) = named.filter(|_| !is_set) {
        command.env(RUSTUP_TOOLCHAIN, named);
    }
    Ok(())
}

/// Whether `name` is [`RUSTUP_TOOLCHAIN`] to the system.
fn is_rustup_toolchain(name: &OsStr) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(RUSTUP_TOOLCHAIN)
    } else {
        name == RUSTUP_TOOLCHAIN
    }
}

/// The toolchain to tell `program` in [`RUSTUP_TOOLCHAIN`] when it is started in the folder `cwd`, if any: the one the
/// project names in its `rust-toolchain.toml`.
///
/// Under rustup `rustfmt`, `cargo` and `rust-analyzer` are all rustup itself, which looks for that file from `cwd` up
/// and starts the program of the toolchain it names. By a name that is one the user installed, or one of Rust's own;
/// by a path it is any program, the project's own or on another machine. So the file is read here, and rustup gets a
/// name.
///
/// # Errors
///
/// Why the program may not be started: the file names no toolchain by a name alone, or `cwd` cannot be followed.
fn toolchain(program: &Path, cwd: &Path) -> Result<Option<String>, String> {
    /// Every name rustup answers to in place of a toolchain's program.
    const RUST: [&str; 13] = [
        "cargo",
        "cargo-clippy",
        "cargo-fmt",
        "cargo-miri",
        "clippy-driver",
        "rls",
        "rust-analyzer",
        "rust-gdb",
        "rust-gdbgui",
        "rust-lldb",
        "rustc",
        "rustdoc",
        "rustfmt",
    ];
    const FILES: [&str; 2] = ["rust-toolchain", "rust-toolchain.toml"];

    let name = program.file_stem().map(|name| name.to_string_lossy());
    if !name.is_some_and(|name| RUST.contains(&&*name.to_ascii_lowercase())) {
        return Ok(None);
    }
    // The folders above are those rustup sees from the folder it stands in: on Unix that one has no link in its path,
    // while Windows leaves it as it was written. There a link on the way could lead to another machine, too.
    let found = std::path::absolute(cwd);
    #[cfg(unix)]
    let found = found.and_then(|cwd| cwd.canonicalize());
    #[cfg(windows)]
    let found = found.and_then(|cwd| crate::paths::stays_here(&cwd, &cwd).map(|()| cwd));
    let cwd = found.map_err(|err| format!("{}: {err}", cwd.display()))?;
    // The nearest folder with one of them counts.
    let files = cwd.ancestors().find_map(|dir| {
        let missing = |file: &PathBuf| {
            std::fs::symlink_metadata(file)
                .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
        };
        let mut files = FILES.map(|file| dir.join(file)).to_vec();
        files.retain(|file| !missing(file));
        (!files.is_empty()).then_some(files)
    });
    let mut channel = None;
    // Both are held to it: where no name comes of them, rustup reads one itself.
    for file in files.unwrap_or_default() {
        let named = toolchain_text(&file).and_then(|text| {
            // The older form: a name and nothing else.
            let old = file.ends_with(FILES[0]) && is_toolchain(text.trim());
            if old {
                Some(Some(text.trim().to_owned()))
            } else {
                named_toolchain(&text)
            }
        });
        let Some(named) = named else {
            return Err(format!(
                "{} does not name its toolchain by a name alone, so no program of it is started",
                crate::paths::path_for_programs(&file).display()
            ));
        };
        channel = channel.or(named);
    }
    Ok(channel)
}

/// The content of the toolchain file `file`, if it is a plain one of a usual size on this machine.
fn toolchain_text(file: &Path) -> Option<String> {
    const MOST_BYTES: u64 = 64 * 1024;

    let real = crate::paths::resolve_here(file, file).ok()?;
    if !real.is_file() {
        return None;
    }
    let mut text = String::new();
    let mut file = std::fs::File::open(real).ok()?.take(MOST_BYTES + 1);
    file.read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MOST_BYTES).then_some(text)
}

/// The toolchain the content of a `rust-toolchain.toml` names, `Some(None)` where it leaves that to the user, and
/// `None` where it does anything else.
fn named_toolchain(text: &str) -> Option<Option<String>> {
    const HARMLESS: [&str; 3] = ["components", "profile", "targets"];

    let file: toml::Table = text.parse().ok()?;
    let toolchain = file.get("toolchain")?.as_table()?;
    if let Some(channel) = toolchain.get("channel") {
        let name = channel.as_str().filter(|name| is_toolchain(name))?;
        return (!toolchain.contains_key("path")).then(|| Some(name.to_owned()));
    }
    let harmless = toolchain.keys().all(|key| HARMLESS.contains(&&**key));
    harmless.then_some(None)
}

/// Whether `name` can only be a toolchain's name: rustup takes a path too.
fn is_toolchain(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

#[cfg(test)]
mod toolchain_tests {
    use super::*;

    #[test]
    fn rustup_is_told_a_toolchain_by_its_name_and_never_a_path() {
        let dir = std::env::temp_dir().join(format!("axiomata-toolchain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("crate").join("src");
        std::fs::create_dir_all(&src).unwrap();
        let told = |program: &str| toolchain(Path::new(program), &src).map_err(drop);
        let named = |name: &str| Ok(Some(name.to_owned()));
        assert_eq!(told("rustfmt"), Ok(None));
        for (text, expected) in [
            (
                "[toolchain]\nchannel = \"nightly-2026-01-01\"\ncomponents = [\"rustfmt\"]\n",
                named("nightly-2026-01-01"),
            ),
            (
                "# see docs/path.md\ntoolchain.channel = '1.90' # a/b\r\n",
                named("1.90"),
            ),
            ("[toolchain]\ntargets = [\"wasm32-wasip2\"]\n", Ok(None)),
            ("[toolchain]\npath = '\\\\server\\share\\tc'\n", Err(())),
            ("[toolchain]\npath = \"tc\"\n", Err(())),
            (
                "[toolchain]\nchannel = \"stable\"\npath = \"tc\"\n",
                Err(()),
            ),
            ("toolchain = { \"p\\u0061th\" = \"tc\" }\n", Err(())),
            // A line that is no comment, though it starts like one.
            (
                "toolchain = { x = \"\"\"\n#\"\"\", path = '/tmp/tc' }\n",
                Err(()),
            ),
            (
                "toolchain = { x = \'\'\'\n#\'\'\', path = '/tmp/tc' }\n",
                Err(()),
            ),
            ("[toolchain]\nchannel = \"/tmp/tc\"\n", Err(())),
            ("[toolchain]\nchannel = \"..\"\n", Err(())),
            ("[toolchain]\nchannel = 'C:tc'\n", Err(())),
            ("[toolchain]\nchannel = 1\n", Err(())),
            ("\u{feff}[toolchain]\npath = \"tc\"\n", Err(())),
            ("[toolchain\n", Err(())),
            ("stable\n", Err(())),
            ("", Err(())),
        ] {
            for file in ["rust-toolchain.toml", "rust-toolchain"] {
                // Of the older file one word is a name.
                if file == "rust-toolchain" && text == "stable\n" {
                    continue;
                }
                std::fs::write(dir.join(file), text).unwrap();
                for program in [
                    "rustfmt",
                    "/x/bin/rust-analyzer",
                    "Cargo.exe",
                    "cargo-clippy",
                ] {
                    assert_eq!(told(program), expected, "{program}, {file}: {text}");
                }
                assert_eq!(told("prettier"), Ok(None));
                std::fs::remove_file(dir.join(file)).unwrap();
            }
        }
        // The nearest folder counts, and both files there.
        std::fs::write(
            dir.join("rust-toolchain.toml"),
            "[toolchain]\npath = 'tc'\n",
        )
        .unwrap();
        let old = src.join("rust-toolchain");
        std::fs::write(&old, "stable\n").unwrap();
        assert_eq!(told("rustfmt"), named("stable"));
        std::fs::write(src.join("rust-toolchain.toml"), "toolchain.path = 'tc'\n").unwrap();
        assert_eq!(told("rustfmt"), Err(()));
        std::fs::remove_file(src.join("rust-toolchain.toml")).unwrap();
        std::fs::write(&old, [0xff, 0xfe]).unwrap();
        assert_eq!(told("rustfmt"), Err(()));
        // A folder of that name is none rustup could read.
        std::fs::remove_file(&old).unwrap();
        std::fs::create_dir(&old).unwrap();
        assert_eq!(told("rustfmt"), Err(()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_command_gets_the_project_s_toolchain_unless_it_has_one() {
        let dir = std::env::temp_dir().join(format!("axiomata-tc-set-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rust-toolchain.toml");
        std::fs::write(&file, "[toolchain]\nchannel = 'nightly'\n").unwrap();
        let told = |program: &str, own: Option<&str>| {
            // The program that is started need not be the tool: a sandbox starts it.
            let mut command = Command::new("sandbox");
            command.envs(own.map(|own| (RUSTUP_TOOLCHAIN, own)));
            set_toolchain(&mut command, Path::new(program), &dir)?;
            let mut envs = command.get_envs();
            Ok::<_, String>(envs.find_map(|(_, value)| value?.to_str().map(str::to_owned)))
        };
        assert_eq!(told("rust-analyzer", None).unwrap().unwrap(), "nightly");
        assert_eq!(
            told("rust-analyzer", Some("mine")).unwrap().unwrap(),
            "mine"
        );
        assert_eq!(told("rust-analyzer", Some("")).unwrap().unwrap(), "nightly");
        assert_eq!(told("gopls", None).unwrap(), None);
        std::fs::write(&file, "[toolchain]\npath = 'tc'\n").unwrap();
        let why = told("rust-analyzer", None).unwrap_err();
        assert!(why.contains("rust-toolchain.toml"), "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// rustup stands in the folder itself and looks up from there, however the way to it was written.
    #[cfg(unix)]
    #[test]
    fn the_toolchain_file_is_looked_for_from_where_the_folder_really_is() {
        let dir = std::env::temp_dir().join(format!("axiomata-tc-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tools/deep")).unwrap();
        std::fs::write(
            dir.join("tools/rust-toolchain.toml"),
            "[toolchain]\npath = 'tc'\n",
        )
        .unwrap();
        let told = |cwd: &Path| toolchain(Path::new("cargo"), cwd);
        assert_eq!(told(&dir), Ok(None));
        std::os::unix::fs::symlink("tools/deep", dir.join("app")).unwrap();
        assert!(told(&dir.join("app")).is_err());
        let here = std::env::current_dir().unwrap();
        let up: PathBuf = here.ancestors().skip(1).map(|_| "..").collect();
        let below_root = dir.canonicalize().unwrap();
        let relative = up.join(below_root.strip_prefix("/").unwrap());
        assert!(relative.is_relative());
        assert!(told(&relative.join("tools/deep")).is_err());
        std::fs::write(
            dir.join("tools/rust-toolchain.toml"),
            "[toolchain]\nchannel = 'beta'\n",
        )
        .unwrap();
        assert_eq!(
            told(&relative.join("tools/deep")),
            Ok(Some("beta".to_owned()))
        );
        assert!(told(&dir.join("gone")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A name's case means nothing to Windows' environment, so one set in another counts.
    #[cfg(windows)]
    #[test]
    fn a_toolchain_set_in_another_case_stays() {
        let dir = std::env::temp_dir().join(format!("axiomata-tc-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rust-toolchain"), "nightly").unwrap();
        let mut command = Command::new("cargo");
        command.env("Rustup_Toolchain", "mine");
        set_toolchain(&mut command, Path::new("cargo"), &dir).unwrap();
        let values: Vec<_> = command.get_envs().filter_map(|(_, value)| value).collect();
        assert_eq!(values, ["mine"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Nothing here may ask for the other machine: the name cannot be one, and to be told so takes Windows seconds.
    #[cfg(windows)]
    #[test]
    fn a_link_in_place_of_the_toolchain_file_is_not_gone_to_another_machine() {
        let dir = std::env::temp_dir().join(format!("axiomata-tc-away-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let away = r"\\axiomata.invalid\share\x";
        std::os::windows::fs::symlink_file(away, dir.join("rust-toolchain.toml")).unwrap();
        let started = std::time::Instant::now();
        assert!(toolchain(Path::new("rustfmt.exe"), &dir).is_err());
        // Nor by a link on the way to the folder.
        std::os::windows::fs::symlink_dir(away, dir.join("app")).unwrap();
        let below = dir.join("app").join("src");
        assert!(toolchain(Path::new("rustfmt.exe"), &below).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        std::fs::remove_dir_all(&dir).unwrap();
    }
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
