"""Unit tests for the function registry."""

import pytest

import asdf_python_backend.registry as reg


def _fresh_registry():
    """Clear the global registry between tests."""
    reg._registry.clear()


def test_bare_decorator():
    _fresh_registry()

    @reg.function
    def add(a, b):
        return a + b

    assert reg.get_function("add") is add


def test_decorator_with_name_override():
    _fresh_registry()

    @reg.function(name="sum_two")
    def add(a, b):
        return a + b

    assert reg.get_function("sum_two") is add
    assert reg.get_function("add") is None


def test_registered_names():
    _fresh_registry()

    @reg.function
    def foo():
        pass

    @reg.function
    def bar():
        pass

    assert set(reg.registered_names()) == {"foo", "bar"}


def test_get_missing_returns_none():
    _fresh_registry()
    assert reg.get_function("nonexistent") is None


def test_generator_function_registered():
    _fresh_registry()

    @reg.function
    def gen(n):
        yield from range(n)

    import inspect
    assert inspect.isgeneratorfunction(reg.get_function("gen"))
