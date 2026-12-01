import runpy
import threading
from pathlib import Path

from moto.server import ThreadedMotoServer

server = ThreadedMotoServer(ip_address="127.0.0.1", port=5055, verbose=False)
server.start()
runpy.run_path(str(Path(__file__).with_name("seed.py")))
threading.Event().wait()
