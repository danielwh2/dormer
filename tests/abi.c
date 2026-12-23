#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "bnk.h"

static void check(const char *name, const char *args, const char *expect) {
    uint8_t tiny[2] = {13, 42};
    size_t n = bnk_call((const uint8_t *)name, strlen(name), (const uint8_t *)args, strlen(args), tiny, sizeof tiny);
    assert(n > 2 && tiny[0] == 13 && tiny[1] == 42);
    uint8_t *bytes = calloc(n+1,1);
    assert(bytes && bnk_read(bytes,n) == n && bnk_read(bytes,n) == 0);
    if (!strstr((char *)bytes,expect)) fprintf(stderr,"%s: %s\n",name,bytes);
    assert(strstr((char *)bytes,expect));
    free(bytes);
}
int main(int argc, char **argv) {
    assert(argc == 3 && bnk_version() == 2);
    const uint8_t request[] = "{\"v\":2,\"id\":\"test\",\"name\":\"preview_status\"}";
    uint8_t reply[512] = {0};
    size_t size = bnk_request(request, sizeof request - 1, reply, sizeof reply - 1);
    assert(size > 0 && size < sizeof reply);
    assert(strstr((char *)reply, "\"id\":\"test\"") && strstr((char *)reply, "unknown_tab"));
    check("list","{}","film_frames");
    check("media_probe",argv[1],"duration");
    check("preview_open",argv[2],"tabId");
    assert(bnk_view((const uint8_t *)"default",7));
    check("preview_evaluate","{\"expression\":\"6*7\"}","42");
    check("preview_capture","{}","image");
    check("preview_close","{}","closed");
    assert(!bnk_view((const uint8_t *)"default",7));
    uint8_t out[256];
    size_t n = bnk_call((const uint8_t *)"bogus",5,(const uint8_t *)"{}",2,out,sizeof out);
    assert(n && n < sizeof out);
    out[n] = 0;
    assert(strstr((char *)out,"error"));
    puts("C ABI passed");
}
