# OmniTune 2.0 – Neubau in Rust

Stand und Abnahmekriterien. Diese Datei wird während der Arbeit fortgeschrieben.

## Entscheidungen

| Thema | Entscheidung | Grund |
|---|---|---|
| Name | **OmniTune** (eine Konstante in `crates/core/src/product.rs`) | „Omni…", OmniSight ist im Haus schon vergeben |
| Sprache | Rust, ein Programm `OmniTune.exe` | schnell, wenig Speicher, kein PowerShell-Start |
| Oberfläche | `egui`/`eframe` (glow) | GPUI (wie Arke/Argus) ließ sich ohne Windows-SDK nicht bauen; egui zeichnet nur bei Bedarf und erlaubt Bild-Tests ohne Bildschirm |
| Gestaltung | Aufbau wie Arke/Argus (Seitenleiste, Suche oben, Kennzahlen, dichte Listen, Detailspalte, Statusleiste), Farben Newcas | Nur Anordnung übernommen, kein Code oder Grafiken (AGPL) |
| Rechte | Oberfläche ohne Admin. Arbeiter-Prozess mit Admin nur bei Bedarf (eine UAC-Abfrage je Sitzung) | Der Arbeiter nimmt nur bekannte Operationen mit geprüften Parametern an, nie Befehle oder Pfade |
| Geplante Wartung | Aufgabe `\OmniTune\Wartung` startet `OmniTune.exe --scheduled` | Einstellungen dafür liegen nur admin-schreibbar in `ProgramData` |
| Repo/Assets | seit 2.0.2 `P3rc1v4l/OmniTune`, `OmniTune-v*.zip`; `UpdateCenter-v*.zip` und `ALERION-Update-v*.zip` zusätzlich | ältere Versionen aktualisieren sich daran |

## Aufbau

- `crates/core` – Modelle, Kataloge, Auswerter, Sicherheitsregeln (ohne Windows-Aufrufe, voll testbar)
- `crates/sys` – Windows-Zugriffe (Registry, Dienste, Aufgaben, Windows Update, Prozesse, Dateien)
- `crates/app` – `OmniTune.exe`: Oberfläche, Arbeiter (`--worker`), Wartung (`--scheduled`), Kommandozeile

## Vertrag mit 1.x (darf nicht brechen)

- Release enthält `UpdateCenter-vX.zip` und `ALERION-Update-vX.zip`, je mit `.sha256`
- Paket-Wurzel: `VERSION` (= Tag), `Install.ps1`, `src\UpdateEngine.ps1` (1.x prüft, dass es existiert)
- `Install.ps1 -Quiet -NoLaunch` (1.x und Alerion Hub)
- Migration: Einstellungen, Ausschlüsse, Zeitplan, Verlauf; alte Aufgaben, Verknüpfungen und Ordner erst nach Erfolg entfernen, sonst Rücknahme

## Module und Abnahme

Jedes Modul: fertig erst mit Anzeige, Aktion, Abbruch, Fehlertext, Verlaufseintrag und Tests.

| Modul | Abnahme | Stand |
|---|---|---|
| Grundgerüst | Fenster, Navigation, Suche, hell/dunkel, DE/EN, Bild-Tests | fertig |
| Arbeiter/IPC | nur bekannte Operationen; fremde Gegenstelle wird abgewiesen; Abbruch | fertig |
| Updates | winget, Chocolatey, Windows Update inkl. Treiber, Store, Office, Defender, NVIDIA, Hersteller (ASUS/Dell/HP/Lenovo), Selbst-Updater, OmniTune selbst; Ausschlüsse | gebaut; Lesen geprüft, Installieren nie auf echter Hardware |
| Bereinigung | Vorschau mit Größe; sicher gegen Verknüpfungen (Junctions); Browser laufen wird erkannt | gebaut; Lesen und Temp-Tests |
| Programme | Liste, Deinstallieren, Reste finden (mit Registry-Sicherung), Neu installieren | gebaut; Deinstallieren nie echt ausgeführt |
| Autostart | wie Task-Manager, Schutzregeln, eigene Einträge | fertig, mit eigenem Testschlüssel geprüft |
| Optimierung | Windows-Einstellungen: erkennen, anwenden, prüfen, exakt zurücknehmen | gebaut; Anwenden/Zurücknehmen auf CI |
| Sicherheit | Zustand, Defender-Scans, MRT, SFC/DISM mit Fortschritt | gebaut; Scans nie echt ausgeführt |
| System | Kennzahlen live, Laufwerke, Wiederherstellungspunkt, TRIM | gebaut; Lesen geprüft |
| Verlauf/Einstellungen | kopierbar, Zeitplan, Autostart, Darstellung | fertig |
| Installer/Migration | 1.7.0 aktualisiert sich über den alten Updater | gebaut; Prüfung auf CI |
| CI/Release | MSVC-Release auf GitHub, Prüfsummen, erst Vorabversion, dann „latest" | gebaut |

## Regeln für Optimierungen

Keine Registry-Reiniger, keine „RAM-Booster", nichts, was Defender, Firewall, UAC oder Windows Update schwächt.
Jede Änderung speichert den vorherigen Zustand (auch „Wert fehlte") und ist zurücknehmbar.
Vorausgewählt wird nur, was geringes Risiko hat.

## Testen auf diesem Rechner

Nie Änderungen, Bereinigungen, Deinstallationen oder Treiber auf dem echten System. Nur Lesen, Probelauf,
Temp-Ordner und eigener Testschlüssel. Anwenden/Zurücknehmen läuft auf dem CI-Rechner.

## Lokal bauen (ohne Visual Studio)

```
rustup toolchain install stable-x86_64-pc-windows-gnu --component llvm-tools
# llvm-ar.exe als dlltool.exe in einen Ordner im PATH kopieren; .cargo/config.toml nutzt LLD
```
