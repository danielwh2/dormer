#include "dormer.h"
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    if (blood_thread_enter() != 0) return 1;
    if (atexit(blood_thread_leave) != 0) return 1;
    if (dormer_version() != 2) return 1;
    const uint8_t name[] = "list";
    const uint8_t args[] = "{}";
    uint64_t size = dormer_call(name, sizeof name - 1, args, sizeof args - 1, NULL, 0);
    if (!size) {
        const char *message = blood_last_trap_msg();
        fprintf(stderr, "%s\n", message ? message : "Could not read catalog");
        return 1;
    }

    uint8_t *result = malloc(size);
    if (!result) return 1;
    if (dormer_read(result, size) != size) {
        free(result);
        return 1;
    }
    size_t written = fwrite(result, 1, size, stdout);
    free(result);
    return written == size ? 0 : 1;
}
