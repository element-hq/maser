// The web build's voice messages, end to end in headless Chrome (Playwright, with Chrome's
// fake microphone): record one, hear its preview, send it, and after a reload play it from
// the timeline. What "plays" is every buffer scheduled on an AudioContext, counted.
// usage: web/build.sh quick && web/serve.sh &    (and a homeserver with a test user in a room)
//        URL='http://localhost:8090/?MASER_HS=...&MASER_LOGIN=user:pw&MASER_OPEN=room&MASER_KEYS=later' \
//          PROFILE=/tmp/some-dir node web/voice-test.mjs     (needs `npm i playwright-core`)
// ponytail: clicks are at fixed places in a 1100x700 window (the canvas has no DOM to query),
// and the room is taken to have nothing below the message sent: move them with the layout.
import { chromium } from 'playwright-core'
const ctx = await chromium.launchPersistentContext(process.env.PROFILE, {
  channel: 'chrome', headless: true, viewport: { width: 1100, height: 700 }, permissions: ['microphone'],
  args: ['--enable-unsafe-swiftshader', '--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
})
await ctx.addInitScript(() => {
  window.__loud = 0 // samples sent to the speaker that were not silence
  const start = AudioBufferSourceNode.prototype.start
  AudioBufferSourceNode.prototype.start = function (...a) {
    const d = this.buffer.getChannelData(0)
    if (d.some((s) => Math.abs(s) > 0.01)) window.__loud += d.length
    return start.apply(this, a)
  }
})
const page = ctx.pages()[0] || (await ctx.newPage())
const sleep = (s) => new Promise((r) => setTimeout(r, s * 1000))
const click = async (x, y, then = 1) => (await page.mouse.click(x, y), await sleep(then))
const loud = () => page.evaluate('window.__loud')
const check = (ok, what) => (console.log(ok ? 'ok  ' : 'FAIL', what), ok || (process.exitCode = 1))

await page.goto(process.env.URL, { waitUntil: 'load' })
await sleep(10)
await click(1076, 672) // the composer's +
await click(1010, 591, 4) // Send voice message: four seconds of the fake microphone's beeps
await click(1055, 670) // Stop
check((await loud()) === 0, 'the preview is silent until played')
await click(438, 671, 5) // its play button
const heard = await loud()
check(heard > 24000, `the preview plays what was recorded (${heard} samples of sound)`)
await click(1076, 670, 5) // send
await page.screenshot({ path: `${process.env.PROFILE}/sent.png` })

await page.reload({ waitUntil: 'load' })
await sleep(10)
await click(455, 611, 5) // the message's play button, in the timeline
const again = await loud()
check(again > 24000, `the sent message plays from the timeline (${again} samples of sound)`)
await ctx.close().catch(() => {})
process.exit()
