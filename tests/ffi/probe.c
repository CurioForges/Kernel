/* Fixed-vector consumer, not a JSON parser. The fixture supplies a handler
 * with an empty payload and no other numeric id field. */
#include "atelier.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static uint64_t number(char *json, const char *field) {
    char *p = json ? strstr(json, field) : NULL;
    if (!p) exit(2);
    uint64_t n = strtoull(p + strlen(field), NULL, 10);
    atelier_free(json);
    if (!n) exit(3);
    return n;
}

static void expect(char *json, const char *field) {
    if (!json || !strstr(json, field)) exit(7);
    atelier_free(json);
}

static char *session(uint64_t client, char *command) {
    expect(atelier_call(client, "{\"op\":\"subscribe_domain_events\"}"), "\"subscription_id\":");
    char *opened = atelier_call(client, command);
    const char *prefix = "\"session_id\":\"";
    char *sid = opened ? strstr(opened, prefix) : NULL;
    if (!sid) exit(8);
    sid += strlen(prefix);
    size_t length = strcspn(sid, "\"");
    if (!length || length > 128) exit(9);
    char cmd[512];
    snprintf(cmd, sizeof cmd, "{\"op\":\"request\",\"target\":\"peer.values\",\"message_type\":\"Values\","
             "\"session_id\":\"%.*s\",\"stream\":true,\"async\":true}", (int)length, sid);
    uint64_t job = number(atelier_call(client, cmd), "\"ok\":");
    for (int n = 7; n <= 9; n += 2) {
        char *event = atelier_next(client);
        snprintf(cmd, sizeof cmd, "\"data\":%d,", n);
        if (!event || !strstr(event, "\"event\":\"chunk\"") || !strstr(event, cmd)) exit(10);
        uint64_t id = number(event, "\"id\":");
        snprintf(cmd, sizeof cmd, "{\"op\":\"reply\",\"id\":%" PRIu64 "}", id);
        expect(atelier_call(client, cmd), "\"ok\":null");
    }
    char *result = atelier_next(client);
    if (!result || !strstr(result, "\"status\":\"completed\"") || number(result, "\"id\":") != job) exit(11);
    snprintf(cmd, sizeof cmd, "{\"op\":\"close_session\",\"target\":\"peer.values\",\"session_id\":\"%.*s\"}", (int)length, sid);
    atelier_free(opened);
    return atelier_call(client, cmd);
}

/* In vector mode only the test driver understands the JSON. One thread waits
 * for events while the main thread can submit calls and reentrant replies. */
#ifdef _WIN32
#include <windows.h>
#else
#include <pthread.h>
#endif

static int output(char kind, char *value) {
    if (!value) exit(12);
    int ok = strncmp(value, "{\"ok\":", 6) == 0;
    printf("%c%s\n", kind, value);
    fflush(stdout);
    atelier_free(value);
    return ok;
}

#ifdef _WIN32
static DWORD WINAPI events(void *arg) {
#else
static void *events(void *arg) {
#endif
    while (output('E', atelier_next(*(uint64_t *)arg))) {}
    return 0;
}

static char *read_line(void) {
    size_t used = 0, capacity = 65536;
    char *s = malloc(capacity);
    for (;;) {
        if (!s) exit(13);
        if (!fgets(s + used, 65536, stdin)) {
            free(s);
            return NULL;
        }
        used += strlen(s + used);
        if (used && s[used - 1] == '\n') return s;
        if (capacity - used < 65536) {
            capacity *= 2;
            s = realloc(s, capacity);
        }
    }
}

static int vectors(void) {
    char *line = read_line();
    output('R', atelier_open(line));
    free(line);
    if (!(line = read_line())) return 1;
    uint64_t client = strtoull(line, NULL, 10);
    free(line);
#ifdef _WIN32
    HANDLE reader = CreateThread(NULL, 0, events, &client, 0, NULL);
    if (!reader) return 2;
#else
    pthread_t reader;
    if (pthread_create(&reader, NULL, events, &client)) return 2;
#endif
    while ((line = read_line())) {
        output('R', atelier_call(client, line));
        free(line);
    }
    output('R', atelier_close(client));
#ifdef _WIN32
    WaitForSingleObject(reader, INFINITE);
    CloseHandle(reader);
#else
    pthread_join(reader, NULL);
#endif
    return 0;
}

int main(int argc, char **argv) {
    if (atelier_version() >> 16 != 1) return 1;
    if (argc == 2 && !strcmp(argv[1], "--vectors")) return vectors();
    uint64_t client = number(atelier_open(getenv("PROBE_OPEN")), "\"ok\":");
    number(atelier_call(client, "{\"op\":\"run\",\"async\":true}"), "\"ok\":");
    for (;;) {
        char *event = atelier_next(client);
        if (!event || !strstr(event, "\"event\":\"handler\"")) {
            atelier_free(event);
            break;
        }
        uint64_t id = number(event, "\"id\":");
        char command[512];
        snprintf(command, sizeof command, "{\"context\":%" PRIu64 ",%s", id, getenv("PROBE_CALL")+1);
        char *answer = strstr(command, "open_session") ? session(client, command) : atelier_call(client, command);
        if (!answer) return 4;
        size_t size = strlen(answer) + 80;
        char *reply = malloc(size);
        if (!reply) return 5;
        snprintf(reply, size, "{\"op\":\"reply\",\"id\":%" PRIu64 ",\"data\":%s}", id, answer);
        atelier_free(answer);
        char *done = atelier_call(client, reply);
        free(reply);
        if (!done || !strstr(done, "\"ok\":null")) return 6;
        atelier_free(done);
    }
    atelier_free(atelier_close(client));
    return 0;
}
