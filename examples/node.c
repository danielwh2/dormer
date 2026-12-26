#include <node_api.h>
#include <stdlib.h>
#include "dormer.h"

// Synchronous by design. Worker threads cannot own AppKit views.
static napi_value call(napi_env env, napi_callback_info info) {
    size_t argc = 2, lengths[2];
    napi_value argv[2], result = NULL;
    char *input[2] = {NULL, NULL};
    uint8_t *buffer = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 2) goto done;
    for (int i=0; i<2; i++) {
        if (napi_get_value_string_utf8(env, argv[i], NULL, 0, &lengths[i]) != napi_ok || lengths[i] > 1048576) goto done;
        input[i] = malloc(lengths[i]+1);
        if (!input[i] || napi_get_value_string_utf8(env, argv[i], input[i], lengths[i]+1, NULL) != napi_ok) goto done;
    }
    size_t size = dormer_call((uint8_t *)input[0], lengths[0], (uint8_t *)input[1], lengths[1], NULL, 0);
    if (!size) goto done;
    buffer = malloc(size);
    if (!buffer || dormer_read(buffer,size) != size) goto done;
    if (napi_create_string_utf8(env, (char *)buffer, size, &result) != napi_ok) result = NULL;
done:
    free(input[0]);
    free(input[1]);
    free(buffer);
    if (!result) napi_throw_error(env, NULL, "Expected command and JSON strings, or native call failed");
    return result;
}
NAPI_MODULE_INIT() {
    napi_value fn;
    if (napi_create_function(env,"call",NAPI_AUTO_LENGTH,call,NULL,&fn) != napi_ok) return NULL;
    (void)exports;
    return fn;
}
