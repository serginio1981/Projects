"""Alembic environment: the target metadata is the application's, the URL comes from the
environment (``STARKPEL_CP_DATABASE_URL``) unless the caller set ``sqlalchemy.url``."""

from __future__ import annotations

import os

from alembic import context
from sqlalchemy import engine_from_config, pool

from starkpel_cp.models import metadata

config = context.config
url = config.get_main_option("sqlalchemy.url") or os.environ.get("STARKPEL_CP_DATABASE_URL")
if not url:
    raise RuntimeError("set STARKPEL_CP_DATABASE_URL (or sqlalchemy.url) to run migrations")
config.set_main_option("sqlalchemy.url", url)


def run_migrations_offline() -> None:
    context.configure(url=url, target_metadata=metadata, literal_binds=True, render_as_batch=True,
                      compare_type=True)
    with context.begin_transaction():
        context.run_migrations()


def run_migrations_online() -> None:
    connectable = config.attributes.get("connection")
    if connectable is not None:
        context.configure(connection=connectable, target_metadata=metadata, render_as_batch=True,
                          compare_type=True)
        with context.begin_transaction():
            context.run_migrations()
        return
    engine = engine_from_config(config.get_section(config.config_ini_section, {}), prefix="sqlalchemy.",
                                poolclass=pool.NullPool)
    with engine.connect() as connection:
        context.configure(connection=connection, target_metadata=metadata, render_as_batch=True,
                          compare_type=True)
        with context.begin_transaction():
            context.run_migrations()


if context.is_offline_mode():
    run_migrations_offline()
else:
    run_migrations_online()
