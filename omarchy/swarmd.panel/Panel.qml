import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

BarWidget {
  id: root
  moduleName: "swarmd.panel"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  property bool opened: false
  property var folders: []
  readonly property string health: Model.health(folders)

  function open() { opened = true; refresh() }
  function close() { opened = false }
  function refresh() { if (!status.running) status.running = true }

  Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  Timer {
    interval: root.opened ? 2000 : 10000
    running: true
    repeat: true
    triggeredOnStart: true
    onTriggered: root.refresh()
  }

  Process {
    id: status
    command: ["timeout", "5", "swarmd", "status", "--json"]
    stdout: StdioCollector { id: result; waitForEnd: true }
    onExited: function(code) {
      root.folders = code === 0 ? Model.parse(result.text) : null
    }
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    active: root.health === "conflict" || root.health === "down" || root.health === "unavailable"
    dimmed: root.health === "idle"
    text: root.health === "conflict" ? "!" : active || root.health === "unknown" ? "?" : ""
    tooltipText: strings.t(root.health)
    onPressed: root.opened ? root.close() : root.open()
  }

  component Line: Text {
    width: parent.width
    textFormat: Text.PlainText
    elide: Text.ElideMiddle
    color: Commons.Color.popups.text
    font.family: Style.font.family
    font.pixelSize: Style.font.body
  }

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.opened
    contentWidth: fittedContentWidth(Style.space(440))
    contentHeight: fittedContentHeight(list.implicitHeight, Style.space(520))

    Flickable {
      id: scroll
      anchors.fill: parent
      clip: true
      contentHeight: list.implicitHeight
      boundsBehavior: Flickable.StopAtBounds

      Column {
        id: list
        width: scroll.width
        spacing: Style.space(12)

        Line {
          text: strings.t("title")
          font.pixelSize: Style.font.subtitle
          font.bold: true
        }
        Line {
          visible: !root.folders || !root.folders.length
          text: strings.t(root.folders ? "empty" : "unavailable")
          wrapMode: Text.WordWrap
        }

        Repeater {
          model: root.folders || []
          delegate: Column {
            id: row
            required property var modelData
            width: list.width
            spacing: Style.space(4)

            Row {
              width: parent.width
              Line {
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width - toggle.width
                text: row.modelData.path
                font.bold: true
              }
              ToggleSwitch {
                id: toggle
                checked: row.modelData.up
                interactive: !checked || row.modelData.managed
                opacity: interactive ? 1 : 0.45
                onToggled: {
                  Quickshell.execDetached(Model.command(row.modelData))
                  root.close()
                }
              }
            }

            Line {
              visible: row.modelData.up && !row.modelData.managed
              text: strings.t("foreground")
              wrapMode: Text.WordWrap
            }
            Line {
              text: !row.modelData.up ? strings.t(row.modelData.enabled ? "down" : "off")
                : !row.modelData.reporting ? strings.t("unknown")
                : strings.t("stats").arg(I18n.formatNumber(row.modelData.agents))
                  .arg(I18n.formatNumber(row.modelData.merges))
                  .arg(I18n.formatNumber(row.modelData.conflicts))
              color: row.modelData.conflicts || (row.modelData.enabled && !row.modelData.up)
                ? Commons.Color.urgent : Commons.Color.accent
            }

            Repeater {
              model: row.modelData.events.slice(-5).reverse()
              delegate: Line {
                required property var modelData
                text: strings.t(modelData.kind === "merge" ? "merge" : "clash")
                  .arg(modelData.time).arg(modelData.file)
                color: modelData.kind === "conflict" ? Commons.Color.urgent : Commons.Color.popups.text
                font.pixelSize: Style.font.bodySmall
              }
            }
          }
        }
      }
    }
  }
}
