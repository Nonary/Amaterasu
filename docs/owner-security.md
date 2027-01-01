# Owner security

## Set up and recover access

Use the console on the host while streaming is idle. Check the HTTPS certificate against the local host before entering credentials. Choose a unique passphrase of at least 15 characters and keep the one-time codes in an independent password manager. Each code is consumed once. An ordinary browser login lets you browse and adjust routine preferences. A sensitive action requires a fresh verification for the exact request within 90 seconds.

Under **Maintenance → Owner security**, add a passkey using a saved code. Use a browser that trusts the host certificate, on HTTPS at localhost with the console port or at the provisioned DNS name. A passkey belongs to its hostname. Cancellation after submitting the enrollment code still spends that code. Replace codes before running out. Existing clients can keep streaming. While a stream is active or paused, use a passkey for sensitive actions. A local code may also stop a session.

On upgrades, sign in again. Existing passwords continue to work locally. Change weak passwords before remote use. Reissue integration tokens with only the scopes required. Older sessions and tokens carry no authority in the upgraded console.

For an upgraded account without codes, or if all codes and keys are lost, the OS operator can run `python3 -I scripts/owner-recovery.py` at a private terminal. Save the code separately. Supply only the generated `STREAMING_ADMIN_RECOVERY_SHA256` verifier to the host service for one start while idle. Remove that setting afterward. Use **Replace owner codes** if signed in, or **Recover on this host** to replace the identity. Recovery revokes browser sessions, tokens and registered passkeys. It also withdraws Internet authorization. Enroll again before authorizing access.

## Choose network scope

**Private network** is the default on managed LAN deployments. **This host only** restricts access to loopback. Keep Internet administration closed for ordinary streaming. Enabling streaming UPnP alone does not request a management mapping. For a new client, confirm its pending request on the console. Phone confirmation needs a separate 90-second authorization for the selected request.

For explicit Internet administration the OS operator must configure the following service variables.

- `STREAMING_ADMIN_DNS` names the exact lowercase DNS hostname.
- `STREAMING_ADMIN_CERT` points to its publicly trusted PEM certificate and intermediate chain.
- `STREAMING_ADMIN_KEY` points to the matching PEM private key. Restrict file access to the service and the operator.

The host must resolve that same name to loopback for local enrollment. Use the exact HTTPS hostname and console port. Enroll a passkey for that name, then authorize Internet access locally. Incoming remote logins require both password and passkey. Integration tokens cannot be used on the Internet listener. Missing trust or enrollment keeps Internet administration closed. Renew certificates and restart while idle before expiry. Do not put a reverse proxy in front of a loopback-only listener.

If UPnP is also enabled, Internet scope requests a temporary management mapping. Narrowing scope blocks remote requests and requests removal of owned mappings. Router cleanup is best effort. Check for manual or old permanent entries separately. Widening listener scope requires restarting while idle.

## Revoke and roll back

Review recent events under **Owner security** on the host. The protected log retains the last 128 events. Desktop notices depend on the running tray. Revoke all browser sessions and tokens if a browser is lost. Remove all passkeys if a key is lost. Keep unused codes before doing this. Neither operation unpairs streaming clients.

Before reverting to an older host, select **This host only**, turn off UPnP, revoke credentials and verify mapping removal. Roll back the host and console together using a trusted build. Older versions have different authentication rules and may discard enrollment state when saving account changes. Do not expose an older console. Keep an independent recovery method.

A password or ordinary browser session cannot by itself authorize owner changes. A passkey does not protect a machine controlled by its OS administrator, a trusted native host extension, or someone controlling the user's own desktop and credentials. Keep secrets off the streamed desktop.

## Service and launch boundaries

On Linux, application, detached, setup, cleanup, and client commands require matching non-root real, effective and saved identities. The desktop account must own its private runtime directory and have an active graphical logind session. A service running before login can serve the console but cannot start those commands. Each child drops all capabilities, sets no-new-privileges, and closes inherited descriptors on exec. Games keep the desktop user's ordinary file and device access. Systems without the required logind records or kernel support will refuse these launches.

Windows requires a verified non-elevated desktop token for ordinary command launch. Explicitly trusted alternate desktop providers retain their account selection and must supply a standard worker. macOS checks the console owner and real and effective user and group IDs. Native Windows and macOS verification remains pending.

In a verified Linux deployment each signed console generation has a separate process with an empty environment, no permitted or effective capabilities and a seccomp filter. Its private, unnamed channel accepts only bounded asset slots. The trusted host checks returned bytes against the selected generation. No credential, filesystem path, privileged request or plugin handle crosses that channel. This applies to the verified bundle path. Loose development assets, the TLS listener, HTTP parser and management handlers still run in the host. Treat the trusted host, native providers and OS administrator as privileged. The Linux build needs a target C compiler with static PIE support. The worker needs executable sealed memory files, seccomp and close-range support.

### Linux scheduling approval

Catalog entries cannot request elevated shell commands. Only the installed scheduling launcher can hand its scheduling capability to an approved host. The OS operator must independently verify the installed executable and approve a root-owned regular file at `/etc/streaming-host/priority-v1.json`. The account needs read access. Keep this file, the executable and their parent directories under root ownership, without group or other write permission or symlinks. The web console cannot edit this approval. The launcher runs with ordinary scheduling if approval is missing, changed or invalid. The signed native host still isolates its one scheduling capability on a dedicated thread.

An illustrative approval for the packaged service follows. Substitute the exact local UID, verified executable SHA-256, account paths and exact expanded service arguments. This example deliberately has no valid digest. The launcher clears inherited environment variables for an approved handoff. Include any required trusted DNS and certificate file settings in the approved environment. Only a small set of service settings is accepted. A one-time recovery start uses ordinary priority.

```json
{
  "version": 1,
  "operation": "streaming_priority",
  "uid": 1000,
  "executable": "/usr/local/libexec/vibeshine2/frozen/vibeshine-core",
  "sha256": "replace-with-verified-image-digest",
  "arguments": ["serve", "/home/example/.local/state/vibeshine2/core.sqlite", "--init-port", "48989", "--lan"],
  "environment": {
    "HOME": "/home/example",
    "USER": "example",
    "LOGNAME": "example",
    "XDG_RUNTIME_DIR": "/run/user/1000",
    "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/user/1000/bus",
    "VIBESHINE_USER_SERVICE": "vibeshine2-core.service",
    "STREAMING_DISPLAY_HANDOFF": "1"
  }
}
```

Recheck the approval whenever the launcher, host image, account or arguments change. Removing it withdraws scheduling approval on the next launch. Wait until the host is idle. Installing the updated launcher is a separate packaging step from updating console data. Existing capture and device brokers retain their own OS controls.
