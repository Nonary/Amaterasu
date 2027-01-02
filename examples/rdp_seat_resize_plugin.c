/* rdp_seat_resize_plugin.c
 * Standalone reference implementation of a trusted Amaterasu session library
 * using the frozen portable v1 C ABI (streaming_plugin_v1).
 *
 * Purpose:
 *   Unlike global_prep_cmd (which only receives client dimensions under
 *   Apollo-dialect plans and does not run on resume), streaming_plugin_v1
 *   receives stream->width, stream->height, stream->fps, and VS_RESUMING
 *   synchronously in `prepare` (and `event`) on every Launch and Resume across
 *   all Moonlight, Artemis, Tsuki, and VoidLink clients before capture starts.
 *
 *   This plugin forwards resize requests over a local named pipe to a
 *   console-side RDP supervisor that calls
 *   IMsRdpClient10::UpdateSessionDisplaySettings for zero-disconnect live
 *   resolution and DPI scaling updates.
 *
 * Environment variables (all optional):
 *   AMATERASU_SEAT_NAME         Seat identifier (default: "Seat1").
 *   AMATERASU_SEAT_PIPE_PREFIX  Pipe prefix (default: "\\.\pipe\AmaterasuMultiSeat-Control-").
 *   AMATERASU_SEAT_LOG          Optional UTF-8 log file path; disabled if unset.
 *
 * Pipe protocol (single line, UTF-8):
 *   Request:  "RESIZE <width> <height> auto <fps>\n"
 *   Reply:    "OK ..." on success (suppresses duplicate resizes for the same generation).
 *
 * Build (Windows x64, MSVC — zero dependencies beyond kernel32.dll):
 *   cl.exe /nologo /O2 /W4 /MT /LD rdp_seat_resize_plugin.c /Fe:rdp_seat_resize_plugin.dll kernel32.lib
 *
 * Usage:
 *   vibeshine-core.exe serve "<core.sqlite>" --trusted-session-library "<ABS_PATH_TO_DLL>" --init-port <port> --lan
 *
 * Note:
 *   Keep the DLL and its parent directory writable only by SYSTEM and
 *   Administrators. Never block past the host's 100 ms PLAY preparation budget.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef __cplusplus
extern "C" {
#endif

#define VS_EXPORT __declspec(dllexport)

#define VS_ABI_VERSION 1
typedef int32_t vs_status;
#define VS_OK 0
#define VS_INVALID 1
#define VS_INCOMPATIBLE 2
#define VS_UNAVAILABLE 3

#define VS_FULFILLED 1

#define VS_RESUMING 1
#define VS_ACTIVATED 2
#define VS_CONNECTED 3

typedef struct vs_outcome {
    uint32_t action;
    uint32_t has_audit_id;
    uint64_t audit_id;
    char reason[256];
    char effect[256];
} vs_outcome;

typedef struct vs_stream {
    uint64_t session_id;
    uint64_t generation;
    uint64_t bitrate_bps;
    uint32_t app_id;
    uint32_t width;
    uint32_t height;
    uint32_t fps;
    uint32_t codec;
    uint32_t bit_depth;
    uint32_t chroma;
    uint32_t audio_duration_ms;
    uint32_t flags;
} vs_stream;

typedef struct vs_plan {
    uint32_t fields;
    uint32_t rumble_percent;
    uint32_t haptics_percent;
    uint32_t stick_deadzone;
    uint32_t invert_left_y;
    uint32_t invert_right_y;
    char prefer_encoder[258];
} vs_plan;

typedef struct vs_request {
    const char *interface_id;
    const char *operation;
    uint32_t major;
    const uint8_t *data;
    size_t size;
} vs_request;

typedef vs_status (*vs_invoke_fn)(void *context, const vs_request *request,
    uint8_t *output, size_t capacity, size_t *written, vs_outcome *outcome);

typedef struct vs_services {
    void *context;
    vs_invoke_fn invoke;
} vs_services;

typedef vs_status (*vs_prepare_fn)(void *context, const vs_services *services,
    const vs_stream *stream, vs_plan *plan, vs_outcome *outcome);
typedef vs_status (*vs_event_fn)(void *context, const vs_services *services,
    const vs_stream *stream, uint32_t phase, vs_outcome *outcome);
typedef vs_status (*vs_destroy_fn)(void *context, vs_outcome *outcome);

typedef struct vs_plane {
    const uint8_t *data;
    size_t size;
    uint64_t handle;
    uint64_t offset;
    uint32_t stride;
    int32_t acquire_fence;
} vs_plane;

typedef struct vs_media {
    uint32_t kind;
    uint32_t storage;
    uint64_t sequence;
    uint64_t timestamp_ns;
    uint32_t width;
    uint32_t height;
    uint32_t format;
    uint32_t flags;
    uint64_t modifier;
    const vs_plane *planes;
    size_t plane_count;
} vs_media;

typedef vs_status (*vs_observe_fn)(void *context, const vs_stream *stream,
    const vs_media *media, vs_outcome *outcome);

typedef struct vs_plugin {
    uint32_t abi_version;
    uint32_t struct_size;
    void *context;
    vs_prepare_fn prepare;
    vs_event_fn event;
    vs_invoke_fn invoke;
    vs_destroy_fn destroy;
    vs_observe_fn observe;
} vs_plugin;

typedef struct seat_state {
    wchar_t pipe_path[320];
    wchar_t log_path[320];
    int logging_enabled;
    uint64_t last_gen;
    uint32_t last_w;
    uint32_t last_h;
    int last_ok;
} seat_state;

static void set_fulfilled(vs_outcome *outcome) {
    if (outcome) {
        memset(outcome, 0, sizeof(*outcome));
        outcome->action = VS_FULFILLED;
    }
}

static void append_log(const seat_state *st, const char *phase_tag,
                       const vs_stream *stream, const char *reply, ULONGLONG elapsed_ms) {
    SYSTEMTIME now;
    char line[768];
    int len;
    HANDLE hf;
    DWORD written = 0;

    if (!st || !st->logging_enabled || !st->log_path[0]) {
        return;
    }

    GetLocalTime(&now);
    len = snprintf(line, sizeof(line),
        "%04u-%02u-%02u %02u:%02u:%02u.%03u [PLUGIN] %s gen=%llu %ux%u@%u resuming=%u -> %s (%llums)\r\n",
        (unsigned)now.wYear, (unsigned)now.wMonth, (unsigned)now.wDay,
        (unsigned)now.wHour, (unsigned)now.wMinute, (unsigned)now.wSecond,
        (unsigned)now.wMilliseconds,
        phase_tag,
        (unsigned long long)stream->generation,
        (unsigned)stream->width,
        (unsigned)stream->height,
        (unsigned)stream->fps,
        (unsigned)((stream->flags & VS_RESUMING) ? 1 : 0),
        reply,
        (unsigned long long)elapsed_ms);
    if (len <= 0) {
        return;
    }
    if ((size_t)len >= sizeof(line)) {
        len = (int)(sizeof(line) - 1);
    }

    hf = CreateFileW(
        st->log_path,
        FILE_APPEND_DATA,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL);
    if (hf != INVALID_HANDLE_VALUE) {
        WriteFile(hf, line, (DWORD)len, &written, NULL);
        CloseHandle(hf);
    }
}

static void send_resize_pipe(seat_state *st, const vs_stream *stream, const char *phase_tag) {
    ULONGLONG t0;
    HANDLE hpipe = INVALID_HANDLE_VALUE;
    char cmd[96];
    char reply[256];
    DWORD written = 0;
    DWORD bytes_read = 0;
    int cmd_len;
    DWORD last_err = 0;
    int is_ok = 0;

    if (!st || !stream) {
        return;
    }
    if (stream->width < 640 || stream->width > 8192 ||
        stream->height < 480 || stream->height > 8192) {
        append_log(st, phase_tag, stream, "SKIP invalid dimensions", 0);
        return;
    }
    if (st->last_ok &&
        st->last_gen == stream->generation &&
        st->last_w == stream->width &&
        st->last_h == stream->height) {
        return;
    }

    t0 = GetTickCount64();
    hpipe = CreateFileW(
        st->pipe_path,
        GENERIC_READ | GENERIC_WRITE,
        0,
        NULL,
        OPEN_EXISTING,
        0,
        NULL);
    if (hpipe == INVALID_HANDLE_VALUE) {
        last_err = GetLastError();
        /* Stay strictly within the host's 100 ms PLAY preparation budget. */
        if (last_err == ERROR_PIPE_BUSY && WaitNamedPipeW(st->pipe_path, 40)) {
            hpipe = CreateFileW(
                st->pipe_path,
                GENERIC_READ | GENERIC_WRITE,
                0,
                NULL,
                OPEN_EXISTING,
                0,
                NULL);
            if (hpipe == INVALID_HANDLE_VALUE) {
                last_err = GetLastError();
            }
        }
    }

    if (hpipe == INVALID_HANDLE_VALUE) {
        snprintf(reply, sizeof(reply), "ERR pipe open failed (win32=%lu)", (unsigned long)last_err);
        append_log(st, phase_tag, stream, reply, GetTickCount64() - t0);
        return;
    }

    cmd_len = snprintf(cmd, sizeof(cmd), "RESIZE %u %u auto %u\n",
                       (unsigned)stream->width, (unsigned)stream->height, (unsigned)stream->fps);
    if (cmd_len <= 0 || !WriteFile(hpipe, cmd, (DWORD)cmd_len, &written, NULL)) {
        last_err = GetLastError();
        CloseHandle(hpipe);
        snprintf(reply, sizeof(reply), "ERR pipe write failed (win32=%lu)", (unsigned long)last_err);
        append_log(st, phase_tag, stream, reply, GetTickCount64() - t0);
        return;
    }

    memset(reply, 0, sizeof(reply));
    if (ReadFile(hpipe, reply, (DWORD)(sizeof(reply) - 1), &bytes_read, NULL) && bytes_read > 0) {
        while (bytes_read > 0 &&
               (reply[bytes_read - 1] == '\r' || reply[bytes_read - 1] == '\n' || reply[bytes_read - 1] == ' ')) {
            reply[--bytes_read] = '\0';
        }
        if (strncmp(reply, "OK", 2) == 0 && (reply[2] == ' ' || reply[2] == '\0')) {
            is_ok = 1;
        }
    } else {
        last_err = GetLastError();
        snprintf(reply, sizeof(reply), "ERR pipe read failed (win32=%lu)", (unsigned long)last_err);
    }

    CloseHandle(hpipe);

    if (is_ok) {
        st->last_gen = stream->generation;
        st->last_w = stream->width;
        st->last_h = stream->height;
        st->last_ok = 1;
    }
    append_log(st, phase_tag, stream, reply, GetTickCount64() - t0);
}

static vs_status seat_prepare(void *context, const vs_services *services,
                              const vs_stream *stream, vs_plan *plan, vs_outcome *outcome) {
    seat_state *st = (seat_state *)context;
    (void)services;

    if (plan) {
        memset(plan, 0, sizeof(*plan));
    }
    send_resize_pipe(st, stream, "prepare");
    set_fulfilled(outcome);
    return VS_OK;
}

static vs_status seat_event(void *context, const vs_services *services,
                            const vs_stream *stream, uint32_t phase, vs_outcome *outcome) {
    seat_state *st = (seat_state *)context;
    (void)services;

    if (st && stream && (phase == VS_ACTIVATED || phase == VS_CONNECTED)) {
        if (!st->last_ok ||
            st->last_gen != stream->generation ||
            st->last_w != stream->width ||
            st->last_h != stream->height) {
            send_resize_pipe(st, stream, phase == VS_CONNECTED ? "connected" : "activated");
        }
    }
    set_fulfilled(outcome);
    return VS_OK;
}

static vs_status seat_destroy(void *context, vs_outcome *outcome) {
    if (context) {
        free(context);
    }
    set_fulfilled(outcome);
    return VS_OK;
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    const size_t prefix = offsetof(vs_plugin, observe);
    size_t used;
    seat_state *state;
    wchar_t seat_w[128];
    wchar_t prefix_w[192];
    DWORD len;
    vs_plugin table;

    if (abi != VS_ABI_VERSION || (size < sizeof(*plugin) && size != prefix)) {
        return VS_INCOMPATIBLE;
    }
    if (!plugin) {
        return VS_INVALID;
    }

    state = (seat_state *)calloc(1, sizeof(*state));
    if (!state) {
        return VS_UNAVAILABLE;
    }

    len = GetEnvironmentVariableW(L"AMATERASU_SEAT_NAME", seat_w, (DWORD)(sizeof(seat_w) / sizeof(seat_w[0])));
    if (len == 0 || len >= (DWORD)(sizeof(seat_w) / sizeof(seat_w[0]))) {
        wcscpy_s(seat_w, sizeof(seat_w) / sizeof(seat_w[0]), L"Seat1");
    }

    len = GetEnvironmentVariableW(L"AMATERASU_SEAT_PIPE_PREFIX", prefix_w, (DWORD)(sizeof(prefix_w) / sizeof(prefix_w[0])));
    if (len == 0 || len >= (DWORD)(sizeof(prefix_w) / sizeof(prefix_w[0]))) {
        wcscpy_s(prefix_w, sizeof(prefix_w) / sizeof(prefix_w[0]), L"\\\\.\\pipe\\AmaterasuMultiSeat-Control-");
    }
    _snwprintf_s(state->pipe_path, sizeof(state->pipe_path) / sizeof(state->pipe_path[0]), _TRUNCATE,
                 L"%s%s", prefix_w, seat_w);

    len = GetEnvironmentVariableW(L"AMATERASU_SEAT_LOG", state->log_path, (DWORD)(sizeof(state->log_path) / sizeof(state->log_path[0])));
    if (len > 0 && len < (DWORD)(sizeof(state->log_path) / sizeof(state->log_path[0]))) {
        state->logging_enabled = 1;
    }

    used = (size == prefix) ? prefix : sizeof(*plugin);
    memset(&table, 0, sizeof(table));
    table.abi_version = VS_ABI_VERSION;
    table.struct_size = (uint32_t)used;
    table.context = state;
    table.prepare = seat_prepare;
    table.event = seat_event;
    table.invoke = NULL;
    table.destroy = seat_destroy;
    table.observe = NULL;

    memcpy(plugin, &table, used);
    return VS_OK;
}

#ifdef __cplusplus
}
#endif
