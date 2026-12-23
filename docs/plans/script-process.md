# Skripte in einem eigenen Prozess (`axiomata-script`)

Stand 2026-12-23. Die Idee kommt aus dem Security-Audit zu rquickjs 0.15, vorgeschlagen von der Foundation-Session. Der
  Owner lässt sie bauen, wenn die Sessions der betroffenen Apps einverstanden sind. Lirvel, Glut, Axiomata-OS und Lohe
  sind es seit dem 2026-12-22; ihre Bedingungen stehen im Text. Die Schritte 1 bis 3 sind seit dem 2026-12-23 auf
  `main`, Linux aus Schritt 4 auch.

## Warum

Ein Skript schreibt das Modell, und was das Modell liest, kann es lenken. Das Skript läuft in QuickJS, und QuickJS läuft
heute im Prozess der App. Der Audit vom 2026-12-22 hat gezeigt, was das heißt:

- **Ein Fehler der Engine trifft die App.** Mit rquickjs 0.14 brachte gewöhnliches JavaScript den Prozess zum Absturz
  (RUSTSEC-2026-0709), zwei Zuweisungen an `Error.stackTraceLimit` beendeten ihn. Beides ist behoben (`aa0c071`), der
  nächste Fehler dieser Art träfe wieder die App.
- **Die Frist beendet nicht jedes Skript.** Diese laufen im Release-Build weiter, jedes nachgestellt:

  | Skript | Warum |
  |---|---|
  | `queueMicrotask(() => { for (;;) new Promise(() => { for (;;) {} }); })` | Die Engine macht aus dem Abbruch eine abgelehnte Promise. |
  | `Array.prototype.join.call(a)` mit einem Getter `length`, der erst 1 und dann 2^53 − 1 antwortet | Eine Schleife in C fragt nie nach der Frist; unsere Längengrenze liest `length` nur einmal. |
  | `[].concat({ length: 2 ** 53 - 1, [Symbol.isConcatSpreadable]: true })` | Die Längengrenze prüft nur `this`. |

- Von außen lassen sich solche Wege nur einzeln schließen. Einen Prozess kann die App dagegen immer beenden.

## Das Ziel

1. Frist und Stopp beenden **jedes** Skript, spätestens eine halbe Sekunde danach.
2. Stürzt die Engine ab, endet das Skript mit einem Fehler, und die App läuft weiter.
3. Wer die Engine übernimmt, hat damit nichts gewonnen: kein Zugriff auf Dateien, Netz, andere Programme oder den
   Speicher der App. Es bleiben die Werkzeuge, die das Skript ohnehin rufen durfte, auf ihrem geprüften Weg.

Kein Ziel: Schutz davor, was ein Skript mit erlaubten Werkzeugen anrichtet. Das bleibt Sache der App.

## Vorschlag

- **P1 Die App startet sich selbst.** Das Kind ist dieselbe Programmdatei mit einem festen ersten Argument; die App ruft
  als Erstes in `main` eine Funktion der Kiste, die im Kind nicht zurückkehrt. So gibt es kein zweites Programm zu
  bauen, zu signieren und auszuliefern, und `cargo install glut` funktioniert weiter. Gemessen (Median aus 20): 2,4 ms
  für eine kleine Datei, 13 ms für Glut (67 MB), 9 ms für Axiomata-OS (151 MB); der erste Start nach einer Installation
  dauert bis 1,2 s. Darum zählt die Frist des Skripts erst, wenn das Kind bereit ist, und der Start hat eine eigene,
  großzügige Grenze (Axiomata-OS, D). Das Kind erkennt sich allein am ersten Argument, nie an `argv[0]`: Dort steht bei
  Axiomata-OS manchmal der Name eines Links.
- **P2 Ein Prozess je Skript**, danach ist er weg. Kein Vorrat, keine Wiederverwendung: Kein Skript erbt etwas vom
  vorigen.
- **P3 Der Host behält alles, was zählt.** Frist, Stopp, `wait` und sein Abkürzen, das Zählen der Aufrufe, die
  Werkzeugliste, die Grenzen für Ausgabe und `store()` liegen bei ihm. Ebenso alle Prüfungen eines Aufrufs, die heute in
  `call()` stehen: Größe der Argumente, und sie werden im Host gelesen und als ein JSON-Objekt neu geschrieben. So
  bekommt keine Sperre einer App einen Text, den zwei Parser verschieden lesen (Lirvel, 2). Ein `Nudge` ohne laufendes
  `wait` zählt weiter einmal für das nächste. Das Kind rechnet nur. Was es schickt, behandelt der Host wie fremde
  Eingabe: Länge vor dem Lesen begrenzt, unbekannte Nachricht oder falsche Reihenfolge beendet das Kind.
- **P4 Zwei Pipes, Nachrichten mit Länge und JSON.** Hin: Start (Quelltext, Sprache, Grenzen, Werkzeugliste, behaltene
  Werte), Antwort auf einen Aufruf, Ende einer Wartezeit. Zurück: Zeile, Aufruf, Warten, Ende mit den neuen Werten.
  Zeilen kommen sofort, damit ein beendetes Skript wie heute zeigt, was es schon ausgegeben hat. Die erste Nachricht
  nennt die Fassung **des Protokolls**, nicht die des Programms: Sitzungen laufen tagelang, und ein Update ersetzt die
  Datei. Die Fassung ist eine Prüfsumme über den Quelltext der Nachrichten, beim Bauen berechnet, damit niemand
  vergisst, sie zu erhöhen (Axiomata-OS). Nur wenn das Protokoll nicht passt, scheitert das Skript, mit der Bitte, die
  App neu zu starten. Auf Linux startet der Host `/proc/self/exe`, also immer die laufende
  Fassung (Glut, D).
- **P5 Das Kind sperrt sich ein, bevor es irgendetwas aus der Pipe liest**, auch die erste Nachricht (Lohe, c). Leere
  Umgebung, Ordner `/`, eigene Prozessgruppe, kein Speicherabbild. Geerbte Dateien schließt das Kind selbst, alles außer
  den Pipes, statt sich auf CLOEXEC zu verlassen: Lohes Dienst hält geprüfte Verbindungen, Terminals und die Datenbank
  offen (Lohe, b); `stderr` geht ins Leere, damit nichts in ein Terminal der App schreibt. Auf dem Mac dazu eine
  Sandbox, die alles verbietet; geprüft: Die Engine läuft unter `(deny default)` mit Lesen nur der Systembibliotheken.
  Einsperren muss sich das Kind selbst, nach dem Start: Von außen eingesperrt bricht Axiomata-OS noch vor `main` ab
  (Axiomata-OS, B). Auf Linux setzt das Kind sich `no_new_privs` und einen seccomp-Filter, der nur wenige Aufrufe
  erlaubt: Das braucht kein Zusatzprogramm und keine User-Namespaces, die Ubuntu sperrt. Der Baukasten dafür kann aus
  Glut kommen, die Erlaubnisliste ist neu (Glut, B). **Gelingt das Einsperren nicht, läuft das Skript nicht**, und die
  Meldung nennt den Grund. Das trifft auch eine App, die auf dem Mac selbst schon in einer Sandbox läuft: Dort scheitert
  eine zweite (Glut, A).
- **P6 Das Ende.** Bei Frist oder Stopp beendet der Host den Prozess sofort (SIGKILL) und räumt ihn ab. Eine Gruppe
  braucht es nicht, denn das Kind kann keinen Prozess starten; das muss auch der Linux-Filter verbieten. Stirbt die App,
  beendet ein zweiter Thread das Kind, auch wenn das Skript rechnet. Er achtet auf das Ende der Pipe **und** auf den
  Elternprozess, denn ein zugleich gestartetes Programm kann das andere Ende der Pipe geerbt haben (Axiomata-OS).
- **P7 Speicher.** Die Grenze der Engine bleibt. Dazu misst der Host den Speicher des ganzen Kindes und beendet es, wenn
  es 512 MB mehr nimmt, als die Engine darf, denn auch das Entfernen der TypeScript-Typen läuft dort. Selbst messen muss
  er, weil macOS die Grenze des Systems nicht annimmt (geprüft: `setrlimit` mit `RLIMIT_AS` und `RLIMIT_DATA` scheitert,
  600 MB kamen durch).
- **P8 Die Schnittstelle bleibt.** `run(...)` behält Parameter und Ergebnis; neu ist nur der eine Aufruf in `main`. Der
  Weg im selben Prozess fällt weg, damit es nur einen gibt. An der Tokio-Runtime ändert sich nichts: Gelesen und
  geschrieben wird auf eigenen Threads, `enable_time()` genügt weiter (Lirvel, 4). Die Abhilfen aus `aa0c071` und die
  Längengrenze sind weggefallen: Der Host beendet das Kind, und den Grund nennt er selbst. Im Kind gibt es weder Frist
  noch Stopp.

## Was sich für die Apps ändert

- **Lirvel:** ein Aufruf in `main`. Der eigene Thread und die 5 s Zugabe in `crates/hands/src/script.rs` können danach
  weg. Ein Endlos-Skript belegt nicht mehr bis zum Neustart den einzigen Skript-Platz.
- **Glut:** zieht mit `codemode.rs` ohnehin auf `axiomata-script` um und bekommt es dabei. Bis dahin gelten dort die
  übernommenen Abhilfen.
- **Axiomata-OS und Lohe:** benutzen `axiomata-script` nicht selbst, bekommen den Code-Modus aber mit Glut. Nach Gluts
  Umzug brauchen sie denselben Aufruf in jedem Programm, das Gluts Agenten laufen lässt. Fehlt er, würde das Kind die
  App ein zweites Mal öffnen, auf denselben Daten. Darum merkt sich der Aufruf im Elternprozess, dass er da war, und der
  Host prüft das vor dem ersten Start; ein Probestart kommt nie vor (Axiomata-OS, A). Eine Abfrage sagt der App, ob
  Skripte möglich sind: nein ohne den Aufruf, und nein, wenn die App selbst schon in einer Sandbox läuft (auf dem Mac
  beantwortet das `sandbox_check`, geprüft). Glut bietet den Code-Modus dann gar nicht erst an und gibt dem Modell die
  Werkzeuge direkt (Glut). Gluts Aufruf `serve_helper()` ruft den der Kiste mit, dann bleibt es bei einem je Programm.

## Tests

- Die heutigen Tests laufen gegen den neuen Weg, im Debug- und im Release-Build. Das Test-Programm einer Bibliothek hat
  kein eigenes `main`: Das Makro `serve_child_in_tests!` ruft `serve_child` darin vor dem `main` des Test-Rahmens auf.
  So startet auch ein Test sich selbst, und niemand kann ein anderes Programm nennen (Glut, C; Lirvel, 3).
- Jedes Skript aus der Tabelle oben und die aus dem Audit enden an der Frist und auf Stopp.
- Ein Kind, das abstürzt, zu viel schickt, Unsinn schickt, mitten in einer Nachricht aufhört oder eine andere Fassung
  spricht: Das Skript endet mit Grund, der Host bleibt heil.
- Aus dem eingesperrten Kind, ohne Engine: Datei lesen, Datei schreiben, verbinden (Netz und Unix-Socket, denn die
  Signatur besteht die Prüfung an den Sockets der Apps), auf einem Unix-Socket lauschen und die Socket-Datei eines
  Dienstes ersetzen, eine Verbindung benutzen, die der Host beim Start ohne CLOEXEC offen hatte (Lohe, a und b),
  Programm starten, Signal an die App, Schlüsselbund, Kontakte, Apple Events, Dienste des Systems (`mach-lookup`). Alles
  muss scheitern: Das Kind trägt die Signatur der App und vermutlich auch ihre Rechte, etwa am Mikrofon (Axiomata-OS,
  C).
- Stirbt der Host, ist kurz darauf kein Kind mehr da.

## Reihenfolge

0. Probe, **erledigt am 2026-12-22**: Ein Rust-Programm sperrt sich mit `sandbox_init` und `(deny default)` selbst ein
   (4 bis 9 ms). Danach laufen JavaScript, TypeScript, `wait` und die Frist; Datei lesen und schreiben, TCP, Unix-Socket
   und Programmstart scheitern (Axiomata-OS, B).
1. Nachrichten und Kind, gebaut am 2026-12-22 zusammen mit Schritt 2.
2. Sandbox auf dem Mac, Speichergrenze, Tests aus dem eingesperrten Kind. Danach der Audit, dann `main`.
3. Lirvel stellt um, in seiner Session. **Keine App benutzt den Stand nach Schritt 1**: Ohne Sandbox wäre ein
   übernommenes Kind so mächtig wie die App (Lirvel, 1). Die Schritte 1 und 2 liegen darum auf einem Zweig und kommen
   erst zusammen auf `main`.
4. Linux, bevor Glut umzieht, gebaut am 2026-12-23 (`platform/linux.rs`). Dann Glut, in seiner Session.
   - **Sperre:** `no_new_privs`, kein Speicherabbild, dann ein seccomp-Filter mit einer Erlaubnisliste. Übrig bleiben
     Lesen und Schreiben offener Dateien, Speicher (nie ausführbar), Warten, Uhr und Zufall. `clone` geht nur mit genau
     den Flags eines Threads, `clone3` gilt als nicht vorhanden. Eine fremde Architektur beendet das Kind.
   - **Threads:** Die Typen von TypeScript entfernt ein eigener Thread. Danach verbietet ein zweiter Filter weitere:
     Ihren Speicher im Kernel sähe die Messung des Hosts nicht, und ihre Nummern teilen sich alle Programme.
   - **Update:** Gestartet wird `/proc/self/exe`, also immer die laufende Fassung, auch wenn die Datei ersetzt wurde.
   - **Speicher:** Der Host liest `/proc/<pid>/status`. Verbirgt das System es, scheitert das Skript mit Grund. Der
     Audit fand zwei Wege daran vorbei, beide sind zu: Geteilter Speicher zählt nicht mehr mit, sobald das Kind ihn
     loslässt, und ist darum verboten; endet der erste Thread, misst der Host die übrigen. Geht dem Rechner der
     Speicher doch aus, beendet das System zuerst das Kind (`oom_score_adj`).
   - **musl:** Vor `main` kennt Rust dort keine Argumente; sie kommen dann aus `/proc/self/cmdline`. Ohne das hielte
     sich ein Kind für das Test-Programm und startete alle Tests neu.
   - **Geprüft** auf arm64 mit glibc 2.36 und 2.44 und mit musl, auf x86_64 (Kernel 7.0) mit glibc und musl. Docker auf
     dem Mac des Owners übersetzt x86_64 nur und sagt nichts über seccomp; darum prüft das GitHub bei jedem Push auf
     `main` (`.github/workflows/script-linux.yml`), zum ersten Mal grün am 2026-12-23. Damit kann Glut umziehen.

## Fragen

Fragen an die Sessions der Apps, so entschieden wie vorgeschlagen:

- **F1** Soll Glut auf den eigenen Prozess warten oder vorher auf die Kiste umziehen? Vorschlag: warten, dann zieht es
  nur einmal um.
- **F2** Läuft ein Skript auf Linux auch ohne Sandbox, wenn der Kernel sie nicht kann? Vorschlag: nein, wie in P5.
- **F3** Darf `RegExp` zurück, sobald Schritt 2 steht? Ein Fehler darin träfe dann nur noch das Kind. Vorschlag: ja, als
  eigener Schritt danach, erst mit Mac und Linux eingesperrt und mit einem Test, dass endloses Backtracking an der Frist
  endet. Bei F1 bis F3 sind alle vier mit den Vorschlägen einverstanden, soweit sie betroffen sind. **Wieder da seit dem
  2026-12-23** (Owner): Endlose Ausdrücke enden an der Frist, zu große am Speicher, beides mit Test. Der Audit fand in
  der mitgelieferten Engine offene Fehler, die alle damit beginnen, dass ihr Speicher verweigert wird (quickjs-ng 2000,
  2003, 2008). Darum verweigert ihn ihr niemand mehr: `memory.rs` beendet das Skript an der Grenze. Die nachgestellten
  Abstürze bleiben damit aus (AddressSanitizer, mit Gegenprobe). `RegExp.prototype.compile` fehlt; nur damit ließ sich
  ein Ausdruck austauschen, während er benutzt wird.

Beim Bauen zu klären:

- Der Mac-Aufruf für die Sandbox (`sandbox_init`) gilt seit Jahren als veraltet, geht aber noch (Schritt 0). Fällt er
  weg, laufen keine Skripte mehr, bis es einen anderen Weg gibt.
- **Gefunden beim Bauen:** `(deny default)` verbietet nicht alles. Aus dem gesperrten Kind waren Argumente und Umgebung
  anderer Programme lesbar (dort stehen oft API-Schlüssel), dazu die Seriennummer, der NVRAM und die Netzwerkadressen.
  Das Profil nennt diese Operationen deshalb einzeln; ein Test probiert 23 Wege aus dem gesperrten Kind und zum
  Vergleich aus einem offenen Prozess.
- **Grenze:** Dateinummern, Prozessorzeit und Speicherabbild des Kindes sind begrenzt, seine Wege zu Diensten und zum
  Absturzmelder der App geleert. Ein übernommenes Kind kann die Signale zurückstellen und doch einen Absturzbericht
  auslösen; mehr als die Meldung hat es davon nicht. Läuft in der offenen App eine ältere Fassung ohne `serve_child` an
  deren Stelle, startet sie einmal und wird nach höchstens 20 s beendet (`Limits::max_start`; eine App kann die Zeit
  kürzer wählen, nicht länger).
- **Geklärt:** Ein abgestürztes Kind fängt die Signale selbst und beendet sich still; auch ein Stapelüberlauf legt
  keinen Absturzbericht mehr ab.
- **Gefunden nach Schritt 3:** Im gesperrten Kind rechnete `Date` in UTC, weil die Zeitzone in einer Datei steht. Das
  Kind lädt sie jetzt vor dem Einsperren und bekommt als einzige Umgebungsvariable `TZ`.
- Wird die App gerade ersetzt, wenn ein Skript startet, scheitert es mit klarer Meldung.
- Ob eine App mit Fenster als Kind im Dock auftaucht, wenn `main` früh genug abzweigt. Erwartet: nein.
