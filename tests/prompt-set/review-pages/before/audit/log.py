"""The audit log of an account."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Event:
    id: int
    at: int  # Unix seconds
    action: str


class AuditLog:
    def __init__(self, events=()):
        self._events = list(events)

    def add(self, event):
        self._events.append(event)

    def all(self):
        """Every event, oldest first."""
        return sorted(self._events, key=lambda event: (event.at, event.id))
