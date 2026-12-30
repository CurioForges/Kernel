import json
from pathlib import Path
from atelier import Binding

api=Binding()
def take(reply):
    if "error" in reply:
        raise RuntimeError(reply["error"])
    return reply["ok"]

def echo(scope,message):
    return message["data"]

handle=take(api.open({"abi":2,"domain":"example_python"}))
contract=json.loads((Path(__file__).resolve().parents[1]/"example-contract.json").read_text())
take(api.handler(handle,contract,echo))
try:
    take(api.run(handle,None,None,None))
finally:
    take(api.close(handle))
