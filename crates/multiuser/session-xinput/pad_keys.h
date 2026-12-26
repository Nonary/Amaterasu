// SPDX-License-Identifier: MIT
#pragma once
#include <windows.h>
#include <xinput.h>

namespace private_pad {
// XInput virtual-key groups have eight contiguous values, starting at
// VK_PAD_A, VK_PAD_DPAD_UP, VK_PAD_LTHUMB_UP and VK_PAD_RTHUMB_UP.
class PadKeys {
  static constexpr unsigned capacity = 64;
  XINPUT_KEYSTROKE queue_[capacity]{};
  unsigned head_ = 0;
  unsigned size_ = 0;
  DWORD held_ = 0;
  ULONGLONG repeat_[32]{};

  static WORD key(unsigned i) { return static_cast<WORD>(VK_PAD_A + (i / 8) * 16 + i % 8); }
  static DWORD stick(SHORT x, SHORT y) {
    // One direction per stick. Up is positive in the Windows API.
    const int threshold = 16384;
    if (y >= threshold)
      return x <= -threshold ? 16u : x >= threshold ? 32u : 1u;
    if (y <= -threshold)
      return x <= -threshold ? 128u : x >= threshold ? 64u : 2u;
    return x <= -threshold ? 8u : x >= threshold ? 4u : 0u;
  }
  static DWORD bits(const XINPUT_GAMEPAD &pad) {
    DWORD buttons = pad.wButtons;
    DWORD mask = ((buttons & 0xf000u) >> 12) | ((buttons & 0xffu) << 8);
    if (buttons & XINPUT_GAMEPAD_RIGHT_SHOULDER)
      mask |= 16;
    if (buttons & XINPUT_GAMEPAD_LEFT_SHOULDER)
      mask |= 32;
    if (pad.bLeftTrigger > XINPUT_GAMEPAD_TRIGGER_THRESHOLD)
      mask |= 64;
    if (pad.bRightTrigger > XINPUT_GAMEPAD_TRIGGER_THRESHOLD)
      mask |= 128;
    return mask | (stick(pad.sThumbLX, pad.sThumbLY) << 16) | (stick(pad.sThumbRX, pad.sThumbRY) << 24);
  }
  void push(unsigned i, WORD flags) {
    if (size_ == capacity) {
      head_ = (head_ + 1) % capacity;
      --size_;
    }
    queue_[(head_ + size_) % capacity] = {key(i), 0, flags, 0, 0};
    ++size_;
  }

public:
  void clear() { head_ = size_ = held_ = 0; }
  void observe(const XINPUT_GAMEPAD &pad, ULONGLONG now) {
    const DWORD down = bits(pad);
    if (down == held_)
      return;
    for (unsigned i = 0; i < 32; ++i)
      if (held_ & ~down & (1u << i))
        push(i, XINPUT_KEYSTROKE_KEYUP);
    for (unsigned i = 0; i < 32; ++i)
      if (down & ~held_ & (1u << i)) {
        push(i, XINPUT_KEYSTROKE_KEYDOWN);
        repeat_[i] = now + 500;
      }
    held_ = down;
  }
  DWORD next(XINPUT_KEYSTROKE &event, ULONGLONG now) {
    if (!size_) {
      for (unsigned i = 0; i < 32; ++i)
        if ((held_ & (1u << i)) && now >= repeat_[i]) {
          push(i, XINPUT_KEYSTROKE_KEYDOWN | XINPUT_KEYSTROKE_REPEAT);
          repeat_[i] = now + 50;
        }
    }
    if (!size_)
      return ERROR_EMPTY;
    event = queue_[head_];
    head_ = (head_ + 1) % capacity;
    --size_;
    return ERROR_SUCCESS;
  }
};
} // namespace private_pad
