# Sunshine remote display provider

This optional x64 RDS protocol manager is adapted from [the earlier Vibeshine proof](https://github.com/Nonary/vibeshine/tree/8fc46fe1504330335a7b49637092ff28cb50eafc/docs/duo_session/source-patches). See LICENSE for the GPLv3 terms. Run build.cmd from a Visual Studio x64 developer prompt with a recent Windows SDK to build and run the class-factory and hardware-ID tests. Building and unpacking leave Windows configuration unchanged.

## Existing installation

The provider is provisioned separately by the administrator on a host that already supports independent console and remote desktops. It only accepts the Sunshine-Idd listener. Its class ID is `{D71DBC73-0CC8-426C-A0DF-6426B3FEAA55}`. It delegates transport and sign-in to Windows. The [display selection callback](https://learn.microsoft.com/en-us/windows/win32/api/wtsprotocol/nf-wtsprotocol-iwrdswddmiddprops-gethardwareid) selects the signed `SUNSHINE_REMOTE_IDDCX` display as Windows creates the session. The matching remote driver and Amaterasu display service must already be installed.

The AllyTwo setup keeps the standard listener on 3389. The dedicated station uses TLS, NLA, remote playback, disabled audio capture and disabled peripheral redirection. The local ActiveX client uses port 3397. Inbound TCP and UDP block rules cover 3395 through 3397. Keep those blocks in place while the new listener is registered. Keep the service and provider in administrator-controlled directories. Do not register a DLL from a downloads or temporary directory.

The launch switch is `-ManagedRdp -ManagedRemoteDisplay`. See docs/multiuser.md in the Windows package. Omitting the second switch uses the regular RDP path. Switching a desktop requires a fresh sign-in after the existing session ends. The standard Microsoft RDP monitor does not provide the Sunshine controls.
