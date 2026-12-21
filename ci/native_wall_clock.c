/* Only the test subprocess loads this shim. Never set the OS clock. */
#define _GNU_SOURCE
#include <stdatomic.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static _Atomic long realtime_shift;

void atelier_fixture_set_realtime_shift(long seconds) {
    atomic_store_explicit(&realtime_shift, seconds, memory_order_relaxed);
}

int clock_gettime(clockid_t id, struct timespec *tp) {
    int rc = (int)syscall(SYS_clock_gettime, id, tp);
    if (rc == 0 && id == CLOCK_REALTIME)
        tp->tv_sec += atomic_load_explicit(&realtime_shift, memory_order_relaxed);
    return rc;
}
