"""Child processes of the demonstration, with their output in log files and guaranteed cleanup."""

from __future__ import annotations

import contextlib
import os
import re
import signal
import subprocess
import time
from collections.abc import Mapping, Sequence
from pathlib import Path

_ANSI = re.compile(r"\x1b\[[0-9;]*m")


class ProcessError(RuntimeError):
    """A child process failed to start, exited early or did not print what was expected."""


class Proc:
    """One child process. Standard output and standard error go to ``log_path``."""

    def __init__(self, name: str, argv: Sequence[str | os.PathLike[str]], log_path: Path, *,
                 cwd: Path | None = None, env: Mapping[str, str] | None = None, stdin_pipe: bool = False) -> None:
        self.name = name
        self.argv = [str(a) for a in argv]
        self.log_path = log_path
        self._log = log_path.open("wb")
        full_env = dict(os.environ)
        if env:
            full_env.update(env)
        try:
            self.popen = subprocess.Popen(
                self.argv, cwd=cwd, env=full_env, stdout=self._log, stderr=subprocess.STDOUT,
                stdin=subprocess.PIPE if stdin_pipe else subprocess.DEVNULL, start_new_session=True)
        except OSError as exc:
            self._log.close()
            raise ProcessError(f"{name}: cannot start {self.argv[0]}: {exc}") from exc

    def output(self) -> str:
        """Everything the process printed so far, without ANSI colour sequences."""
        if not self._log.closed:
            self._log.flush()
        return _ANSI.sub("", self.log_path.read_text(encoding="utf-8", errors="replace"))

    def alive(self) -> bool:
        return self.popen.poll() is None

    def wait_for(self, pattern: str, timeout_s: float) -> re.Match[str]:
        """Wait until the output matches ``pattern``; fail if the process exits or the time runs out."""
        regex = re.compile(pattern, re.MULTILINE)
        deadline = time.monotonic() + timeout_s
        while True:
            match = regex.search(self.output())
            if match:
                return match
            if not self.alive():
                raise ProcessError(f"{self.name} exited with code {self.popen.returncode} before printing "
                                   f"/{pattern}/; last output:\n{self.tail()}")
            if time.monotonic() > deadline:
                raise ProcessError(f"{self.name} did not print /{pattern}/ within {timeout_s:.0f} s; last output:\n"
                                   f"{self.tail()}")
            time.sleep(0.05)

    def send_line(self, line: str) -> None:
        if self.popen.stdin is None:
            raise ProcessError(f"{self.name} has no standard input pipe")
        try:
            self.popen.stdin.write((line + "\n").encode("utf-8"))
            self.popen.stdin.flush()
        except OSError as exc:
            raise ProcessError(f"{self.name}: cannot write to standard input: {exc}") from exc

    def tail(self, lines: int = 25) -> str:
        return "\n".join(self.output().splitlines()[-lines:])

    def stop(self, timeout_s: float = 10.0) -> int | None:
        """SIGTERM to the process group, then SIGKILL; returns the exit code."""
        if self.alive():
            with contextlib.suppress(ProcessLookupError):
                os.killpg(self.popen.pid, signal.SIGTERM)
            try:
                self.popen.wait(timeout=timeout_s)
            except subprocess.TimeoutExpired:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(self.popen.pid, signal.SIGKILL)
                self.popen.wait(timeout=5)
        if self.popen.stdin is not None:
            with contextlib.suppress(OSError):
                self.popen.stdin.close()
        self._log.close()
        return self.popen.returncode


class ProcessSet:
    """Every process started by the demonstration; ``stop_all`` runs on exit, also after a failure."""

    def __init__(self, log_dir: Path) -> None:
        self.log_dir = log_dir
        self.procs: list[Proc] = []

    def start(self, name: str, argv: Sequence[str | os.PathLike[str]], **kwargs: object) -> Proc:
        proc = Proc(name, argv, self.log_dir / f"{name}.log", **kwargs)  # type: ignore[arg-type]
        self.procs.append(proc)
        return proc

    def stop(self, proc: Proc, timeout_s: float = 10.0) -> int | None:
        code = proc.stop(timeout_s)
        if proc in self.procs:
            self.procs.remove(proc)
        return code

    def stop_all(self) -> None:
        for proc in reversed(list(self.procs)):
            proc.stop()
        self.procs.clear()

    def __enter__(self) -> ProcessSet:
        return self

    def __exit__(self, *exc: object) -> None:
        self.stop_all()


def run(argv: Sequence[str | os.PathLike[str]], log_path: Path, *, cwd: Path | None = None,
        env: Mapping[str, str] | None = None, timeout_s: float = 1800.0) -> subprocess.CompletedProcess[str]:
    """Run a command to completion; its output is kept in ``log_path`` and returned."""
    full_env = dict(os.environ)
    if env:
        full_env.update(env)
    try:
        done = subprocess.run([str(a) for a in argv], cwd=cwd, env=full_env, capture_output=True, text=True,
                              timeout=timeout_s, check=False)
    except subprocess.TimeoutExpired as exc:
        raise ProcessError(f"{argv[0]} did not finish within {timeout_s:.0f} s") from exc
    log_path.write_text(f"$ {' '.join(str(a) for a in argv)}\n{done.stdout}{done.stderr}\n[exit {done.returncode}]\n",
                        encoding="utf-8")
    return done
