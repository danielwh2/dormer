"""Synchronous, standard-library client for one isolated dormer session (Python 3.9+)."""
from __future__ import annotations

import base64
import json
from pathlib import Path
import subprocess
from threading import Lock
from typing import Any, Optional, Union
import uuid


class DormerError(RuntimeError):
    def __init__(self, tool: str, message: str, code: str = "client"):
        self.code = code
        super().__init__(f'{tool}: {message}')
        self.tool = tool
        self.message = message


class Session:
    """Own one child process. Calls are serialized and block until the runtime replies."""

    def __init__(self, executable: Optional[Union[str, Path]] = None):
        self._binary = executable or Path(__file__).resolve().parents[1] / 'bin/dormer'
        self._lock = Lock()
        self._process = subprocess.Popen([self._binary, 'session'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def __enter__(self) -> Session:
        return self

    def __exit__(self, *_):
        self.close()

    def close(self) -> None:
        with self._lock:
            self._shutdown()

    def _shutdown(self):
        proc = self._process
        if proc.stdout.closed:
            return
        try:
            proc.stdin.close()
        except BrokenPipeError:
            pass
        proc.stdout.close()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()

    def tools(self) -> list[dict[str, Any]]:
        """Read the catalog from this client's executable."""
        return json.loads(subprocess.check_output([self._binary, 'list'], timeout=10))

    def call(self, tool: str, **arguments: Any) -> dict[str, Any]:
        """Call any catalog tool. A failed command is never automatically replayed."""
        request = json.dumps({'name': tool, 'arguments': arguments}, allow_nan=False,
                             separators=(',', ':'), ensure_ascii=False).encode('utf-8')
        if len(request) > 1048576:
            raise DormerError(tool, 'Request exceeds 1 MiB')
        with self._lock:
            proc = self._process
            if proc.stdin.closed:
                raise DormerError(tool, 'Session is closed')
            try:
                proc.stdin.write(request + b'\n')
                proc.stdin.flush()
                result = json.loads(proc.stdout.readline())
                if not isinstance(result, dict):
                    raise ValueError('Expected an object')
            except (OSError, ValueError) as error:
                self._shutdown()
                raise DormerError(tool, 'Lost or invalid session response') from error
            except BaseException:
                # An interrupted read leaves the request outcome unknown.
                self._shutdown()
                raise
        if 'error' in result:
            raise DormerError(tool, result['error'], result.get('code', 'operation_failed'))
        return result

    def open(self, url: str, **options: Any) -> Tab:
        options.setdefault('tabId', uuid.uuid4().hex)
        result = self.call('preview_open', url=url, **options)
        return Tab(self, result['tabId'])

    def prepare(self, **options: Any) -> Tab:
        """Pay the first-render cost before the target URL arrives."""
        tab = self.open('about:blank', **options)
        try:
            tab.capture_png()
        except BaseException:
            try:
                tab.close()
            except DormerError:
                pass
            raise
        return tab


class Tab:
    """Owned preview handle. Create via Session.open or Session.prepare."""

    def __init__(self, session: Session, tab_id: str):
        self._session = session
        self.id = tab_id
        self._closed = False

    def __enter__(self) -> Tab:
        return self

    def __exit__(self, kind, *_):
        try:
            self.close()
        except DormerError:
            if kind is None:
                raise

    def close(self) -> None:
        if not self._closed:
            self._session.call('preview_close', tabId=self.id)
            self._closed = True

    def call(self, tool: str, **arguments: Any) -> dict[str, Any]:
        if self._closed:
            raise DormerError(tool, 'Tab is closed')
        if not tool.startswith('preview_') or tool in ('preview_open', 'preview_close'):
            raise DormerError(tool, 'Expected an operation on an existing tab')
        arguments['tabId'] = self.id
        return self._session.call(tool, **arguments)

    def navigate(self, url: str, **options: Any) -> dict[str, Any]:
        return self.call('preview_navigate', url=url, **options)

    def evaluate(self, expression: str) -> Any:
        return self.call('preview_evaluate', expression=expression)['value']

    def capture_png(self) -> bytes:
        image = self.call('preview_capture')['screenshot']
        return base64.b64decode(image['data'], validate=True)
