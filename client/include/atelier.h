/* Generated from src/abi.rs. UTF-8 JSON inputs are borrowed for the call.
* Copy each non-null output and release it exactly once with atelier_free. */
#ifndef ATELIER_CLIENT_H
#define ATELIER_CLIENT_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
uint32_t atelier_version(void);
void atelier_free(char * output);
char * atelier_open(const char * input);
char * atelier_call(uint64_t handle, const char * input);
char * atelier_next(uint64_t handle);
char * atelier_close(uint64_t handle);
#ifdef __cplusplus
}
#endif
#endif
