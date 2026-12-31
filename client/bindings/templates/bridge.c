#include "bridge.h"
extern char *atelierGoInvoke(uintptr_t, uint64_t, char *);
struct atelier_go_closure {
    ffi_cif cif;
    ffi_type *types[2];
    ffi_closure *closure;
    void *code;
    uintptr_t key;
};
static void forward(ffi_cif *cif, void *result, void **args, void *context) {
    (void)cif;
    atelier_go_closure *self = context;
    *(char **)result = atelierGoInvoke(self->key, *(uint64_t *)args[0], *(char **)args[1]);
}
atelier_go_closure *atelier_go_new(uintptr_t key) {
    atelier_go_closure *self = calloc(1, sizeof(*self));
    if (!self) return NULL;
    self->key = key;
    self->types[0] = &ffi_type_uint64;
    self->types[1] = &ffi_type_pointer;
    if (ffi_prep_cif(&self->cif, FFI_DEFAULT_ABI, 2, &ffi_type_pointer, self->types) != FFI_OK) {
        free(self); return NULL;
    }
    self->closure = ffi_closure_alloc(sizeof(ffi_closure), &self->code);
    if (!self->closure) { free(self); return NULL; }
    if (ffi_prep_closure_loc(self->closure, &self->cif, forward, self, self->code) != FFI_OK) {
        ffi_closure_free(self->closure); free(self); return NULL;
    }
    return self;
}
atelier_callback atelier_go_pointer(atelier_go_closure *self) {
    return self ? (atelier_callback)self->code : NULL;
}
void atelier_go_delete(atelier_go_closure *self) {
    if (self) { ffi_closure_free(self->closure); free(self); }
}
