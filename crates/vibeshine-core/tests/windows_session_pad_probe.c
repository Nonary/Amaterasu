// Opt-in test on a disposable WTS desktop and an extended virtual
// console display. Compare the private ABI to the untouched system ABI.
#include <windows.h>
#include <xinput.h>
#include <wchar.h>
#include <stdio.h>
typedef DWORD(WINAPI *GetPad)(DWORD, XINPUT_STATE *);
typedef DWORD(WINAPI *SetPad)(DWORD, XINPUT_VIBRATION *);
static int signature(XINPUT_GAMEPAD p) {
    if (p.wButtons == 0x1000 && p.bLeftTrigger == 81 && p.bRightTrigger == 17 && p.sThumbLX == 12345 &&
        p.sThumbLY == -9876)
        return 1;
    if (p.wButtons == 0x2000 && p.bLeftTrigger == 19 && p.bRightTrigger == 82 && p.sThumbLX == -20202 &&
        p.sThumbLY == 13579)
        return 2;
    return 0;
}
static RECT target;
static BOOL CALLBACK find_target(HMONITOR m, HDC dc, LPRECT rect, LPARAM console) {
    MONITORINFO mi = {.cbSize = sizeof(mi)};
    if (GetMonitorInfoW(m, &mi) && !(console && (mi.dwFlags & MONITORINFOF_PRIMARY)) &&
        rect->right - rect->left == 1280 && rect->bottom - rect->top == 720)
        target = *rect;
    return TRUE;
}
int main(void) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    HWND tile = NULL;
    int shown = 0, visible = 0, marker = 0;
    WNDCLASSW wc = {.lpfnWndProc = DefWindowProcW,
                    .hInstance = GetModuleHandleW(NULL),
                    .lpszClassName = L"SeatMotionCheck"};
    if (!RegisterClassW(&wc))
        return 2;
    DWORD id;
    if (!ProcessIdToSessionId(GetCurrentProcessId(), &id))
        return 1;
    int console = id == WTSGetActiveConsoleSessionId();
    int own = 0, cross = 0, extra = 0, system = 0, stock = 0, motor = 0, connected = 0, unmatched = 0,
        neutral = 0;
    WCHAR path[MAX_PATH];
    DWORD length = GetModuleFileNameW(NULL, path, MAX_PATH);
    if (!length || length >= MAX_PATH)
        return 2;
    WCHAR *leaf = wcsrchr(path, '\\');
    const WCHAR library[] = L"SessionXInput\\xinput1_4.dll";
    if (!leaf || (leaf - path) + 1 + ARRAYSIZE(library) > MAX_PATH)
        return 2;
    wcscpy(leaf + 1, library);
    HMODULE app = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    length = GetSystemDirectoryW(path, MAX_PATH);
    if (!length || length > MAX_PATH - ARRAYSIZE(L"\\xinput1_4.dll"))
        return 2;
    wcscat(path, L"\\xinput1_4.dll");
    HMODULE os = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    GetPad get = (GetPad)GetProcAddress(app, "XInputGetState"),
           standard = (GetPad)GetProcAddress(os, "XInputGetState");
    SetPad set = (SetPad)GetProcAddress(app, "XInputSetState");
    if (!get || !set || !standard || get == standard)
        return 2;
    DWORD first = 0, last = 0, changes = 0, prior = 0;
    int hdr = 0, mon = 0;
    for (int i = 0; i < 14500; ++i) {
        XINPUT_STATE pad = {0};
        if (!get(0, &pad)) {
            connected++;
            int mark = signature(pad.Gamepad);
            if (mark == (console ? 1 : 2)) {
                ++own;
                last = GetTickCount();
                if (!first)
                    first = last;
                if (prior != pad.dwPacketNumber) {
                    changes++;
                    prior = pad.dwPacketNumber;
                }
                XINPUT_VIBRATION buzz = {console ? 11111 : 33333, console ? 22222 : 44444};
                if (!set(0, &buzz))
                    motor++;
            } else if (mark)
                cross++;
            else if (pad.Gamepad.wButtons || pad.Gamepad.sThumbLX)
                unmatched++;
            else {
                neutral++;
                XINPUT_VIBRATION stop = {0};
                set(0, &stop);
            }
        }
        for (int j = 0; j < 4; j++) {
            if (j && !get(j, &pad))
                extra++;
            if (!standard(j, &pad)) {
                stock |= 1 << j;
                if (signature(pad.Gamepad))
                    system++;
            }
        }
        if (!tile && i % 25 == 0 && hdr > 0) {
            SetRectEmpty(&target);
            EnumDisplayMonitors(NULL, NULL, find_target, console);
            if (!IsRectEmpty(&target)) {
                tile =
                    CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, wc.lpszClassName,
                                    L"Motion test", WS_POPUP | WS_VISIBLE, target.left + 30,
                                    target.top + 30, 256, 100, NULL, NULL, GetModuleHandle(NULL), NULL);
            }
        }
        if (tile && i % 2 == 0) {
            shown++;
            if (!console && shown % 8 == 1)
                SetWindowPos(tile, HWND_TOPMOST, target.left + 30 + (shown % 50), target.top + 30, 0, 0,
                             SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            MSG msg;
            while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            RECT r = {0, 0, 256, 100};
            HDC dc = GetDC(tile);
            HBRUSH b = CreateSolidBrush(console ? RGB(10, 40, 90) : RGB(30, 90, 20));
            FillRect(dc, &r, b);
            DeleteObject(b);
            r.left = i % 210;
            r.right = r.left + 46;
            FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
            ReleaseDC(tile, dc);
            GdiFlush();
            if (shown % 8 == 1) {
                RECT test;
                if (GetWindowRect(tile, &test) &&
                    WindowFromPoint((POINT){test.left + 15, test.top + 15}) == tile) {
                    visible++;
                    HDC screen = GetDC(NULL);
                    COLORREF spot = GetPixel(screen, test.left + r.left + 20, test.top + 30);
                    if (spot != CLR_INVALID && GetRValue(spot) > 195 && GetGValue(spot) > 195 &&
                        GetBValue(spot) > 195)
                        marker++;
                    ReleaseDC(NULL, screen);
                }
            }
        }
        if (i % 25 == 0) {
            DISPLAYCONFIG_PATH_INFO paths[16];
            DISPLAYCONFIG_MODE_INFO modes[64];
            UINT32 n = 16, m = 64;
            if (QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &n, paths, &m, modes, NULL) == ERROR_SUCCESS) {
                if (n > mon)
                    mon = n;
                for (UINT32 j = 0; j < n; j++) {
                    struct {
                        DISPLAYCONFIG_DEVICE_INFO_HEADER head;
                        UINT32 flags, encoding, bits;
                    } color = {{(DISPLAYCONFIG_DEVICE_INFO_TYPE)9, sizeof(color),
                                paths[j].targetInfo.adapterId, paths[j].targetInfo.id}};
                    if (!DisplayConfigGetDeviceInfo(&color.head) && (color.flags & 2))
                        hdr++;
                }
            }
            FILE *out = fopen("seat-probe.txt", "w");
            if (out) {
                fprintf(
                    out,
                    "session=%lu monitors=%d hdr=%d connected=%d own=%d changes=%lu neutral=%d cross=%d "
                    "other=%d extra=%d stockmask=%d stockCross=%d rumble=%d first=%lu last=%lu paints=%d "
                    "visible=%d marker=%d\n",
                    id, mon, hdr, connected, own, changes, neutral, cross, unmatched, extra, stock, system,
                    motor, first, last, shown, visible, marker);
                fclose(out);
            }
        }
        Sleep(7);
    }
    return 0;
}
