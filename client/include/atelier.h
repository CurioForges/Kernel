/* Generated from Rust C exports. UTF-8 inputs are borrowed for the call.
* Release each output once with atelier_free or transfer it as a callback result. */
#ifndef ATELIER_CLIENT_H
#define ATELIER_CLIENT_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* Borrow scope and JSON until return. Return NULL or transfer one owned result. */
typedef char *(*atelier_callback)(uint64_t, const char *);
uint32_t atelier_version(void);
void atelier_free(char * output);
char * atelier_open(const char * input);
char * atelier_close(uint64_t handle);
char * atelier_defer(void);
char * atelier_finish(uint64_t scope, char * output);
char * atelier_capture(uint64_t scope);
char * atelier_release(uint64_t capture);
char * atelier_stats(uint64_t scope);
char * atelier_new_staging_file(uint64_t scope);
char * atelier_put_object(uint64_t scope, const char * path, const char * staging);
char * atelier_file_reference(uint64_t scope, const char * path, const char * owner);
char * atelier_ok(const char * json);
char * atelier_fail(const char * json);
char * atelier_handler(uint64_t handle, const char * contract, atelier_callback handler);
char * atelier_on(uint64_t handle, const char * event, atelier_callback listener);
char * atelier_run(uint64_t handle, const char * options, atelier_callback start, atelier_callback close);
char * atelier_shutdown(uint64_t scope);
char * atelier_bindings(uint64_t scope);
char * atelier_wait_cancelled(uint64_t scope);
char * atelier_emit(uint64_t scope, const char * value);
char * atelier_period(uint64_t scope, const char * name, atelier_callback work);
char * atelier_begin_period(uint64_t scope, const char * name, atelier_callback work, atelier_callback done);
char * atelier_log(uint64_t scope, const char * level, const char * message, const char * fields);
/* Optional JSON delivery: durable, volatile. Default: durable. */
char * atelier_request(uint64_t scope, const char * target, const char * message_type, const char * body, atelier_callback chunk);
/* Optional JSON delivery: durable, volatile. Default: durable. */
char * atelier_begin(uint64_t scope, const char * target, const char * message_type, const char * body, atelier_callback chunk, atelier_callback done);
char * atelier_cancel(uint64_t scope, uint64_t operation);
char * atelier_registry(uint64_t scope, const char * operation, const char * input);
char * atelier_storage(uint64_t scope, const char * operation, const char * input);
char * atelier_logger(uint64_t scope, const char * operation, const char * input);
char * atelier_telemetry(uint64_t scope, const char * operation, const char * input);
char * atelier_notify(uint64_t scope, const char * operation, const char * input);
char * atelier_runtime(uint64_t scope, const char * operation, const char * input);
char * atelier_observer(uint64_t scope, const char * operation, const char * input);
char * atelier_events(uint64_t scope, const char * operation, const char * input);
char * atelier_supervisor(uint64_t scope, const char * operation, const char * input);
char * atelier_describe(uint64_t scope);
/* Optional JSON delivery: durable, volatile. Default: durable. */
char * atelier_fanout(uint64_t scope, const char * targets, const char * message_type, const char * input);
#ifdef __cplusplus
}
#endif
#endif
