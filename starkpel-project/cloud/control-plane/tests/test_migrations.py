"""The Alembic migrations build, on an empty database, exactly the schema of the models."""

from __future__ import annotations

from pathlib import Path

from alembic import command
from alembic.autogenerate import compare_metadata
from alembic.config import Config
from alembic.migration import MigrationContext
from sqlalchemy import create_engine, inspect

from starkpel_cp.models import metadata

COMPONENT = Path(__file__).resolve().parents[1]


def _config(url: str) -> Config:
    config = Config(str(COMPONENT / "alembic.ini"))
    config.set_main_option("script_location", str(COMPONENT / "migrations"))
    config.set_main_option("sqlalchemy.url", url)
    return config


def test_upgrade_matches_models_and_downgrade_is_clean(tmp_path: Path) -> None:
    url = f"sqlite:///{tmp_path / 'migrated.db'}"
    config = _config(url)
    command.upgrade(config, "head")
    engine = create_engine(url)
    with engine.connect() as connection:
        context = MigrationContext.configure(connection, opts={"compare_type": True})
        diff = compare_metadata(context, metadata)
    assert diff == [], diff
    assert set(inspect(engine).get_table_names()) == set(metadata.tables) | {"alembic_version"}
    command.downgrade(config, "base")
    assert set(inspect(create_engine(url)).get_table_names()) == {"alembic_version"}
    engine.dispose()
