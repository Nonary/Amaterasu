#include <stddef.h>
#include <stdint.h>
#include <string.h>
#ifdef _WIN32
#define EXPORT __declspec(dllexport)
#else
#define EXPORT __attribute__((visibility("default")))
#endif
static size_t directory(const char *name, unsigned char *out, size_t capacity) {
    size_t length = strlen(name);
    if (capacity < length) return 0;
    memcpy(out,name,length);
    return length;
}
EXPORT size_t amaterasu_release_source_v1(unsigned char *out, size_t capacity) {
    return directory("stable",out,capacity);
}
#ifdef DUAL
EXPORT size_t amaterasu_release_source_v2(uint32_t platform, unsigned char *out, size_t capacity) {
    return directory(platform == 1 ? "stable-linux" : platform == 2 ? "stable-windows" : "stable",out,capacity);
}
#endif
