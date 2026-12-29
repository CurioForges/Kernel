package main

// #include <stdlib.h>
// #include "atelier.h"
import "C"
import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"strconv"
	"strings"
	"unsafe"
)

type object = map[string]any

func take(p *C.char) object {
	if p == nil {
		panic("native panic")
	}
	defer C.atelier_free(p)
	var value object
	if err := json.Unmarshal([]byte(C.GoString(p)), &value); err != nil {
		panic(err)
	}
	return value
}

func output(kind string, p *C.char) bool {
	if p == nil {
		panic("native panic")
	}
	defer C.atelier_free(p)
	raw := C.GoString(p)
	fmt.Println(kind + raw)
	return strings.HasPrefix(raw, "{\"ok\":")
}

func vectors() {
	lines := bufio.NewReader(os.Stdin)
	config, err := lines.ReadString('\n')
	if err != nil {
		panic(err)
	}
	p := C.CString(config)
	output("R", C.atelier_open(p))
	C.free(unsafe.Pointer(p))
	line, err := lines.ReadString('\n')
	if err != nil {
		panic(err)
	}
	id, err := strconv.ParseUint(strings.TrimSpace(line), 10, 64)
	if err != nil {
		panic(err)
	}
	client := C.uint64_t(id)
	done := make(chan struct{})
	go func() {
		defer close(done)
		for output("E", C.atelier_next(client)) {
		}
	}()
	for {
		line, err := lines.ReadString('\n')
		if err != nil {
			break
		}
		p := C.CString(line)
		output("R", C.atelier_call(client, p))
		C.free(unsafe.Pointer(p))
	}
	output("R", C.atelier_close(client))
	<-done
}

func main() {
	if C.atelier_version()>>16 != 1 {
		panic("ABI mismatch")
	}
	if len(os.Args) == 2 && os.Args[1] == "--vectors" {
		vectors()
		return
	}
	config := C.CString(os.Getenv("PROBE_OPEN"))
	client := C.uint64_t(take(C.atelier_open(config))["ok"].(float64))
	C.free(unsafe.Pointer(config))
	defer func() { take(C.atelier_close(client)) }()
	call := func(v object) object {
		b, err := json.Marshal(v)
		if err != nil {
			panic(err)
		}
		p := C.CString(string(b))
		defer C.free(unsafe.Pointer(p))
		return take(C.atelier_call(client, p))
	}
	call(object{"op": "run", "async": true})
	for {
		event := take(C.atelier_next(client))["ok"].(object)
		if event["event"] != "handler" {
			break
		}
		var cmd object
		if err := json.Unmarshal([]byte(os.Getenv("PROBE_CALL")), &cmd); err != nil {
			panic(err)
		}
		cmd["context"] = event["id"]
		if cmd["op"] != "open_session" {
			go func() { call(object{"op": "reply", "id": event["id"], "data": call(cmd)}) }()
			continue
		}
		call(object{"op": "subscribe_domain_events"})
		sid := call(cmd)["ok"].(object)["data"].(object)["session_id"].(string)
		job := call(object{"op": "request", "target": "peer.values", "message_type": "Values", "session_id": sid, "stream": true, "async": true})["ok"]
		for _, value := range []float64{7, 9} {
			chunk := take(C.atelier_next(client))["ok"].(object)
			if chunk["event"] != "chunk" || chunk["data"] != value || chunk["operation"] != job {
				panic("unexpected chunk")
			}
			call(object{"op": "reply", "id": chunk["id"]})
		}
		result := take(C.atelier_next(client))["ok"].(object)
		if result["id"] != job || result["data"].(object)["ok"].(object)["status"] != "completed" {
			panic("unexpected terminal result")
		}
		closed := call(object{"op": "close_session", "target": "peer.values", "session_id": sid})
		call(object{"op": "reply", "id": event["id"], "data": closed})
	}
}
