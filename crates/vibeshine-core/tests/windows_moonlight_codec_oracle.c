/*
 * Live Moonlight receiver for the opt-in desktop and Remote Input transport tests.
 * Link with the local Moonlight Common C and ENet libraries. The first IDR
 * is written in its codec's elementary format for an independent decoder.
 */
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "Limelight-internal.h"

static FILE *picture;
static int expected_format;
static STREAM_CONFIGURATION config;
static bool expected_hdr;
static atomic_uint pictures;
static atomic_bool failed;
static bool expect_stop;
static bool remote_input;
static bool vibeshine_input;
static atomic_bool graceful_stop;
#ifdef VIBESHINE_TEST_SESSION_PADS
#include "windows_session_pad_oracle.h"
#endif

static void log_message(const char *format, ...) {
    va_list args;
    va_start(args, format);
    vfprintf(stderr, format, args);
    va_end(args);
}

static int setup(int format, int width, int height, int fps, void *context, int flags) {
    (void)context;
    (void)flags;
    fprintf(stderr, "Moonlight negotiated format=0x%x dimensions=%dx%d fps=%d\n",
            format, width, height, fps);
    return (format == expected_format && width == config.width &&
            height == config.height && fps == config.fps) ? 0 : -1;
}

#ifdef VIBESHINE_TEST_RECOVERY
/* Build the opt-in H.264 recovery receiver with libavcodec and libavutil.
 * Only counts leave the decoder. The output file is the Windows NUL device. */
#include <libavcodec/avcodec.h>
static AVCodecContext *ctx;
static bool decode_recovery(PDECODE_UNIT du) {
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
    if (!ctx) {
        ctx = avcodec_alloc_context3(codec);
        if (!ctx || avcodec_open2(ctx, codec, NULL) < 0)
            return false;
    }
    AVPacket *pkt = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    bool ok = false;
    if (!pkt || !frame || av_new_packet(pkt, du->fullLength) < 0)
        goto done;
    int offset = 0;
    for (PLENTRY item = du->bufferList; item; item = item->next) {
        if (item->length > pkt->size - offset)
            goto done;
        memcpy(pkt->data + offset, item->data, item->length);
        offset += item->length;
    }
    if (avcodec_send_packet(ctx, pkt) < 0)
        goto done;

    if (avcodec_receive_frame(ctx, frame) < 0)
        goto done;
    ok = frame->width == config.width && frame->height == config.height;
done:
    av_frame_free(&frame);
    av_packet_free(&pkt);
    return ok;
}
#endif

static int submit_frame(PDECODE_UNIT frame) {
#ifdef VIBESHINE_TEST_RECOVERY
    if (!decode_recovery(frame)) {
        atomic_store(&failed, true);
        return DR_NEED_IDR;
    }
    if (!atomic_load(&pictures) && (putchar('R') == EOF || fflush(stdout)))
        atomic_store(&failed, true);
#endif
#ifdef VIBESHINE_TEST_SESSION_PADS
    if (!decode(frame)) atomic_store(&failed, true);
#endif
    if (atomic_load(&pictures) == 0) {
        fprintf(stderr, "Moonlight first picture number=%d type=%d bytes=%d hdr=%d colorspace=%u\n",
                frame->frameNumber, frame->frameType, frame->fullLength,
                frame->hdrActive, frame->colorspace);
        if (frame->frameNumber != 1 || frame->frameType != FRAME_TYPE_IDR ||
            frame->fullLength <= 0 || frame->hdrActive != expected_hdr) {
            atomic_store(&failed, true);
            return DR_NEED_IDR;
        }
        if (expected_hdr) {
            SS_HDR_METADATA metadata;
            if (!LiGetHdrMetadata(&metadata)) {
                fprintf(stderr, "Moonlight has no HDR control metadata for the first picture\n");
                atomic_store(&failed, true);
                return DR_NEED_IDR;
            }
            fprintf(stderr, "Moonlight HDR mastering peak=%u nits MaxCLL=%u MaxFALL=%u\n",
                    metadata.maxDisplayLuminance, metadata.maxContentLightLevel,
                    metadata.maxFrameAverageLightLevel);
        }
        for (PLENTRY entry = frame->bufferList; entry; entry = entry->next) {
            if (fwrite(entry->data, 1, entry->length, picture) != (size_t)entry->length) {
                atomic_store(&failed, true);
                return DR_NEED_IDR;
            }
        }
    } else if (vibeshine_input) {
        for (PLENTRY entry = frame->bufferList; entry; entry = entry->next) {
            if (fwrite(entry->data, 1, entry->length, picture) != (size_t)entry->length)
                atomic_store(&failed, true);
        }
    }
    if (fflush(picture)) atomic_store(&failed, true);
    unsigned delivered = atomic_fetch_add(&pictures, 1) + 1;
    if (expect_stop && vibeshine_input && delivered == 12) {
        /* Confirm steady-state video before the host requests disconnect. */
        if (putchar('R') == EOF || fflush(stdout)) atomic_store(&failed, true);
    }
    return DR_OK;
}

static void disconnected(int error) {
    fprintf(stderr, "Moonlight disconnected: %d\n", error);
    if (expect_stop && error == ML_ERROR_GRACEFUL_TERMINATION) {
        atomic_store(&graceful_stop, true);
    } else {
        atomic_store(&failed, true);
    }
}

#ifdef _WIN32
/* Opt in only on a disposable Windows desktop shared with the host. Observe
 * the OS state independently of both the host and the protocol callbacks. */
static bool await_key(bool held) {
    for (unsigned i = 0; i < 120; ++i) {
        if (((GetAsyncKeyState(VK_F13) & 0x8000) != 0) == held) return true;
        PltSleepMs(10);
    }
    return false;
}

static bool desktop_input(void) {
    POINT initial, current;
    if (!await_key(false) || !GetCursorPos(&initial)) return false;
    if (LiSendKeyboardEvent((short)0x807c, KEY_ACTION_DOWN, 0) != 0) return false;
    bool pressed = await_key(true);
    if (LiSendKeyboardEvent((short)0x807c, KEY_ACTION_UP, 0) != 0) return false;
    bool released = await_key(false);
    if (LiSendMouseMoveEvent(initial.x > 25 ? -20 : 20, 0) != 0) return false;
    for (unsigned i = 0; i < 120; ++i) {
        if (GetCursorPos(&current) && initial.x != current.x) {
            fprintf(stderr, "Moonlight desktop F13 down=%d up=%d pointer moved\n", pressed, released);
            return pressed && released;
        }
        PltSleepMs(10);
    }
    return false;
}
#endif

int main(int argc, char **argv) {
    if (argc != 9 || (strcmp(argv[5], "sdr") && strcmp(argv[5], "hdr"))) {
        fprintf(stderr, "usage: oracle RTSP_URL WIDTHxHEIGHTxFPS HEX_KEY_BYTE hevc|av1|remote-input|remote-stop|desktop-stop|vibeshine-input|vibeshine-input-stop|vibeshine-input-keys|vibeshine-monitor sdr|hdr CODEC_MASK MIN_PICTURES OUT\n");
        return 2;
    }
    SERVER_INFORMATION server;
    LiInitializeServerInformation(&server);
    LiInitializeStreamConfiguration(&config);
    expected_hdr = strcmp(argv[5], "hdr") == 0;
    const bool desktop_stop = strcmp(argv[4], "desktop-stop") == 0;
    const bool monitor = strcmp(argv[4], "vibeshine-monitor") == 0;
    remote_input = strcmp(argv[4], "remote-stop") == 0 || strcmp(argv[4], "remote-input") == 0;
    const bool input_stop = strcmp(argv[4], "vibeshine-input-stop") == 0;
    vibeshine_input = input_stop || strcmp(argv[4], "vibeshine-input") == 0;
#ifdef _WIN32
    const bool check_input = strcmp(argv[4], "vibeshine-input-keys") == 0;
    if (check_input) {
        const char *private_desktop = getenv("VIBESHINE_TEST_PRIVATE_DESKTOP");
        if (!private_desktop || strcmp(private_desktop, "1")) return 2;
        vibeshine_input = true;
    }
#endif
    expect_stop = input_stop || desktop_stop || strcmp(argv[4], "remote-stop") == 0;
#ifdef VIBESHINE_TEST_ARTEMIS
    const bool send_command = strcmp(argv[4], "artemis-command") == 0;
    if (send_command) remote_input = expect_stop = true;
#endif
    if ((remote_input || desktop_stop || vibeshine_input || monitor) && !expected_hdr) {
        expected_format = VIDEO_FORMAT_H264;
    } else if (strcmp(argv[4], "hevc") == 0) {
        expected_format = expected_hdr ? VIDEO_FORMAT_H265_MAIN10 : VIDEO_FORMAT_H265;
    } else if (strcmp(argv[4], "av1") == 0) {
        expected_format = expected_hdr ? VIDEO_FORMAT_AV1_MAIN10 : VIDEO_FORMAT_AV1_MAIN8;
    } else {
        return 2;
    }
    if (sscanf(argv[2], "%dx%dx%d", &config.width, &config.height, &config.fps) != 3)
        return 2;
    server.address = "127.0.0.1";
    server.serverInfoAppVersion = "7.1.431.-1";
    server.serverInfoGfeVersion = "3.23.0.74";
    server.rtspSessionUrl = argv[1];
    server.serverCodecModeSupport = (int)strtol(argv[6], NULL, 10);
    config.supportedVideoFormats = VIDEO_FORMAT_H264 | expected_format;
    config.bitrate = 6000;
    config.packetSize = 1024;
    config.streamingRemotely = STREAM_CFG_LOCAL;
    config.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
    memset(config.remoteInputAesKey, (int)strtol(argv[3], NULL, 16), sizeof(config.remoteInputAesKey));
    config.remoteInputAesIv[3] = 7;
    CONNECTION_LISTENER_CALLBACKS listener;
    LiInitializeConnectionCallbacks(&listener);
#ifdef VIBESHINE_TEST_SESSION_PADS
    console = !strcmp(argv[3], "82");
    listener.rumble = rumble;
#endif
    listener.logMessage = log_message;
    listener.connectionTerminated = disconnected;
    DECODER_RENDERER_CALLBACKS video;
    LiInitializeVideoCallbacks(&video);
    video.setup = setup;
    video.submitDecodeUnit = submit_frame;
    unsigned minimum_pictures = (unsigned)strtoul(argv[7], NULL, 10);
    if (minimum_pictures == 0 || minimum_pictures > 2) return 2;
    picture = monitor && strcmp(argv[8], "-") == 0 ? stdout : fopen(argv[8], "wb");
    if (!picture) { perror(argv[8]); return 2; }
    int result = LiStartConnection(&server, &config, &listener, &video, NULL, NULL, 0, NULL, 0);
    fprintf(stderr, "Moonlight connection result=%d\n", result);
    if (result == 0) {
        /* The physical display fixture also requires live delivery past the first picture. */
        for (unsigned tick = 0; tick < 400 && atomic_load(&pictures) < minimum_pictures &&
             !atomic_load(&failed); ++tick) {
            PltSleepMs(20);
        }
#ifdef VIBESHINE_TEST_ARTEMIS
        // Exercise the Android client's own framing, padding and ENet channel.
        if (send_command && !LiSendExecServerCmd(1)) {
            fprintf(stderr, "Artemis could not send server command 1\n");
            atomic_store(&failed, true);
        }
#endif
#ifdef _WIN32
        if (check_input && !desktop_input()) atomic_store(&failed, true);
#ifdef VIBESHINE_TEST_SESSION_PADS
        exercise_pads(argv[3]);
#endif
#endif
        if (expect_stop) {
            for (unsigned tick = 0; tick < 600 && !atomic_load(&graceful_stop) &&
                 !atomic_load(&failed); ++tick) {
                PltSleepMs(20);
            }
            if (!atomic_load(&graceful_stop)) atomic_store(&failed, true);
        } else if (remote_input || vibeshine_input || monitor) {
#ifdef VIBESHINE_TEST_RECOVERY
            /* The host starves its first worker after the IDR. Check fresh
             * decode progress during fallback and again after restoration. */
            unsigned previous = atomic_load(&pictures);
            for (unsigned second = 1; second <= 11; ++second) {
                PltSleepMs(1000);
                unsigned total = atomic_load(&pictures);
                fprintf(stderr, "decoded after %us: %u\n", second, total);
                if (second == 5 || second == 8 || second == 11) {
                    if (total <= previous)
                        atomic_store(&failed, true);
                    previous = total;
                }
            }
#else
            PltSleepMs(1000);
#endif
        }
        LiStopConnection();
#ifdef VIBESHINE_TEST_RECOVERY
        avcodec_free_context(&ctx);
#endif
    }
#ifdef VIBESHINE_TEST_SESSION_PADS
    avcodec_free_context(&ctx);
#endif
    unsigned count = atomic_load(&pictures);
    fprintf(stderr, "Moonlight received %u video pictures\n", count);
    /* Legacy Apollo only sends the handshake. Vibeshine v2 keeps sending video. */
    if (vibeshine_input && count < 10) atomic_store(&failed, true);
    if (remote_input && count != 1) atomic_store(&failed, true);
    return fclose(picture) || result || count < minimum_pictures || atomic_load(&failed) ? 1 : 0;
}
