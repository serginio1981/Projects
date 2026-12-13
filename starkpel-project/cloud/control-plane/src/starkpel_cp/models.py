"""Every table of the application, so that ``Base.metadata`` is complete (Alembic, tests)."""

from __future__ import annotations

from .api import idempotency as _idempotency  # noqa: F401
from .audit import models as _audit  # noqa: F401
from .bundles import models as _bundles  # noqa: F401
from .cases import models as _cases  # noqa: F401
from .commands import models as _commands  # noqa: F401
from .db import Base
from .devices import models as _devices  # noqa: F401
from .keys import models as _keys  # noqa: F401
from .ota import models as _ota  # noqa: F401
from .outbox import models as _outbox  # noqa: F401
from .retention import models as _retention  # noqa: F401
from .security import users as _users  # noqa: F401
from .sessions import models as _sessions  # noqa: F401
from .shadow import models as _shadow  # noqa: F401
from .telemetry import models as _telemetry  # noqa: F401
from .tenancy import models as _tenancy  # noqa: F401
from .tickets import models as _tickets  # noqa: F401

metadata = Base.metadata
