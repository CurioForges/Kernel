#ifndef ATELIER_GO_BRIDGE_H
#define ATELIER_GO_BRIDGE_H
#include "atelier.h"
#include <ffi.h>
#include <stdlib.h>
typedef struct atelier_go_closure atelier_go_closure;
atelier_go_closure *atelier_go_new(uintptr_t key);
atelier_callback atelier_go_pointer(atelier_go_closure *closure);
void atelier_go_delete(atelier_go_closure *closure);
#endif
