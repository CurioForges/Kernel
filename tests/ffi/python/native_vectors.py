"""Feed existing test inputs to an external ABI process. No domain frame access."""
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from threading import Thread


class NativeVectors:
    def __init__(self, program, config):
        # Kernel endpoints go directly to the executable via its inherited environment.
        # stdin carries test inputs. stdout has one R(esult) or E(vent) per line.
        env = os.environ.copy()
        loader = {"win32": "PATH", "darwin": "DYLD_LIBRARY_PATH"}.get(sys.platform, "LD_LIBRARY_PATH")
        directory = Path(env["ATELIER_CLIENT"]).parent
        env[loader] = os.pathsep.join([str(directory), env.get(loader, "")])
        self.seen = set()
        self.process = subprocess.Popen([program, "--vectors"], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, env=env)
        self.results, self.events = Queue(), Queue()
        self.reader = Thread(target=self.read, daemon=True)
        self.reader.start()
        answer = self.call(config)
        if "error" in answer:
            self.process.stdin.close()
            self.process.wait(timeout=10)
            raise RuntimeError(answer)
        self.handle = answer["ok"]
        self.write(str(self.handle).encode())

    def read(self):
        try:
            for line in self.process.stdout:
                {"E": self.events, "R": self.results}[chr(line[0])].put(line[1:])
        finally:
            self.results.put(None)
            self.events.put(None)

    def write(self, line):
        self.process.stdin.write(line + b"\n")
        self.process.stdin.flush()

    def receive(self, queue):
        line = queue.get()
        if line is None:
            raise RuntimeError(f"native vector process stopped: {self.process.poll()}")
        return json.loads(line)

    def call(self, line, op="open"):
        self.write(line)
        answer = self.receive(self.results)
        if op not in self.seen and "NATIVE_REPORT" in os.environ:
            self.seen.add(op)
            with open(os.environ["NATIVE_REPORT"], "a", encoding="ascii") as log:
                log.write(op + "\n")
        return answer

    def next(self):
        return self.receive(self.events)

    def close(self):
        self.process.stdin.close()
        self.reader.join(timeout=10)
        assert self.process.wait(timeout=10) == 0
        assert self.receive(self.results) == {"ok": None}
        self.process.stdout.close()
