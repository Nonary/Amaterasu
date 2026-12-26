// SPDX-License-Identifier: MIT
// Available through direct linking or a self-contained game package.
#include <atomic>
#include <cstring>
#include "pad_keys.h"

namespace {
struct Reader {
  SRWLOCK lock = SRWLOCK_INIT;
  bool enabled = true;
  private_pad::PadKeys keys;
};
static_assert(sizeof(XINPUT_GAMEPAD) == 12 && sizeof(XINPUT_VIBRATION) == 4);
using Word = std::atomic<DWORD>;
static_assert(Word::is_always_lock_free && sizeof(Word) == 4);

// Do not retain a mapping between calls. The publisher owns the lifetime
// and a still-running game must be able to follow disconnect/reconnect.
struct View {
  HANDLE handle;
  Word *page;
  View(const wchar_t *name, DWORD access, SIZE_T size)
      : handle(OpenFileMappingW(access, FALSE, name)),
        page(handle ? static_cast<Word *>(MapViewOfFile(handle, access, 0, 0, size)) : nullptr) {}
  View(const View &) = delete;
  View &operator=(const View &) = delete;
  ~View() {
    if (page) UnmapViewOfFile(page);
    if (handle) CloseHandle(handle);
  }
};

// ABI v1, shared with src/windows/session_pad.rs. Each session owns
// exactly one port. Never fall back to the system controller inventory.
DWORD read_state(XINPUT_STATE &state) {
  View input(L"Local\\Amaterasu.XInput.1.State", FILE_MAP_READ, 32);
  const auto *p = input.page;
  DWORD session;
  if (!p || !ProcessIdToSessionId(GetCurrentProcessId(), &session) ||
      !session || p[1].load() != session)
    return ERROR_DEVICE_NOT_CONNECTED;
  for (int i = 0; i < 16; ++i) {
    const DWORD seq = p[2].load();
    if (seq & 1) continue;
    DWORD fields[] = {p[3].load(), p[4].load(), p[5].load()};
    if (p[2].load() == seq && p[0].load() == 0x50414d41) {
      state.dwPacketNumber = seq / 2;
      std::memcpy(&state.Gamepad, fields, sizeof(fields));
      return ERROR_SUCCESS;
    }
  }
  return ERROR_DEVICE_NOT_CONNECTED;
}
DWORD rumble(const XINPUT_VIBRATION &speed) {
  View motors(L"Local\\Amaterasu.XInput.1.Motors", FILE_MAP_WRITE, 4);
  XINPUT_STATE current{};
  if (!motors.page || read_state(current) != ERROR_SUCCESS)
    return ERROR_DEVICE_NOT_CONNECTED;
  motors.page->store(static_cast<DWORD>(speed.wLeftMotorSpeed) |
                     (static_cast<DWORD>(speed.wRightMotorSpeed) << 16));
  return ERROR_SUCCESS;
}
Reader reader;
struct Guard {
  Guard() { AcquireSRWLockExclusive(&reader.lock); }
  ~Guard() { ReleaseSRWLockExclusive(&reader.lock); }
};
// Called only under the reader lock. No fallback to shared hardware.
DWORD sample(XINPUT_STATE &state) {
  DWORD e = read_state(state);
  if (e || !reader.enabled) {
    reader.keys.clear();
    state = {};
  } else {
    reader.keys.observe(state.Gamepad, GetTickCount64());
  }
  return e;
}
} // namespace

extern "C" DWORD WINAPI XInputGetState(DWORD index, XINPUT_STATE *state) {
  if (!state)
    return ERROR_BAD_ARGUMENTS;
  *state = {};
  if (index != 0)
    return ERROR_DEVICE_NOT_CONNECTED;
  Guard guard;
  return sample(*state);
}
extern "C" DWORD WINAPI XInputSetState(DWORD index, XINPUT_VIBRATION *motors) {
  if (!motors)
    return ERROR_BAD_ARGUMENTS;
  if (index != 0)
    return ERROR_DEVICE_NOT_CONNECTED;
  Guard guard;
  XINPUT_VIBRATION desired = reader.enabled ? *motors : XINPUT_VIBRATION{};
  return rumble(desired);
}
extern "C" DWORD WINAPI XInputGetCapabilities(DWORD index, DWORD flags, XINPUT_CAPABILITIES *caps) {
  if (!caps || (flags & ~XINPUT_FLAG_GAMEPAD))
    return ERROR_BAD_ARGUMENTS;
  *caps = {};
  XINPUT_STATE state{};
  DWORD error = XInputGetState(index, &state);
  if (error)
    return error;
  caps->Type = XINPUT_DEVTYPE_GAMEPAD;
  caps->SubType = XINPUT_DEVSUBTYPE_GAMEPAD;
  caps->Flags = XINPUT_CAPS_FFB_SUPPORTED;
  caps->Gamepad = {0xf3ff, 255, 255, -1, -1, -1, -1};
  caps->Vibration = {65535, 65535};
  return ERROR_SUCCESS;
}
// Keep the legacy entry point available to explicitly linked games.

extern "C" void WINAPI XInputEnable(BOOL enable) {
  Guard guard;
  reader.enabled = !!enable;
  if (!enable) {
    reader.keys.clear();
    XINPUT_VIBRATION stop{};
    rumble(stop);
  }
}

extern "C" DWORD WINAPI XInputGetKeystroke(DWORD index, DWORD reserved, XINPUT_KEYSTROKE *event) {
  if (!event || reserved)
    return ERROR_BAD_ARGUMENTS;
  *event = {};
  if (index != 0 && index != XUSER_INDEX_ANY)
    return ERROR_DEVICE_NOT_CONNECTED;
  Guard guard;
  XINPUT_STATE state{};
  DWORD error = sample(state);
  if (error)
    return error;
  return reader.keys.next(*event, GetTickCount64());
}

extern "C" DWORD WINAPI XInputGetBatteryInformation(DWORD index, BYTE type,
                                                    XINPUT_BATTERY_INFORMATION *info) {
  if (!info || (type != BATTERY_DEVTYPE_GAMEPAD && type != BATTERY_DEVTYPE_HEADSET))
    return ERROR_BAD_ARGUMENTS;
  *info = {BATTERY_TYPE_DISCONNECTED, BATTERY_LEVEL_EMPTY};
  XINPUT_STATE state{};
  const DWORD error = XInputGetState(index, &state);
  if (!error && type == BATTERY_DEVTYPE_GAMEPAD)
    *info = {BATTERY_TYPE_WIRED, BATTERY_LEVEL_FULL};
  return error;
}

// No audio endpoint belongs to a private pad.
extern "C" DWORD WINAPI XInputGetAudioDeviceIds(DWORD index, LPWSTR render, UINT *renderCount, LPWSTR capture,
                                                UINT *captureCount) {
  if ((render && !renderCount) || (capture && !captureCount))
    return ERROR_BAD_ARGUMENTS;
  if (render && *renderCount)
    render[0] = 0;
  if (capture && *captureCount)
    capture[0] = 0;
  if (renderCount)
    *renderCount = 0;
  if (captureCount)
    *captureCount = 0;
  XINPUT_STATE state{};
  return XInputGetState(index, &state);
}

extern "C" DWORD WINAPI XInputGetDSoundAudioDeviceGuids(DWORD index, GUID *render, GUID *capture) {
  if (render)
    *render = {};
  if (capture)
    *capture = {};
  XINPUT_STATE state{};
  return XInputGetState(index, &state);
}
