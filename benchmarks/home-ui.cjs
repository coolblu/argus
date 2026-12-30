const assert = require("node:assert/strict")
const fs = require("node:fs")
const path = require("node:path")
const test = require("node:test")
const { chromium } = require("playwright")

const origin = "https://argus.invalid"
const web = path.join(__dirname, "../web")
const home = path.join(web, "home")
const read = name => fs.readFileSync(path.join(home, name), "utf8")
const pageHtml = read("index.html").replace('<template id="illustrations"></template>', read("art.svg"))
const types = { ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" }

async function open(browser, errors, init) {
  const page = await browser.newPage({
    viewport: { width: 360, height: 800 }, colorScheme: "light", locale: "en-US",
    reducedMotion: "reduce", serviceWorkers: "block", isMobile: true, hasTouch: true,
  })
  page.setDefaultTimeout(4000)
  page.on("pageerror", error => errors.push(error.message))
  if (init) await page.addInitScript(init)
  await page.route("**/*", route => {
    const request = route.request()
    const url = new URL(request.url())
    const name = url.pathname
    if (url.origin === origin && request.method() === "GET") {
      if (name === "/") return route.fulfill({ contentType: "text/html", body: pageHtml })
      if (name === "/api/home") return route.fulfill({ json: {
        cameras: [], jobs: {}, storage: { state: "paused" }, destination: { choices: 0 },
      } })
      if (name.startsWith("/api/clips/")) {
        return route.fulfill({ json: { clips: [], more: false } })
      }
      const type = types[path.extname(name)]
      if (type && /^\/[a-z]+\.[a-z]+$/.test(name)) {
        return route.fulfill({ contentType: type, path: path.join(name === "/icon.svg" ? web : home, name.slice(1)) })
      }
    }
    errors.push("Unexpected request " + request.method() + " " + name)
    return route.abort()
  })
  await page.goto(origin)
  await page.getByRole("button", { name: "Find cameras" }).waitFor()
  return page
}

async function contrast(button) {
  const [bg, fg] = await button.evaluate(el => {
    const style = getComputedStyle(el)
    return [style.backgroundColor, style.color]
  })
  const luminance = css => {
    const [r, g, b] = css.match(/\d+/g).map(Number).map(n => n / 255)
      .map(c => c < .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4)
    return .2126 * r + .7152 * g + .0722 * b
  }
  const [low, high] = [luminance(bg), luminance(fg)].sort((a, b) => a - b)
  assert((high + .05) / (low + .05) >= 4.5, bg + " and " + fg)
  return bg
}

test("Home keeps appearance local and usable across themes", async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM })
  t.after(() => browser.close())
  const errors = []
  const page = await open(browser, errors)
  const theme = page.getByRole("button", { name: "Appearance" })
  const find = page.getByRole("button", { name: "Find cameras", includeHidden: true })
  const canvas = () => page.locator("html").evaluate(el => getComputedStyle(el).backgroundColor)
  const initialCanvas = await canvas()
  const initial = await contrast(find)
  await theme.click()
  assert(await page.getByRole("radio", { name: "System" }).isChecked())
  await page.emulateMedia({ colorScheme: "dark" })
  await page.waitForFunction(() => getComputedStyle(document.documentElement).colorScheme === "dark")
  await page.getByRole("radio", { name: "Light" }).check()
  const custom = page.getByRole("textbox", { name: "Hex color" })
  await page.getByLabel("Custom", { exact: true }).fill("#872bee")
  assert.equal(await contrast(find), "rgb(135, 43, 238)")
  assert.notEqual(await canvas(), initialCanvas)
  for (const [hex, rgb] of [["#ffffff", "255, 255, 255"], ["#111111", "17, 17, 17"], ["#f0bd25", "240, 189, 37"]]) {
    await custom.fill(hex)
    await custom.press("Tab")
    assert.equal(await contrast(find), "rgb(" + rgb + ")")
  }
  await custom.fill("oops")
  await custom.press("Tab")
  assert.equal(await custom.getAttribute("aria-invalid"), "true")
  await page.keyboard.press("Escape")
  await page.reload()
  await find.waitFor()
  assert.equal(await contrast(find), "rgb(240, 189, 37)")
  assert.equal(await page.locator("html").evaluate(el => getComputedStyle(el).colorScheme), "light")
  const second = await open(browser, errors, () => {
    Object.defineProperty(window, "localStorage", { get() { throw new Error("Storage blocked") } })
  })
  assert.equal(await contrast(second.getByRole("button", { name: "Find cameras" })), initial)
  await second.getByRole("button", { name: "Appearance" }).click()
  await second.getByRole("radio", { name: "Dark" }).check()
  assert.equal(await second.locator("html").evaluate(el => getComputedStyle(el).colorScheme), "dark")
  await page.emulateMedia({ colorScheme: "light" })
  await theme.click()
  await page.getByRole("button", { name: "Reset" }).click()
  assert.equal(await contrast(find), initial)
  assert.equal(await canvas(), initialCanvas)
  await page.keyboard.press("Escape")
  const recordings = page.getByRole("link", { name: "Recordings" })
  await recordings.focus()
  await page.keyboard.press("Enter")
  await page.getByRole("heading", { name: "No recordings yet" }).waitFor()
  assert(await recordings.evaluate(el => document.activeElement === el))
  assert.equal(await page.getByRole("combobox").count(), 0)
  assert.equal(await page.getByRole("button", { name: "Add camera" }).count(), 1)
  await page.route(origin + "/api/clips/**", route =>
    route.fulfill({ status: 500, json: { error: "unknown" } }), { times: 1 })
  await page.reload()
  const retry = page.getByRole("button", { name: "Try again" })
  await retry.waitFor()
  const add = page.getByRole("button", { name: "Add camera" })
  assert.equal(await add.count(), 1)
  await add.click()
  await page.getByRole("dialog").getByRole("button", { name: "Find cameras" }).waitFor()
  await page.keyboard.press("Escape")
  await retry.click()
  await page.getByRole("heading", { name: "No recordings yet" }).waitFor()
  assert.equal(await add.count(), 1)
  assert.deepEqual(errors, [])
})
