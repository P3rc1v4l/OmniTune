# Code-Signing für OmniTune

Ausgeliefert werden `OmniTune.exe` und `OmniTune-Setup-v<Version>.exe`. Ohne Zertifikat sind beide
unsigniert: Windows SmartScreen meldet beim ersten Start „Unbekannter Herausgeber“. Updates sind
trotzdem gegen die SHA-256-Datei des GitHub-Releases geprüft.

## Zertifikat in der CI verwenden

1. Code-Signing-Zertifikat als PFX exportieren.
2. In GitHub unter *Settings → Secrets and variables → Actions* anlegen:
   - `SIGN_PFX_BASE64`: die PFX-Datei, Base64-kodiert
   - `SIGN_PFX_PASSWORD`: das PFX-Passwort
3. Der Workflow „Build & Release“ signiert dann Programm und Setup automatisch.

Lokal: `SIGN_PFX_BASE64` und `SIGN_PFX_PASSWORD` setzen, dann `cargo xtask sign` vor
`cargo xtask package`. Die Setup-Datei ist eine Kopie des signierten Programms.

## Optionen

Preise und Bedingungen ändern sich; vor einer Entscheidung beim Anbieter prüfen.

| Option | Hinweis |
|---|---|
| Azure Trusted Signing | Monatliches Abo, Identitätsprüfung nötig. Eigene GitHub-Action statt `cargo xtask sign`. |
| SignPath Foundation | Kostenlos für Open Source nach Bewerbung. |
| OV-/EV-Zertifikat | Jährlich; Schlüssel liegt auf Token oder Cloud-HSM. |
| Selbstsigniert | Nur für eigene PCs sinnvoll. |

Auch signierte, neue Dateien können anfangs eine SmartScreen-Warnung auslösen.
