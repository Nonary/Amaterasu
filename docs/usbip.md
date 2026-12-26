# USB forwarding to a Mac host

Physical USB forwarding is off by default. To allow one device model, set
`AMATERASU_USBIP_DEVICE=054c:0ce6` in the host process environment before
launch. Replace the example with the device's two four-digit hexadecimal
IDs. To disable forwarding, restart without that variable. The signed
[MacUSBIP receiver](../sdk/modules/usbip/README.md) must be available.

Only enable this for trusted client machines and devices. The selection
applies to **all** paired clients allowed controller input on their live
sessions. A vendor and product ID cannot authenticate a device. The client
can present a composite device with additional interfaces, including input or
storage. The Mac handles it as a local USB device. Approving a physical
device on the exporting client may temporarily remove it from local use.

A client opens a separate mutually authenticated connection to the existing
HTTPS listener after PLAY. It sends an HTTP/1.1 GET for
`/usbip/v1?vid=054c&pid=0ce6` with `Connection: Upgrade` and
`Upgrade: sdk-usbip/1`. Wait for HTTP 101 before serving USB/IP on this
same TLS stream. The host accepts one export per live session, verifies
its paired certificate and checks controller permission. Disconnect,
revocation or a device policy edit retires the transfer. Request a fresh
upgrade after a policy edit. The USB channel uses a ten-second idle timeout.

Use a [client-side selection](../sdk/runtime/README.md#forward-a-selected-usb-device)
matching the GameStream HTTP address and port, local daemon port, bus ID and
approved model. The transport is the SDK's [USB/IP bridge](../sdk/modules/usbip/README.md#forward-an-existing-usbip-export).
The client owns device binding. An operator must already have shared the
physical device locally. Avoid exporting the same gamepad through both SDL
and USB/IP.

## DualSense audio haptics on macOS

Controller emulation works independently of forwarding a physical device.
A capable client negotiates waveform feedback with the host. The default
provider exposes a four-channel playback interface on the virtual DualSense.
MacUSBIP 0.1.58 enumerated that interface but Core Audio could not start it
in testing. The host does not install a HAL driver or change system audio.

When embedding Amaterasu, register `Pairing::with_controller_pcm` before
starting the service to provide the game's four-channel audio directly.
The callback receives an [SDK session handle](../sdk/modules/host/input-devices/README.md#using-the-games-own-audio)
for each negotiated provider. Return promptly and open a writer after the
pad arrives. The SDK uses the rear two channels for actuator feedback.
This path uses HID for input and bypasses native USB audio playback.

For a hardware-free check, use the SDK's gamepad fixture on the client with
`AMATERASU_USBIP_DEVICE=1209:0001` on the host. In Tsuki, enable
`TSUKI_HAPTICS_PROBE=1` and select the fixture with `TSUKI_USBIP_DEVICE`.
Verify alternating X axis input on the Mac. Supply known nonzero rear-channel
PCM through the host callback and compare the client frame count with the
source. Each complete 5 ms block carries 240 frames.
