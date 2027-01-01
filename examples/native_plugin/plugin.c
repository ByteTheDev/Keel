// A native "plugin": it counts words on a thread of its own and posts the answer to the window.
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// From keel_ui.h.
int64_t keel_ui_post(int64_t poster, const char *name, const char *data);

typedef struct {
    int64_t poster;
    char *text;
} Job;

static void *count(void *arg) {
    Job *job = arg;
    int words = 0, inside = 0;
    for (const char *p = job->text; *p; p++) {
        int space = *p == ' ';
        words += !space && !inside;
        inside = !space;
    }
    char answer[32];
    snprintf(answer, sizeof answer, "%d", words);
    keel_ui_post(job->poster, "counted", answer);
    free(job->text);
    free(job);
    return NULL;
}

int64_t plugin_count_words(int64_t poster, const char *text) {
    Job *job = malloc(sizeof *job);
    if (!job) return -1;
    // `text` is only ours until we return.
    job->text = strdup(text);
    job->poster = poster;
    pthread_t thread;
    if (!job->text || pthread_create(&thread, NULL, count, job)) {
        free(job->text);
        free(job);
        return -1;
    }
    pthread_detach(thread);
    return 0;
}
