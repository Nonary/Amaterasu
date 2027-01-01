# Owner security

## Set up and recover access

Use the console on the host while streaming is idle. Check the HTTPS certificate against the local host before entering credentials. Choose a unique passphrase of at least 15 characters and keep the one-time codes in an independent password manager. Each code is consumed once. An ordinary browser login lets you browse and adjust routine preferences. A sensitive action requires a fresh verification for the exact request within 90 seconds.

Under **Maintenance → Owner security**, add a passkey using a saved code. Use a browser that trusts the host certificate, on HTTPS at localhost with the console port or at the provisioned DNS name. A passkey belongs to its hostname. Cancellation after submitting the enrollment code still spends that code. Replace codes before running out. Existing clients can keep streaming. While a stream is active or paused, use a passkey for sensitive actions. A local code may also stop a session.

On upgrades, sign in again. Existing passwords continue to work locally. Change weak passwords before remote use. Reissue integration tokens with only the scopes required. Older sessions and tokens carry no authority in the upgraded console.

## Lost owner credentials

Use **Recover on this host** in a private local HTTPS console while streaming is idle. Recovery replaces the account, revokes browser sessions, tokens and registered passkeys, and withdraws Internet authorization. Save the new codes and enroll again. Existing paired clients remain paired.

If every key and code is lost, a local OS administrator can approve one recovery. Use only the independently verified tools in the trusted installation. Do not elevate a helper from a user-writable directory. Keep terminals private and turn off recording before displaying a recovery code.

On Windows and macOS open **Lost all codes and passkeys?** in the verification dialog. The request ID is short-lived. Open the operator terminal first so there is time to finish.

- On Windows run the installed `OwnerRecovery.ps1` in a local, elevated 64-bit PowerShell console with profiles disabled. Use `-Withdraw` to cancel a pending machine approval.
- On macOS use the verified administrator-installed app's `Contents/Resources/owner-recovery` helper with local sudo. Use `--withdraw` to cancel.

Enter the displayed request ID and exact new account name into the helper. Confirm only your own request. Enter its one-time code in the original dialog within 90 seconds. If the request changes, expires, or the host restarts, start again. The machine keeps one approval at a time. The protected record contains only the operation, request ID, account digest and code verifier. It cannot supply a program, command line, environment or plugin. A new approval replaces the previous record. Withdrawal prevents future use and cannot undo completed recovery.

Windows uses a protected 64-bit machine registry key. Only SYSTEM and Administrators have write access. macOS uses a root-owned record in `/private/etc`. Both platforms reject the legacy environment verifier. A missing or unsafe record leaves the normal saved-code and passkey flows available.

On Linux, use `python3 -I scripts/owner-recovery.py` at a private terminal. Supply only the generated `STREAMING_ADMIN_RECOVERY_SHA256` verifier to the service for one start while idle. Remove that setting afterward. The verifier now works only for account recovery.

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

Windows requires a verified non-elevated desktop token for ordinary command launch. Explicitly trusted alternate desktop providers retain their account selection and must supply a standard worker. macOS checks the console owner and real and effective user and group IDs. Native tests check the identity of running desktop children on both platforms. Windows also rejects a service process as the desktop principal. A full installed sign-in transition still requires qualification.

### Administration process boundary

The console and phone approval listeners use a fresh restricted process per connection for TLS 1.3, HTTP parsing and delivery. The host owns the accepted connection and remote address, answers one bounded TLS server signing request, and receives one typed management request over an inherited private channel. No listening socket, signing key, native provider handle or unrestricted dispatcher goes to the worker. The host derives the role and verifies the session, request, scope, grants and owner proof itself. A browser session is bound to its peer address, authority and role. Sign in again after an address change. A scope change can stop remote access immediately. A new listener must start before the new scope can be used remotely.

The transport sees the plaintext the browser sends and receives, including any password or code in use. It is still a trusted part of the browser interaction. Its isolation limits direct operating system access. It cannot guarantee what a compromised browser or transport shows the operator. Keep recovery material offline and prefer a passkey. The host retains authentication, JSON validation, management operations, response construction, plugin dispatch and audit storage. Protect the host and the account that owns its data.

On Linux the transport uses a sealed in-memory executable. It drops capabilities, clears the environment, blocks new privileges and uses seccomp to deny file access and new sockets. It checks confinement before accepting data. In a verified Linux deployment, a second isolated process serves the signed asset generation by slot. The host verifies returned bytes against that generation. Loose development assets are read in the host. Linux needs a static PIE C compiler for the asset process, executable sealed memory files, seccomp and close-range support.

Windows builds stage the embedded executable in a private temporary directory with a fresh AppContainer SID. The host checks the suspended container token and its empty capabilities before resuming the worker. macOS bundles must carry the exact signed console transport alongside the host. The worker uses a deny-by-default process sandbox. The Windows desktop and isolated LocalSystem fixtures exercised the AppContainer and recovery ACL. The service fixture used a separate machine key and a synthetic approval. The macOS fixture verified an ad hoc signed bundle, sandbox startup and recovery directory permissions. These checks do not cover an installed product upgrade or a live administrator recovery. Windows and macOS prohibit elevated catalog, preparation and cleanup commands, including scheduling elevation. The machine operator helper approves only recovery. Existing signed native providers and service brokers retain separate OS trust boundaries. A missing or rejected worker stops console startup. Restore a matching trusted host and worker when idle. There is no fallback to in-process TLS.

### Linux scheduling approval

Catalog entries cannot request elevated shell commands. Only the installed scheduling launcher can hand its scheduling capability to an approved host. The OS operator must independently verify the installed executable and approve a root-owned regular file at `/etc/streaming-host/priority-v1.json`. The account needs read access. Keep this file, the executable and their parent directories under root ownership, without group or other write permission or symlinks. The web console cannot edit this approval. The launcher runs with ordinary scheduling if approval is missing, changed or invalid. The signed native host still isolates its one scheduling capability on a dedicated thread.

The Linux package includes `/usr/local/libexec/vibeshine2/approve-stream-priority`. Installation does not authorize scheduling. On an independently trusted local terminal, use the following procedure for the standard user service.

1. Verify the package, launcher and signed module selection. Obtain the approved frozen launcher digest from that verification. Inspect both the installed helper and the active service definition.
2. Run the helper with `--uid ACCOUNT_NUMBER --image-sha256 VERIFIED_DIGEST` to print the complete proposed grant. Check the account, executable, arguments, database path and service environment.
3. As the OS operator, rerun the installed helper with the same arguments and `--approve REVIEWED_PLAN_DIGEST`. It checks both digests and atomically installs only the reviewed plan. The service picks it up at the next ordinary start. No restart is performed by the helper.

The standard plan uses the default state directory and LAN arguments. The digest pins the frozen launcher. Its signed module selections still follow the host update policy. The launcher clears inherited environment variables during approved handoff. Do not use this plan for a custom state directory or custom DNS and certificate settings. Review the exact service configuration separately. A one-time recovery start uses ordinary priority.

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
