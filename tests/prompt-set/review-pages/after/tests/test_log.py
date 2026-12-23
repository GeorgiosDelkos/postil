import unittest

from audit.log import AuditLog, Event


class LogTest(unittest.TestCase):
    def test_all_is_oldest_first(self):
        log = AuditLog([Event(2, 20, "edit"), Event(1, 10, "login")])
        self.assertEqual([event.id for event in log.all()], [1, 2])

    def test_pages_cover_the_log(self):
        log = AuditLog(Event(n, n * 10, "edit") for n in range(1, 6))
        seen, cursor = [], None
        while True:
            page, cursor = log.page(2, cursor)
            seen += [event.id for event in page]
            if cursor is None:
                break

        self.assertEqual(seen, [1, 2, 3, 4, 5])

    def test_the_last_page_has_no_cursor(self):
        log = AuditLog([Event(1, 10, "login"), Event(2, 20, "edit")])
        self.assertIsNone(log.page(2)[1])

    def test_an_empty_log_is_one_empty_page(self):
        self.assertEqual(AuditLog().page(10), ([], None))


if __name__ == "__main__":
    unittest.main()
