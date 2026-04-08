"""Unit tests for the ValueCache."""

import pytest

from asdf_python_backend.cache import ValueCache


def test_store_and_retrieve():
    cache = ValueCache()
    cid = cache.store([1, 2, 3])
    assert cache.get(cid) == [1, 2, 3]


def test_contains_stored():
    cache = ValueCache()
    cid = cache.store("hello")
    assert cache.contains(cid)


def test_contains_missing():
    cache = ValueCache()
    assert not cache.contains("no-such-id")


def test_get_missing_returns_none():
    cache = ValueCache()
    assert cache.get("no-such-id") is None


def test_eviction_at_max_size():
    cache = ValueCache(max_size=3)
    ids = [cache.store(i) for i in range(3)]
    # Adding a fourth entry evicts the oldest (ids[0]).
    cache.store(99)
    assert not cache.contains(ids[0])
    assert cache.contains(ids[1])
    assert cache.contains(ids[2])


def test_lru_updates_on_get():
    cache = ValueCache(max_size=3)
    a = cache.store("a")
    b = cache.store("b")
    c = cache.store("c")

    # Access 'a' so it becomes most-recently-used.
    cache.get(a)

    # Adding a fourth entry should evict 'b' (now oldest).
    cache.store("d")
    assert cache.contains(a)
    assert not cache.contains(b)
    assert cache.contains(c)


def test_store_returns_unique_ids():
    cache = ValueCache()
    id1 = cache.store("x")
    id2 = cache.store("x")
    assert id1 != id2


def test_store_none():
    cache = ValueCache()
    cid = cache.store(None)
    assert cache.get(cid) is None
    assert cache.contains(cid)
