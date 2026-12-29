# Windows desktop capture module

`host.video.capture` implements Windows Graphics Capture, Desktop Duplication and GDI. The host pins the monitor, reserves the worker, binds the desktop, retains the DPI scope, and decides which route and frame format are permitted. The signed DLL implements the same provider as the bundled default.

## Publish one implementation

Run these commands from the Windows x64 host checkout. Use the target printed by `vibeshine-core modules list` and a version newer than the bundled provider and all earlier releases. For example, to build and sign a replacement for an MSVC host, run

```powershell
cargo build --release --locked -p vibeshine-windows-capture --example windows_capture
python sdk/modules/publish.py C:/releases/capture C:/keys/capture.pem target/release/examples/windows_capture.dll host.video.capture windows-capture/1 x86_64-pc-windows-msvc 0.1.1
```

Publish only the feed directory. The service operator pins the publisher's raw Ed25519 public key and the dedicated feed in the absolute configuration file named by `STREAMING_MODULES`. The selected native DLL runs with the host's privileges. Use a private, operator-controlled store.

```json
{
  "host.video.capture": {
    "repository": "https://updates.example.org/windows-x64/capture",
    "key": "<64 hex digits>"
  }
}
```

Use `vibeshine-core modules check host.video.capture`, then `vibeshine-core modules update host.video.capture`. Restart the host after active sessions finish. Use `vibeshine-core modules rollback host.video.capture` and restart to restore the prior selection.

## Lifetime and fallback

The first capture open verifies the selected release before loading the versioned `amaterasu_windows_capture_v1` export. The DLL remains resident until process exit so that late WinRT callbacks and encoder releases retain their code. Provider instances stay on their original capture threads. Open and poll failures allow the bundled backend to retry the same route on the same monitor. The host retains control of all other fallback, admission and shutdown choices.

The [v1 table](src/bridge.rs) uses a UTF-8 JSON open request and synchronous diagnostic callbacks. A positive poll returns a lease on one [frame](src/wire.rs), zero means idle, and a negative value means failure. The importer keeps the D3D11 NT handle and its underlying texture alive until the final encoder read retires. It copies packed CPU planes into host memory before releasing the DLL allocation. An encoder callback can release a frame after session close. The DLL never receives the host's Rust objects, policy callbacks, or session store.
