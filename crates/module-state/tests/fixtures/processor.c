// Standalone qualification helper for VA-API VideoProc on Intel i915.
// CPU mappings are used only by the host's pattern generator and oracle.
#include <drm.h>
#include <drm_fourcc.h>
#include <i915_drm.h>
#include <linux/dma-buf.h>
#include <linux/sync_file.h>
#include <poll.h>
#include <va/va.h>
#include <va/va_drm.h>
#include <va/va_drmcommon.h>
#include <va/va_vpp.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define WIDTH 256
#define HEIGHT 256
#define PITCH (WIDTH * 4)
#define SIZE (PITCH * HEIGHT)

// The fd owns the allocation after closing the GEM handle.
int surface(int node) {
    struct drm_i915_gem_create create = { .size = SIZE };
    if (ioctl(node, DRM_IOCTL_I915_GEM_CREATE, &create)) return -1;
    struct drm_prime_handle prime = { .handle = create.handle, .flags = DRM_CLOEXEC | DRM_RDWR };
    int result = ioctl(node, DRM_IOCTL_PRIME_HANDLE_TO_FD, &prime);
    struct drm_gem_close close_handle = { .handle = create.handle };
    ioctl(node, DRM_IOCTL_GEM_CLOSE, &close_handle);
    return result ? -1 : prime.fd;
}

int fence(int fd) {
    struct dma_buf_export_sync_file export = { .flags = DMA_BUF_SYNC_RW };
    return ioctl(fd, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &export) ? -1 : export.fd;
}

// Check every channel and row, ignoring the unused X byte in XRGB8888.
int pattern(int fd, int sequence, int verify) {
    struct dma_buf_sync sync = { .flags = DMA_BUF_SYNC_START | (verify ? DMA_BUF_SYNC_READ : DMA_BUF_SYNC_WRITE) };
    if (ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync)) return -1;
    uint32_t *image = mmap(NULL, SIZE, verify ? PROT_READ : PROT_WRITE, MAP_SHARED, fd, 0);
    if (image == MAP_FAILED) return -1;
    int mismatches = 0;
    for (int y = 0; y < HEIGHT; ++y)
        for (int x = 0; x < WIDTH; ++x) {
            int src = verify ? WIDTH - 1 - x : x;
            uint32_t rgb = ((sequence * 47 + src) & 255) << 16 | y << 8 | src;
            if (!verify) image[y * WIDTH + x] = rgb | 0xff000000;
            else if ((image[y * WIDTH + x] & 0xffffff) != rgb) ++mismatches;
        }
    munmap(image, SIZE);
    sync.flags |= DMA_BUF_SYNC_END;
    return ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync) ? -1 : mismatches;
}

static VADisplay display;
static VAConfigID config;
static VAContextID context;
static int device;

#define CHECK(expr) do { VAStatus status = (expr); if (status != VA_STATUS_SUCCESS) { \
    fprintf(stderr, "VideoProc line %d failed (%d)\n", __LINE__, status); return -1; } } while (0)

int start_processor(void) {
    const char *node = getenv("VIBESHINE_RENDER_NODE");
    if (!node || (device = open(node, O_RDWR | O_CLOEXEC)) < 0) return -1;
    display = vaGetDisplayDRM(device);
    if (!display) return -1;
    int major, minor;
    CHECK(vaInitialize(display, &major, &minor));
    CHECK(vaCreateConfig(display, VAProfileNone, VAEntrypointVideoProc, NULL, 0, &config));
    CHECK(vaCreateContext(display, config, WIDTH, HEIGHT, VA_PROGRESSIVE, NULL, 0, &context));
    return 0;
}

static int import_surface(int fd, VASurfaceID *id) {
    VADRMPRIMESurfaceDescriptor d = {
        .fourcc = VA_FOURCC_BGRX, .width = WIDTH, .height = HEIGHT, .num_objects = 1,
        .objects = {{ .fd = fd, .size = SIZE, .drm_format_modifier = DRM_FORMAT_MOD_LINEAR }},
        .num_layers = 1, .layers = {{ .drm_format = DRM_FORMAT_XRGB8888, .num_planes = 1, .pitch = {PITCH} }}
    };
    VASurfaceAttrib attrs[] = {
        { VASurfaceAttribMemoryType, VA_SURFACE_ATTRIB_SETTABLE,
            { VAGenericValueTypeInteger, { .i = VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2 } } },
        { VASurfaceAttribExternalBufferDescriptor, VA_SURFACE_ATTRIB_SETTABLE,
            { VAGenericValueTypePointer, { .p = &d } } }
    };
    CHECK(vaCreateSurfaces(display, VA_RT_FORMAT_RGB32, WIDTH, HEIGHT, id, 1, attrs, 2));
    return 0;
}

// A single GPU operation mirrors a fresh source into a fresh destination.
// A setup or submission error ends this test worker and all its imports.
int mirror(int in_fd, int out_fd) {
    VASurfaceID src, dst;
    if (import_surface(in_fd, &src) || import_surface(out_fd, &dst)) return -1;
    VAProcPipelineParameterBuffer params = { .surface = src, .mirror_state = VA_MIRROR_HORIZONTAL };
    VABufferID command;
    CHECK(vaCreateBuffer(display, context, VAProcPipelineParameterBufferType, sizeof(params), 1, &params, &command));
    CHECK(vaBeginPicture(display, context, dst));
    CHECK(vaRenderPicture(display, context, &command, 1));
    CHECK(vaEndPicture(display, context));
    int done = fence(out_fd);
    CHECK(vaDestroyBuffer(display, command));
    CHECK(vaDestroySurfaces(display, &src, 1));
    CHECK(vaDestroySurfaces(display, &dst, 1));
    return done;
}

void stop_processor(void) {
    vaDestroyContext(display, context);
    vaDestroyConfig(display, config);
    vaTerminate(display);
    close(device);
}

// Complete the same native fences on the direct control path.
int wait_native(int fd) {
    struct pollfd p = { .fd = fd, .events = POLLIN };
    struct sync_file_info info = {0};
    if (poll(&p, 1, 1500) != 1 || ioctl(fd, SYNC_IOC_FILE_INFO, &info)) return -1;
    return info.status == 1 ? 0 : -1;
}
