# Plugins and scripts for the Axiomata apps

Plugins for Glut, Lirvel, Hauch and the later Axiomata Studio (GPUI, once it leaves Axiomata-OS), written by the owner
and by anyone who wants to. Scripts, the smaller sibling, chain what an app can already do. Measurements:
`../Lirvel/docs/research/plugin-runtimes.md` (2026-11-18).

## Decided (owner, 2026-11-18)

- **Scripts** (Glut's code mode, Lirvel `companion.md` §8x): JavaScript or TypeScript in QuickJS through `rquickjs`,
  in the process, in a new crate `axiomata-script` here. It knows no tools, only a host that answers each
  `tools.<name>(args)`. Lirvel first; Glut moves over a few days after its launch (2026-11-19) and stays untouched
  until then.
- **Plugins are WebAssembly components** with a WIT interface, run in `wasmtime`. Any language that builds a component
  works — the community writes in its own; we ship templates for Rust and for JS/TS (built with `componentize-qjs`,
  QuickJS inside the component: 1.4 MiB, 60 µs to a fresh instance). A bug in a plugin's JS engine stays inside the
  sandbox.
- **Authors deliver compiled components** (`.wasm`); the app never builds source. The app carries Cranelift and
  translates a plugin once at install into machine code (`.cwasm`, 66–510 ms), again after an app update that changes
  wasmtime.
- **Plugins may do everything, interface included** — within the rights the user granted.
- **Where from:** an app's website lists plugins (like pi.dev's packages), and anyone can keep a plugin in a Git
  repository and users install it from there; ours live in Git too.
- **Where first:** most use in Glut and Lirvel; Hauch is the first test, because a mistake hurts least there.
- **The shared host** lives here in the Foundation; each app describes its own world in WIT.

## Grilled (owner, 2026-11-18, Q1–Q8)

- **Q1 Release:** the repository holds the source; a tagged release (`v1.2.0`) carries the built `.wasm` and the
  manifest as assets (GitHub Releases first, other hosts later by a direct release URL). Installed by `owner/repo` or a
  URL; the app takes the newest release. Users never need a Rust or Node toolchain.
- **Q2 Website:** hosts no files — a curated index per app (repositories with description, picture, author), read by
  the app as "discover plugins". Listing by pull request to the index; installing straight from any repository works
  without it.
- **Q3 Rights:** a plugin starts with none; its manifest asks, the app shows them at install. Shared rights (network
  to named hosts only, files in named folders only, its own storage, interface) and per-app rights (Lirvel: read the
  calendar, add events — with the owner's yes as always; Glut: offer a tool, run commands through Glut's gate). Each
  revocable on a page "Plugins" in every app. A right not granted does not exist for the plugin: the import is never
  linked.
- **Q4 Trust:** the manifest carries a checksum of the `.wasm`; the app shows the repository and the publisher;
  "Gelistet" for the curated index, "Von Axiomata" for ours. Real signatures (Sigstore, bound to the GitHub account)
  once there are strangers.
- **Q5 Interface:** a plugin never draws itself; it describes a tree of building blocks (card, row, text, picture,
  list, button, switch, field, choice), each app draws it — the GPUI apps with Schimmer, Glut the same blocks in its
  TUI —, clicks come back as events. A free surface to draw on (shapes, pictures, transitions) is a second step.
- **Q6 Limits:** 64 MiB per plugin by default, up to 512 MiB if the manifest asks (shown); a time limit per call
  through wasmtime's epochs — a hanging plugin is ended, the app goes on; instances short-lived or in a small pool,
  since Wasm memory never shrinks. The cost of interrupting is still to be measured.
- **Q7 Names:** crate `axiomata-plugin`; shared WIT package `axiomata:plugin` (log, settings, storage, interface,
  network, files); one world per app (`hauch:plugin`, `lirvel:plugin`, `glut:plugin`); versioned like Zed — a plugin
  names the interface version it was built against, old versions keep running.
- **Q8 Hauch first:** a filter for recognised text (the user's own word replacements) with a settings page; then an
  export of the subtitles to a file (the files right).

## Grilled (owner, 2026-11-18, Q9–Q14)

- **Q9 Updates:** once a day the app asks GitHub for the newest releases of the installed plugins, only those, and
  shows "Update verfügbar" on "Plugins". The user's click installs it; more rights are asked again like at install.
  Per plugin "automatisch aktualisieren", only while no right is added. The previous version stays — "Zurück zur
  vorigen Version" is one click. An update that needs a newer interface than the app knows is not offered ("braucht
  eine neuere App").
- **Q10 Network in Lirvel:** an explicit exception to "nothing leaves the Mac but what a model must read": installing
  and "Nach Updates suchen" only on the owner's click, never daily on their own; a plugin's network right only to the
  named hosts, shown prominently at install. Lirvel's `AGENTS.md` rule is amended when it is built. Glut and Hauch
  check daily (Q9).
- **Q11 Tools for a model** (Lirvel, Glut): a plugin's tool description is short (≈ 500 characters) and shown at
  install; its results are data, like a web page; in Lirvel a plugin's tool never acts without the owner's yes, not
  even in a trusted area; a plugin sees the conversation only with its own right "Gespräch mitlesen".
- **Q12 Storage and keys:** each plugin its own folder (`~/.lirvel/plugins/<name>/` and the like) and nothing else;
  uninstalling deletes it after asking. An API key is typed into a key field on the plugin's page, kept in the
  Keychain under the app's entry with the plugin's name; a plugin reads only its own.
- **Q13 Templates:** a repository `axiomata-plugin-template` with Rust and TS/JS, each with a build and a GitHub
  Action that builds the release (`.wasm` and manifest) on a tag. Each of our plugins has its own repository and is
  installed like any stranger's.
- **Q14 Order:** finish Lirvel's Stufe 6 → `axiomata-script` into Lirvel (§8x) → `axiomata-plugin` with Hauch's filter
  (Q8) and the templates → Lirvel → Glut after its launch → the Studio once it is an app of its own. Website and
  index once the first strangers' plugins exist.

## Built (2026-11-19, first step of Q14)

- **`crates/axiomata-plugin`**: the shared host. WIT package `axiomata:plugin@0.1.0` (`wit/plugin.wit`): `log`,
  `settings` (the app's language), `storage`, `ui` (the blocks of Q5) and the export `page` (`show`, `handle`); an app's
  world includes `base` and exports its hooks from `<package>/hooks`. `Plugins::fetch` → `Offer` (manifest checked,
  SHA-256, component translated, imports matched against the rights asked for, the page and every provided hook
  exported, linked) → `Plugins::install` after the yes; `check`, `check_due` (daily, updating by itself only without a
  new right), `roll_back` (current ↔ previous), `remove`, `set_enabled`, `set_right`, `set_auto_update`; `page`,
  `handle`, `call` (typed, any hook of the app). On disk `<id>/state.json`, `<id>/versions/<version>/` (manifest,
  component, machine code with its SHA-256 in the state, translated again when it changed or another wasmtime made it),
  `<id>/data/`.
- **Every call meets a fresh instance** (14 µs for a Rust plugin, 60 µs with QuickJS inside), 2 s and the manifest's
  memory (64 MiB unless it asks for up to 512): no pool, nothing kept in memory between calls (Q6). Epochs cost
  nothing measurable (`../Lirvel/docs/research/plugin-runtimes.md`).
- **Hauch** (Q8): `hauch:plugin@0.1.0` (`crates/hauch-app/wit/hauch.wit`) with the hook `filter-recognised`, called
  for the workshop's transcript, `hauch transcribe` and `hauch dictate`; the page "Plugins" (list; adding with the
  publisher, "Von Axiomata" and the rights; switched on, each right, updating by itself; looking for updates, back to
  the version before, removing after a second click; the plugin's own page under "Vom Plugin gezeigt"; its log
  lines); `hauch plugins [install|update|back|on|off|remove|filter|wit]`. Hauch looks for updates once a day while
  its window is open.
- **The first plugin and the template** (Q13): `axiomata-labs/hauch-wortfilter` (Rust, 103 KB: the owner's own
  replacements for words the recogniser gets wrong) and `axiomata-labs/axiomata-plugin-template` (Rust ~80 KB and
  JavaScript ~1.4 MB through `componentize-qjs --sync`, TypeScript compiled to JS first); a tag builds the release
  with `plugin.json` and `plugin.wasm`.
- **Decided while building:** a right the user takes back is not unlinked but answers every call of its interface
  with `not granted: …` — the plugin keeps running without it (Q3 says the import is never linked; a component that
  imports an interface whose right its manifest does not ask for is refused at fetch, which is what that guarded).
  A plugin's publisher and "Von Axiomata" come from where it was fetched, never from its manifest. Another plugin
  under an id already installed from elsewhere is refused. Network and file rights, keys (Q12), the index (Q2) and
  Lirvel's world come with the next steps.
- **After review and security audit (2026-11-19):** a plugin may not wait — WASI's `poll` and `block` (a sleep, a
  blocking read) trap, since epochs end a plugin only in its own code and a waiting host call would hold the hook
  past its limit; everything a plugin hands the host in one transfer is bounded at 16 MiB before it is copied
  (wasmtime's hostcall fuel — strings aliasing one buffer count each time); one budget for all memories and table
  elements of a call; a page at most 1000 blocks, 8 deep, 1 MiB of text, 16 pictures of at most 2048 pixels a side;
  a component at most 16 MiB (it is translated before the user is asked); the offer shows the hooks (what the plugin
  gets from the app) and the memory beside the rights, and an update that asks for more of any installs itself
  never; a found update is kept in the state ("Update verfügbar" after a restart), the version gone back from is held
  back; a release's assets must lie under `github.com/<owner>/<repo>/releases/download/`; an address names its host
  and first path segment as publisher; names and descriptions with direction overrides are refused; the plugin folder
  is 0700. Accepted: an address may lead to any HTTPS host the user typed; a hook's signature is checked at its first
  call, not at install.

## Talked through (owner, 2026-11-19, Q15)

- **Q15 Places:** a plugin gets a stage only where an app offers one — a *place* in its interface, the counterpart of
  a hook (a hook is a step in the app's work where it hands the plugin data and goes on with the answer, nothing
  shown; a place is where the app shows what the plugin describes). Each app's world names its places: Hauch `page`
  (the plugin's own page under "Plugins", today's only one); the Studio `sidebar` (an entry on the left with an icon,
  opening a page); Glut `right-tab` (a tab in the right panel) and `left-panel` (a panel of its own), both offered,
  the tab first since it fits the layout as it is. The manifest names the places it wants, as `provides` names hooks;
  the offer shows them ("Bekommt einen Reiter rechts") and the user may refuse each. What a place shows is the blocks
  of Q5, drawn by the app. Its icon is a name from the app's own icon set (an own monochrome SVG the app tints is a
  later step), and the entry is marked as a plugin's, so none passes for a part of the app. A place beside the work
  gets the app's *context* (Glut: the open session, the chosen file) when it is drawn and is drawn again when the
  context changes — seeing it is a right of its own, shown at install ("Sieht, welche Datei offen ist"); without it a
  place gets none. A new place is a new minor version of the app's interface, so older plugins keep running.
  Nothing of this is built in Glut during its launch freeze.

- **Built (2026-11-19, Q15's first place):** the manifest's `places` and `icon` (a name from the app's icon set),
  `App::places` and `App::icons`, the user's choice in the state (`placed`, all given at install, each to take back
  with `set_place`), an update with a new place asks (`Offer::new_places`), and so does one that changes the name or sign of a plugin
  with a place (`Offer::renamed`). Hauch gives the place `sidebar`: an entry
  under "Von Plugins" in its navigation (Schimmer's `Rail::section`) with one of 36 Lucide icons (none Hauch's own pages wear; a name of one of them is refused), the plugin's page
  drawn there as a page of its own, and on "Plugins" a switch "In der Navigation" and "Öffnen" in its stead. One page
  per plugin, wherever it is shown — a plugin wanting different pages per place (`show(place)`) is a later interface
  version. The Wortfilter 0.2.0 asks for it. Context as a right comes with Glut.

## Glut (owner, 2026-12-10)

Grilled in Glut's session; Glut's own plan is `glut-notes/plans/glut-plugins.md`. Glut is a host as Hauch is, and
everything above holds there. What Glut adds: tools for its model first (step a), checks at its gate and hooks as
plugins after (b), its places after its window (c); its rights `tool`, `files` (read only, through its guard) and
`command` (through its gate, in its sandbox), `network` after. Calling a plugin's tool is never asked — what it does
through Glut is, one by one. Only the owner installs; updates are looked for only in `glut` on its own.

- **Built (2026-12-10): an app's own imports.** `Plugins::open_with` takes a closure that adds the app's interfaces to
  the linker, once for all its plugins (`open` passes none, so Hauch is untouched). `Plugged` is public with two
  views — `id()` and `granted(right)`, which an import checks first since a right may be taken back — and
  `Plugged::off_the_clock`, which keeps the time an import waits (for the user, for a command) out of the plugin's
  limit. `wasmtime` is re-exported. Tested with a second plugin, `tests/caller`.

## Later

The free drawing surface (Q5), real signatures (Q4), places in Lirvel, the Studio and Glut, context as a right
(Q15).

- **Built (2026-11-20):** a description in each language the plugin speaks — the manifest's `descriptions`, keyed by
  a lowercase language code (`de`, `en`), each checked as `description` is; an app shows `description_in(its
  language)`, and `description` where there is none for it, so a plugin never shows two languages one under the
  other. A manifest without it reads as before. The Wortfilter 0.2.1 has it.
