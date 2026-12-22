// Signed integration-test worker. Encode one NV12 frame on the selected GPU and
// decode the resulting H.264 packet to verify that the output is usable video.
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <stdbool.h>
#include <stdlib.h>
#include <linux/capability.h>
#include <sys/syscall.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static const char fallback_warning[] =
    "{\"operation\":\"encoder.test.fallback\",\"action\":\"UseFallback\","
    "\"warning\":\"Hardware encoding is unavailable\",\"reason\":\"The worker has no selected GPU\","
    "\"outcome\":\"This test frame will be encoded in software.\",\"audit_id\":null}";

static int encode(const char *node) {
    struct __user_cap_header_struct header = { .version = _LINUX_CAPABILITY_VERSION_3 };
    struct __user_cap_data_struct caps[2] = {0};
    if (getuid() == 0 || geteuid() == 0 || syscall(SYS_capget, &header, caps) != 0)
        return __LINE__;
    for (size_t i = 0; i < 2; i++)
        if (caps[i].effective || caps[i].permitted || caps[i].inheritable) return __LINE__;
    if (!node) {
        // The harness checks this diagnostic separately. Hardware tests must
        // never satisfy their assertion by silently encoding in software.
        fprintf(stderr, "%s\n", fallback_warning);
    }
    int nvenc = getenv("CUDA_VISIBLE_DEVICES") != NULL;
    const char *name = node ? (nvenc ? "h264_nvenc" : "h264_vaapi") : "libx264";
    const AVCodec *encoder = avcodec_find_encoder_by_name(name);
    if (!encoder) return __LINE__;
    AVCodecContext *ctx = avcodec_alloc_context3(encoder);
    ctx->width = 256;
    ctx->height = 256;
    ctx->time_base = (AVRational){1, 30};
    ctx->bit_rate = 500000;
    ctx->pix_fmt = node && !nvenc ? AV_PIX_FMT_VAAPI : AV_PIX_FMT_NV12;
    AVFrame *frame = av_frame_alloc();
    frame->width = ctx->width;
    frame->height = ctx->height;
    frame->format = AV_PIX_FMT_NV12;
    if (av_frame_get_buffer(frame, 32) < 0) return __LINE__;
    for (int y = 0; y < ctx->height; y++)
        memset(frame->data[0] + y * frame->linesize[0], 64, ctx->width);
    for (int y = 0; y < ctx->height / 2; y++)
        memset(frame->data[1] + y * frame->linesize[1], 128, ctx->width);

    if (node && !nvenc) {
        AVBufferRef *device = NULL;
        if (av_hwdevice_ctx_create(&device, AV_HWDEVICE_TYPE_VAAPI, node, NULL, 0) < 0)
            return __LINE__;
        ctx->hw_frames_ctx = av_hwframe_ctx_alloc(device);
        av_buffer_unref(&device);
        if (!ctx->hw_frames_ctx) return __LINE__;
        AVHWFramesContext *frames = (AVHWFramesContext *)ctx->hw_frames_ctx->data;
        frames->format = AV_PIX_FMT_VAAPI;
        frames->sw_format = AV_PIX_FMT_NV12;
        frames->width = ctx->width;
        frames->height = ctx->height;
        AVFrame *hardware = av_frame_alloc();
        if (av_hwframe_ctx_init(ctx->hw_frames_ctx) < 0 ||
            av_hwframe_get_buffer(ctx->hw_frames_ctx, hardware, 0) < 0 ||
            av_hwframe_transfer_data(hardware, frame, 0) < 0) return __LINE__;
        av_frame_free(&frame);
        frame = hardware;
    }
    frame->pts = 0;
    if (avcodec_open2(ctx, encoder, NULL) < 0) return __LINE__;
    if (avcodec_send_frame(ctx, frame) < 0 || avcodec_send_frame(ctx, NULL) < 0) return __LINE__;
    AVPacket *packet = av_packet_alloc();
    if (avcodec_receive_packet(ctx, packet) < 0 || packet->size < 1) return __LINE__;
    const AVCodec *decoder = avcodec_find_decoder(AV_CODEC_ID_H264);
    AVCodecContext *decode = avcodec_alloc_context3(decoder);
    AVFrame *output = av_frame_alloc();
    if (avcodec_open2(decode, decoder, NULL) < 0 || avcodec_send_packet(decode, packet) < 0 ||
        avcodec_send_packet(decode, NULL) < 0 || avcodec_receive_frame(decode, output) < 0)
        return __LINE__;
    if (output->width != 256 || output->height != 256 ||
        abs((int)output->data[0][0] - 64) > 5) return __LINE__;
    av_frame_free(&output);
    av_packet_free(&packet);
    av_frame_free(&frame);
    avcodec_free_context(&decode);
    avcodec_free_context(&ctx);
    return 0;
}

// Exercise the current worker protocol independently of the Rust SDK client.
// A process exit status alone cannot confirm a one-shot operation.
static bool complete(bool success, const char *action, const char *warning) {
    const char *version = getenv("VIBESHINE_WORKER_COMPLETION");
    if (!version || strcmp(version, "2") != 0) return false;

    char decision[512];
    int length = action
        ? snprintf(decision, sizeof decision,
                   "{\"disposition\":{\"Changed\":\"%s\"},\"explanation\":%s}", action, warning)
        : snprintf(decision, sizeof decision, "{\"disposition\":\"Fulfilled\"}");
    if (length < 0 || (size_t)length >= sizeof decision) return false;

    char request[1024];
    length = snprintf(request, sizeof request, "{\"V2\":{\"Completed\":{\"result\":%s,\"decision\":%s}}}",
                      success ? "true" : "false", decision);
    if (length < 0 || (size_t)length >= sizeof request) return false;

    unsigned char header[4] = {0, 0, (unsigned char)(length >> 8), (unsigned char)length};
    static const char ack[] = "{\"Ok\":\"Done\"}";
    char reply[sizeof ack - 1];
    const unsigned char ack_length[4] = {0, 0, 0, sizeof reply};
    return fwrite(header, 1, sizeof header, stdout) == sizeof header &&
           fwrite(request, 1, (size_t)length, stdout) == (size_t)length &&
           fflush(stdout) == 0 &&
           fread(header, 1, sizeof header, stdin) == sizeof header &&
           memcmp(header, ack_length, sizeof header) == 0 &&
           fread(reply, 1, sizeof reply, stdin) == sizeof reply &&
           memcmp(reply, ack, sizeof reply) == 0;
}

int main(void) {
    const char *node = getenv("VIBESHINE_RENDER_NODE");
    int line = encode(node);
    bool acknowledged;
    if (line) {
        char warning[256];
        snprintf(warning, sizeof warning, "{\"operation\":\"encoder.test\",\"action\":\"FailOperation\","
                 "\"warning\":\"Video qualification failed\",\"reason\":\"Fixture check failed at line %d\","
                 "\"outcome\":\"The test cannot confirm a decoded frame.\",\"audit_id\":null}", line);
        fprintf(stderr, "%s\n", warning);
        acknowledged = complete(false, "FailOperation", warning);
    } else {
        acknowledged = complete(true, node ? NULL : "UseFallback", fallback_warning);
    }
    if (!acknowledged) {
        fprintf(stderr, "{\"operation\":\"encoder.test.complete\",\"action\":\"FailOperation\","
                "\"warning\":\"Could not confirm encoder qualification\","
                "\"reason\":\"The host did not acknowledge the version 2 completion\","
                "\"outcome\":\"This worker exits with an error.\",\"audit_id\":null}\n");
    } else {
        fprintf(stderr, "{\"level\":\"Info\",\"message\":\"The host acknowledged the encoder test completion\"}\n");
    }
    return line != 0 || !acknowledged;
}
