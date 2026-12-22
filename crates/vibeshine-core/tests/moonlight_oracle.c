/* Exercises Moonlight's actual RTSP and RTP implementations from a separately
 * built moonlight-common-c. See docs/network-lifecycle.md for the test commands.
 */
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <stdint.h>
#include <stdatomic.h>
#include <unistd.h>
#include <time.h>
#ifdef VIBESHINE_ORACLE_OPUS
#include <opus/opus_multistream.h>
#endif
#include "Limelight-internal.h"

static void log_message(const char *format, ...) {
    va_list args;
    va_start(args, format);
    vfprintf(stderr, format, args);
    va_end(args);
}


static int receive_video(int format) {
    enum { packet_size = 256, packet_bytes = packet_size + 16 };
    AppVersionQuad[0] = 7;
    AppVersionQuad[1] = 1;
    AppVersionQuad[2] = 431;
    AppVersionQuad[3] = -1;
    NegotiatedVideoFormat = format;
    StreamConfig.packetSize = packet_size;
    StreamConfig.fps = 60;
    ListenerCallbacks.logMessage = log_message;
    if (initializePlatform()) return 2;

    RTP_VIDEO_QUEUE queue;
    RtpvInitializeQueue(&queue);
    initializeVideoDepacketizer(packet_size);
    for (;;) {
        unsigned char* datagram = malloc(packet_bytes + sizeof(RTPV_QUEUE_ENTRY));
        if (!datagram) return 2;
        size_t length = fread(datagram, 1, packet_bytes, stdin);
        if (!length) {
            free(datagram);
            break;
        }
        if (length != packet_bytes) {
            free(datagram);
            return 2;
        }
        PRTP_PACKET packet = (PRTP_PACKET)datagram;
        // Follow the regular VideoStream receive path after UDP read.
        packet->sequenceNumber = BE16(packet->sequenceNumber);
        packet->timestamp = BE32(packet->timestamp);
        packet->ssrc = BE32(packet->ssrc);
        if (RtpvAddPacket(&queue, packet, (int)length,
                          (PRTPV_QUEUE_ENTRY)(datagram + packet_bytes)) != RTPF_RET_QUEUED) {
            free(datagram);
        }
    }
    VIDEO_FRAME_HANDLE handle;
    PDECODE_UNIT unit;
    bool ok = LiPollNextVideoFrame(&handle, &unit);
    if (ok) {
        ok = unit->frameNumber == 1 && unit->frameType == FRAME_TYPE_IDR;
        for (PLENTRY entry = unit->bufferList; ok && entry; entry = entry->next) {
            ok = fwrite(entry->data, 1, entry->length, stdout) == (size_t)entry->length;
        }
        LiCompleteVideoFrame(handle, DR_OK);
    }
    RtpvCleanupQueue(&queue);
    destroyVideoDepacketizer();
    cleanupPlatform();
    return ok ? 0 : 1;
}

static atomic_uint presented;
static atomic_bool disconnected;
static FILE *timing;

/* Callback arrival times are not presentation times. They let an external
 * checker pair decoded frame/sample indices with a controlled A/V marker. */
static void timestamp(const char *kind, unsigned long long index) {
    if (!timing) return;
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) return;
    flockfile(timing);
    fprintf(timing, "%s,%llu,%lld\n", kind, index,
            (long long)now.tv_sec * 1000000000LL + now.tv_nsec);
    funlockfile(timing);
}

#ifdef VIBESHINE_ORACLE_OPUS
static OpusMSDecoder *audio_decoder;
static FILE *audio_output;
static atomic_ullong audio_frames;
static atomic_bool audio_error;

static int init_audio(int configuration, const POPUS_MULTISTREAM_CONFIGURATION opus,
                      void *context, int flags) {
    (void)configuration; (void)context; (void)flags;
    if (opus->channelCount != 2 || opus->sampleRate != 48000) return -1;
    int error;
    audio_decoder = opus_multistream_decoder_create(opus->sampleRate, opus->channelCount,
        opus->streams, opus->coupledStreams, opus->mapping, &error);
    return audio_decoder && error == OPUS_OK ? 0 : -1;
}

static void decode_audio(char *data, int length) {
    opus_int16 pcm[5760 * 2];
    int frames = opus_multistream_decode(audio_decoder, (unsigned char *)data, length,
                                         pcm, 5760, 0);
    if (frames < 0) { atomic_store(&audio_error, true); return; }
    unsigned long long start = atomic_fetch_add(&audio_frames, (unsigned)frames);
    timestamp("audio", start);
    if (fwrite(pcm, sizeof(*pcm) * 2, (size_t)frames, audio_output) != (size_t)frames)
        atomic_store(&audio_error, true);
}

static void cleanup_audio(void) {
    if (audio_decoder) opus_multistream_decoder_destroy(audio_decoder);
    audio_decoder = NULL;
}
#endif

static int submit_frame(PDECODE_UNIT frame) {
    unsigned number = atomic_fetch_add(&presented, 1);
    timestamp("video", number);
    for (PLENTRY entry = frame->bufferList; entry; entry = entry->next) {
        if (fwrite(entry->data, 1, entry->length, stdout) != (size_t)entry->length)
            return DR_NEED_IDR;
    }
    return DR_OK;
}

static void disconnected_callback(int error) {
    fprintf(stderr, "Moonlight disconnected: %d\n", error);
    atomic_store(&disconnected, true);
}

int main(int argc, char **argv) {
    bool live = argc == 5 && strcmp(argv[1], "--live") == 0;
    if (argc != 2 && !live) return 2;
    if (strcmp(argv[1], "--video") == 0) return receive_video(VIDEO_FORMAT_H264);
    if (strcmp(argv[1], "--video-hevc") == 0) return receive_video(VIDEO_FORMAT_H265);
    if (strcmp(argv[1], "--video-av1") == 0) return receive_video(VIDEO_FORMAT_AV1_MAIN8);
    SERVER_INFORMATION server;
    STREAM_CONFIGURATION config;
    CONNECTION_LISTENER_CALLBACKS callbacks;
    LiInitializeServerInformation(&server);
    LiInitializeStreamConfiguration(&config);
    LiInitializeConnectionCallbacks(&callbacks);
    server.address = getenv("VIBESHINE_TEST_MOONLIGHT_HOST");
    if (!server.address) server.address = "127.0.0.1";
    server.serverInfoAppVersion = "7.1.431.-1";
    server.serverInfoGfeVersion = "3.23.0.74";
    server.rtspSessionUrl = live ? argv[2] : argv[1];
    server.serverCodecModeSupport = SCM_H264;
    config.width = 1280;
    config.height = 720;
    config.fps = 60;
    config.bitrate = 6000;
    config.packetSize = 1024;
    config.streamingRemotely = STREAM_CFG_LOCAL;
    config.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
    if (getenv("VIBESHINE_TEST_MOONLIGHT_ENCRYPT_AUDIO"))
        config.encryptionFlags |= ENCFLG_AUDIO;
    config.supportedVideoFormats = VIDEO_FORMAT_H264;
    if (live && sscanf(argv[3], "%dx%dx%d", &config.width, &config.height, &config.fps) != 3) return 2;
    memset(config.remoteInputAesKey, live ? (int)strtol(argv[4], NULL, 16) : 0x81,
           sizeof(config.remoteInputAesKey));
    if (live) config.remoteInputAesIv[3] = 7; /* launch rikeyid in live test */
    callbacks.logMessage = log_message;
    callbacks.connectionTerminated = disconnected_callback;
    DECODER_RENDERER_CALLBACKS video;
    LiInitializeVideoCallbacks(&video);
    video.submitDecodeUnit = submit_frame;
    const char *timing_path = getenv("VIBESHINE_TEST_MOONLIGHT_TIMING");
    if (live && timing_path && !(timing = fopen(timing_path, "w"))) return 2;
    PAUDIO_RENDERER_CALLBACKS audio_callbacks = NULL;
    const char *audio_path = getenv("VIBESHINE_TEST_MOONLIGHT_PCM");
    if (live && audio_path) {
#ifdef VIBESHINE_ORACLE_OPUS
        static AUDIO_RENDERER_CALLBACKS audio;
        audio_output = fopen(audio_path, "wb");
        if (!audio_output) return 2;
        LiInitializeAudioCallbacks(&audio);
        audio.init = init_audio;
        audio.decodeAndPlaySample = decode_audio;
        audio.cleanup = cleanup_audio;
        audio_callbacks = &audio;
#else
        fprintf(stderr, "PCM capture requires an oracle built with VIBESHINE_ORACLE_OPUS\n");
        return 2;
#endif
    }
    int result = LiStartConnection(&server, &config, &callbacks, live ? &video : NULL,
                                   audio_callbacks, NULL, 0, NULL, 0);
    fprintf(stderr, "Moonlight result: %d\n", result);
    if (live && !result)
        fprintf(stderr, "Moonlight negotiated audio encryption: %s\n",
                (EncryptionFeaturesEnabled & SS_ENC_AUDIO) ? "yes" : "no");
    if (!live) {
        if (!result) LiStopConnection();
        return result == 503 ? 0 : 1;
    }
    if (result) return 1;
    enum { minimum_pictures = 45 };
    const char *duration = getenv("VIBESHINE_TEST_MOONLIGHT_SECONDS");
    unsigned minimum_ticks = duration ? (unsigned)strtoul(duration, NULL, 10) * 50 : 0;
    if (minimum_ticks > 550) minimum_ticks = 550;
    for (unsigned i = 0; i < 600 &&
         (atomic_load(&presented) < minimum_pictures || i < minimum_ticks) &&
         !atomic_load(&disconnected); ++i) {
        usleep(20000);
    }
    unsigned count = atomic_load(&presented);
    if (count >= minimum_pictures && getenv("VIBESHINE_TEST_CONTROLLER_INPUT")) {
        int arrival = LiSendControllerArrivalEvent(0, 1, LI_CTYPE_XBOX, A_FLAG,
                                                   LI_CCAP_ANALOG_TRIGGERS);
        int press = LiSendMultiControllerEvent(0, 1, A_FLAG, 128, 0, 16000, 0, 0, 0);
        usleep(150000);
        int release = LiSendMultiControllerEvent(0, 1, 0, 0, 0, 0, 0, 0, 0);
        int remove = LiSendMultiControllerEvent(0, 0, 0, 0, 0, 0, 0, 0, 0);
        if (arrival || press || release || remove) atomic_store(&disconnected, true);
    }
    if (count >= minimum_pictures && getenv("VIBESHINE_TEST_CONTROL_INPUT")) {
        // The qualification operator must keep the disposable window focused.
        int down = LiSendKeyboardEvent((short)0x8087, 3, 0); // F24
        int up = LiSendKeyboardEvent((short)0x8087, 4, 0);
        int move = LiSendMouseMoveEvent(40, 24);
        usleep(150000);
        int reverse = LiSendMouseMoveEvent(-40, -24);
        int held = LiSendKeyboardEvent((short)0x8086, 3, 0); // F23 releases on host teardown
        usleep(250000);
        if (down || up || move || reverse || held) {
            LiStopConnection();
            return 1;
        }
    }
    LiStopConnection();
    if (timing) fclose(timing);
#ifdef VIBESHINE_ORACLE_OPUS
    if (audio_output) {
        if (fclose(audio_output)) atomic_store(&audio_error, true);
        fprintf(stderr, "Moonlight decoded %llu stereo sample frames\n",
                (unsigned long long)atomic_load(&audio_frames));
        if (!atomic_load(&audio_frames) || atomic_load(&audio_error)) return 1;
    }
#endif
    fprintf(stderr, "Moonlight received %u video pictures\n", count);
    return count >= minimum_pictures && !atomic_load(&disconnected) ? 0 : 1;
}
