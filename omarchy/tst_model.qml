import QtTest
import "swarmd.panel/Model.js" as Model

TestCase {
  name: "SwarmdPanel"

  function fixture() {
    return {
      path: "/work/project 'one' \"two\" $(echo test)",
      up: true, managed: true, enabled: true, reporting: true,
      agents: 2, merges: 1, conflicts: 0,
      events: [{time: "12:34:56", kind: "merge", file: "<img src='test'>"}]
    }
  }

  function test_pathsStayData() {
    const row = fixture()
    const decoded = Model.parse(JSON.stringify({folders: [row]}))[0]
    compare(decoded.events[0].file, row.events[0].file)
    compare(Model.command(decoded), ["omarchy-launch-terminal", "--dir=/", "-e",
                                     "swarmd-folder", "off", row.path])
    decoded.up = false
    compare(Model.command(decoded)[4], "on")
  }

  function test_health() {
    const folder = fixture()
    compare(Model.health([]), "idle")
    compare(Model.health([folder]), "active")
    folder.reporting = false
    compare(Model.health([folder]), "unknown")
    folder.up = false
    compare(Model.health([folder]), "down")
    folder.enabled = false
    compare(Model.health([folder]), "idle")
    folder.conflicts = 2
    compare(Model.health([folder]), "conflict")
  }

  function test_invalidStatus() {
    compare(Model.health(Model.parse("incomplete")), "unavailable")
    const folder = fixture()
    folder.path = "-f"
    compare(Model.parse(JSON.stringify({folders: [folder]})), null)
  }
}
