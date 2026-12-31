/* For native code in a Keel application: your own .c files, or a library named by
 * `extern "c:lib"`. Keel calls into C with `extern` declarations (SPEC 13.1); this is the way
 * back, from any thread.
 *
 * Pass `window.poster()?.handle()` from Keel. A post arrives as a `signal` event in the window
 * (`node.on_signal(name, handler)`, then `event.name` and `event.data`).
 */
#ifndef KEEL_UI_H
#define KEEL_UI_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Returns 0, or -1 when the window is gone or an argument is invalid. `name` and `data` are
 * NUL-terminated UTF-8 and are copied before this returns. Send binary data as base64, or keep
 * it on your side and post a token for it. */
int64_t keel_ui_post(int64_t poster, const char *name, const char *data);

/* Why the last call on this thread failed. */
const char *keel_ui_error(void);

#ifdef __cplusplus
}
#endif

#endif
