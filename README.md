# Axiomata Foundation

The crates the Axiomata apps share, [Glut](https://github.com/axiomata-labs/glut) among them.

- **`axiomata-files`** — guarded file roots: every path is resolved inside its root and no link leads out of it;
  versioned reads, atomic writes, search, file watching and language servers. Glut's file tools stand on it. macOS,
  Linux and Windows.
- **`axiomata-sources`** — what an app may read and do on the Mac, behind a fence: calendars and reminders
  (EventKit), files (Spotlight), mail (Mail.app), contacts, photos, iMessages, shortcuts and opening apps.
- **`axiomata-script`** — scripts in JavaScript or TypeScript that reach the outside only through a host's tools:
  QuickJS in a locked-in process of its own (macOS, and Linux on x86_64 and aarch64), with limits on memory, calls,
  output and time.
- **`axiomata-plugin`** — plugins as WebAssembly components: fetched from a release, checked, translated once,
  run in wasmtime on a fresh instance per call with no rights but those the user granted. Hauch's plugins stand on
  it; [a template](https://github.com/axiomata-labs/axiomata-plugin-template) shows how to write one. macOS, Linux and
  Windows.
- **`axiomata-texts`** — the apps' texts in English and German, one TOML catalog per area, checked when built.
- **`axiomata-dock`** — a dock layout: a tree of splits and tab groups, every operation a view performs on it, where a
  dragged pane lands, and its stored form. No UI; the Axiomata studio draws it in a webview, Lohe on Schimmer.
- **`axiomata-editor`** — the text core of a code editor: a rope of lines, positions in UTF-8 bytes, an open document
  with its selections and undo history, layout, folding, diffs, syntax trees and a language server client. No UI;
  Lohe draws it on Schimmer.
- **`axiomata-file-session`** — one open file in an editor: the version on disk it is based on, the banners a change
  from outside raises, unsaved text kept aside, and the jump history, recent files and kept folds around it.
- **`axiomata-quick-open`** — quick open: a typed query matched fuzzily against every file's path and ranked the way
  one expects, over per-root indexes the caller fills.
- **`axiomata-link`** — how an app's service and its views talk: a visiting card, a socket that serves only the
  owner's own signed apps, CBOR messages with calls, states by revision and numbered streams.
- **`axiomata-terminal`** — a terminal emulator without a window: the screen model, the input encoding, the wire
  form of a frame, and running sessions in PTYs.
- **`axiomata-projects`** — which project a session belongs to: the folder it is started in or the git repository
  around it, worktrees included, found without starting git, as a value an app keeps. macOS, Linux and Windows.

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
