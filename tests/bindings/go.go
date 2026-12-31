package main

import (
	a "atelier/native"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"sync"
	"sync/atomic"
	"time"
)

var snapshot, closed atomic.Bool
var pinMu sync.Mutex
var pins []*a.Callback

func pin(fn a.Action) *a.Callback {
	p := callback(fn)
	pinMu.Lock()
	pins = append(pins, p)
	pinMu.Unlock()
	return p
}
func wait[T any](c <-chan T) T {
	select {
	case v := <-c:
		return v
	case <-time.After(10 * time.Second):
		panic("no progress")
	}
}
func take(e a.Envelope, err error) any {
	if err != nil {
		panic(err)
	}
	v, ok := e["ok"]
	if !ok {
		panic(fmt.Sprint(e))
	}
	return v
}
func callback(fn a.Action) *a.Callback {
	c, e := a.NewCallback(fn)
	if e != nil {
		panic(e)
	}
	return c
}
func start(s uint64, _ json.RawMessage) (*a.Owned, error) {
	take(a.Registry(s, "QueryHandlers", nil))
	take(a.Storage(s, "StorageQuery", nil))
	take(a.Logger(s, "QueryProgress", nil))
	take(a.Telemetry(s, "SubscribeTelemetry", nil))
	take(a.Notify(s, "SubscribeNotify", nil))
	take(a.Runtime(s, "QueryRuntime", nil))
	take(a.Observer(s, "SubscribeObserver", nil))
	take(a.Events(s, "SubscribeDomainEvents", nil))
	take(a.Supervisor(s, "StopDomain", json.RawMessage(`{"params":{"domain":"absent_direct_test"}}`)))
	return nil, nil
}
func exercise(s uint64, data json.RawMessage) (*a.Owned, error) {
	var msg map[string]any
	if e := json.Unmarshal(data, &msg); e != nil {
		return nil, e
	}
	switch msg["message_type"] {
	case "Catalog":
		return a.Reply(a.Describe(s))
	case "Finish":
		return a.Reply(a.Shutdown(s))
	}
	switch msg["message_type"] {
	case "Large":
		// Use RawMessage to preserve the exact 64-bit integer payload.
		var exact struct{ Data json.RawMessage }
		if e := json.Unmarshal(data, &exact); e != nil {
			return nil, e
		}
		return a.Ok(exact.Data)
	case "Fault":
		panic("binding panic test")
	case "Ops":
		staging := take(a.NewStagingFile(s)).(string)
		if filepath.IsAbs(staging) {
			panic("absolute TMP")
		}
		if err := os.WriteFile(staging, []byte("binding-c4"), 0600); err != nil {
			return nil, err
		}
		obj := take(a.PutObject(s, "binding-c4.bin", staging)).(map[string]any)
		ref := take(a.FileReference(s, "binding-c4.bin", nil)).(map[string]any)
		access := ref["access_path"].(string)
		if _, found := ref["physical_path"]; found || filepath.IsAbs(access) || access != obj["access_path"] {
			panic("C4 reference")
		}
		if data, err := os.ReadFile(access); err != nil || string(data) != "binding-c4" {
			panic("C4 read")
		}
		take(a.Storage(s, "StorageObjectDelete", json.RawMessage(`{"params":{"virtual_path":"binding-c4.bin"}}`)))
		if _, err := os.Stat(access); !os.IsNotExist(err) {
			panic("C4 delete")
		}
		work := pin(func(scope uint64, _ json.RawMessage) (*a.Owned, error) {
			return a.Reply(a.Log(scope, "info", "generated period", nil))
		})
		take(a.Period(s, "binding-period", work))
		outcomes := make(chan json.RawMessage, 2)
		done := pin(func(_ uint64, v json.RawMessage) (*a.Owned, error) { outcomes <- v; return nil, nil })
		take(a.BeginPeriod(s, "binding-async-period", work, done))
		var period struct{ Ok json.RawMessage }
		json.Unmarshal(wait(outcomes), &period)
		if period.Ok == nil {
			panic("period terminal")
		}
		arrived, release := make(chan bool, 1), make(chan bool)
		defer close(release)
		chunk := pin(func(_ uint64, v json.RawMessage) (*a.Owned, error) {
			if string(v) != "7" {
				panic("chunk")
			}
			arrived <- true
			wait(release)
			return nil, nil
		})
		op, e := strconv.ParseUint(string(take(a.Begin(s, "direct_python.exercise", "Flow", nil, chunk, done)).(json.Number)), 10, 64)
		if e != nil {
			panic(e)
		}
		wait(arrived)
		if take(a.Cancel(s, op)) != true {
			panic("cancel")
		}
		var terminal struct{ Error struct{ Status string } }
		json.Unmarshal(wait(outcomes), &terminal)
		if terminal.Error.Status != "invocation_abandoned" {
			panic("cancel terminal")
		}
		return a.Ok(map[string]bool{"verified": true})
	}
	if !snapshot.Load() {
		panic("missing snapshot")
	}
	if msg["result_mode"] == "stream" {
		take(a.Emit(s, 7))
	}
	if msg["message_type"] == "Plain" {
		take(a.Log(s, "info", "plain", nil))
	}
	return a.Reply(a.Request(s, "order.echo", "echo", nil, nil))
}
func main() {
	if a.Version()>>16 != 2 {
		panic("ABI")
	}
	for i := 0; i < 16; i++ {
		value, e := a.Ok(uint64(^uint64(0)))
		if e != nil {
			panic(e)
		}
		value.Free()
		h0, e := strconv.ParseUint(string(take(a.Open(map[string]any{"abi": 2, "domain": "binding_close_test"})).(json.Number)), 10, 64)
		if e != nil {
			panic(e)
		}
		cb := callback(exercise)
		take(a.Handler(h0, json.RawMessage(os.Getenv("DIRECT_HANDLER")), cb))
		answers := make(chan bool, 2)
		for n := 0; n < 2; n++ {
			go func() {
				v, e := a.Close(h0)
				if e != nil {
					panic(e)
				}
				_, ok := v["ok"]
				answers <- ok
			}()
		}
		if wait(answers) == wait(answers) {
			panic("close race must have one winner")
		}
		cb.Close()
	}
	h, e := strconv.ParseUint(string(take(a.Open(json.RawMessage(os.Getenv("DIRECT_OPEN")))).(json.Number)), 10, 64)
	if e != nil {
		panic(e)
	}
	handler := callback(exercise)
	on := callback(func(_ uint64, v json.RawMessage) (*a.Owned, error) {
		var data map[string]any
		json.Unmarshal(v, &data)
		if data["kind"] == "snapshot_complete" {
			snapshot.Store(true)
		}
		return nil, nil
	})
	ready := callback(start)
	finish := callback(func(_ uint64, _ json.RawMessage) (*a.Owned, error) { closed.Store(true); return nil, nil })
	defer handler.Close()
	defer on.Close()
	defer ready.Close()
	defer finish.Close()
	defer func() {
		for _, p := range pins {
			p.Close()
		}
	}()
	take(a.Handler(h, json.RawMessage(os.Getenv("DIRECT_HANDLER")), handler))
	take(a.On(h, "domain_event", on))
	result, err := a.Run(h, nil, ready, finish)
	take(a.Close(h))
	if status, ok := result["error"].(map[string]any); ok && status["status"] == "transport_closed" {
		return
	}
	take(result, err)
	if !closed.Load() {
		panic("close hook")
	}
	if err := os.WriteFile(os.Getenv("DIRECT_FINISHED"), nil, 0600); err != nil {
		panic(err)
	}
}
