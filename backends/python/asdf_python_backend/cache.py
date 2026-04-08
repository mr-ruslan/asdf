"""LRU value cache for the Python backend.

When the backend computes a result it stores the native Python object here
and returns the assigned UUID to ASDF as a cache_id.  On the next call ASDF
may pass that ID as a ``cache_ref`` input instead of re-serialising the full
value, and the backend retrieves the live object directly.
"""

from __future__ import annotations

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
