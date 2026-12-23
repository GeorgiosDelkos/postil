import unittest

from audit.log import AuditLog, Event


class LogTest(unittest.TestCase):
    def test_all_is_oldest_first(self):
        log = AuditLog([Event(2, 20, "edit"), Event(1, 10, "login")])
        self.assertEqual([event.id for event in log.all()], [1, 2])


if __name__ == "__main__":
    unittest.main()
