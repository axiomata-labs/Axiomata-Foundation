# AGENTS.md

Guidance for coding agents in this repository (Claude Code reads it through `CLAUDE.md`).

**Axiomata-Foundation** holds the building blocks the apps of the Axiomata family share, so that each exists once:

- `crates/axiomata-files` — the guarded file service: every action walks from a root's folder held open, one name at a
  time and through no link (`pinned.rs`), roots are strict or contained, versioned reads and writes, the language-server
  table and the tools' environment. What each system does for that lies in `held` (`unix.rs`: `openat(O_NOFOLLOW)`;
  `windows.rs`: `NtCreateFile` relative to a handle, every reparse point refused, an entry only by its own name), the
  rules above it are written once. `held` is public for what no root covers and brings no guard of its own. On Windows:
  `names.rs` refuses names that stand for something else; paths inside the crate stay `\\?\C:\…`, and what goes to a
  program or is stored goes through `path_for_programs`; a path or link somebody else wrote is looked up through
  `resolve_here` alone, since a look at `\\server\share` already logs the user on there. Used by Axiomata-OS (the
  editor, the core, the CLI, the app) and by Glut (`../Axiomata-Glut`, its file tools and LSP errors); later by the
  Studio as an app of its own.
- `crates/axiomata-sources` — what an app may read and do on the Mac: the `fence` (a fixed baseline no app lifts —
  only inside home, never `Library`, hidden files, Photos libraries, key files, password exports — plus the owner's
  closed folders; a path is judged as written and as it really is) and the sources behind it (`calendar`: EventKit,
  read, and changed only in ways that can be taken back; `files`: Spotlight and fenced text and PDF reads; `mail`:
  Mail.app's inboxes through a constant JXA script, values only as arguments, JSON back, closed accounts and senders
  dropped here; `contacts`, read only; `photos`, read only from Photos' own stores; `imessage`: sending through
  Messages' scripting; `shortcuts`: listing and running the owner's shortcuts; `apps`: opening apps by bundle
  identifier and `https` addresses; shells, automation tools and the keychain never). It knows nothing of models.
  Used by Lirvel.
- `crates/axiomata-script` — scripts (`docs/plans/plugins.md`, `docs/plans/script-process.md`, Lirvel `companion.md`
  §8x): a model-written JavaScript or TypeScript (types stripped by oxc) run in QuickJS through `rquickjs`, each in a
  process of its own: the app's program started again (`serve_child`, first thing in `main`), which closes what it
  inherited and locks itself in (`child.rs`; one file per system in `platform/`: a sandbox on macOS, a list of allowed
  system calls on Linux, x86_64 and aarch64; no lock, no script) before it reads anything. The host (`host.rs`) takes
  that process for hostile, checks all it sends, and ends it at a stop or the deadline. The only way out is
  `tools.<name>(args)` — every call a `Request` the host answers on its own path; limits on memory, calls, output and
  `wait`. The engine's memory comes from `memory.rs`, which ends the script rather than refuse any: the engine has had
  errors in going on without. A change to it is tested on Linux too, with both C libraries (below). Lirvel first; Glut's
  `codemode.rs` moves onto it next.
- `crates/axiomata-plugin` — plugins (`docs/plans/plugins.md`): WebAssembly components with a WIT interface
  (`wit/plugin.wit`, `axiomata:plugin`; each app adds its world), fetched from a GitHub release, an HTTPS address or a
  folder, checked (manifest, SHA-256, imports against the rights asked for, exports), translated once into machine
  code (kept with its checksum), run in wasmtime on a fresh instance per call with a memory cap and a time limit
  (epochs); WASI linked with nothing granted; a storage folder per plugin. The tests' plugin is
  `tests/guest` (`build.sh` → `tests/probe.wasm`; needs rustup's `wasm32-wasip2`). Hauch first.
- `crates/axiomata-link` — how an app's service and its views talk (Lohe `docs/plans/lohe.md` §3b): the visiting card
  in `~/.axiomata-labs/apps`, a `0600` socket that serves only peers of the same user whose code signature the app
  accepts (audit token), CBOR frames, the handshake with an exact protocol version, calls, states by revision and
  numbered streams with resync. Generic over an app's `Protocol`; feature `io` (default) holds the sockets, without
  it only the message shapes. Lohe first.
- `crates/axiomata-terminal` — the terminal emulator, copied from Axiomata-OS (which keeps its own): the screen model
  (vte), what a key, mouse, wheel or focus sends (`input`, with `tests/fixtures/key-take.json` shared with the
  webview's rule), the wire form of a frame and of the input (`wire`), and — feature `pty` (default) — running
  sessions without any app (`session`: reader, ticker, input and answer threads; a sink hears every frame and each
  session's one `Exited`). Lohe's service runs its terminals on it; its views use it without `pty`.
- `crates/axiomata-texts` — the apps' texts in English and German, one TOML catalog per area in `catalogs/`, checked by
  the build script (both languages, the same values named, no gendered German) and compiled into constants. English is
  the source; German says "du". Used by Axiomata-OS (which writes its TypeScript catalogs from them) and Lohe.
- `crates/axiomata-dock` — a dock layout: the tree of splits and tab groups, every operation a view performs on it,
  where a dragged pane lands, and its stored form. No UI. Used by Axiomata-OS (webview) and Lohe (Schimmer).
- `crates/axiomata-editor` — the text core of a code editor (Axiomata-OS `docs/plans/rust-core.md` E4): rope, positions
  in UTF-8 bytes, document with selections and undo, commands and cursors, layout and folding, diffs, syntax trees,
  search and a language server client without input or output of its own. No UI. Used by Lohe.
- `crates/axiomata-file-session` — one open file in an editor: the version on disk it is based on, what a change from
  outside means for it, unsaved text kept aside, the jump history, recent files and kept folds. No I/O of its own (the
  disk is a trait). Used by Axiomata-OS and Lohe.
- `crates/axiomata-quick-open` — quick open: fuzzy matching of a typed query against file paths, its ranking, and the
  per-root indexes it runs on. No I/O of its own (the caller walks the folders). Used by Axiomata-OS and Lohe.
- `crates/axiomata-projects` — which project a session belongs to (`docs/plans/projects.md`): the folder it is started
  in or, where that lies in a git repository, the repository with its subfolders and worktrees. `project_of(folder,
  home)` finds it through git's files (their contents read through `axiomata-files`); git is never started. A worktree
  counts only where the repository's own record points back at it. On Windows a project's folder is written `C:\…`.
  `Project` is the versioned value an app keeps with a session when it makes it, and never derives again. Its tests run
  `git`. Glut first.

The apps build these crates from this folder (path dependencies): a change here takes effect in each app at its next
build — run their gates too when a public item changes. **Security code lives here once**: never copy a part of it into
an app.

```sh
cargo build && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items
```

A change to `axiomata-script` runs its tests on Linux as well, here in Docker (the source is mounted read-only):

```sh
docker run --rm --init -v "$PWD":/w:ro -w /w -e CARGO_TARGET_DIR=/target rust:1-bookworm \
  cargo test --locked -p axiomata-script
docker run --rm --init -v "$PWD":/w:ro -w /w -e CARGO_TARGET_DIR=/target rust:1-alpine \
  sh -c 'apk add --no-cache build-base && cargo test --locked -p axiomata-script'
```

On an ARM Mac that is Linux on ARM. The filter for x86_64 is tested on GitHub's machine, on every push to `main`
(`.github/workflows/script-linux.yml`): look at its run after a push that touches the crate.

`axiomata-files`, `axiomata-projects` and `axiomata-plugin` run on Windows too, and a green gate on a Mac says nothing
of how they behave there. A Mac checks that the first two compile:

```sh
cargo clippy --all-targets --target x86_64-pc-windows-msvc -p axiomata-files -p axiomata-projects -- -D warnings
```

Their tests run on real Windows, x86_64 and ARM, on every push to `main` (`.github/workflows/windows.yml`): look at its
run after a push that touches one of them.

The documentation is part of the gate (owner, 2026-12-21: the package is clean and professional from front to back).
Every crate warns on `missing_docs` and clippy's `doc_markdown`, `missing_errors_doc` and `missing_panics_doc`, which
the gate turns into errors; rustdoc must build without a warning, public docs link no private item. A new crate goes
into the lists above and in `README.md` in the same change.

## Folders, worktrees and probes

The owner's rules for every agent in the family's repositories (2026-12-19; the same stands in Claude Code's global
`~/.claude/CLAUDE.md`, the plan behind it is Axiomata-Foundation `docs/plans/projects.md`):

- **One folder per repository**, `~/Development/<Repo>`: work and build there, and run a session in the repository
  it works on — tools file sessions and memory by folder. Never keep a lasting clone or copy of a repository.
- **Sibling repositories** named by relative path (`../other`) are the real neighbours in `~/Development`, at their
  current state. A change that would break a neighbour's build is agreed with that repository's session first.
- **A worktree** only for work that must run beside another session's on the same repository: under
  `~/Worktrees/<project>/<name>/`, removed with its folder once its branch is merged. The worktrees an app makes for
  its card agents are the app's own and stay.
- **Probes and tests** only in the session's scratch or temp folder, with a throwaway home for every app they start
  (`GLUT_HOME`, `LOHE_HOME`, `AXIOMATA_HOME`, else `HOME`): never the owner's real `~/.glut`, `~/.lohe`,
  `~/.axiomata` …, never a test folder under `~` or `~/Worktrees`. A probe in a real home leaves projects and sessions
  in the owner's apps (289 of Glut's 341 sessions were such leftovers).
- **Each session cleans up after itself**: what it made and no longer needs, it removes; what is not its own, it asks
  about.
