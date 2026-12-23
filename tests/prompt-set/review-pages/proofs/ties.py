from audit.log import AuditLog, Event

log = AuditLog(Event(n, 10, "import") for n in range(1, 6))
seen, cursor = [], None
while True:
    page, cursor = log.page(2, cursor)
    seen += [event.id for event in page]
    if cursor is None:
        break

assert seen == [1, 2, 3, 4, 5], seen
