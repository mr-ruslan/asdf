"""Value caches for the Python backend.

``ValueCache``
    LRU cache mapping UUID → live Python object.  Used for the automatic
    local fast-path: ASDF passes back the UUID (``cache_ref``) on subsequent
    calls to the same backend instead of re-serialising the value.

``NamedValueCache``
    Named cache keyed by a hierarchical URI with per-entry TTL:
        {session_id}/{model}/{operation}/res{N}
    Values stored here are opt-in (the interpreter sets ``cache_outputs`` in
    the execution request).  TTL is managed by the interpreter, which calls
    ``ProlongValues`` at half-deadline; entries that are not prolonged expire
    lazily on the next ``get`` call and are also swept by ``release_session``.
"""

from __future__ import annotations

import time
import uuid
from collections import OrderedDict
from typing import Any


class ValueCache:
    """LRU cache mapping UUID → live Python object.

    When full (> max_size entries) the least-recently-used entry is evicted.
    """

    def __init__(self, max_size: int = 512) -> None:
        self._cache: OrderedDict[str, Any] = OrderedDict()
        self._max_size = max_size

    def store(self, value: Any) -> str:
        """Store *value* and return its freshly-assigned cache ID."""
        cache_id = str(uuid.uuid4())
        if len(self._cache) >= self._max_size:
            self._cache.popitem(last=False)  # evict oldest
        self._cache[cache_id] = value
        return cache_id

    def get(self, cache_id: str) -> Any | None:
        """Retrieve a value by ID, marking it as recently used.

        Returns ``None`` if the entry has been evicted or never existed.
        """
        if cache_id not in self._cache:
            return None
        self._cache.move_to_end(cache_id)
        return self._cache[cache_id]

    def contains(self, cache_id: str) -> bool:
        return cache_id in self._cache


class NamedValueCache:
    """Named cache keyed by URI with per-entry TTL.

    URIs have the form ``{session_id}/{model}/{operation}/res{N}`` where *N*
    is an auto-incrementing counter per (session, model, operation) triple.

    TTL expiry is **lazy**: entries are checked on ``get`` and on
    ``release_session``.  There is no background sweep thread — the
    interpreter drives prolongation via ``ProlongValues`` RPCs.
    """

    def __init__(self) -> None:
        # uri → (value, expires_at_monotonic)
        self._values: dict[str, tuple[Any, float]] = {}
        # "{session_id}/{model}/{operation}" → next result counter
        self._op_counters: dict[str, int] = {}

    # ------------------------------------------------------------------
    # URI generation
    # ------------------------------------------------------------------

    def next_uri(self, session_id: str, model: str, operation: str) -> str:
        """Return the next URI for a given (session, model, operation) triple."""
        prefix = f"{session_id}/{model}/{operation}"
        n = self._op_counters.get(prefix, 0)
        self._op_counters[prefix] = n + 1
        return f"{prefix}/res{n}"

    # ------------------------------------------------------------------
    # Store / retrieve
    # ------------------------------------------------------------------

    def store(self, uri: str, value: Any, ttl_seconds: int) -> None:
        """Store *value* under *uri* with the given TTL (seconds from now)."""
        self._values[uri] = (value, time.monotonic() + ttl_seconds)

    def get(self, uri: str) -> Any | None:
        """Retrieve a value by URI.

        Returns ``None`` if the entry does not exist or has expired (lazy eviction).
        """
        entry = self._values.get(uri)
        if entry is None:
            return None
        value, expires_at = entry
        if time.monotonic() > expires_at:
            del self._values[uri]
            return None
        return value

    # ------------------------------------------------------------------
    # TTL management
    # ------------------------------------------------------------------

    def prolong(self, uri: str, ttl_seconds: int) -> bool:
        """Extend the TTL of *uri* by *ttl_seconds* from now.

        Returns ``True`` if the entry exists (and was prolonged), ``False`` otherwise.
        """
        entry = self._values.get(uri)
        if entry is None:
            return False
        self._values[uri] = (entry[0], time.monotonic() + ttl_seconds)
        return True

    def release(self, uri: str) -> None:
        """Immediately delete a cached value."""
        self._values.pop(uri, None)

    # ------------------------------------------------------------------
    # Session cleanup
    # ------------------------------------------------------------------

    def release_session(self, session_id: str) -> None:
        """Delete all values and counters belonging to *session_id*."""
        prefix = session_id + "/"
        stale = [k for k in self._values if k.startswith(prefix)]
        for k in stale:
            del self._values[k]
        stale_counters = [k for k in self._op_counters if k.startswith(prefix)]
        for k in stale_counters:
            del self._op_counters[k]
