package main
import (
    a "atelier/native"
    "encoding/json"
    "fmt"
    "os"
    "strconv"
    "sync/atomic"
)
var snapshot, closed atomic.Bool
func take(e a.Envelope,err error) any {
    if err!=nil{panic(err)}; v,ok:=e["ok"];if !ok{panic(fmt.Sprint(e))};return v
}
func marker(e a.Envelope,err error)(*a.Owned,error){
    if err!=nil{return nil,err};if v,ok:=e["ok"];ok{return a.Ok(v)};return a.Fail(e["error"])
}
func callback(fn a.Action)*a.Callback{c,e:=a.NewCallback(fn);if e!=nil{panic(e)};return c}
func start(s uint64,_ json.RawMessage)(*a.Owned,error){
    take(a.Registry(s,"QueryHandlers",nil));take(a.Storage(s,"StorageQuery",nil))
    take(a.Logger(s,"QueryProgress",nil));take(a.Telemetry(s,"SubscribeTelemetry",nil))
    take(a.Notify(s,"SubscribeNotify",nil));take(a.Runtime(s,"QueryRuntime",nil))
    take(a.Observer(s,"SubscribeObserver",nil));take(a.Events(s,"SubscribeDomainEvents",nil))
    take(a.Supervisor(s,"StopDomain",json.RawMessage(`{"params":{"domain":"absent_direct_test"}}`)))
    return nil,nil
}
func exercise(s uint64,data json.RawMessage)(*a.Owned,error){
    var msg map[string]any;if e:=json.Unmarshal(data,&msg);e!=nil{return nil,e}
    switch msg["message_type"]{
    case "Catalog":return marker(a.Describe(s))
    case "Finish":return marker(a.Shutdown(s))
    }
    if !snapshot.Load(){panic("missing snapshot")}
    if msg["result_mode"]=="stream"{take(a.Emit(s,7))}
    return marker(a.Request(s,"order.echo","echo",nil,nil))
}
func main(){
    if a.Version()>>16!=2{panic("ABI")}
    h,e:=strconv.ParseUint(string(take(a.Open(json.RawMessage(os.Getenv("DIRECT_OPEN")))).(json.Number)),10,64);if e!=nil{panic(e)}
    handler:=callback(exercise);on:=callback(func(_ uint64,v json.RawMessage)(*a.Owned,error){
        var data map[string]any;json.Unmarshal(v,&data);if data["kind"]=="snapshot_complete"{snapshot.Store(true)};return nil,nil
    })
    ready:=callback(start);finish:=callback(func(_ uint64,_ json.RawMessage)(*a.Owned,error){closed.Store(true);return nil,nil})
    defer handler.Close();defer on.Close();defer ready.Close();defer finish.Close()
    take(a.Handler(h,json.RawMessage(os.Getenv("DIRECT_HANDLER")),handler))
    take(a.On(h,"domain_event",on))
    result,err:=a.Run(h,nil,ready,finish);take(a.Close(h))
    if status,ok:=result["error"].(map[string]any);ok&&status["status"]=="transport_closed"{return}
    take(result,err);if !closed.Load(){panic("close hook")}
    if err:=os.WriteFile(os.Getenv("DIRECT_FINISHED"),nil,0600);err!=nil{panic(err)}
}
