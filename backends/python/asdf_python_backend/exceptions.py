"""ASDF exceptions for inline operation code."""


class Abort(Exception):
    """Raise from inline operation code to signal this path is not viable.

    The ASDF runtime will treat this as a non-fatal failure and apply
    ``on_failure`` effects (if declared on the operation) instead of
    the normal effects. The planner may then seek an alternative path
    to satisfy the active goal.

    Example::

        from asdf import Abort
        raise Abort("sensor unreachable")
    """
