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

let browser

test.before(async () => {
  browser = await chromium.launch({executablePath:process.env.CHROMIUM,args:["--autoplay-policy=user-gesture-required"]})
})
test.afterEach(async () => { await Promise.all(browser.contexts().map(context => context.close())) })
test.after(async () => { await browser?.close() })

async function open(errors, init, ring = null, vivint = null, eufy = null) {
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
        ring, vivint, eufy, cameras: [], jobs: {}, storage: { state: "paused" }, destination: { choices: 0 },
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

test("Home keeps appearance local and usable across themes", async () => {
  const errors = []
  const page = await open(errors)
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
  const second = await open(errors, () => {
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

test("An empty local search offers Ring without treating it as a discovered device", async () => {
  const errors = []
  const page = await open(errors)
  let searches = 0
  await page.route(origin + "/api/setup/discover", route => {
    searches++
    return route.fulfill({ json: { cameras: [], partial: false } })
  })
  await page.getByRole("button", { name: "Find cameras", exact: true }).click()
  const dialog = page.getByRole("dialog")
  await dialog.getByRole("button", { name: "Find again", exact: true }).waitFor()
  const ring = dialog.getByRole("button", { name: "Ring", exact: true })
  assert.equal(await ring.count(), 1, "Choose Ring directly after an empty search")
  await ring.click()
  await dialog.getByRole("heading", { name: "Ring", exact: true }).waitFor()
  assert.equal(searches, 1)
  assert.deepEqual(errors, [])
})

test("Only a selected, previewed Ring camera is added to the household", async () => {
  const errors = []
  const ring = { phase: "off", revision: "start", remembered: false }
  const page = await open(errors, null, ring)
  const dialog = page.getByRole("dialog")
  const actions = []
  let added
  const marker = require("node:crypto").randomUUID()
  const choices = [{name:"Porch",source:"ring:first"},{name:"<b>Other</b>",source:"ring:other"}]
  await page.route(origin + "/api/ring", async route => {
    const req = route.request()
    const data = req.postDataJSON()
    actions.push(data.action)
    if (req.method() !== "POST" || req.headers()["x-argus"] !== "1" || data.revision !== ring.revision) errors.push("Wrong request")
    if (data.action === "connect") {
      if (data.login.password !== marker || data.login.remember !== false) errors.push("Wrong sign-in preference")
      if (!data.login.code) {
        ring.revision = "second"
        return route.fulfill({ json: { verify:true, revision:ring.revision } })
      }
      if (data.login.code.length !== 6) errors.push("Missing verification")
      Object.assign(ring,{phase:"ready",revision:"shown"})
    } else if (data.action === "disconnect") {
      Object.assign(ring,{phase:"off",revision:"end"})
    }
    return route.fulfill({ json: {status:ring,cameras:choices} })
  })
  await page.route(origin + "/api/setup/preview", route => {
    const data = route.request().postDataJSON()
    if (data.method !== "ringLive" || data.source !== "shown/ring:first" || data.brand !== "ring" || !data.sample) errors.push("Wrong camera preview")
    actions.push("preview")
    return route.fulfill({
      body:fs.readFileSync(path.join(web,"icon.svg")),contentType:"image/svg+xml",
      headers:{"x-width":"640","x-height":"360","x-codec":"h264","x-frames":"15","x-duration":"90000"},
    })
  })
  await page.route(origin + "/api/cameras", route => {
    added = route.request().postDataJSON()
    actions.push("add")
    return route.fulfill({json:{id:1}})
  })
  const choose = () => page.getByRole("button",{name:"Ring",exact:true}).click()
  await choose()
  await dialog.getByRole("button",{name:/Connect Ring/}).click()
  assert.deepEqual(actions,[])
  assert.equal(await dialog.getByLabel("Stay connected",{exact:true}).isChecked(),false)
  await dialog.getByLabel("Ring email").fill("camera@example.invalid")
  await dialog.getByLabel("Ring password").fill(marker)
  await dialog.getByRole("button",{name:"Sign in",exact:true}).click()
  await dialog.getByLabel("Verification code").fill("0".repeat(6))
  await dialog.getByRole("button",{name:"Verify",exact:true}).click()
  const porch = dialog.getByRole("button",{name:/Porch/})
  await porch.waitFor()
  assert.equal(await dialog.locator("input[type=password], b").count(),0)
  assert.deepEqual(actions,["connect","connect"])
  await porch.click()
  await dialog.locator("#confirm").waitFor()
  assert.equal(added,undefined)
  assert.equal(await dialog.locator("#name").inputValue(),"Porch")
  await dialog.locator("#confirm button").click()
  await dialog.waitFor({state:"hidden"})
  assert.deepEqual(added,{name:"Porch",brand:"ring",method:"ringLive",source:"shown/ring:first",mode:"",device:null})
  assert.deepEqual(actions,["connect","connect","preview","add"])
  const local = await page.evaluate(() => JSON.stringify([location.href,localStorage,sessionStorage,document.body.innerHTML]))
  assert.equal(local.includes(marker) || local.includes("camera@example.invalid"),false)
  await choose()
  await dialog.getByRole("button",{name:"Disconnect Ring",exact:true}).click()
  assert.equal(actions.includes("disconnect"),false)
  await dialog.getByRole("button",{name:"Disconnect",exact:true}).click()
  await dialog.getByRole("button",{name:/Connect Ring/}).waitFor()
  assert.equal(actions.at(-1),"disconnect")
  assert.deepEqual(errors,[])
})

test("A Vivint camera is chosen by its household name after a texted code", async () => {
  const errors = []
  const vivint = { phase: "off", revision: "start", remembered: false }
  const page = await open(errors, null, null, vivint)
  const dialog = page.getByRole("dialog")
  const marker = require("node:crypto").randomUUID()
  const cameras = [{name:"Driveway",source:"vivint:a"},{name:"Side yard",source:"vivint:b"}]
  const logins = []
  let refused = false
  let added
  await page.route(origin + "/api/vivint", route => {
    const data = route.request().postDataJSON()
    if (data.revision !== vivint.revision) errors.push("Wrong revision")
    if (data.action !== "connect") errors.push("Unexpected account change")
    logins.push(data.login)
    if (!data.login.code) {
      vivint.revision = "second"
      return route.fulfill({ json: { verify:true, revision:vivint.revision } })
    }
    if (!refused) {
      refused = true
      return route.fulfill({ status:422, json:{ error:"vivint_login" } })
    }
    Object.assign(vivint,{phase:"ready",revision:"shown",remembered:true})
    return route.fulfill({ json: { status:vivint, cameras } })
  })
  await page.route(origin + "/api/setup/preview", route => {
    const data = route.request().postDataJSON()
    if (data.brand !== "vivint" || data.method !== "vivintLive" || data.source !== "shown/vivint:b") errors.push("Wrong camera preview")
    return route.fulfill({
      body:fs.readFileSync(path.join(web,"icon.svg")),contentType:"image/svg+xml",
      headers:{"x-width":"1920","x-height":"1080","x-codec":"h264","x-frames":"15","x-duration":"90000"},
    })
  })
  await page.route(origin + "/api/cameras", route => {
    added = route.request().postDataJSON()
    return route.fulfill({json:{id:1}})
  })
  await page.getByRole("button",{name:"Vivint",exact:true}).click()
  await dialog.getByText(/alarm stays as it is/).waitFor()
  await dialog.getByRole("button",{name:/Connect Vivint/}).click()
  await dialog.getByLabel("Vivint email").fill("camera@example.invalid")
  await dialog.getByLabel("Vivint password").fill(marker)
  await dialog.getByLabel("Stay connected",{exact:true}).check()
  await dialog.getByRole("button",{name:"Sign in",exact:true}).click()
  const code = dialog.getByLabel("Verification code")
  await code.fill("111111")
  await dialog.getByRole("button",{name:"Verify",exact:true}).click()
  await dialog.getByText(/couldn’t verify/).waitFor()
  await code.fill("222222")
  await dialog.getByRole("button",{name:"Verify",exact:true}).click()
  await dialog.getByRole("button",{name:/Side yard/}).click()
  await dialog.locator("#confirm").waitFor()
  assert.equal(await dialog.locator("#name").inputValue(),"Side yard")
  await dialog.locator("#confirm button").click()
  await dialog.waitFor({state:"hidden"})
  assert.deepEqual(added,{name:"Side yard",brand:"vivint",method:"vivintLive",source:"shown/vivint:b",mode:"",device:null})
  assert.deepEqual(logins.map(l => l.code),["","111111","222222"])
  assert(logins.every(l => l.password === marker && l.remember))
  const local = await page.evaluate(() => JSON.stringify([location.href,localStorage,sessionStorage,document.body.innerHTML]))
  assert.equal(local.includes(marker) || local.includes("camera@example.invalid"),false)
  assert.deepEqual(errors,[])
})

test("eufy cameras are found on the account, never guessed", async () => {
  const errors = []
  const eufy = { phase: "off", revision: "r0", remembered: false }
  const page = await open(errors, null, null, null, eufy)
  const dialog = page.getByRole("dialog")
  const marker = require("node:crypto").randomUUID()
  const picture = fs.readFileSync(path.join(web,"touch.png")).toString("base64")
  const cameras = [
    {name:"Driveway",model:"T8170",kind:"camera",battery:true,hub:null},
    {name:"<b>Side</b>",model:"T8160",kind:"camera",battery:false,hub:"Hallway base"},
  ]
  const replies = [
    [422,{error:"eufy_login"}], [200,{picture,again:false}], [200,{picture,again:true}],
    [200,{verify:true}], [422,{error:"eufy_login"}], [200,{cameras,partial:false}],
  ]
  const logins = []
  let saved
  await page.route(origin + "/api/eufy", route => {
    const data = route.request().postDataJSON()
    if (data.revision !== eufy.revision) errors.push("Wrong revision")
    if (data.action !== "connect") errors.push("Unexpected account change")
    logins.push(data.login)
    const [status,json] = replies.shift()
    if (status === 200) eufy.revision = json.revision = "r" + logins.length
    if (json.cameras) json.status = Object.assign(eufy,{phase:"ready"})
    return route.fulfill({status,json})
  })
  await page.route(origin + "/api/devices", route => {
    if (route.request().method() === "POST") saved = route.request().postDataJSON()
    return route.fulfill({json:saved ? {id:1,devices:[]} : {devices:[]}})
  })
  await page.getByRole("button",{name:"eufy",exact:true}).click()
  await dialog.getByText(/It only reads/).waitFor()
  await dialog.getByRole("button",{name:/Other options/}).click()
  await dialog.getByText("Which device do you have?").waitFor()
  assert.equal(await dialog.getByText(/S340|T8170/).count(),0,"A model is suggested before any is found")
  await dialog.getByRole("button",{name:"Back",exact:true}).click()
  await dialog.getByRole("button",{name:/Connect eufy/}).click()
  const password = dialog.getByLabel("eufy password"), submit = dialog.locator("#accountSubmit")
  assert.equal(await dialog.getByLabel("Country").inputValue(),"US")
  assert(await dialog.getByLabel("Country").locator("option").count() > 200)
  await dialog.getByLabel("eufy email").fill("camera@example.invalid")
  await password.fill("mistyped")
  await submit.click()
  await dialog.getByText(/couldn’t verify/).waitFor()
  assert.equal(await password.inputValue(),"")
  await password.fill(marker)
  await dialog.getByLabel("Country").selectOption("CA")
  await submit.click()
  const letters = dialog.getByLabel("Letters in the picture")
  await letters.waitFor()
  assert(await dialog.locator("#accountImage").evaluate(async el => { await el.decode(); return el.naturalWidth > 0 }))
  assert.equal(await password.isVisible(),false)
  await letters.fill("ab1c")
  await submit.click()
  await dialog.getByText("Not quite. Try this one.").waitFor()
  assert.equal(await letters.inputValue(),"")
  await letters.fill("Xy9z")
  await submit.click()
  const code = dialog.getByLabel("Verification code")
  await code.fill("111111")
  await submit.click()
  await dialog.getByText(/couldn’t verify/).waitFor()
  await code.fill("222222")
  await submit.click()
  await dialog.getByRole("button",{name:/Side.*T8160 · Through Hallway base/}).waitFor()
  assert.equal(await dialog.locator("b, input").count(),0)
  assert.deepEqual(logins.map(l => [l.answer,l.code]),[["",""],["",""],["ab1c",""],["Xy9z",""],["","111111"],["","222222"]])
  assert(logins.slice(1).every(l => l.password === marker && l.country === "CA" && !l.remember))
  await dialog.getByRole("button",{name:/Driveway.*T8170 · Battery · Connects on its own/}).click()
  await dialog.getByRole("button",{name:/Check for a live stream/}).waitFor()
  await dialog.locator("#later").click()
  await dialog.locator("#deviceForm .foot .primary").click()
  await dialog.waitFor({state:"hidden"})
  const {name,brand,model,power} = saved.device
  assert.deepEqual({name,brand,model,power},{name:"Driveway",brand:"eufy",model:"T8170",power:"battery"})
  const local = await page.evaluate(() => JSON.stringify([location.href,localStorage,sessionStorage,document.body.innerHTML]))
  assert.equal(local.includes(marker) || local.includes("camera@example.invalid"),false)
  assert.deepEqual(errors,[])
})

test("Ring keeps account setup private and leaves existing bridges available", async () => {
  const errors = []
  const page = await open(errors)
  await page.getByRole("button",{name:"Ring",exact:true}).click()
  const panel = page.getByRole("dialog")
  await panel.getByText(/recorder owner connects Ring/).waitFor()
  assert.equal(await panel.locator("input[type=password]").count(),0)
  await panel.getByRole("button",{name:/Wired Doorbell Plus/}).click()
  await panel.getByRole("button",{name:/Use an existing bridge/}).waitFor()
  assert.deepEqual(errors,[])
})

test("Closing a Ring challenge clears the form and does not retry a refused connection", async () => {
  const errors = []
  const ring = {phase:"off",revision:"before",remembered:false}
  const page = await open(errors,null,ring)
  const panel = page.getByRole("dialog")
  const marker = require("node:crypto").randomUUID()
  let submitted = 0
  await page.route(origin+"/api/ring",route=>{
    submitted++
    if (submitted===1) return route.fulfill({json:{revision:"after",verify:true}})
    return route.fulfill({status:422,json:{error:"ring_blocked"}})
  })
  await page.getByRole("button",{name:"Ring",exact:true}).click()
  async function submit() {
    await panel.getByRole("button",{name:/Connect Ring/}).click()
    assert.equal((await panel.getByLabel("Ring password").inputValue()).length,0)
    await panel.getByLabel("Ring email").fill("test@example.invalid")
    await panel.getByLabel("Ring password").fill(marker)
    await panel.getByRole("button",{name:"Sign in",exact:true}).click()
  }
  await submit()
  await panel.getByLabel("Verification code").waitFor()
  await panel.getByRole("button",{name:"Back"}).click()
  assert.equal(await panel.locator("input").count(),0)
  await submit()
  await panel.getByText(/Ring declined/).waitFor()
  assert.equal((await panel.getByLabel("Ring password").inputValue()).length,0)
  assert.equal(submitted,2)
  assert.deepEqual(errors,[])
})


test("Ring can refresh a shared camera list without another sign-in or preview", async () => {
  const errors = []
  const ring = { phase: "ready", revision: "linked", remembered: true }
  const page = await open(errors, null, ring)
  const dialog = page.getByRole("dialog")
  const camera = { name: "Porch", source: "ring:first" }
  const actions = []
  await page.route(origin + "/api/ring", route => {
    actions.push(route.request().postDataJSON())
    const cameras = actions.length > 2 ? [camera] : []
    return route.fulfill({ json: { status: ring, cameras, partial: [1, 3].includes(actions.length) } })
  })
  await page.getByRole("button", { name: "Ring", exact: true }).click()
  await dialog.getByRole("button", { name: /Choose cameras/ }).click()
  await dialog.getByRole("heading", { name: "Ring cameras" }).waitFor()
  const retry = dialog.getByRole("button", { name: "Try again", exact: true })
  assert.equal(await dialog.getByText(/shared cameras/i).count(), 1, "Show a failed shared lookup even when there are no owned devices")
  assert.equal(await dialog.getByText(/No cameras found/).count(), 0)
  await retry.click()
  await dialog.getByText(/No cameras found/).waitFor()
  await retry.click()
  await dialog.getByRole("button", { name: /Porch/ }).waitFor()
  assert.equal(await dialog.getByText(/shared cameras/i).count(), 1)
  await retry.click()
  await dialog.getByText(/Choose a camera to preview/).waitFor()
  assert.equal(await dialog.getByRole("button", { name: /Porch/ }).count(), 1)
  assert.equal(await retry.count(), 0)
  assert.deepEqual(actions, Array(4).fill({ action: "cameras", revision: "linked" }))
  assert.deepEqual(errors, [])
})

test("A second session changing the Ring account invalidates an open picker", async () => {
  const errors = []
  const ring = { phase: "ready", revision: "first", remembered: true }
  const page = await open(errors, null, ring)
  const dialog = page.getByRole("dialog")
  const actions = []
  await page.route(origin + "/api/ring", route => {
    const request = route.request().postDataJSON()
    actions.push(request)
    if (request.revision !== ring.revision) {
      return route.fulfill({ status: 409, json: { error: "ring_changed" } })
    }
    const cameras = ring.revision === "first" ? [] : [{ name: "Second home", source: "ring:other" }]
    return route.fulfill({ json: { status: ring, cameras, partial: false } })
  })
  await page.getByRole("button", { name: "Ring", exact: true }).click()
  await dialog.getByRole("button", { name: /Choose cameras/ }).click()
  const retry = dialog.getByRole("button", { name: "Try again", exact: true })
  await retry.waitFor()
  ring.revision = "second"
  const refreshed = page.waitForResponse(origin + "/api/home")
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")))
  await (await refreshed).finished()
  await retry.click()
  await dialog.getByText(/Ring setup changed|Second home/).first().waitFor()
  assert.deepEqual(actions, Array(2).fill({ action: "cameras", revision: "first" }))
  assert.equal(await dialog.getByText("Second home").count(), 0)
  await dialog.getByRole("button", { name: /Choose cameras/ }).click()
  await dialog.getByRole("button", { name: /Second home/ }).waitFor()
  assert.deepEqual(actions.at(-1), { action: "cameras", revision: "second" })
  assert.deepEqual(errors, [])
})

test("Changing filters keeps the native date and camera fields aligned and clearable on phones", async () => {
  const errors = []
  const page = await open(errors)
  const camera = {id:1,name:"Garden gate",brand:"other",method:"files",count:1}
  const clip = {id:1,camera:1,saved:Date.UTC(2025, 3, 8, 12),duration:90000,origin:"capture"}
  await page.route(origin + "/api/home", route => route.fulfill({json:{
    cameras:[camera],jobs:{},storage:{state:"ready"},destination:{choices:1},
  }}))
  await page.route(origin + "/api/clips/**", route => {
    const [, , , ,from,until] = new URL(route.request().url()).pathname.split("/")
    return route.fulfill({json:{clips:+from <= clip.saved && clip.saved < +until ? [clip] : [],more:false}})
  })
  await page.route(origin + "/api/poster/1", route => route.fulfill({contentType:"image/svg+xml",
    body:'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="9"/>'}))
  await page.goto(origin + "/#recordings")
  await page.reload()
  const cameraField = page.locator("#filter")
  const date = page.locator("#date")
  const clear = page.getByRole("button", {name:"Clear filters"})
  await page.locator(".clip").waitFor()
  for (const width of [402,320,375,430,768]) {
    await page.setViewportSize({width,height:740})
    const initial = await date.boundingBox()
    await cameraField.selectOption("1")
    await clear.waitFor()
    const selected = await date.boundingBox()
    assert(Math.abs(initial.width - selected.width) < 1, "Reset must not squeeze the date field at " + width)
    await date.fill("2025-04-08")
    await page.locator(".clip").waitFor()
    const bounds = await Promise.all([cameraField,date,clear].map(c => c.boundingBox()))
    for (const [i,a] of bounds.entries()) {
      assert(a.x >= 0 && a.x + a.width <= width + 1 && a.height >= 44)
      for (const b of bounds.slice(i+1)) {
        assert(a.x+a.width <= b.x || b.x+b.width <= a.x || a.y+a.height <= b.y || b.y+b.height <= a.y)
      }
    }
    if (width >= 375) {
      assert.equal(bounds[0].y, bounds[1].y)
      assert.equal(bounds[0].height, bounds[1].height)
    }
    await date.fill("2025-04-09")
    await page.locator("#results .blank").waitFor()
    await clear.tap()
    await page.locator(".clip").waitFor()
    assert.equal(await cameraField.inputValue(), "0")
    assert.equal(await date.inputValue(), "")
  }
  assert.deepEqual(errors, [])
})

test("Ring opens a muted, session-bound viewer and closes only this phone's view", async () => {
  const errors = []
  const page = await open(errors, () => {
    window.microphoneRequests = 0
    navigator.mediaDevices.getUserMedia = async () => { window.microphoneRequests++; throw Error("Microphone") }
  })
  const camera = {id:3,name:"Garden gate",brand:"ring",method:"ringLive",count:1,
    latest:{id:49,saved:Date.now()-300000,duration:900000}}
  await page.route(origin + "/api/poster/49",route => route.fulfill({
    contentType:"image/svg+xml",body:'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="9"/>',
  }))
  const jobs = {}
  const actions = []
  await page.route(origin + "/api/home", route => route.fulfill({json:{
    cameras:[camera],jobs,storage:{state:"ready",available:5e9,limit:1e10},destination:{choices:1},now:Date.now(),
  }}))
  await page.route(origin + "/api/cameras/3/**", route => {
    const req = route.request()
    const path = new URL(req.url()).pathname.split("/").at(-1)
    if (req.method() === "GET") return route.fulfill({status:204})
    const data = req.postDataJSON()
    if (path === "view") {
      if (data.session !== 18 || data.viewer !== actions[0][1].viewer || data.after !== 0) errors.push("Wrong viewer")
      return route.fulfill({status:204})
    }
    actions.push([path,data])
    if (path === "start") {
      jobs[3] = {session:18,phase:"connecting",watch:true,seconds:data.seconds,saved:0,groups:0,live:true}
      return route.fulfill({json:jobs[3]})
    }
    if (path === "stop") return route.fulfill({status:202})
    errors.push("Unexpected action " + path)
    return route.abort()
  })
  await page.reload()
  const cover = page.locator(".camera .thumb")
  await cover.locator("img").waitFor()
  assert.deepEqual(actions, [])
  await cover.tap()
  await page.waitForFunction(() => document.querySelector("dialog[open] video"))
  assert.equal(actions[0]?.[0], "start", "tapping a saved Ring poster opens the live feed")
  const panel = page.getByRole("dialog")
  await panel.locator("video").waitFor()
  const {viewer,watch,seconds} = actions[0][1]
  assert.equal(seconds,600,"A direct Ring session should allow the full Live View window")
  assert(watch && viewer)
  assert(await panel.locator("video").evaluate(v => v.muted && v.playsInline))
  for (const size of [[320,568],[430,800],[740,320]]) {
    await page.setViewportSize({width:size[0],height:size[1]})
    for (const name of ["Sound","Talk","Record","End view"]) {
      const b = await panel.getByRole("button",{name,exact:true}).boundingBox()
      assert(b && b.width >= 44 && b.height >= 44 && b.x >= 0 && b.y >= 0 && b.x+b.width <= size[0]+1 && b.y+b.height <= size[1]+1,name + " at " + size)
    }
  }
  const stopped = page.waitForRequest(origin + "/api/cameras/3/stop")
  await panel.getByRole("button",{name:"End view"}).tap()
  await stopped
  assert.deepEqual(actions.slice(1),[["stop",{session:18,viewer}]])
  assert.equal(await page.evaluate(() => window.microphoneRequests),0)
  assert.deepEqual(errors,[])
})

async function cameraSample(page,t,side=64,codec="avc1.42E01E,opus") {
  const sample = await page.evaluate(async ({codec,side}) => {
    const mimeType = `video/mp4;codecs="${codec}"`
    if (!window.MediaRecorder?.isTypeSupported(mimeType) || !window.MediaSource?.isTypeSupported(mimeType)) return null
    const canvas = document.createElement("canvas")
    canvas.width = canvas.height = side
    const pen = canvas.getContext("2d")
    const stream = canvas.captureStream(15)
    const audio = new AudioContext({sampleRate:48000})
    const silent = audio.createMediaStreamDestination()
    const quiet = audio.createConstantSource()
    quiet.offset.value = 0
    quiet.connect(silent)
    quiet.start()
    stream.addTrack(silent.stream.getAudioTracks()[0])
    try {
      await audio.resume()
      const recorder = new MediaRecorder(stream, {mimeType})
      const recorded = new Promise((resolve, reject) => {
        const chunks = []
        recorder.ondataavailable = event => chunks.push(event.data)
        recorder.onstop = () => resolve(new Blob(chunks))
        recorder.onerror = reject
      })
      recorder.start()
      for (let i = 0; i < 14; i++) {
        pen.fillStyle = i%2 ? "blue" : "gray"
        pen.fillRect(0,0,side,side)
        await new Promise(done => setTimeout(done,67))
      }
      recorder.stop()
      return Array.from(new Uint8Array(await (await recorded).arrayBuffer()))
    } finally {
      for (const track of stream.getTracks()) track.stop()
      await audio.close()
    }
  }, {codec,side})
  if (!sample) {
    t.skip("This Chromium needs MP4 recording and H.264/Opus playback")
    return
  }
  const body = Buffer.from(sample)
  assert(body.includes("avc1") && body.includes("Opus") && body.includes("moof"))
  return {codec,body}
}

test("Only direct Ring offers a shared recording until stopped and leaving keeps it running", async () => {
  const errors = []
  const page = await open(errors)
  const cameras = [
    {id:2,name:"Porch",brand:"ring",method:"ringLive",count:0},
    {id:3,name:"Relay",brand:"ring",method:"bridge",count:0},
  ]
  const jobs = {}
  const changes = []
  await page.route(origin + "/api/home", route => route.fulfill({json:{
    cameras,jobs,storage:{state:"ready",available:5e9,limit:1e10},destination:{choices:1},now:Date.now(),
  }}))
  await page.route(origin + "/api/cameras/2/**", route => {
    const path = new URL(route.request().url()).pathname.split("/").at(-1)
    const request = route.request().postDataJSON()
    if (path === "view") return route.fulfill({status:204})
    changes.push([path,request])
    if (path === "start") {
      jobs[2] = {session:7,phase:"recording",watch:false,seconds:0,saved:0,groups:0,live:true}
      return route.fulfill({json:jobs[2]})
    }
    if (path !== "stop") errors.push("Unexpected action " + path)
    return route.fulfill({status:202})
  })
  await page.reload()
  const button = id => page.locator('[data-do="record"][data-id="'+id+'"]')
  await button(3).tap()
  const choice = page.locator("#length")
  await choice.waitFor()
  assert.equal(await choice.locator('[value="0"]').count(),0)
  await page.keyboard.press("Escape")
  await button(2).tap()
  await choice.waitFor()
  assert.equal(await choice.inputValue(),"30")
  assert.equal(await choice.locator('[value="0"]').count(),1)
  await choice.selectOption("0")
  await page.locator("#continuous").waitFor()
  assert.match(await page.locator("#continuous").innerText(),/Ring motion alerts/)
  await page.locator("#start button").tap()
  await page.locator("#leave").waitFor()
  const [action,request] = changes[0]
  assert.equal(action,"start")
  assert.equal(request.seconds,0)
  assert.equal(request.watch,false)
  assert(request.viewer)
  const leave = page.waitForRequest(origin + "/api/cameras/2/stop")
  await page.locator("#leave").tap()
  await leave
  assert.deepEqual(changes[1],["stop",{session:7,viewer:request.viewer}])
  const stop = page.waitForRequest(origin + "/api/cameras/2/stop")
  await page.locator('[data-do="stop"][data-id="2"]').tap()
  await stop
  assert.deepEqual(changes.slice(2),[["stop",{session:7}]])
  assert.deepEqual(errors,[])
})

test("A warm Ring join plays the start response before the next live part arrives", async t => {
  const errors = []
  const page = await open(errors)
  const sample = await cameraSample(page,t)
  if (!sample) return
  const {body,codec} = sample
  const camera = {id:2,name:"Porch",brand:"ring",method:"ringLive",count:0}
  const job = {session:6,phase:"recording",watch:false,seconds:0,live:true,groups:10,saved:1}
  let viewer, starts = 0, after
  await page.route(origin + "/api/home", route => route.fulfill({json:{
    cameras:[camera],jobs:{2:job},storage:{state:"ready",available:5e9,limit:1e10},destination:{choices:1},now:Date.now(),
  }}))
  await page.route(origin + "/api/cameras/2/**", route => {
    const req = route.request()
    const path = new URL(req.url()).pathname.split("/").at(-1)
    const data = req.postDataJSON()
    if (path === "start" && data.watch) {
      starts++
      viewer = data.viewer
      if (req.headers().accept !== "video/mp4") return route.fulfill({json:job})
      return route.fulfill({body,contentType:"video/mp4",headers:{
        "x-job":JSON.stringify(job),"x-codec":codec,"x-sync":"1","x-part":"44","x-audio":"1","x-talk":"ready",
      }})
    }
    if (!viewer || data.session !== 6 || data.viewer !== viewer) errors.push("Wrong viewer")
    if (path === "stop") return route.fulfill({status:202})
    if (path !== "view" || data.output) errors.push("Unexpected fallback")
    after = data.after
    return route.fulfill({status:204})
  })
  await page.reload()
  const seen = page.waitForResponse(r => r.url().endsWith("/view") && r.request().method() === "POST")
  await page.locator(".camera .thumb").tap()
  await seen
  assert.equal(after,44,"The first poll must follow the last frame in the start response")
  await page.waitForFunction(() => document.querySelector("#live")?.currentTime > .1)
  assert(await page.locator("#live").evaluate(v => v.muted && v.videoWidth === 64))
  assert.equal(starts,1)
  const leave = page.waitForRequest(origin + "/api/cameras/2/stop")
  await page.locator("#leave").tap()
  await leave
  assert.deepEqual(errors,[])
})

test("A tap plays a saved clip with sound when the phone blocks autoplay", async t => {
  const errors = []
  const page = await open(errors)
  const sample = await cameraSample(page,t)
  if (!sample) return
  const clip = {id:1,camera:2,saved:Date.now(),duration:90000,origin:"capture",
    width:64,height:64,codec:"h264",depth:8,bytes:sample.body.length}
  await page.route(origin + "/api/home", route => route.fulfill({json:{
    cameras:[{id:2,name:"Doorbell",brand:"ring",method:"ringLive",count:1}],
    jobs:{},storage:{state:"ready"},destination:{choices:1},
  }}))
  await page.route(origin + "/api/clips/**", route => route.fulfill({json:{clips:[clip],more:false}}))
  await page.route(origin + "/api/poster/1", route => route.fulfill({status:204}))
  await page.route(origin + "/api/media/1", route => route.fulfill({contentType:"video/mp4",body:sample.body}))
  await page.reload()
  await page.getByRole("link",{name:"Recordings"}).tap()
  await page.locator(".clip").tap()
  await page.waitForFunction(() => document.querySelector("#movie")?.currentTime > 0)
  assert(await page.locator("#movie").evaluate(v => !v.muted && v.controls && !v.error))
  assert.deepEqual(errors,[])
})

test("Live View keeps one player during an audio gap and a missing video segment", async t => {
  const errors = []
  const page = await open(errors, () => {
    window.streamLoads = 0
    document.addEventListener("loadstart", e => {
      if (e.target.id === "live") window.streamLoads++
    }, true)
  })
  const sample = await cameraSample(page,t)
  if (!sample) return
  const {codec,body} = sample
  const camera = {id:2,name:"Doorbell",brand:"ring",method:"ringLive",count:0}
  const jobs = {}
  let allow = 1, viewer, reached = 0
  await page.route(origin + "/api/home", route => route.fulfill({json:{
    cameras:[camera],jobs,storage:{state:"ready",available:5e9,limit:1e10},destination:{choices:1},now:Date.now(),
  }}))
  await page.route(origin + "/api/cameras/2/**", async route => {
    const req = route.request()
    const action = new URL(req.url()).pathname.split("/").at(-1)
    const data = req.postDataJSON()
    if (action === "start" && data.watch) {
      viewer = data.viewer
      jobs[2] = {session:5,phase:"viewing",watch:true,seconds:600,saved:0,groups:1,live:true}
      return route.fulfill({json:jobs[2]})
    }
    if (data.session !== 5 || data.viewer !== viewer) errors.push("Wrong viewer")
    if (action === "stop") return route.fulfill({status:202})
    if (action !== "view" || data.output) {
      errors.push("Unexpected request or fallback")
      return route.fulfill({status:409})
    }
    reached = data.after
    if (reached >= allow) return route.fulfill({status:204})
    const part = reached === 2 ? 4 : reached + 1
    return route.fulfill({body,contentType:"video/mp4",headers:{
      "x-part":String(part),"x-codec":codec,"x-sync":"1","x-audio":part===2 ? "0" : "1",
    }})
  })
  const advance = async part => {
    const next = page.waitForRequest(r => r.url().endsWith("/view") && r.postDataJSON().after === part)
    allow = part
    await next
  }
  await page.reload()
  await page.getByRole("button",{name:"Live view",exact:true}).first().tap()
  await page.locator("#liveStatus.active").waitFor()
  const live = page.locator("#live")
  const sound = page.locator("#listen")
  await sound.tap()
  assert(await live.evaluate(v => !v.muted))
  await advance(2)
  await sound.tap()
  assert(await live.evaluate(v => v.muted))
  await sound.tap()
  assert(await live.evaluate(v => !v.muted))
  const endOfGap = await live.evaluate(v => v.buffered.end(v.buffered.length - 1))
  await advance(4)
  assert.equal(await page.evaluate(() => window.streamLoads),1)
  await page.waitForFunction(end => document.querySelector("#live").currentTime > end, endOfGap)
  assert.equal(await page.evaluate(() => window.streamLoads),1)
  assert.equal(reached,4)
  assert(await live.evaluate(v => !v.muted))
  assert(await live.evaluate(v => !v.error && v.videoWidth === 64))
  const end = page.waitForRequest(origin + "/api/cameras/2/stop")
  await page.locator("#leave").tap()
  await end
  assert.deepEqual(errors,[])
})

test("A live H.264 quality change drains queued video and falls back if the browser cannot switch", async t => {
  const errors = []
  const page = await open(errors, () => {
    window.loads = 0
    document.addEventListener("loadstart",e=>{if(e.target.id==="live") window.loads++},true)
  })
  if (!await page.evaluate(()=>typeof window.SourceBuffer?.prototype.changeType === "function")) {
    t.skip("This browser needs SourceBuffer.changeType for in-place changes")
    return
  }
  const small = await cameraSample(page,t)
  const large = await cameraSample(page,t,128,"avc1.42E01F,opus")
  if (!small || !large) return
  const camera = {id:2,name:"Gate",brand:"ring",method:"ringLive",count:0}
  const job = {session:8,phase:"recording",watch:false,seconds:0,live:true,groups:10,saved:1}
  let allow=1,viewer
  await page.route(origin+"/api/home",r=>r.fulfill({json:{
    cameras:[camera],jobs:{2:job},storage:{state:"ready",available:5e9,limit:1e10},destination:{choices:1},now:Date.now(),
  }}))
  await page.route(origin+"/api/cameras/2/**",r=>{
    const req = r.request()
    const action = new URL(req.url()).pathname.split("/").at(-1)
    const data = req.postDataJSON()
    if (action==="start" && data.watch) {
      viewer=data.viewer
      return r.fulfill({json:job})
    }
    if (data.session!==8 || data.viewer!==viewer) errors.push("Wrong viewer")
    if (action==="stop") return r.fulfill({status:202})
    if (action!=="view" || data.output) {
      errors.push("Unexpected fallback")
      return r.fulfill({status:409})
    }
    if (data.after>=allow) return r.fulfill({status:204})
    const {body,codec} = data.after===1 ? large : small
    return r.fulfill({body,contentType:"video/mp4",headers:{
      "x-part":String(data.after+1),"x-codec":codec,"x-sync":"1","x-audio":"1",
    }})
  })
  await page.reload()
  await page.locator(".camera .thumb").tap()
  const video=page.locator("#live")
  await page.waitForFunction(()=>document.querySelector("#live")?.currentTime>.56)
  const before=await video.evaluate(v=>({src:v.src,end:v.buffered.end(v.buffered.length-1)}))
  allow=2
  await page.waitForFunction(()=>document.querySelector("#live")?.videoWidth===128)
  const after=await video.evaluate(v=>({same:v.currentTime>.75,src:v.src,end:v.buffered.end(v.buffered.length-1),loads:window.loads}))
  assert.equal(after.loads,1,"Switching quality discarded the previous media source")
  assert.equal(after.src,before.src)
  assert(after.same && after.end>before.end+.5)
  await page.evaluate(()=>{SourceBuffer.prototype.changeType=()=>{throw new DOMException("Unsupported","NotSupportedError")}})
  allow=3
  await page.waitForFunction(()=>document.querySelector("#live")?.videoWidth===64 && window.loads===2)
  assert(await video.evaluate(v=>v.muted && !v.error))
  const leave = page.waitForRequest(origin + "/api/cameras/2/stop")
  await page.locator("#leave").tap()
  await leave
  assert.deepEqual(errors,[])
})

test("A camera keeps its last decoded preview and controls through slow and failed updates",async()=>{
  const errors=[]
  const page=await open(errors)
  let resume
  const pending = new Promise(resolve=>{resume=resolve})
  const now=Date.now()
  const camera={id:1,name:"Gate",brand:"ring",method:"ringLive",count:10,latest:{id:10,saved:now,duration:180000}}
  const job={session:12,phase:"recording",live:true,seconds:0,watch:false,groups:10,last_group_ms:now}
  await page.route(origin+"/api/home",route=>route.fulfill({json:{
    now,cameras:[camera],jobs:{1:job},storage:{state:"ready",limit:1e10,available:5e9},destination:{choices:1},
  }}))
  await page.route(origin+"/api/poster/*",async route=>{
    const id=Number(route.request().url().split("/").at(-1))
    if(id===11) await pending
    if(id===12) return route.fulfill({status:404})
    return route.fulfill({contentType:"image/svg+xml",body:'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="9"><rect width="16" height="9" fill="navy"/></svg>'})
  })
  await page.reload()
  const current=id=>page.waitForFunction(id=>{
    const images=document.querySelectorAll(".camera .thumb img")
    return images.length===1 && images[0].naturalWidth>0 && images[0].src.endsWith("/"+id)
  },id)
  const advance=id=>{
    camera.latest={...camera.latest,id,saved:now+id*100}
    camera.count++
    job.groups++
    return page.waitForRequest(origin+"/api/poster/"+id)
  }
  await current(10)
  const entry=page.locator(".camera .thumb")
  await entry.focus()
  const handle=await entry.elementHandle()
  const visible=()=>page.evaluate(()=>[...document.querySelectorAll(".camera .thumb img")].some(el=>el.naturalWidth>0&&getComputedStyle(el).opacity==="1"))
  try {
    await advance(11)
    assert(await visible(),"previous frame disappeared before the replacement decoded")
    assert(await handle.evaluate(el=>el===document.activeElement&&el.isConnected))
  } finally {
    resume()
  }
  await current(11)
  await advance(12)
  await current(11)
  await advance(13)
  await current(13)
  assert(await handle.evaluate(el=>el===document.activeElement&&el.isConnected))
  assert.deepEqual(errors,[])
})

test("A continuous camera shows one timeline and reports a delayed save even without a job change",async()=>{
  const errors=[]
  const page=await open(errors)
  const last=Date.now()
  let now=last+1500
  const camera={id:2,name:"Entry",brand:"ring",method:"ringLive",count:4300}
  const job={session:7,phase:"recording",live:true,seconds:0,watch:false,groups:507,recorded:900000,last_group_ms:last,interruptions:0}
  await page.route(origin+"/api/home",route=>route.fulfill({json:{
    now,cameras:[camera],jobs:{2:job},storage:{state:"ready",limit:1e10,available:5e9},destination:{choices:1},
  }}))
  await page.reload()
  const card=page.locator("[data-card='2']")
  const review=card.locator("[data-do=review]")
  await review.waitFor()
  assert.equal((await review.innerText()).trim(),"Timeline")
  const notice=card.getByRole("status")
  assert.equal(await notice.count(),0)
  now=last+8000
  await notice.waitFor()
  assert.equal((await notice.innerText()).trim(),"Saving delayed")
  job.last_group_ms=now
  job.interruptions=1
  await notice.waitFor({state:"detached"})
  assert.equal((await review.innerText()).trim(),"Review gaps")
  assert(await card.locator("[data-do=stop]").isVisible())
  await review.click()
  await page.locator("#filter").waitFor()
  assert.equal(await page.locator("#filter").inputValue(),"2")
  assert.deepEqual(errors,[])
})

test("Switching cameras keeps the recording and releases only the previous viewer", async () => {
  const errors = []
  const page = await open(errors, () => {
    Object.defineProperty(window, "MediaSource", {value:undefined})
    Object.defineProperty(window, "ManagedMediaSource", {value:undefined})
    HTMLMediaElement.prototype.canPlayType = () => ""
  })
  const cameras = ["Garden", "Patio", "Archive"].map((name,i) => ({
    id:i+1, name, brand:"ring", method:i===2 ? "files" : "ringLive", count:0,
  }))
  const jobs = {}
  let shown, pulse
  const picture = new Promise(resolve => { shown = resolve })
  const heartbeat = new Promise(resolve => { pulse = resolve })
  const started = [], left = []
  await page.route(origin + "/api/home", route => route.fulfill({json:{
    cameras,jobs,storage:{state:"ready",available:5e9,limit:1e10},destination:{choices:1},now:Date.now(),
  }}))
  await page.route(origin + "/api/cameras/**", async route => {
    const req = route.request()
    const [, , , id, path] = new URL(req.url()).pathname.split("/")
    if (req.method() !== "POST") {
      errors.push(path)
      return route.abort()
    }
    const data = req.postDataJSON()
    if (path === "view") {
      if (data.output !== "still" || data.after) return route.fulfill({status:204})
      pulse(data)
      await picture
      return route.fulfill({headers:{"x-part":"1"},contentType:"image/svg+xml",body:'<svg width="20" height="10" xmlns="http://www.w3.org/2000/svg"><rect width="20" height="10"/></svg>' })
    }
    if (path === "start") {
      started.push(data)
      jobs[id] = {session:+id+10,phase:id==="1"?"recording":"viewing",watch:id!=="1",seconds:600,saved:0,groups:1,live:true}
      return route.fulfill({json:jobs[id]})
    }
    if (path === "stop") {
      left.push(data)
      return route.fulfill({status:202})
    }
    errors.push(path)
    return route.abort()
  })
  await page.reload()
  const incoming = page.waitForRequest(origin+"/api/cameras/1/view")
  await page.getByRole("button", {name:"Live view",exact:true}).first().tap()
  await incoming
  const panel = page.getByRole("dialog")
  assert(await panel.locator("#still").isHidden())
  assert.equal(await panel.locator("#liveStatus.active").count(),0)
  shown()
  await panel.locator("#still").waitFor()
  assert.equal(await panel.locator("#still").evaluate(i=>i.naturalWidth),20)
  assert.deepEqual(await heartbeat,{session:11,viewer:started[0].viewer,after:0,output:"still"})
  const choose = panel.getByRole("combobox",{name:"Switch camera"})
  assert.deepEqual(await choose.locator("option").allTextContents(),["Garden","Patio"])
  const released = page.waitForResponse(origin+"/api/cameras/1/stop")
  await choose.selectOption("2")
  await released
  assert.equal(await choose.inputValue(),"2")
  assert.equal(started.length,2)
  const exited = page.waitForResponse(origin+"/api/cameras/2/stop")
  await panel.getByRole("button",{name:"End view"}).tap()
  await exited
  assert.deepEqual(left,[{session:11,viewer:started[0].viewer},{session:12,viewer:started[1].viewer}])
  assert.deepEqual(errors,[])
})

test("Local motion expires per camera and only marked recordings offer a jump", async t => {
  const errors = []
  const page = await open(errors)
  const sample = await cameraSample(page,t)
  if (!sample) return
  const now = Date.UTC(2025,5,3,14)
  const clips = [1,2].map(id => ({id,camera:id,origin:"capture",saved:now-id*5000,duration:90000,
    width:64,height:64,depth:8,codec:"h264",bytes:sample.body.length}))
  clips[0].motion = [[45000,72000]]
  const cameras = clips.map(latest => ({id:latest.id,brand:"ring",name:"View "+latest.id,
    method:"ringLive",count:1,latest}))
  const jobs = {1:{phase:"recording",session:7,last_motion_ms:now-3000},
    2:{phase:"recording",session:8,last_motion_ms:now-30000}}
  let clock = now
  await page.route(origin + "/api/home",r => r.fulfill({json:{cameras,jobs,now:clock,
    storage:{state:"ready",available:2e9,limit:6e9},destination:{choices:1}}}))
  await page.route(origin + "/api/clips/**",r => r.fulfill({json:{clips,more:false}}))
  await page.route(origin + "/api/poster/*",r => r.fulfill({status:204}))
  await page.route(origin + "/api/media/*",r => {
    const start = r.request().headers().range?.match(/^bytes=(\d+)-$/)?.[1]
    const headers = {"Accept-Ranges":"bytes"}
    const bytes = sample.body
    if (start) headers["Content-Range"] = `bytes ${start}-${bytes.length-1}/${bytes.length}`
    return r.fulfill({status:start ? 206 : 200,headers,contentType:"video/mp4",body:bytes.subarray(+start||0)})
  })
  await page.reload()
  await page.locator('[data-card="1"]').waitFor()
  assert.equal(await page.locator('.camera .motion-tag').count(),1)
  assert.equal(await page.locator('[data-card="1"] .motion-tag').innerText(),"Motion")
  clock += 30000
  await page.locator(".camera .motion-tag").waitFor({state:"detached"})
  await page.getByRole("link",{name:"Recordings"}).tap()
  await page.locator(".clip").first().waitFor()
  assert.equal(await page.locator(".clip .motion-tag").count(),1)
  for (const width of [320,390,768]) {
    await page.setViewportSize({width,height:720})
    const tag = await page.locator(".clip .motion-tag").boundingBox()
    const play = await page.locator(".clip .play").first().boundingBox()
    assert(tag.y+tag.height <= play.y || tag.x+tag.width <= play.x)
    assert(await page.evaluate(()=>document.documentElement.scrollWidth <= innerWidth))
  }
  await page.locator(".clip").last().tap()
  await page.locator("#movie").waitFor()
  assert.equal(await page.locator(".motion-jumps").count(),0)
  await page.keyboard.press("Escape")
  await page.setViewportSize({width:320,height:720})
  await page.locator(".clip").first().tap()
  await page.waitForFunction(()=>document.querySelector("#movie")?.readyState>=2)
  const movie = page.locator("#movie")
  await movie.evaluate(v => {
    v.pause()
    v.addEventListener("seeking",()=>{v.dataset.sought=v.currentTime},{once:true})
  })
  const jump = page.getByRole("button",{name:"Play motion at 0:00.5"})
  await jump.tap()
  await page.waitForFunction(()=>document.querySelector("#movie")?.dataset.sought)
  assert(await movie.evaluate(v=>Math.abs(Number(v.dataset.sought)-0.5)<0.05 && !v.paused && !v.error))
  assert.deepEqual(errors,[])
})

test("Recordings completes a day across pages without loading older days or losing markers",async()=>{
  const errors=[]
  const page=await open(errors)
  const start=new Date(2026,2,8,12).getTime()
  const camera={id:1,name:"Entry",brand:"ring",method:"ringLive",count:1609}
  const rows=Array.from({length:1609},(_,n)=>({
    id:1609-n,camera:1,origin:"capture",sequence:4,duration:180000,
    saved:n===1608 ? start-24*3600000 : start-n*2000,
    motion:[180,700,1440].includes(n)?[[0,90000]]:[],
    timing:{start_ms:start-(n+1)*2000,interrupted:n===960,before_ms:n===960?2500:0,fill_ms:0},
  }))
  await page.route(origin+"/api/home",r=>r.fulfill({json:{now:start+1000,cameras:[camera],jobs:{},
    storage:{state:"ready",limit:1e10},destination:{choices:1}}}))
  const cursors=[]
  await page.route(origin+"/api/clips/**",r=>{
    const before=Number(new URL(r.request().url()).pathname.split("/").at(-1))
    cursors.push(before)
    const all=rows.filter(x=>x.id<before)
    return r.fulfill({json:{clips:all.slice(0,512),more:all.length>512}})
  })
  await page.route(origin+"/api/poster/*",r=>r.fulfill({status:204}))
  await page.goto(origin+"/#recordings")
  await page.reload()
  await page.locator("#paging [data-do=more]").waitFor()
  const first=page.locator("#results .recording-day").first()
  assert.equal(await first.locator(".activity-mark").count(),3)
  assert.equal(await first.locator(".break-mark").count(),1)
  assert.equal(await page.locator("#results .recording-day").count(),1)
  assert.deepEqual(cursors.slice(-3),[1098,586,74])
  await page.locator("#paging [data-do=more]").click()
  await page.locator("#results .recording-day").nth(1).waitFor()
  assert.equal(await page.locator("#results .recording-day").count(),2)
  assert.equal(await first.locator(".activity-mark").count(),3)
  assert.equal(await page.locator("#paging [data-do=more]").count(),0)
  assert.deepEqual(errors,[])
})

test("A busy or oversized replay falls back to the original file, and changing tracks advances",async t=>{
  const errors=[]
  const page=await open(errors)
  const sample=await cameraSample(page,t)
  if(!sample) return
  const now=Date.now()
  const clips=[2,1].map(id=>({id,camera:1,origin:"capture",sequence:3,duration:90000,saved:now+id*1000,codec:"h264"}))
  await page.route(origin+"/api/home",r=>r.fulfill({json:{now:now+5000,cameras:[
    {id:1,name:"Side",brand:"ring",method:"ringLive",count:2}],jobs:{},storage:{state:"ready",limit:1e10},destination:{choices:1}}}))
  await page.route(origin+"/api/clips/**",r=>r.fulfill({json:{clips,more:false,replay:true}}))
  await page.route(origin+"/api/poster/*",r=>r.fulfill({status:204}))
  const requests=[]
  let refusal=409
  await page.route(origin+"/api/media/**",r=>{
    const u=new URL(r.request().url())
    const id=+u.pathname.split("/").at(-1)
    const stream=u.searchParams.has("replay")
    requests.push([id,stream])
    if(stream&&refusal)return r.fulfill({status:refusal})
    const codec=stream&&id===2&&requests.filter(([n])=>n===2).length===1?"avc1.42E01E":"avc1.42E01E,opus"
    return r.fulfill({contentType:"video/mp4",body:sample.body,headers:{"x-codec":codec,"x-start":"0","x-duration":"90000"}})
  })
  await page.goto(origin+"/#recordings")
  await page.reload()
  for(refusal of [409,416,0]){
    requests.length=0
    await page.locator(".recording-day").click()
    await page.waitForFunction(()=>Number(document.querySelector("#timelineSeek")?.value)>1300,null,{timeout:7000})
    assert.deepEqual(requests[0],[1,true])
    if(refusal){
      for(const part of [1,2])assert(requests.some(([n,stream])=>n===part&&!stream))
    }else{
      assert(requests.filter(([n])=>n===2).length>=2)
      assert(!requests.some(([n,stream])=>n===1&&!stream))
    }
    await page.keyboard.press("Escape")
    await page.locator("#movie").waitFor({state:"detached"})
  }
  assert.deepEqual(errors,[])
})

test("The day player keeps a single decoder across short recordings with rolling read-ahead",async t=>{
  const errors=[]
  const page=await open(errors)
  const sample=await cameraSample(page,t)
  if(!sample) return
  const start=new Date(2026,5,1,12).getTime()
  const clips=Array.from({length:12},(_,i)=>({id:12-i,camera:1,origin:"capture",sequence:7,
    duration:90000,saved:start+(12-i)*1000,codec:"h264",width:64,height:64,depth:8,
    timing:{start_ms:start+(11-i)*1000,before_ms:i===9?650:0,interrupted:i===9,fill_ms:0}}))
  await page.route(origin+"/api/home",r=>r.fulfill({json:{now:start+14000,cameras:[
    {id:1,name:"Hall",brand:"ring",method:"ringLive",count:12}],jobs:{},storage:{state:"ready",limit:1e10},destination:{choices:1}}}))
  await page.route(origin+"/api/clips/**",r=>r.fulfill({json:{clips,more:false,replay:true}}))
  await page.route(origin+"/api/poster/*",r=>r.fulfill({status:204}))
  const progress=[],plain=[]
  await page.route(origin+"/api/media/**",async r=>{
    const u=new URL(r.request().url())
    const id=+u.pathname.split("/").at(-1)
    if(!u.searchParams.has("replay")){
      plain.push(id)
      return r.fulfill({contentType:"video/mp4",body:sample.body})
    }
    progress.push(id)
    if(id>1)await new Promise(done=>setTimeout(done,130))
    return r.fulfill({contentType:"video/mp4",body:sample.body,
      headers:{"x-codec":"avc1.42E01E,opus","x-start":"0","x-duration":id===1?"90225":"90000"}})
  })
  await page.goto(origin+"/#recordings")
  await page.reload()
  const card=page.locator(".recording-day")
  await card.waitFor()
  await page.evaluate(()=>{
    window.events=[]
    window.offsets=[]
    const descriptor=Object.getOwnPropertyDescriptor(SourceBuffer.prototype,"timestampOffset")
    Object.defineProperty(SourceBuffer.prototype,"timestampOffset",{...descriptor,set(value){
      window.offsets.push(value)
      descriptor.set.call(this,value)
    }})
    for(const name of ["waiting","playing","loadstart","error"])document.addEventListener(name,e=>{
      if(e.target.id==="movie")window.events.push(name)
    },true)
  })
  await card.click()
  await page.waitForFunction(()=>Number(document.querySelector("#timelineSeek")?.value)>3000,null,{timeout:8500})
  assert.deepEqual(plain,[])
  assert.deepEqual(progress.slice(0,4),[1,2,3,4])
  assert.deepEqual(await page.evaluate(()=>window.offsets.slice(0,3)),[0,1.0025,2.0025])
  assert(progress.length<12)
  const trace=await page.evaluate(()=>window.events)
  assert.equal(trace.filter(n=>n==="loadstart").length,1)
  assert(!trace.slice(trace.indexOf("playing")+1).includes("waiting"))
  assert(!trace.includes("error"))
  await page.locator("#dayPlay").click()
  await page.locator("#timelineSeek").evaluate(e=>{
    e.value=10900
    e.dispatchEvent(new Event("input"))
    e.dispatchEvent(new Event("change"))
  })
  await page.waitForFunction(()=>document.querySelector("#movie")?.readyState>=2&&document.querySelector("#movie").paused)
  assert.equal(Number(await page.locator("#timelineSeek").inputValue()),10900)
  await page.locator("#dayPlay").click()
  await page.waitForFunction(()=>Number(document.querySelector("#timelineSeek")?.value)>11200)
  assert(progress.includes(11))
  await page.keyboard.press("Escape")
  await page.locator("#movie").waitFor({state:"detached"})
  assert.deepEqual(errors,[])
})

test("Recording timeline joins camera parts, preserves breaks and advances without another tap", async t => {
  const errors = []
  const page = await open(errors)
  const sample = await cameraSample(page,t)
  if (!sample) return
  const start = new Date(2026,2,8,12).getTime()
  const rows = [3,2,1].map(id => ({
    id, camera:1, sequence:7, origin:"capture", duration:90000, saved:start+id*1000+(id===3?2300:0),
    timing:{start_ms:start+(id-1)*1000+(id===3?2300:0),before_ms:id===3?2300:0,
      interrupted:id===3,fill_ms:id===1?60:0},motion:id===2?[[18000,45000]]:[],
    width:64,height:64,depth:8,codec:"h264",bytes:sample.body.length,
  }))
  const outside = {...rows[2],id:4,camera:2,sequence:9}
  const upload = {...rows[2],id:5,origin:"upload",sequence:null}
  const cameras = [1,2].map(id=>({id,name:"Entry "+id,brand:"other",method:"direct",count:3}))
  let indexed = false
  await page.route(origin + "/api/home",r=>r.fulfill({json:{now:start+6000,cameras,jobs:{},
    storage:{state:"ready",limit:2e9},destination:{choices:1}}}))
  await page.route(origin + "/api/clips/**",r=>{
    const id = +new URL(r.request().url()).pathname.split("/")[3]
    const clips = id ? rows.filter(c=>c.camera===id) : [upload,outside,...rows]
    indexed = true
    return r.fulfill({json:{clips,more:false}})
  })
  await page.route(origin+"/api/poster/*",r=>r.fulfill({status:204}))
  const media = []
  await page.route(origin+"/api/media/*",r=>{
    media.push(+new URL(r.request().url()).pathname.split("/").at(-1))
    return r.fulfill({contentType:"video/mp4",body:sample.body})
  })
  await page.goto(origin + "/#recordings")
  await page.reload()
  await page.locator(".clip").first().waitFor()
  assert(indexed)
  assert.equal(await page.locator("#results .clip").count(),3,"separate files in a continuous run flooded Recordings")
  assert.equal(await page.locator(".recording-day").count(),2)
  const card = page.locator(".recording-day").filter({hasText:"Entry 1"})
  for (const width of [320,390,1024]) {
    await page.setViewportSize({width,height:770})
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth))
    assert.equal(await card.locator(".break-mark").count(),1)
    const badge=await card.locator(".motion-tag").boundingBox()
    const thumb=await card.locator(".thumb").boundingBox()
    assert(badge.x>=thumb.x&&badge.x+badge.width<=thumb.x+thumb.width&&badge.y>=thumb.y&&badge.y+badge.height<=thumb.y+thumb.height,"Motion badge must fit inside the thumbnail")
  }
  await card.click()
  await page.locator("#timelineSeek").waitFor()
  await page.waitForFunction(()=>document.querySelector("#movie")?.readyState>=2)
  assert(media.includes(1))
  assert.equal(await page.locator("#movie").evaluate(v=>v.controls),false)
  await page.locator("#movie").evaluate(v=>v.pause())
  await page.locator("#dayPlay").click()
  assert.equal(await page.locator("#movie").evaluate(v=>v.paused),false)
  await page.locator("#dayPlay").click()
  assert.equal(await page.locator("#movie").evaluate(v=>v.paused),true)
  await page.locator("#daySound").click()
  assert.equal(await page.locator("#movie").evaluate(v=>v.muted),true)
  for (const width of [320,390,1024]) {
    await page.setViewportSize({width,height:750})
    for(const control of ["#dayPlay","#daySound","#dayBack","#dayNext"]) {
      const b=await page.locator(control).boundingBox()
      assert(b&&b.width>=44&&b.height>=44&&b.x>=0&&b.x+b.width<=width)
    }
  }
  assert.equal(await page.locator(".event-list button").count(),1)
  assert.match(await page.locator("#coverageNote").innerText(),/2\.3/)
  assert.match(await page.locator("#coverageNote").innerText(),/audio/i)
  await page.locator("#movie").evaluate(video=>{video.currentTime=video.duration-0.05;return video.play()})
  await page.waitForFunction(()=>document.querySelector("#movie").src.endsWith("/2"))
  await page.locator("#timelineSeek").evaluate(control=>{
    control.value="3000"
    control.dispatchEvent(new Event("input",{bubbles:true}))
    control.dispatchEvent(new Event("change",{bubbles:true}))
  })
  await page.waitForFunction(()=>document.querySelector("#movie").src.endsWith("/3"))
  assert.match(await page.locator("#timelineStatus").innerText(),/gap/i)
  await page.locator(".event-list button").first().click()
  await page.waitForFunction(()=>document.querySelector("#movie").src.endsWith("/2"))
  await page.keyboard.press("Escape")
  assert(!await page.locator("#movie").count())
  assert.deepEqual(errors,[])
})

test("motion alerts require this browser to opt in and can be removed", async()=>{
  const errors=[]
  const page=await open(errors,()=>{
    let current=null
    window.questionCount=0
    const permission={permission:"default",requestPermission:async()=>{
      window.questionCount++
      return permission.permission="granted"
    }}
    const pushManager={getSubscription:async()=>current,subscribe:async opts=>{
      const bytes=opts.applicationServerKey
      if(!opts.userVisibleOnly||bytes.length!==65||bytes[0]!==4||!bytes.slice(1).every(x=>x===255))throw Error()
      return current={endpoint:"https://web.push.apple.com/example",toJSON(){return {endpoint:this.endpoint,keys:{p256dh:"fixture",auth:"fixture"}}},
        unsubscribe:async()=>{current=null;return true}}
    }}
    Object.defineProperty(window,"Notification",{value:permission})
    Object.defineProperty(window,"PushManager",{value:class {}})
    Object.defineProperty(navigator,"serviceWorker",{value:{register:async()=>({pushManager}),ready:Promise.resolve({pushManager}),addEventListener:()=>{}}})
  })
  const calls=[]
  await page.route("**/api/alerts",route=>{
    const body=route.request().postDataJSON()
    calls.push(body.action)
    assert.equal(route.request().headers()["x-argus"],"1")
    const key=Buffer.from([4,...Array(64).fill(255)]).toString("base64url")
    return route.fulfill({json:body.action==="key"?{key}:{ok:true}})
  })
  const bell=page.locator('[data-do="alerts"]')
  await bell.click()
  assert.equal(await page.evaluate(()=>window.questionCount),0)
  assert.deepEqual(calls,[])
  await page.locator("#pushToggle").click()
  await page.waitForFunction(()=>document.querySelector("#pushToggle")?.getAttribute("aria-pressed")==="true")
  assert.deepEqual(calls,["key","subscribe"])
  assert.equal(await page.evaluate(()=>window.questionCount),1)
  await page.locator("#pushToggle").click()
  await page.waitForFunction(()=>document.querySelector("#pushToggle")?.getAttribute("aria-pressed")==="false")
  assert.deepEqual(calls,["key","subscribe","remove"])
  await page.keyboard.press("Escape")
  for(const width of [320,375,720]){
    await page.setViewportSize({width,height:650})
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth))
  }
  assert.deepEqual(errors,[])
})
test("worker shows a generic locked-screen alert and opens only Argus",async()=>{
  const listeners={},seen=[],opened=[]
  const self={navigator:{language:"en"},location:{origin},addEventListener:(name,f)=>{listeners[name]=f},
    clients:{openWindow:async url=>opened.push(url),matchAll:async()=>[]},
    registration:{showNotification:async(title,opts)=>seen.push([title,opts.body])}}
  require("node:vm").runInNewContext(read("sw.js"),{self,URL})
  let done
  listeners.push({data:{text:()=>"motion"},waitUntil:p=>{done=p}})
  await done
  assert.deepEqual(seen,[["Argus","Motion detected"]])
  listeners.notificationclick({notification:{close(){}},waitUntil:p=>{done=p}})
  await done
  assert.equal(new URL(opened[0],origin).href,origin+"/#recordings")
})

test("Clock holds keep sound, unknown file times do not invent losses and distinct sessions stay separate", async () => {
  const errors=[]
  const page=await open(errors)
  const result=await page.evaluate(async()=>{
    const {timeline}=await import("/timeline.js")
    const base={camera:1,sequence:1,origin:"capture",duration:90000}
    const clips=[
      {...base,id:1,saved:5000},
      {...base,id:2,saved:13000},
      {...base,id:3,saved:14000,timing:{start_ms:13000,holds:[[9000,54000]],before_ms:0,fill_ms:60}},
      {...base,id:4,saved:20000,sequence:2,timing:{start_ms:19000,before_ms:0,silent:true}},
    ]
    const line=timeline(clips)
    return {holds:line.holds,fill:line.fill,estimated:line.estimated,missed:line.breaks.map(b=>b.gap),
      sessions:line.sessions?.length, begin:line.spans[1].at,third:line.spans[2].at}
  })
  assert.deepEqual(result,{holds:[{at:2100,gap:500}],fill:1060,estimated:true,missed:[],sessions:1,begin:1000,third:2000})
  assert.deepEqual(errors,[])
})

test("In-app movement flags fresh recorded motion once per camera and respects each local switch",async()=>{
  const errors=[]
  const page=await open(errors)
  const check=await page.evaluate(async()=>{
    const {updateAlerts}=await import("/alerts.js")
    const seen=[]
    function sample(now,id,at,watch=false,phase="recording"){
      const jobs={1:{phase:"recording"},2:{phase:"recording"}}
      jobs[id]={phase,watch,last_motion_ms:at}
      updateAlerts({jobs,now},ids=>seen.push(ids))
    }
    sample(50000,1,30000)
    sample(50000,1,50001)
    sample(50001,1,50000)
    sample(50002,1,50000)
    sample(50100,1,50100)
    sample(50200,2,50200)
    sample(70000,2,70000,true)
    sample(71000,1,71000,false,"stopped")
    sample(72000,1,72000)
    return seen
  })
  assert.deepEqual(check,[["1"],["2"],["1"]])
  await page.locator('[data-do="alerts"]').click()
  await page.locator("#inAppToggle").click()
  assert.equal(await page.locator("#inAppToggle").getAttribute("aria-pressed"),"false")
  assert.equal(await page.evaluate(async()=>{
    const {updateAlerts}=await import("/alerts.js")
    let calls=0
    updateAlerts({now:100000,jobs:{2:{phase:"recording",last_motion_ms:99999}}},()=>calls++)
    return calls
  }),0)
  assert.deepEqual(errors,[])
})

test("A shared browser renews only the active member and cannot re-enable a removed subscription",async()=>{
  const errors=[]
  const page=await open(errors)
  const result=await page.evaluate(async()=>{
    const calls=[]
    const device={toJSON:()=>({endpoint:"https://web.push.apple.com/example",keys:{}}),unsubscribe:async()=>true}
    const pushManager={getSubscription:async()=>device}
    Object.defineProperty(window,"Notification",{value:{permission:"granted"}})
    Object.defineProperty(window,"PushManager",{value:class {}})
    Object.defineProperty(navigator,"serviceWorker",{value:{ready:Promise.resolve({pushManager})}})
    localStorage.setItem("argus.alerts.push","on")
    localStorage.setItem("argus.alerts.renewed",String(Date.now()))
    const {renewAlerts,alertSettings}=await import("/alerts.js?renew")
    const started=Promise.withResolvers(),complete=Promise.withResolvers()
    let active=false,delay=false,change
    const key=btoa(String.fromCharCode(4)+"a".repeat(64)).replace(/=+$/,"")
    const request=async(_,data)=>{
      calls.push(data.action)
      if(data.action==="renew" && delay){started.resolve();await complete.promise}
      if(data.action==="subscribe")active=true
      if(data.action==="remove")active=false
      return {active,key}
    }
    const open=async()=>{
      alertSettings({t:{},dialog:(_,html)=>document.body.innerHTML=html,request,task:work=>{change=work()}})
      const button=document.getElementById("pushToggle")
      while(button.disabled)await new Promise(resolve=>setTimeout(resolve,1))
      return button
    }
    const button=await open()
    const states=[button.getAttribute("aria-pressed")]
    button.click()
    await change
    states.push(button.getAttribute("aria-pressed"))
    delay=true
    const renewal=renewAlerts(request)
    await started.promise
    button.click()
    await new Promise(resolve=>setTimeout(resolve,0))
    complete.resolve()
    await Promise.all([change,renewal])
    states.push(button.getAttribute("aria-pressed"))
    return [calls,states,active]
  })
  assert.deepEqual(result,[["renew","key","subscribe","renew","remove"],["false","true","false"],false])
  assert.deepEqual(errors,[])
})

test("A session boundary uses the adjacent recording clocks after drift and consolidation", async()=>{
  const errors=[]
  const page=await open(errors)
  const result=await page.evaluate(async()=>{
    const {timeline}=await import("/timeline.js")
    const part=(id,sequence,start_ms,duration,end_ms)=>({
      id, camera:1, sequence, origin:"capture", duration:90*duration, saved:start_ms+duration+250,
      timing:{start_ms,end_ms,before_ms:0}
    })
    const start=part(1,1,10000,60000)
    const last=part(2,1,65000,10000,73500)
    const first=part(3,2,77152,2000)
    first.motion=[[45000,90000]]
    const a=timeline([first,start,last])
    const earlier=timeline([part(1,1,10000,1000),part(2,1,15000,1000),part(3,2,16100,1000)])
    const overlap=timeline([last,part(3,2,73400,2000)])
    return {gap:a.sessions[0].gap,end:a.end,until:a.until,marker:a.marks[0],crossings:a.breaks,
      adjacent:earlier.sessions[0].gap,overlap:overlap.sessions[0].gap,total:overlap.end}
  })
  assert.deepEqual(result,{gap:3652,end:75652,until:79152,marker:{at:74152,time:77652},
    crossings:[],adjacent:100,overlap:0,total:12000})
  assert.deepEqual(errors,[])
})
