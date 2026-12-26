# USB forwarding to a Mac host

For ordinary gamepad input use [controller translation](macos.md#controller-setup).
The host creates a virtual USB device locally from the stream's controller
events. It needs no physical device export or USB/IP daemon on the viewer.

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

Install the [SDK CoreAudio output driver](../sdk/modules/host/input-devices/macos/hal/README.md)
once on the Mac alongside the signed MacUSBIP receiver. The host creates
a **DualSense Wireless Controller** playback output for each virtual DualSense
that negotiates waveform haptics. Games can target this four-channel output
directly. The SDK discards the front pair and sends the rear pair through
a session-local USB/IP audio device to the client's feedback channel.

The host leaves the Mac's normal speakers selected and requires no physical
USB forwarding for this path. Leave `AMATERASU_USBIP_DEVICE` unset unless
also sharing a physical device. Missing CoreAudio support leaves HID available.

To check without a physical pad, set `TSUKI_HAPTICS_PROBE=1` for the client,
start a desktop stream, then run the driver's `dualsense-check --play` on
the Mac. Verify separate left and right counts at the client. The test probe
replaces local controller capture for that stream.

Embedders that already own their game audio may still register
`Pairing::with_controller_pcm` before starting the service. This selects the
[application-supplied path](../sdk/modules/host/input-devices/README.md#using-the-games-own-audio)
instead of the native output driver for those sessions.
