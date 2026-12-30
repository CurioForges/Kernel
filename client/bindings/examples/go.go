package main

import (
	a "atelier/native"
	"encoding/json"
	"fmt"
	"os"
	"strconv"
)

func take(reply a.Envelope, err error) any {
	if err != nil {
		panic(err)
	}
	if value, ok := reply["ok"]; ok {
		return value
	}
	panic(fmt.Sprint(reply))
}
func main() {
	contract, err := os.ReadFile(os.Args[1])
	if err != nil {
		panic(err)
	}
	handle, err := strconv.ParseUint(string(take(a.Open(map[string]any{"abi": 2, "domain": "example_go"})).(json.Number)), 10, 64)
	if err != nil {
		panic(err)
	}
	callback, err := a.NewCallback(func(_ uint64, message json.RawMessage) (*a.Owned, error) {
		var body struct{ Data json.RawMessage }
		if e := json.Unmarshal(message, &body); e != nil {
			return nil, e
		}
		return a.Ok(body.Data)
	})
	if err != nil {
		panic(err)
	}
	defer callback.Close()
	take(a.Handler(handle, json.RawMessage(contract), callback))
	result, err := a.Run(handle, nil, nil, nil)
	take(a.Close(handle))
	take(result, err)
}
