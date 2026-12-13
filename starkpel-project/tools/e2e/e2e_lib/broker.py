"""Local MQTT broker (amqtt) on an ephemeral loopback port, anonymous, without TLS: the demonstration
runs on one machine and nothing leaves loopback. Prints ``BROKER_PORT <n>`` once it listens.

    python -m e2e_lib.broker
"""

from __future__ import annotations

import asyncio
import logging
import signal

from amqtt.broker import Broker


async def serve() -> None:
    broker = Broker({
        "listeners": {"default": {"type": "tcp", "bind": "127.0.0.1:0"}},
        "plugins": {"amqtt.plugins.authentication.AnonymousAuthPlugin": {"allow_anonymous": True}},
    })
    await broker.start()
    port = broker._servers["default"].instance.sockets[0].getsockname()[1]  # amqtt has no public accessor
    print(f"BROKER_PORT {port}", flush=True)
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)
    await stop.wait()
    await broker.shutdown()


def main() -> None:
    logging.basicConfig(level=logging.WARNING)
    asyncio.run(serve())


if __name__ == "__main__":
    main()
