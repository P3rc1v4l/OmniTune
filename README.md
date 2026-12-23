# OmniTune

> Den eigenen Windows-PC aktuell, sauber und richtig eingestellt halten. · v2.1.0

OmniTune (bis v1.7 „Update Center“) ist ein Werkzeug für Windows 10 und 11: Updates, Bereinigung,
Windows-Einstellungen, Autostart, Programme und Sicherheit in einem Programm. Geschrieben in Rust,
ein einziges Programm, keine PowerShell-Oberfläche, kein Hintergrundprozess.

## Installieren

| Weg | So geht's |
|---|---|
| **Setup** | Auf der [Release-Seite](https://github.com/P3rc1v4l/OmniTune/releases/latest) `OmniTune-Setup-vX.Y.Z.exe` laden, starten, Administrator-Abfrage bestätigen |
| **Ein Befehl** | `irm https://raw.githubusercontent.com/P3rc1v4l/OmniTune/main/get.ps1 \| iex` (sicherster Weg) |
| **ZIP** | `OmniTune-vX.Y.Z.zip` entpacken, `Install.cmd` starten |

Eine installierte 1.x-Version aktualisiert sich selbst auf OmniTune und übernimmt Einstellungen,
Ausschlüsse, Zeitplan und Verlauf. Ohne Signaturzertifikat meldet Windows SmartScreen beim ersten
Start „Unbekannter Herausgeber“ ([docs/CODE_SIGNING.md](docs/CODE_SIGNING.md)).

## Funktionen

| Bereich | Was er tut |
|---|---|
| **Übersicht** | Auslastung live, Zustand aller Bereiche, „Alles prüfen“ und „Empfohlenes ausführen“ |
| **Updates** | winget, Chocolatey, Windows Update mit Treibern, Microsoft Store, Office, Defender-Signaturen, NVIDIA-Treiber, Hersteller-Treiber (ASUS, Dell, HP, Lenovo), Programme mit eigenem Updater, OmniTune selbst. Pakete lassen sich ausschließen |
| **Bereinigung** | Temporäre Dateien, Windows-Reste, Browser- und Entwickler-Caches, mit Größe vorab. Keine Cookies, Passwörter oder Verläufe |
| **Optimierung** | Rund 60 Windows-Einstellungen (Datenschutz, Suche, Explorer, Taskleiste, Leistung, Spiele, Energie, KI und Edge, Speicher, Komfort). Jede zeigt Risiko und Nebenwirkung und lässt sich exakt zurücknehmen, auch alle auf einmal |
| **Autostart** | Ein- und ausschalten wie im Task-Manager, geplante Aufgaben, eigene Einträge. Wichtige Windows- und Treiber-Teile sind geschützt |
| **Programme** | Deinstallieren, Reste suchen (Ordner in den Papierkorb, Registry mit Sicherung), neu installieren |
| **Sicherheit** | Schutzstatus, Defender-Schnell- und -Vollscan, MRT, Systemdateien und Windows-Abbild prüfen und reparieren |
| **System** | Leistungs-Check mit Hinweisen, Geräte- und Laufwerksdaten, Wiederherstellungspunkt, TRIM, DNS-Cache, Netzwerktest |
| **Verlauf, Einstellungen** | Kopierbarer Verlauf, hell/dunkel, Akzentfarbe, Größe, Deutsch/Englisch, geplante Wartung |

Bedienung: Suche mit Strg+F, neu prüfen mit F5, Rechtsklick in den Listen. Der Schalter
**Probelauf** zeigt, was passieren würde, ohne etwas zu ändern.

## Rechte und Sicherheit

Das Fenster läuft ohne Administratorrechte. Erst wenn eine Aktion sie braucht, startet ein
Arbeiterprozess nach einer Windows-Abfrage; er nimmt nur bekannte Operationen mit geprüften
Kennungen an. Details: [SECURITY.md](SECURITY.md).

## Wo liegt was?

| Pfad | Inhalt |
|---|---|
| `C:\Program Files\OmniTune` | Programm |
| `C:\ProgramData\OmniTune` | Wartungseinstellungen, Verlauf, Sicherungen (nur Administratoren dürfen schreiben) |
| `%APPDATA%\OmniTune` | Darstellung |
| Aufgabenplanung `\OmniTune\Wartung` | Geplante Wartung |

Deinstallieren: *Einstellungen → Apps → Installierte Apps → OmniTune*.

## Grenzen

- AMD- und Intel-Grafiktreiber und BIOS-Updates gibt es nur, soweit Windows Update oder der
  Hersteller sie anbietet. BIOS wird nie automatisch installiert.
- Programme ohne Paketquelle (winget, Store, Chocolatey) kann OmniTune nicht aktualisieren.
- Funktions- und Vorschau-Updates von Windows werden nicht automatisch installiert.
- Es gibt keine Registry-Reiniger und keine „RAM-Booster“; sie bringen nichts.

## Bauen

Rust (stable) und die MSVC-Werkzeuge: `cargo build --release`. Ohne Visual Studio: siehe
[PLAN.md](PLAN.md). Tests: `cargo test --workspace`.

## Feedback

https://discord.gg/tnfgta33uj

## Lizenz

Proprietär, siehe [LICENSE](LICENSE). Urheber: Luka Kalinka, ALERION Studios.
