/* Exercise the actual Moonlight Common C HDR receive handler on two
 * decrypted ENet control messages. Standard input contains two 27-byte HDR
 * payloads: enabled followed by disabled. Standard output is the client's
 * enabled metadata encoded in the same little-endian layout. The oracle
 * verifies that the disabled message clears the client's HDR state and that
 * a subsequent enabled message restores the same metadata.
 *
 * This deliberately injects at the decrypted control boundary: ENet and
 * authenticated encryption are tested separately by the host transport.
 * Build with the PyroWave-capable Moonlight Common C checkout:
 *
 * cmake -S "$MOONLIGHT_COMMON_C" -B /tmp/vibeshine-moonlight-hdr -DBUILD_SHARED_LIBS=OFF
 * cmake --build /tmp/vibeshine-moonlight-hdr
 * cc -DHAS_SOCKLEN_T -DNDEBUG -I "$MOONLIGHT_COMMON_C/src" \
 *   -I "$MOONLIGHT_COMMON_C/enet/include" -I "$MOONLIGHT_COMMON_C/nanors" \
 *   crates/vibeshine-core/tests/moonlight_hdr_control_oracle.c \
 *   /tmp/vibeshine-moonlight-hdr/libmoonlight-common-c.a \
 *   /tmp/vibeshine-moonlight-hdr/enet/libenet.a \
 *   -lssl -lcrypto -lpthread -lm -o /tmp/vibeshine-moonlight-hdr/verify
 * VIBESHINE_TEST_MOONLIGHT_HDR_ORACLE=/tmp/vibeshine-moonlight-hdr/verify \
 *   cargo test -p vibeshine-core moonlight_hdr_metadata_round_trip -- --ignored
 */
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>

/* The Moonlight control handler is private. Compile its real source into
 * this oracle and substitute only its ENet polling boundary with a fixture. */
#define serviceEnetHost hdr_oracle_service
#include "ControlStream.c"
#undef serviceEnetHost

static uint8_t next_payload[27];

int hdr_oracle_service(ENetHost *host, ENetEvent *event, enet_uint32 timeout) {
    (void)host;
    (void)timeout;
    uint8_t packet[29] = {0x0e, 0x01};
    memcpy(packet + 2, next_payload, sizeof(next_payload));
    event->type = ENET_EVENT_TYPE_RECEIVE;
    event->channelID = 0;
    event->packet = enet_packet_create(packet, sizeof(packet), 0);
    if (!event->packet) return -1;
    /* Finish the real receive loop after it consumes this event. */
    PltInterruptThread(&controlReceiveThread);
    return 1;
}

static int feed(const uint8_t payload[27]) {
    memcpy(next_payload, payload, sizeof(next_payload));
    atomic_store(&controlReceiveThread.cancelled, false);
    controlReceiveThreadFunc(NULL);
    return 0;
}

static void word(uint8_t **output, uint16_t value) {
    *(*output)++ = (uint8_t)value;
    *(*output)++ = (uint8_t)(value >> 8);
}

int main(void) {
    uint8_t enabled[27], disabled[27], output[27] = {1};
    if (fread(enabled, 1, sizeof(enabled), stdin) != sizeof(enabled) ||
        fread(disabled, 1, sizeof(disabled), stdin) != sizeof(disabled) ||
        enabled[0] != 1 || disabled[0] != 0 || getchar() != EOF) return 2;
    AppVersionQuad[0] = 7;
    AppVersionQuad[1] = 1;
    AppVersionQuad[2] = 431;
    AppVersionQuad[3] = -1;
    if (initializePlatform() || initializeControlStream()) return 2;
    /* The fixture injects after decryption, leaving the client's actual
     * HDR control dispatch, metadata parsing, and public getters intact. */
    encryptedControlStream = false;
    feed(enabled);
    SS_HDR_METADATA metadata;
    if (!LiGetCurrentHostDisplayHdrMode() || !LiGetHdrMetadata(&metadata)) return 1;
    SS_HDR_METADATA first_metadata = metadata;
    uint8_t *cursor = output + 1;
    for (int i = 0; i < 3; ++i) {
        word(&cursor, metadata.displayPrimaries[i].x);
        word(&cursor, metadata.displayPrimaries[i].y);
    }
    word(&cursor, metadata.whitePoint.x);
    word(&cursor, metadata.whitePoint.y);
    word(&cursor, metadata.maxDisplayLuminance);
    word(&cursor, metadata.minDisplayLuminance);
    word(&cursor, metadata.maxContentLightLevel);
    word(&cursor, metadata.maxFrameAverageLightLevel);
    word(&cursor, metadata.maxFullFrameLuminance);
    feed(disabled);
    if (LiGetCurrentHostDisplayHdrMode() || LiGetHdrMetadata(&metadata)) return 1;
    feed(enabled);
    if (!LiGetCurrentHostDisplayHdrMode() || !LiGetHdrMetadata(&metadata) ||
        memcmp(&metadata, &first_metadata, sizeof(metadata)) != 0) return 1;
    if (fwrite(output, 1, sizeof(output), stdout) != sizeof(output)) return 1;
    stopping = true;
    destroyControlStream();
    cleanupPlatform();
    return 0;
}
