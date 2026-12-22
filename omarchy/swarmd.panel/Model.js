function count(value) {
  return Number.isSafeInteger(value) && value >= 0
}

function validEvent(event) {
  return event && (event.kind === "merge" || event.kind === "conflict")
    && typeof event.time === "string" && event.time.length <= 32
    && typeof event.file === "string" && event.file.length <= 4096
}

function validFolder(folder) {
  return folder && typeof folder.path === "string" && folder.path.startsWith("/")
    && folder.path.length <= 4096 && !folder.path.includes("\0")
    && typeof folder.up === "boolean" && typeof folder.enabled === "boolean"
    && typeof folder.reporting === "boolean" && typeof folder.managed === "boolean"
    && count(folder.agents) && count(folder.merges) && count(folder.conflicts)
    && Array.isArray(folder.events) && folder.events.every(validEvent)
}

function parse(text) {
  if (!text || text.length > 1048576) return null
  try {
    const folders = JSON.parse(text).folders
    return Array.isArray(folders) && folders.length <= 256 && folders.every(validFolder) ? folders : null
  } catch (_) {
    return null
  }
}

function health(folders) {
  if (!folders) return "unavailable"
  if (folders.some(f => f.conflicts > 0)) return "conflict"
  if (folders.some(f => f.enabled && !f.up)) return "down"
  if (folders.some(f => f.up && !f.reporting)) return "unknown"
  if (folders.some(f => f.up && f.agents > 0)) return "active"
  return "idle"
}

function command(folder) {
  return ["omarchy-launch-terminal", "--dir=/", "-e", "swarmd-folder",
    folder.up ? "off" : "on", folder.path]
}
