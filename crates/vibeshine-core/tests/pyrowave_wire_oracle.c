/* Feed 256-byte negotiated GameStream video packets to Moonlight's actual
 * RTP/FEC queue and depacketizer. stdin contains full 272-byte datagrams;
 * stdout is the reconstructed PyroWave frame. The optional argument is the
 * expected critical-packet count in the delivered decode unit. A second
 * argument enables capture timing and checks the host timestamp in microseconds.
 *
 * Build against the PyroWave-capable moonlight-common-c fork, not stock
 * Moonlight. This verifies the wire receiver, not the codec's decoded pixels.
 */
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <errno.h>
#include "Limelight-internal.h"

static void log_message(const char *format, ...) {
    va_list args;
    va_start(args, format);
    vfprintf(stderr, format, args);
    va_end(args);
}

int main(int argc, char **argv) {
    enum { packet_size = 256, packet_bytes = packet_size + 16 };
    if (argc > 3) return 2;
    char *end = NULL;
    long expected = argc >= 2 ? strtol(argv[1], &end, 10) : -1;
    if (argc >= 2 && (!*argv[1] || *end || expected < 0 || expected > UINT16_MAX)) return 2;
    uint64_t expected_capture = 0;
    if (argc == 3) {
        errno = 0;
        if (!*argv[2] || *argv[2] == '-') return 2;
        expected_capture = strtoull(argv[2], &end, 10);
        if (*end || errno == ERANGE) return 2;
    }

    AppVersionQuad[0] = 7;
    AppVersionQuad[1] = 1;
    AppVersionQuad[2] = 431;
    AppVersionQuad[3] = -1;
    NegotiatedVideoFormat = VIDEO_FORMAT_PYROWAVE;
    CaptureTimingEnabled = argc == 3;
    StreamConfig.packetSize = packet_size;
    StreamConfig.fps = 60;
    ListenerCallbacks.logMessage = log_message;
    if (initializePlatform()) return 2;

    RTP_VIDEO_QUEUE queue;
    RtpvInitializeQueue(&queue);
    initializeVideoDepacketizer(packet_size);
    int input_ok = 1;
    for (;;) {
        unsigned char *datagram = malloc(packet_bytes + sizeof(RTPV_QUEUE_ENTRY));
        if (!datagram) { input_ok = 0; break; }
        size_t length = fread(datagram, 1, packet_bytes, stdin);
        if (!length) { free(datagram); if (ferror(stdin)) input_ok = 0; break; }
        if (length != packet_bytes) { free(datagram); input_ok = 0; break; }
        PRTP_PACKET packet = (PRTP_PACKET)datagram;
        packet->sequenceNumber = BE16(packet->sequenceNumber);
        packet->timestamp = BE32(packet->timestamp);
        packet->ssrc = BE32(packet->ssrc);
        if (RtpvAddPacket(&queue, packet, (int)length,
                          (PRTPV_QUEUE_ENTRY)(datagram + packet_bytes)) != RTPF_RET_QUEUED)
            free(datagram);
    }
    VIDEO_FRAME_HANDLE handle;
    PDECODE_UNIT unit;
    bool ok = input_ok && LiPollNextVideoFrame(&handle, &unit);
    if (ok) {
        bool matches = unit->frameNumber == 1 && unit->frameType == FRAME_TYPE_IDR &&
            (expected < 0 || unit->pyrowaveCriticalPackets == (uint16_t)expected) &&
            (argc != 3 || unit->captureStartHostUs == expected_capture);
        for (PLENTRY entry = unit->bufferList; matches && entry; entry = entry->next)
            matches = fwrite(entry->data, 1, entry->length, stdout) == (size_t)entry->length;
        LiCompleteVideoFrame(handle, DR_OK);
        ok = matches;
    }
    RtpvCleanupQueue(&queue);
    destroyVideoDepacketizer();
    cleanupPlatform();
    return ok ? 0 : 1;
}
