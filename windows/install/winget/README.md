# winget package

`nanosandbox` ships to winget as **`NanosandboxAI.Nanosandbox`**: the release
zip installed as a `zip` installer with a nested `exe` installer,
`bin\nanosb-win-setup.exe install` (per user, no admin). It verifies the
release against `SHA256SUMS`, copies `bin\` into `%USERPROFILE%\.nanosandbox\bin`,
adds that one directory to the user PATH (so `nanosb` and
`nanosb-win-setup` work in a new terminal) and registers nanosandbox in
Apps & features with `nanosb-win-setup uninstall` as its uninstall command.
`winget uninstall` runs that: it removes the files and the entry and puts
the user PATH back exactly as it was. It writes the same
`install.json` as `install.ps1`, so `uninstall.ps1` removes a winget
install and the other way round.

winget's `portable` installer type is not used: without Developer Mode it
adds the package directory to the user PATH and deliberately keeps it there
on uninstall (winget 1.30, `PortableInstaller.cpp`: "WinGet cannot establish
their ownership"), so every uninstall left a dead PATH entry.

- `New-WingetManifest.ps1` writes the three manifests (version, installer,
  defaultLocale) for a given zip and download URL. The version comes from
  the zip's `BUILDINFO.txt` (the version the installer registers, which
  winget matches); the installer SHA-256 comes from the zip itself.
- `test-winget.ps1 -Zip <release zip>` (or `-Bin <dir>`, packed like the
  release) serves the zip on localhost and runs `winget validate`,
  `winget install --manifest`, every command as a new terminal finds it,
  the Apps & features entry and `winget list`, then `winget uninstall` and
  checks the files, the entry, the commands and the moved uninstaller are
  gone and the user PATH is byte for byte as before. It prints
  `WINGET_TEST_OK`. It needs no nanosandbox installed for the user.
- winget refuses a zip whose entry names use `\` ("Archive malware scan
  detected malware": its zip check rejects them). The release zip is packed
  with `/` (`package.ps1` runs on PowerShell 7); never repack it with Windows
  PowerShell's `Compress-Archive`. Local manifests must be
  enabled once per machine: `winget settings --enable LocalManifestFiles`
  (admin).

## Submission checklist (each release)

1. The release is published on GitHub with `nanosb-windows-amd64.zip`, and
   its executables and DLLs are Authenticode-signed (WIN-65).
2. Generate the manifests from the **published** zip, not a local rebuild,
   so the SHA-256 matches the download:
   ```powershell
   ./New-WingetManifest.ps1 -Zip nanosb-windows-amd64.zip `
     -Url https://github.com/nanosandboxai/nanosandbox/releases/download/vX.Y.Z/nanosb-windows-amd64.zip `
     -OutDir out
   ```
3. Run `winget validate --manifest out` and get no errors.
4. Test on a clean Windows 11 machine as a normal user:
   `winget install --manifest out`, then `nanosb-win-setup check` and
   `nanosb --version` from a **new** terminal, then
   `winget uninstall --manifest out` (or simply run `test-winget.ps1 -Zip`).
5. Fork `microsoft/winget-pkgs` and copy `out\*` to
   `manifests/n/NanosandboxAI/Nanosandbox/X.Y.Z/`.
6. Open the PR using the repository's PR template, and tick its checklist
   (one package version per PR; tested with `winget install --manifest`).
7. Watch the validation pipeline: the automated install test, the URL and
   SHA checks, and the SmartScreen/Defender scan. Fix any label it adds
   (`Needs-Author-Feedback`, `Validation-*`) by pushing to the same PR.
8. After merge, check `winget search NanosandboxAI.Nanosandbox` shows the
   new version (the index updates within hours).

The first submission also needs a moderator to approve the new publisher
identifier `NanosandboxAI`. Later versions can be automated with
`wingetcreate update NanosandboxAI.Nanosandbox --urls <zip-url> --version
X.Y.Z --submit`, using a token that only has rights to the fork.
