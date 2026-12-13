"""Start the MQTT bridge: ``python -m starkpel_cp.bridge`` (configuration from ``STARKPEL_CP_*``)."""

from __future__ import annotations

import logging
import signal

from ..main import build_container
from .runner import Bridge


def main() -> None:
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s %(message)s")
    container = build_container()
    bridge = Bridge(container)
    signal.signal(signal.SIGTERM, lambda *_: bridge.request_stop())  # orderly stop under a supervisor
    bridge.run_forever()


if __name__ == "__main__":
    main()
