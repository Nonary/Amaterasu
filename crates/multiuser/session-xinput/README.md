# Session XInput for x64 Windows games

Build with a MinGW-w64 x64 UCRT compiler using `python build.py SessionXInput`. Use `--compiler x86_64-w64-mingw32-g++` for a cross build. Pass the output directory to `packaging/windows/package.py --session-xinput` with the other distribution inputs. The ABI exports and virtual-key tracker are adapted from the MIT-licensed libvirtualgamepad private XInput runtime. See LICENSE.

This is an opt-in application runtime for `-Mode xinput -ManagedRdp`. Use the library that matches the game's supported XInput ABI in its application package. Keep the MIT notice with it. Never install it globally or overwrite existing libraries. Each compatible game sees only player one on its own desktop. A game using another backend can still see physical hardware.

The provider reads a sequence-protected report from the current session and sends two motor values back through the separate feedback page. It reopens each view so an old process cannot accidentally keep a disconnected controller alive. Both the producer and the consumer use aligned atomic DWORD access. This isolates normal input routing. It does not isolate mutually untrusted applications running as the same principal in one desktop.

## Live test

Build the core's `windows_moonlight_codec_oracle.c` with `VIBESHINE_TEST_SESSION_PADS`, Moonlight Common C and FFmpeg libavcodec and libavutil. Build `windows_session_pad_probe.c` as a separate Windows GUI executable with GDI32 and User32. Place the SessionXInput directory next to the probe and run one probe per session in a separate writable working directory.

Use the ignored `paired_desktop_worker_plays_alongside_console` test with its disposable-account binding on stdin. Set `VIBESHINE_TEST_MOONLIGHT_HDR=1`, `VIBESHINE_MULTIUSER_RDP=1`, `VIBESHINE_MULTIUSER_REMOTE_IDD=1` and set `VIBESHINE_TEST_MOONLIGHT_CODEC_ORACLE` to the receiver path. For an isolated disposable desktop showing a scrollable page, `VIBESHINE_TEST_SEAT_SCROLL=1` sends pointer and wheel events and requires a changing decoded picture. Leave this unset for an ordinary desktop.

Check both seat-probe.txt results for nonzero HDR, own input and rumble counts. Cross, other, extra and stockCross must all be zero. Confirm increasing frame and feedback counts in the overlapping intervals, zero wrong feedback, a successful isolated resume and clean logoff. Verify HDR separately on a client display before evaluating visual quality.
