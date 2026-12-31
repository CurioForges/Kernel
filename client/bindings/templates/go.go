// Package atelier exposes the native ABI without implementing transport or business dispatch.
package atelier

/*
#cgo LDFLAGS: -lffi
#cgo LDFLAGS: -latelier_client
#include "bridge.h"
*/
import "C"
import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"runtime/cgo"
	"strings"
	"unsafe"
)

// Envelope preserves the native success/error envelope; numbers decode losslessly.
type Envelope map[string]any
type Owned struct{ ptr *C.char }

func newOwned(p *C.char) (*Owned, error) {
	if p == nil {
		return nil, errors.New("NULL native output")
	}
	return &Owned{p}, nil
}
func consume(v *Owned) *C.char {
	if v == nil {
		return nil
	}
	if v.ptr == nil {
		panic("native output already consumed")
	}
	p := v.ptr
	v.ptr = nil
	return p
}
func (v *Owned) Free() {
	if v != nil && v.ptr != nil {
		C.atelier_free(consume(v))
	}
}
func take(p *C.char) (Envelope, error) {
	if p == nil {
		return nil, errors.New("NULL native output")
	}
	defer C.atelier_free(p)
	d := json.NewDecoder(bytes.NewReader([]byte(C.GoString(p))))
	d.UseNumber()
	var e Envelope
	err := d.Decode(&e)
	return e, err
}

// Reply converts a decoded native result envelope into one native-owned callback output.
func Reply(e Envelope, err error) (*Owned, error) {
	if err != nil {
		return nil, err
	}
	if v, ok := e["ok"]; ok {
		return Ok(v)
	}
	if v, ok := e["error"]; ok {
		return Fail(v)
	}
	return nil, errors.New("not a native result envelope")
}
func jsonArg(v any, nullable bool) (*C.char, error) {
	if v == nil && nullable {
		return nil, nil
	}
	b, e := json.Marshal(v)
	if e != nil {
		return nil, e
	}
	return C.CString(string(b)), nil
}
func textArg(v any, nullable bool) (*C.char, error) {
	if p, ok := v.(*string); ok {
		if p == nil && nullable {
			return nil, nil
		}
		if p != nil {
			v = *p
		}
	}
	s, ok := v.(string)
	if !ok || strings.ContainsRune(s, 0) {
		return nil, errors.New("expected NUL-free string")
	}
	return C.CString(s), nil
}

// Callback owns one generic FFI closure. The caller keeps it live until the
// registered native handle closes and all associated calls have completed.
// No fixed handler slots and no separate business dispatch.
type Callback struct {
	closure *C.atelier_go_closure
	key     cgo.Handle
}
type Action func(scope uint64, payload json.RawMessage) (*Owned, error)

func NewCallback(fn Action) (*Callback, error) {
	if fn == nil {
		return nil, errors.New("nil callback")
	}
	key := cgo.NewHandle(fn)
	closure := C.atelier_go_new(C.uintptr_t(key))
	if closure == nil {
		key.Delete()
		return nil, errors.New("libffi closure allocation failed")
	}
	return &Callback{closure, key}, nil
}
func callbackPtr(cb *Callback) C.atelier_callback {
	if cb == nil {
		return nil
	}
	if cb.closure == nil {
		panic("released callback")
	}
	return C.atelier_go_pointer(cb.closure)
}
func (cb *Callback) Close() {
	if cb == nil || cb.closure == nil {
		return
	}
	C.atelier_go_delete(cb.closure)
	cb.closure = nil
	cb.key.Delete()
}

//export atelierGoInvoke
func atelierGoInvoke(key C.uintptr_t, scope C.uint64_t, data *C.char) (out *C.char) {
	fail := func(err any) *C.char {
		v, e := Fail(map[string]any{"error": "handler_exception", "reason": fmt.Sprint(err)})
		if e != nil {
			return nil
		}
		return consume(v)
	}
	defer func() {
		if r := recover(); r != nil {
			out = fail(r)
		}
	}()
	fn := cgo.Handle(key).Value().(Action)
	value, err := fn(uint64(scope), json.RawMessage(C.GoString(data)))
	if err != nil {
		return fail(err)
	}
	return consume(value)
}

// @METHODS@
