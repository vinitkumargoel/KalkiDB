"""A pytest plugin for DocumentDB's driver tests: writes one line of JSON for each test to the file that RECORD names."""
import json, os
import pytest
import documentdb_tests.framework.engine_registry as registry
# there is no search service here, and asking for its settings would fail before any test runs
registry._ensure_search_user = lambda client: None

class Recorder:
    def __init__(self, path): self.file = open(path, "a")
    def pytest_runtest_logreport(self, report):
        if report.when != "call" and report.outcome == "passed": return
        # a test that is expected to fail and does counts as passed
        good = report.outcome != "failed"; text = "" if good else str(report.longrepr)[-3000:]
        self.file.write(json.dumps({"test": report.nodeid, "result": "failed" if not good else "skipped" if report.outcome == "skipped" and not hasattr(report, "wasxfail") else "passed", "text": text}) + "\n"); self.file.flush()

@pytest.hookimpl(tryfirst=True)
def pytest_sessionfinish(session):
    # the suite would now run the tests that must be alone, wherever they are: suites.py does that itself, with the paths it was given
    if not hasattr(session.config, "workerinput"): session.config.option.numprocesses = None
def pytest_configure(config):
    # with several workers, only the process that gathers their reports writes
    if not hasattr(config, "workerinput"): config.pluginmanager.register(Recorder(os.environ["RECORD"]), "sandpiperdb-recorder")
