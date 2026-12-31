# Amaterasu: ownership and SDK changes

Start with `git remote get-url origin`, `git status --short --branch`, `git ls-tree HEAD sdk` and `git submodule status`. Verify this is the intended checkout of `Nonary/Amaterasu` or an authorized fork. Preserve existing work. Archived implementations are historical evidence, not a feature list.

Amaterasu owns the console, product configuration, feature selection, service packaging and distribution. Follow `crates/host-entry` or `crates/vibeshine-host` into `sdk/host-runtime/`. Pairing, protocol, capture, encoding, input and session behavior belong to the active host provider or SDK runtime. Do not copy seat or controller policy into the entry point or web console. A client-side input bug alone does not require a host change.

- Trace the **pinned** SDK’s feature flags, provider registration and callbacks. Check the current `Nonary/Streaming-SDK` or active external plugin before adding anything. Explain why an application change is necessary.
- Keep the Hollywood Principle: the runtime invokes providers; providers decide policy. The trusted broker checks permissions, validates decisions and owns resource lifetimes. Test with the provider enabled and disabled or replaced.
- Implement and test shared changes in the owning SDK or plugin repository, not a detached submodule. Advance this app’s SDK pin only if needed, then test the consuming build. Do not update the other app by default. Before publishing a pin, ensure the dependency commit is available upstream.

## Linux host deployments

On hosts using Virtual Screen, run `bash packaging/linux/deploy-virtual-screen` from the matching checkout before activating a native deployment, including a signed module update. For a staged install use the [packaged installer](docs/linux-vkms.md#install-the-capture-broker) instead. Wait for idle before changing listeners. Verify a managed PLAY and first encoded frame on a spare connector when available. A healthy console alone does not exercise capture.
