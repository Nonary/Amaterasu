/* SDK receiver for the host wire fixtures. Optional checks use independent
 * client protocol sources or the native Vulkan decoder in this test only. */
#include "stream_compat.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef CHECK_PYROLIGHT
#include "PyroWave.h"
#endif
#ifdef CHECK_FOUNDATION
#include "PyrowaveProtocol.h"
#endif
#ifdef CHECK_PYRO_PIXELS
#include "renderer.h"

/* fixture.cpp's first picture is a horizontal luma ramp with neutral chroma.
 * Pass the actual recovered packet boundaries through the viewer decoder. */
static int check_pixels(const VsFrameV1 *f, unsigned profile) {
    unsigned ten = profile >> 1, full = profile & 1;
    size_t luma = 1280 * 720, samples = full ? luma * 3 : luma * 3 / 2;
    size_t capacity = samples * (ten + 1);
    Provider *decoder = streaming_pyro_open_v2(0x10000u << profile, 1280, 720);
    if (!decoder) return 0;
    uint8_t *pixels = malloc(capacity);
    StreamingPyroPacket *packets = calloc(f->count, sizeof(*packets));
    int ok = pixels && (packets || !f->count);
    if (ok) {
        for (size_t i = 0; i < f->count; ++i)
            packets[i] = (StreamingPyroPacket){f->packets[i].size, f->packets[i].flags};
        ok = streaming_pyro_decode_v2(decoder, f->data, f->bytes, packets, f->count,
                               f->critical, pixels, capacity) == (int)capacity;
        if (!ok) fprintf(stderr, "Decoder rejected picture: %s\n", streaming_pyro_last_failure(decoder));
        for (size_t i = 0; ok && i < samples; i += 157) {
            int code = ten ? (pixels[2*i] | pixels[2*i + 1] << 8) / 4 : pixels[i];
            int target = i < luma ? 16 + (int)(i % 1280 % 210) : 128;
            ok = abs(code - target) <= 12;
        }
    }
    free(pixels);
    free(packets);
    streaming_pyro_close(decoder);
    return ok;
}
#endif

struct expected {
    int critical, timing, frames, error, standard;
    uint64_t capture;
};

static void receive(void *context, const VsFrameV1 *frame) {
    struct expected *e = context;
    e->frames++;
#ifdef CHECK_PYRO_PIXELS
    const char *profile = getenv("VIBESHINE_TEST_CODEC_PROFILE");
    if (profile && (profile[0] < '0' || profile[0] > '3' || profile[1] ||
                    !check_pixels(frame, (unsigned)(profile[0] - '0')))) e->error = 1;
#endif
    size_t mapped = 0;
    for (size_t i = 0; i < frame->count; i++) {
        VsPacket p = frame->packets[i];
        if (!p.size || p.size > frame->bytes - mapped ||
            ((p.flags & VS_LOST) && i < frame->critical)) {
            e->error = 1;
            return;
        }
        mapped += p.size;
    }
    if (frame->version != 1 || frame->size < sizeof(*frame) ||
        (e->standard ? frame->count != 0 : mapped != frame->bytes) ||
        !(frame->flags & VS_INDEPENDENT) || frame->sequence != 1 ||
        (e->critical >= 0 && (int)frame->critical != e->critical) ||
        (e->timing && frame->capture_host_us != e->capture) ||
        fwrite(frame->data, 1, frame->bytes, stdout) != frame->bytes)
        e->error = 1;
}

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "--announce")) {
        uint8_t sdp[65537];
        char attributes[4096];
        size_t n = fread(sdp, 1, sizeof(sdp) - 1, stdin);
        sdp[n] = 0;
        uint32_t modes = strtoul(argv[2], NULL, 10);
        uint32_t flags = strtoul(argv[3], NULL, 10);
#ifdef CHECK_PYROLIGHT
        int format = LiPyroWaveVideoFormat(flags & VS_YUV444, flags & VS_HDR);
        PYROWAVE_NEGOTIATION result = LiNegotiatePyroWave(format, modes, (const char *)sdp);
        if (result.error || result.format != format || result.bitStreamFormat != 100 ||
            result.dialect != PYROWAVE_DIALECT_NATIVE_WIRE_V1) {
            fprintf(stderr, "Pyrolight negotiation failed: %s\n",
                    result.error ? result.error : "incorrect profile or framing");
            return 2;
        }
#endif
        if (vs_pyrowave_announce(modes, flags,
                                0, 0, sdp, n, attributes, sizeof(attributes)) != VS_RECORDS)
            return 2;
        return fputs(attributes, stdout) < 0;
    }
    struct expected e = {.critical = -1, .timing = argc == 3};
    if (argc > 3) return 2;
    if (argc == 2 && (!strcmp(argv[1], "--video") || !strcmp(argv[1], "--video-hevc") ||
                      !strcmp(argv[1], "--video-av1"))) e.standard = 1;
    else if (argc > 1) e.critical = atoi(argv[1]);
    if (e.timing) e.capture = strtoull(argv[2], NULL, 10);
    unsigned kind = e.standard ? VS_STANDARD : e.critical == 0 ? VS_LENGTH_PREFIXED : VS_RECORDS;
    if (argc == 2 && !strcmp(argv[1], "--records")) kind = VS_RECORDS;
    if (argc == 2 && !strcmp(argv[1], "--native")) kind = VS_COMPLETE;
    if (argc == 2 && !strcmp(argv[1], "--pyrf")) kind = VS_FOUNDATION;
    VsReceiver *rx = vs_receiver_create(kind, 256, e.timing);
    if (!rx) return 2;
    unsigned char packet[272];
    uint64_t now = 1;
    size_t n;
    while ((n = fread(packet, 1, sizeof(packet), stdin))) {
#ifdef CHECK_FOUNDATION
        if (kind == VS_FOUNDATION) {
            LI_PYROWAVE_PACKET_HEADER header;
            const uint8_t *payload;
            if (n != sizeof(packet) ||
                LiPyrowaveParsePacket(packet + 32, n - 32, &header, &payload) != LI_PYROWAVE_PACKET_OK ||
                header.frameId != 1 || header.rtpTimestamp != 90000) {
                fputs("Foundation rejected the PYRF packet\n", stderr);
                e.error = 1;
                break;
            }
        }
#endif
        if (n != sizeof(packet) ||
            vs_receiver_push(rx, packet, n, now++, 0, receive, &e) < 0) {
            e.error = 1;
            break;
        }
    }
    vs_receiver_push(rx, NULL, 0, now + 100000, 0, receive, &e);
    vs_receiver_destroy(rx);
    return ferror(stdin) || e.error || e.frames != 1;
}
