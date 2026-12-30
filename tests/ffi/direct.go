package main

/*
#include <stdlib.h>
#include "atelier.h"
extern char *exercise(uint64_t, char *);
extern char *changed(uint64_t, char *);
extern char *finish(uint64_t, char *);
extern char *start(uint64_t, char *);
*/
import "C"
import (
	"encoding/json"
	"os"
	"strings"
	"sync/atomic"
	"unsafe"
)

var snapshot, closed atomic.Bool

//export finish
func finish(s C.uint64_t, data *C.char) *C.char {
	closed.Store(true)
	return nil
}

func check(p *C.char) json.RawMessage {
	if p == nil {
		panic("ABI panic")
	}
	defer C.atelier_free(p)
	var answer struct{ Ok json.RawMessage }
	if json.Unmarshal([]byte(C.GoString(p)), &answer) != nil || answer.Ok == nil {
		panic(C.GoString(p))
	}
	return answer.Ok
}

//export changed
func changed(s C.uint64_t, data *C.char) *C.char {
	if strings.Contains(C.GoString(data), "\"kind\":\"snapshot_complete\"") {
		snapshot.Store(true)
	}
	return nil
}

//export start
func start(s C.uint64_t, data *C.char) *C.char {
	var inputs []*C.char
	str := func(v string) *C.char { p := C.CString(v); inputs = append(inputs, p); return p }
	defer func() {
		for _, p := range inputs {
			C.free(unsafe.Pointer(p))
		}
	}()
	check(C.atelier_registry(s, str("QueryHandlers"), nil))
	check(C.atelier_storage(s, str("StorageQuery"), nil))
	check(C.atelier_logger(s, str("QueryProgress"), nil))
	check(C.atelier_telemetry(s, str("SubscribeTelemetry"), nil))
	check(C.atelier_notify(s, str("SubscribeNotify"), nil))
	check(C.atelier_runtime(s, str("QueryRuntime"), nil))
	check(C.atelier_observer(s, str("SubscribeObserver"), nil))
	check(C.atelier_events(s, str("SubscribeDomainEvents"), nil))
	check(C.atelier_supervisor(s, str("StopDomain"), str("{\"params\":{\"domain\":\"absent_direct_test\"}}")))
	return nil
}

//export exercise
func exercise(s C.uint64_t, data *C.char) *C.char {
	msg := C.GoString(data)
	if strings.Contains(msg, "\"message_type\":\"Catalog\"") {
		return C.atelier_describe(s)
	}
	if strings.Contains(msg, "\"message_type\":\"Finish\"") {
		return C.atelier_shutdown(s)
	}
	if !snapshot.Load() {
		panic("missing snapshot")
	}
	if strings.Contains(msg, "\"result_mode\":\"stream\"") {
		value := C.CString("7")
		defer C.free(unsafe.Pointer(value))
		check(C.atelier_emit(s, value))
	}
	if strings.Contains(msg, "\"message_type\":\"Plain\"") {
		level, text := C.CString("info"), C.CString("plain")
		defer C.free(unsafe.Pointer(level))
		defer C.free(unsafe.Pointer(text))
		check(C.atelier_log(s, level, text, nil))
	}
	target, kind := C.CString("order.echo"), C.CString("echo")
	defer C.free(unsafe.Pointer(target))
	defer C.free(unsafe.Pointer(kind))
	return C.atelier_request(s, target, kind, nil, nil)
}

func main() {
	if C.atelier_version() < 0x20000 {
		panic("ABI mismatch")
	}
	config := C.CString(os.Getenv("DIRECT_OPEN"))
	defer C.free(unsafe.Pointer(config))
	contract := C.CString(os.Getenv("DIRECT_HANDLER"))
	defer C.free(unsafe.Pointer(contract))
	event := C.CString("domain_event")
	defer C.free(unsafe.Pointer(event))
	var id uint64
	if json.Unmarshal(check(C.atelier_open(config)), &id) != nil {
		panic("invalid handle")
	}
	h := C.uint64_t(id)
	check(C.atelier_handler(h, contract, C.atelier_callback(C.exercise)))
	check(C.atelier_on(h, event, C.atelier_callback(C.changed)))
	result := C.atelier_run(h, nil, C.atelier_callback(C.start), C.atelier_callback(C.finish))
	if result != nil && strings.Contains(C.GoString(result), `"status":"transport_closed"`) {
		C.atelier_free(result)
		check(C.atelier_close(h))
		return // retired generation, no finish marker
	}
	check(result)
	check(C.atelier_close(h))
	if !closed.Load() || os.WriteFile(os.Getenv("DIRECT_FINISHED"), nil, 0600) != nil {
		panic("missing shutdown")
	}
}
