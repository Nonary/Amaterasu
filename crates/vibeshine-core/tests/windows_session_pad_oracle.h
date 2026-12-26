/* Only enabled in the paired HDR test, with libavcodec and libavutil. */
#include <libavcodec/avcodec.h>
#include <libavutil/pixdesc.h>
static int console;
static atomic_uint own, cross;
static void rumble(unsigned short id, unsigned short low, unsigned short high) {
    if (!low && !high)
        return;
    if (!id && low == (console ? 11111 : 33333) && high == (console ? 22222 : 44444))
        atomic_fetch_add(&own, 1);
    else {
        if (!atomic_fetch_add(&cross, 1))
            fprintf(stderr, "Unexpected rumble %hu %hu %hu\n", id, low, high);
    }
}
static AVCodecContext *ctx;
static atomic_uint motion, matches;
static int last_bar = -1;
static bool scroll;
static atomic_uint changes;
static uint16_t previous[1600];
static bool decode(PDECODE_UNIT du) {
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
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
    if (!atomic_load(&pictures))
        fprintf(stderr, "role=%s decoded=%dx%d %s primaries=%u transfer=%u matrix=%u\n",
                console ? "console" : "seat", frame->width, frame->height,
                av_get_pix_fmt_name(frame->format), frame->color_primaries, frame->color_trc,
                frame->colorspace);
    ok = frame->width == 1280 && frame->height == 720 && frame->format == AV_PIX_FMT_YUV420P10LE &&
         frame->color_primaries == 9 && frame->color_trc == 16 && frame->colorspace == 9;
    // Follow the probe's 46-pixel white bar without saving any desktop pixels.
    if (ok) {
        const uint16_t *line = (const uint16_t *)(frame->data[0] + frame->linesize[0] * 86);
        int bright = 0;
        // Measure changes in the disposable desktop without recording
        // pixels. Ignore small quantization differences.
        unsigned count = 0, index = 0;
        for (int y = 140; y < 540; y += 10) {
            const uint16_t *row = (const uint16_t *)(frame->data[0] + frame->linesize[0] * y);
            for (int x = 680; x < 1080; x += 10) {
                if (abs((int)row[x] - previous[index]) > 60)
                    count++;
                previous[index++] = row[x];
            }
        }
        if (atomic_load(&pictures) && count >= 10)
            atomic_fetch_add(&changes, 1);
        for (int x = 30; x <= 336; x++) {
            if (line[x] > 355) {
                bright++;
            } else {
                if (bright >= 42 && bright <= 50) {
                    atomic_fetch_add(&matches, 1);
                    if (last_bar >= 0 && abs(last_bar - x) >= 2)
                        atomic_fetch_add(&motion, 1);
                    last_bar = x;
                    break;
                }
                bright = 0;
            }
        }
    }
done:
    av_frame_free(&frame);
    av_packet_free(&pkt);

    return ok;
}

static void exercise_pads(const char *key) {
    if (!atomic_load(&failed) && atomic_load(&pictures)) {
        int rc = LiSendControllerArrivalEvent(0, 1, LI_CTYPE_XBOX, 0xf3ff, LI_CCAP_RUMBLE);
        // This option is restricted to the disposable remote fixture.
        // Scroll an already visible page. Never click or accept prompts.
        scroll = !console && getenv("VIBESHINE_TEST_SEAT_SCROLL") != NULL;
        DWORD start = GetTickCount();
        unsigned before = atomic_load(&pictures);
        for (int i = 0; i < (!strcmp(key, "83") ? 200 : console ? 1580 : 490); i++) {
            if (scroll && i % 20 == 0) {
                rc |= LiSendMousePositionEvent(845, 352, 1280, 720);
                rc |= LiSendScrollEvent(i % 120 < 60 ? -2 : 2);
            }
            bool pressed = i % 12 < 8;
            rc |= LiSendMultiControllerEvent(
                0, 1, pressed ? (console ? 0x1000 : 0x2000) : 0, pressed ? (console ? 81 : 19) : 0,
                pressed ? (console ? 17 : 82) : 0, pressed ? (console ? 12345 : -20202) : 0,
                pressed ? (console ? -9876 : 13579) : 0, 0, 0);
            if (i % 100 == 0)
                fprintf(stderr, "tick role=%s at=%lu frames=%u feedback=%u\n",
                        console ? "console" : (!strcmp(key, "83") ? "resume" : "seat"), GetTickCount(),
                        atomic_load(&pictures), atomic_load(&own));
            PltSleepMs(20);
        }
        LiSendMultiControllerEvent(0, 1, 0, 0, 0, 0, 0, 0, 0);
        fprintf(stderr, "role=%s sent=%d feedback=%u wrong=%u start=%lu end=%lu pictures=%u..%u\n",
                console ? "console" : (!strcmp(key, "83") ? "resume" : "seat"), rc, atomic_load(&own),
                atomic_load(&cross), start, GetTickCount(), before, atomic_load(&pictures));
        fprintf(stderr, "role=%s marker=%u motion=%u changed=%u\n",
                console ? "console" : (!strcmp(key, "83") ? "resume" : "seat"), atomic_load(&matches),
                atomic_load(&motion), atomic_load(&changes));
        if (scroll && atomic_load(&changes) < 2)
            atomic_store(&failed, true);
        if (rc || atomic_load(&own) < 2 || atomic_load(&cross) || atomic_load(&pictures) <= before)
            atomic_store(&failed, true);
    }
}
