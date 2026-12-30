/* Fixed test inputs. Header is from the unpacked runtime. */
#include "atelier.h"
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static atomic_bool snapshot, closed;
static char *finish(uint64_t s, const char *data) {
    (void)s;
    (void)data;
    closed = 1;
    return NULL;
}
static void check(char *p) {
    if (!p || strncmp(p, "{\"ok\":", 6)) {
        fprintf(stderr,"native failure %s\n",p ? p : "panic");
        exit(2);
    }
    atelier_free(p);
}
static char *changed(uint64_t scope, const char *data) {
    (void)scope;
    if (strstr(data, "\"kind\":\"snapshot_complete\"")) snapshot = 1;
    return NULL;
}
static char *start(uint64_t s, const char *data) {
    (void)data;
    check(atelier_registry(s,"QueryHandlers",NULL));
    check(atelier_storage(s,"StorageQuery",NULL));
    check(atelier_logger(s,"QueryProgress",NULL));
    check(atelier_telemetry(s,"SubscribeTelemetry",NULL));
    check(atelier_notify(s,"SubscribeNotify",NULL));
    check(atelier_runtime(s,"QueryRuntime",NULL));
    check(atelier_observer(s,"SubscribeObserver",NULL));
    check(atelier_events(s,"SubscribeDomainEvents",NULL));
    check(atelier_supervisor(s,"StopDomain","{\"params\":{\"domain\":\"absent_direct_test\"}}"));
    return NULL;
}
static char *exercise(uint64_t s, const char *msg) {
    if (strstr(msg,"\"message_type\":\"Catalog\"")) return atelier_describe(s);
    if (strstr(msg,"\"message_type\":\"Finish\"")) return atelier_shutdown(s);
    if (!snapshot) return atelier_fail("\"missing snapshot\"");
    if (strstr(msg,"\"result_mode\":\"stream\"")) check(atelier_emit(s,"7"));
    if (strstr(msg,"\"message_type\":\"Plain\"")) check(atelier_log(s,"info","plain",NULL));
    return atelier_request(s,"order.echo","echo",NULL,NULL);
}
int main(void) {
    if (atelier_version() < 0x20000) return 1;
    char *opened = atelier_open(getenv("DIRECT_OPEN"));
    unsigned long long id;
    if (!opened || sscanf(opened,"{\"ok\":%llu}",&id)!=1) return 1;
    atelier_free(opened);
    check(atelier_handler(id,getenv("DIRECT_HANDLER"),exercise));
    check(atelier_on(id,"domain_event",changed));
    char *result = atelier_run(id,NULL,start,finish);
    if (result && strstr(result, "\"status\":\"transport_closed\"")) {
        atelier_free(result);
        check(atelier_close(id));
        return 0; /* retired generation, no finish marker */
    }
    check(result);
    check(atelier_close(id));
    if (!closed) return 2;
    FILE *marker = fopen(getenv("DIRECT_FINISHED"),"w");
    return marker ? fclose(marker) : 3;
}
