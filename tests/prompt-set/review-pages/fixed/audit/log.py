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

    def page(self, limit, cursor=None):
        """At most `limit` events after `cursor`, and the cursor of the next page."""
        if limit < 1:
            raise ValueError("limit must be at least 1")

        events = self.all()
        if cursor is not None:
            events = [event for event in events if (event.at, event.id) > cursor]

        page = events[:limit]
        more = len(events) > limit

        return page, (page[-1].at, page[-1].id) if more else None
