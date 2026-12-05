// Acceptance 11 of docs/modules/06-culling-ui.md: the launch smoke test. It starts tauri-driver
// with KEEPERS_E2E_OPEN set to the generated wedding-mini set and a fresh KEEPERS_DATA_DIR, opens
// a W3C WebDriver session on the debug build of keepers-app, waits for the status bar to read
// "40 frames", presses X on the first frame, and checks that its flag chip reads "reject" and
// that the decision journal holds exactly one more `flag` line.
//
// Plain Node (global fetch), no npm package. Run from the repository root after building the
// window and keepers-app (debug, with the built window embedded:
// cargo build -p keepers-app --features tauri/custom-protocol):  node app/e2e/smoke.test.mjs
// TAURI_DRIVER overrides the tauri-driver binary, KEEPERS_APP the application.

import { spawn } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..')
const FIXTURE = join(REPO, 'tests', 'fixtures', 'gen', 'wedding-mini')
const APP =
  process.env.KEEPERS_APP ??
  join(REPO, 'target', 'debug', process.platform === 'win32' ? 'keepers-app.exe' : 'keepers-app')
const DRIVER_BIN = process.env.TAURI_DRIVER ?? 'tauri-driver'
const DRIVER = 'http://127.0.0.1:4444'
const ELEMENT = 'element-6066-11e4-a52e-4f735466cecf'

const STATUS_BAR = '[data-testid="status-bar"]'
const FIRST_CELL = '[data-testid="cell-0"]'
const FIRST_CHIP = '[data-testid="cell-0"] [data-testid="flag-chip"]'

const sleep = (ms) => new Promise((done) => setTimeout(done, ms))

class SmokeFailure extends Error {}

function fail(message) {
  throw new SmokeFailure(message)
}

// One WebDriver request; the W3C `value` of the answer, or an error naming the request. Creating
// the session starts the app, which takes longer than any other request.
async function webdriver(method, path, body, timeoutMs = 30_000) {
  const response = await fetch(`${DRIVER}${path}`, {
    method,
    headers: body === undefined ? {} : { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(timeoutMs),
  })
  const text = await response.text()
  let parsed
  try {
    parsed = JSON.parse(text)
  } catch {
    throw new Error(`${method} ${path}: answer is not JSON (${response.status}): ${text}`)
  }
  if (!response.ok) {
    const value = parsed?.value ?? {}
    throw new Error(
      `${method} ${path}: ${response.status} ${value.error ?? ''} ${value.message ?? ''}`.trim(),
    )
  }
  return parsed.value
}

// Calls `probe` until it returns something other than undefined, or fails after `ms`.
async function poll(what, ms, probe) {
  const deadline = Date.now() + ms
  let last = 'nothing yet'
  while (Date.now() < deadline) {
    try {
      const value = await probe()
      if (value !== undefined) return value
    } catch (error) {
      if (error instanceof SmokeFailure) throw error
      last = error instanceof Error ? error.message : String(error)
    }
    await sleep(250)
  }
  fail(`${what} within ${ms / 1000} s (last: ${last})`)
}

// The text of the first element matching `selector`, or undefined when there is none.
async function textOf(session, selector) {
  const found = await webdriver('POST', `/session/${session}/element`, {
    using: 'css selector',
    value: selector,
  })
  const id = found?.[ELEMENT]
  if (!id) return undefined
  return String(await webdriver('GET', `/session/${session}/element/${id}/text`))
}

// The `"type":"flag"` lines of the only journal under <data>/decisions (0 before it exists).
function flagLines(data) {
  const folder = join(data, 'decisions')
  if (!existsSync(folder)) return 0
  const journals = readdirSync(folder).filter((name) => name.endsWith('.jsonl'))
  if (journals.length === 0) return 0
  if (journals.length > 1) fail(`expected one journal in ${folder}, found ${journals.join(', ')}`)
  return readFileSync(join(folder, journals[0]), 'utf8')
    .split('\n')
    .filter((line) => line.includes('"type":"flag"')).length
}

async function smoke(session, data) {
  await poll('the status bar reads "40 frames"', 60_000, async () => {
    const text = await textOf(session, STATUS_BAR)
    return text !== undefined && text.includes('40 frames') ? text : undefined
  })
  await poll('the first grid cell appears', 30_000, async () =>
    (await textOf(session, FIRST_CELL)) === undefined ? undefined : true,
  )

  const before = flagLines(data)
  await webdriver('POST', `/session/${session}/actions`, {
    actions: [
      {
        type: 'key',
        id: 'keyboard',
        actions: [
          { type: 'keyDown', value: 'x' },
          { type: 'keyUp', value: 'x' },
        ],
      },
    ],
  })

  await poll('the first frame\'s flag chip reads "reject"', 30_000, async () => {
    const text = await textOf(session, FIRST_CHIP)
    return text !== undefined && text.trim() === 'reject' ? text : undefined
  })

  // The core writes the journal before the window shows the decision.
  const after = await poll('the journal holds a new flag line', 5_000, async () => {
    const lines = flagLines(data)
    return lines > before ? lines : undefined
  })
  if (after !== before + 1) {
    fail(`the journal holds ${after - before} more flag lines, expected exactly 1`)
  }
}

async function main() {
  if (!existsSync(join(FIXTURE, 'truth.toml'))) {
    fail(
      'tests/fixtures/gen/wedding-mini is missing; run the fixture generator: ' +
        'cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1',
    )
  }
  if (!existsSync(APP)) {
    fail(
      `${APP} is missing; build it first: cargo build -p keepers-app --features tauri/custom-protocol`,
    )
  }

  const data = mkdtempSync(join(tmpdir(), 'keepers-e2e-'))
  const driver = spawn(DRIVER_BIN, [], {
    // The webview accepts WebDriver automation only with TAURI_WEBVIEW_AUTOMATION=true; the app
    // inherits it, with the two variables of Keepers, through tauri-driver and WebKitWebDriver.
    env: {
      ...process.env,
      TAURI_WEBVIEW_AUTOMATION: 'true',
      KEEPERS_E2E_OPEN: FIXTURE,
      KEEPERS_DATA_DIR: data,
    },
    stdio: ['ignore', 'inherit', 'inherit'],
  })
  let driverError = null
  driver.on('error', (error) => {
    driverError = error
  })

  let session = null
  try {
    await poll('tauri-driver answers on port 4444', 30_000, async () => {
      if (driverError) fail(`tauri-driver did not start (${DRIVER_BIN}): ${driverError.message}`)
      await webdriver('GET', '/status')
      return true
    })
    const created = await webdriver(
      'POST',
      '/session',
      {
        capabilities: { alwaysMatch: { 'tauri:options': { application: APP } } },
      },
      120_000,
    )
    session = created?.sessionId
    if (!session) fail(`no session id in the answer to POST /session: ${JSON.stringify(created)}`)
    await smoke(session, data)
  } finally {
    if (session) {
      await webdriver('DELETE', `/session/${session}`).catch((error) => {
        console.error(`closing the session failed: ${error.message}`)
      })
    }
    driver.kill()
    try {
      rmSync(data, { recursive: true, force: true })
    } catch {
      // The app may still hold a file for a moment; the folder is temporary.
    }
  }
}

main().then(
  () => {
    console.log('smoke: ok')
    process.exit(0)
  },
  (error) => {
    const message = error instanceof SmokeFailure ? error.message : (error?.stack ?? String(error))
    console.error(`smoke: FAILED: ${message}`)
    process.exit(1)
  },
)
