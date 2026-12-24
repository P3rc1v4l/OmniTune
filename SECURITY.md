# Security policy – OmniTune

## Reporting a vulnerability

Please **do not** open a public issue for security problems. Use GitHub's
**“Report a vulnerability”** button (Security tab → Advisories) to report privately.
Fixes are shipped as a new release, which installed copies can pick up through the built-in update.

## How OmniTune protects itself

| Area | Measure |
|---|---|
| Least privilege | The window runs without administrator rights. A separate elevated worker starts only when an action needs it, only from the installed copy, and ends after 20 idle minutes |
| Worker channel | Named pipe with a random name; both ends check that the other side is the installed program. The worker accepts a fixed set of operations with validated ids, never commands or paths |
| Elevated environment | The environment of an elevated process is rebuilt from values Windows reports; inherited variables are dropped. Temporary files go to a protected folder |
| Chosen install folder | Its location is stored in HKLM, writable by administrators only. `app` and `data` are read only for users. Folders above it that a normal user could rename or delete are restricted to administrators for that one folder (contents keep their rights) |
| Program and data folders | `Program Files\OmniTune` and `ProgramData\OmniTune` are writable by administrators only. A folder planted there beforehand is moved aside, not reused |
| Scheduled maintenance | Fixed command line; what it does comes from the protected settings |
| Update notice | Off by default. A per user Run entry, not elevated; it only scans, shows a notification and ends |
| Planned restart | Only on an explicit click, through Windows itself; programs are not force closed |
| Settings import | Only a complete OmniTune export is accepted; maintenance settings are sanitized and need the administrator prompt to be saved |
| External tools | Started by absolute path with an argument list, without a shell |
| Downloads | HTTPS from fixed hosts only; SHA-256 or Authenticode signature checked before use |
| Changes to Windows | The previous state of every setting is stored so it can be restored |
| Repository | Dependency audit and secret scan in CI, Dependabot |

## Known limitations

- Releases are not code signed yet. The SHA-256 file lives in the same GitHub release as the package:
  it proves an intact download, not who published it. Protect the GitHub account with two-factor
  authentication.
- Setup.exe and the ZIP are unpacked into the user's temporary folder before the administrator
  prompt, as with most installers. Software already running as this user could change them there.
  The one line command (`get.ps1`) downloads only after elevation and does not have this gap.
- Software running as the same user can read what the window shows and change the appearance
  settings; it cannot make the elevated worker run anything outside its fixed operations.
