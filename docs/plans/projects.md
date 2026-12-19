# Projekte: wozu eine Session gehört (`axiomata-projects`)

Stand 2026-12-19, vom Owner in einer Fragerunde entschieden (F1–F6); F5 hat er am selben Tag vereinfacht. Gebaut wird
in Sessions, die in ihrem eigenen Repository laufen; dieser Plan ist der gemeinsame Ausgangspunkt.

## Warum

- Glut hatte 341 gespeicherte Sessions, davon 52 echte Arbeit. Der Rest kam aus Proben von uns Claudes mit dem
  echten `~/.glut` des Owners, aus Testordnern unter `~` und `~/Worktrees`, aus Glut-eigenen Kopien
  (`~/.glut/worktrees`) und aus Worktrees, die es nicht mehr gibt. Jede wurde im Fenster ein „Projekt“ oder ein
  „Ordner fehlt“.
- Die Zugehörigkeit wird bei jedem Lesen aus dem Ordner der Session abgeleitet. Ist der Ordner weg, ist sie weg —
  obwohl das Werkzeug beim Anlegen wusste, zu welchem Repository die Session gehört.
- Glut hat dagegen Symptome gebaut („Ordner fehlt“, Umziehen, „Nicht mehr zeigen“, Glut main 8048ea5). Glut soll so
  frei wie möglich von allgemeinen Umsetzungen bleiben: Es ist die einzige groß veröffentlichte App.

## Entschieden

- **F1** Ein Ordner pro Repository, `~/Development/<Repo>`; keine dauerhaften Klone. Ein Worktree nur für Arbeit
  neben einer anderen Session am selben Repository, kurz, nach dem Merge gelöscht. Die Worktrees der
  Karten-Agenten (Lohe, Axiomata) sind Teil der Apps und bleiben.
- **F2** Jede Claude-Session läuft im Repository, an dem sie arbeitet (Claude Code legt Sessions und Gedächtnis nach
  dem Ordner ab).
- **F3** Nachbarn über `../` sind die echten Ordner in `~/Development`, immer im aktuellen Stand; was einen Nachbarn
  bricht, wird vorher mit dessen Session abgesprochen.
- **F4** Proben nur im Scratchpad der Session, mit Wegwerf-Home für jede App (`GLUT_HOME`, `LOHE_HOME`,
  `AXIOMATA_HOME`, sonst `HOME`). F1–F4 stehen seit 2026-12-19 in der globalen `~/.claude/CLAUDE.md`
  („Folders, worktrees and probes“).
- **F5** (vereinfacht 2026-12-19) **Der Ordner, in dem man einen Agenten startet, ist das Projekt**, mit so vielen
  Sessions, wie man möchte — auch ohne Git, etwa ein Ordner für eine Recherche. Liegt er in einem Git-Repository, ist
  es das Repository, samt Unterordnern und Worktrees. Die Session hält es **beim Anlegen** fest und leitet es danach nie
  neu ab; ein Helfer erbt das Projekt dessen, der ihn anlegt (der Aufrufer gibt es mit, statt es aus dem Pfad zu
  raten). Das Durcheinander kam nicht aus dieser Regel, sondern aus unserer Entwicklung: Testordner, Klone und
  Worktrees, überall angelegt. Dagegen helfen F1–F4, in jeder Claude-Session, und kein Code in den Apps.
- **F6** Der Baustein ist eine neue Kiste `axiomata-projects` in diesem Repository. Glut darf sie neben
  `axiomata-files` und `axiomata-plugin` nutzen.

## Der Baustein

Nur eine Frage: **Zu welchem Projekt gehört dieser Ordner?** Keine Datenbank, keine Ablage von Sessions — die bleibt
jeder App.

- `project_of(folder, home) -> Option<Project>`: der Hauptordner des Repositorys, sonst der Ordner selbst; `None` nur,
  wo kein Ordner (mehr) ist. Ein Home-Ordner in git macht nicht alles darunter zu einem Projekt.
- `Project` ist der Wert, den eine App in ihrer Session speichert (serde), mit einer Fassung, damit eine spätere
  Form alte Werte noch liest.
- **Liest nur gits Dateien, startet git nie** (Gluts Regel „A project is a git repository“): `.git` als Ordner oder
  als Datei mit `gitdir:`, dort `commondir`. Ein Worktree zählt nur, wenn der eigene Eintrag des Repositorys
  (`<common>/worktrees/<name>/gitdir`) auf ihn zurückzeigt, weil jeder eine `.git`-Datei schreiben kann. Vorlage:
  Glut `crates/glut-app/src/projects.rs` und `branch.rs`; Glut ersetzt sie danach durch den Baustein.
- Dateizugriff über `axiomata-files` (begrenzte Größe, keine Links folgen, wo es darauf ankommt).

## Reihenfolge

1. `axiomata-projects` in Axiomata-Foundation, mit Tests für Hauptordner, Worktree mit und ohne Rückverweis,
   gelöschter Worktree, Kopie ohne `.git`, Temp-Ordner, Unterordner.
   **Gebaut 2026-12-19**, am selben Tag auf das vereinfachte F5 gebracht (keine Sonderregel für Temp-Ordner mehr).
   Dazu entschieden: Ein Worktree ohne Rückverweis steht für sich selbst. Ein Submodul ist ein eigenes Projekt, in
   jedem Worktree dasselbe. Worktrees eines Repositorys ohne `.git` im Hauptordner (bare, Submodul,
   `--separate-git-dir`) stehen für sich. Kopien mit eigenem `.git` (Gluts Arena-Klone) erkennt die Kiste nicht: Da
   gibt der Aufrufer das Projekt mit (F5).
2. Glut nutzt ihn: Projekt beim Anlegen in die Session schreiben, Gluts eigene Ableitung und „Ordner fehlt“/Umziehen
   zurückbauen (Glut-Session).
3. Die Altlasten sind unsere, nicht die der Apps: einmal beim Owner aufräumen, nur mit seinem Ja zu jedem Fall; kein
   Code dafür in Glut.
4. Lohe nutzt ihn für Worktrees und Kopien (Lohes Projekte stehen schon fest in seiner Datenbank). Hauch und Lirvel,
   wo sie Sessions nach Ordnern führen.
