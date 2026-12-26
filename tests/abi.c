#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "dormer.h"

static void check(const char *name, const char *args, const char *expect) {
    uint8_t tiny[2] = {13, 42};
    size_t n = dormer_call((const uint8_t *)name, strlen(name), (const uint8_t *)args, strlen(args), tiny, sizeof tiny);
    assert(n > 2 && tiny[0] == 13 && tiny[1] == 42);
    uint8_t *bytes = calloc(n+1,1);
    assert(bytes && dormer_read(NULL,0) == n);
    assert(dormer_read(bytes,n-1) == n);
    for (size_t i=0; i<=n; ++i) assert(bytes[i] == 0);
    assert(dormer_read(bytes,n) == n && dormer_read(bytes,n) == 0);
    if (!strstr((char *)bytes,expect)) fprintf(stderr,"%s: %s\n",name,bytes);
    assert(strstr((char *)bytes,expect));
    free(bytes);
}
int main(int argc, char **argv) {
    assert(blood_thread_enter() == 0);
    assert(dormer_version() == 2);
    if (argc == 1) {
        for (int i = 0; i < 64; i++) {
            check("preview_open", "{\"url\":\"about:blank\",\"backend\":\"scene\",\"clock\":\"manual\"}", "\"backend\":\"scene\"");
            assert(!dormer_view((const uint8_t *)"default",7));
            check("preview_evaluate", "{\"expression\":\"setTimeout(() => globalThis.fired = 1, 50)\"}", "\"value\":");
            check("scene_query", "{}", "\"rasterized\":false");
            check("tab_fork", "{\"newTabId\":\"branch\"}", "\"forkedFrom\":\"default\"");
            check("clock_step", "{\"tabId\":\"branch\",\"mode\":\"manual\",\"deltaMs\":50}", "\"clockMs\":50");
            check("preview_evaluate", "{\"tabId\":\"branch\",\"expression\":\"globalThis.fired\"}", "\"value\":1");
            check("preview_evaluate", "{\"expression\":\"globalThis.fired\"}", "\"value\":null");
            check("preview_status", "{}", "\"clockMs\":0");
            check("preview_close", "{\"tabId\":\"branch\"}", "closed");
            check("preview_close", "{}", "closed");
        }
        blood_thread_leave();
        puts("Scene C ABI passed");
        return 0;
    }
    assert(argc == 3);
    const uint8_t request[] = "{\"v\":2,\"id\":\"test\",\"name\":\"preview_status\"}";
    uint8_t reply[512] = {0};
    size_t size = dormer_request(request, sizeof request - 1, reply, sizeof reply - 1);
    assert(size > 0 && size < sizeof reply);
    assert(strstr((char *)reply, "\"id\":\"test\"") && strstr((char *)reply, "unknown_tab"));
    check("list","{}","film_frames");
    check("media_probe",argv[1],"duration");
    check("preview_open",argv[2],"tabId");
    assert(dormer_view((const uint8_t *)"default",7));
    check("preview_evaluate","{\"expression\":\"6*7\"}","42");
    check("preview_capture","{}","image");
    check("preview_close","{}","closed");
    assert(!dormer_view((const uint8_t *)"default",7));
    uint8_t out[256];
    size_t n = dormer_call((const uint8_t *)"bogus",5,(const uint8_t *)"{}",2,out,sizeof out);
    assert(n && n < sizeof out);
    out[n] = 0;
    assert(strstr((char *)out,"error"));
    blood_thread_leave();
    puts("C ABI passed");
}
