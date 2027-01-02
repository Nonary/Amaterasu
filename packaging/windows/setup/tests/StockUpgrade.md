# Stock Windows 1.0.6 upgrade regression

**Invasive:** run only on an elevated, disposable Windows VM reverted to a clean snapshot, never on a personal machine. It installs products and leaves them and its evidence behind; revert the VM afterward. It refuses existing Amaterasu product registration, app/profile directories, setup registry and host service/state. It uses the bundled candidate (no release discovery), and does not install or exercise drivers, run the host, contact clients, or test Always-on migration.

Supply the documented release `v1.0.6-beta.4` installer (SHA-256 `f4597918d7bf64a2f3daa88737d9cb8e94daf529f58830d8430b8f12648d4c95`), and a separately built candidate with an independently recorded SHA-256 and expected wrapper and MSI versions. No fixture is downloaded and no version is inferred from the current checkout. Example, replacing every placeholder:

```powershell
.\tests\StockUpgrade.ps1 -DisposableVM -StockSetup C:\fixtures\stock.exe `
  -CandidateSetup C:\fixtures\candidate.exe -CandidateSHA256 <64-hex-digest> `
  -CandidateVersion <wrapper-version> -CandidatePackageVersion <msi-triplet> `
  -EvidenceDirectory C:\evidence\stock-upgrade
```

The script validates wrapper receipts, embedded MSI identity, cached stock recovery media, registered replacement, selected installed files, Portable mode and synthetic profile bytes. Missing fixtures and wrong versions fail. The sentinel is **not** a SQLite database or a real pairing; this is not proof of pairing compatibility, file-by-file payload identity, active-stream behavior, rollback, driver behavior, or service upgrade. Separately test those on a disposable VM with a genuine paired client, including running-core refusal and failure recovery. Inspect retained reports and extracted MSIs in the evidence directory.
