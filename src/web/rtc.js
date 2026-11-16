// The browser's side of calls (rtc.rs): a WebTransport session to the SFU, the microphone and
// camera through WebCodecs (Opus, VP8), and what peers send decoded into <audio> and <video>
// elements, the videos laid over the canvas where the app draws their tiles. Bytes cross to
// and from the wasm side already encoded: it frames, encrypts and routes them.
// ponytail: Chromium only (MediaStreamTrackProcessor/Generator on the main thread); Safari and
// Firefox need their worker-side equivalents.

const copy = (chunk) => {
  const b = new Uint8Array(chunk.byteLength)
  chunk.copyTo(b)
  return b
}

// ---- the session

/// Open a session; `hash` (base64 SHA-256) is the SFU's certificate where it is self-signed.
export async function connect(url, hash) {
  const options = hash
    ? { serverCertificateHashes: [{ algorithm: 'sha-256', value: Uint8Array.from(atob(hash), (c) => c.charCodeAt(0)) }] }
    : {}
  const wt = new WebTransport(url, options)
  await wt.ready
  // (Control outranks media: csfu-transport's CONTROL_STREAM_PRIORITY.)
  const control = await wt.createBidirectionalStream({ sendOrder: 200 })
  const writer = control.writable.getWriter()
  return {
    /// Start reading: control bytes as they come, each media stream whole, and the end.
    start(onControl, onMedia, onClosed) {
      ;(async () => {
        const r = control.readable.getReader()
        for (;;) {
          const { value, done } = await r.read()
          if (done) break
          onControl(value)
        }
      })().catch(() => {})
      ;(async () => {
        const r = wt.incomingUnidirectionalStreams.getReader()
        for (;;) {
          const { value: stream, done } = await r.read()
          if (done) break
          new Response(stream).arrayBuffer().then((b) => onMedia(new Uint8Array(b)), () => {})
        }
      })().catch(() => {})
      wt.closed.then(onClosed, onClosed)
    },
    control(bytes) {
      writer.write(bytes.slice()).catch(() => {})
    },
    /// One frame on a stream of its own, abandoned if not written within `ttl` ms (0: never).
    media(bytes, order, ttl) {
      const data = bytes.slice()
      ;(async () => {
        const w = (await wt.createUnidirectionalStream({ sendOrder: order })).getWriter()
        const late = ttl > 0 && setTimeout(() => w.abort().catch(() => {}), ttl)
        await w.write(data)
        await w.close()
        clearTimeout(late)
      })().catch(() => {})
    },
    close() {
      try { wt.close() } catch {}
    },
  }
}

// ---- devices

const named = async (kind, name) =>
  name && (await navigator.mediaDevices.enumerateDevices()).find((d) => d.kind === kind && d.label === name)?.deviceId

/// The microphones' and cameras' names (known once one has been allowed).
export async function devices() {
  const all = await navigator.mediaDevices.enumerateDevices()
  const of = (kind) => all.filter((d) => d.kind === kind && d.label).map((d) => d.label)
  return [of('audioinput'), of('videoinput')]
}

/// Whatever a start returned: stop it.
export function stop(handle) {
  handle.stop()
}

// ---- the microphone: Opus packets (20 ms, 48 kHz mono) to `onPacket`

export function micStart(device, onPacket, onError) {
  let stopped = false
  let track
  ;(async () => {
    const id = await named('audioinput', device)
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: { deviceId: id ? { exact: id } : undefined, channelCount: 1, sampleRate: 48000, echoCancellation: true },
    })
    track = stream.getAudioTracks()[0]
    if (stopped) return track.stop()
    const enc = new AudioEncoder({ output: (chunk) => onPacket(copy(chunk)), error: (e) => onError(String(e)) })
    const { sampleRate = 48000, channelCount = 1 } = track.getSettings()
    enc.configure({ codec: 'opus', sampleRate, numberOfChannels: channelCount, bitrate: 24000 })
    const reader = new MediaStreamTrackProcessor({ track }).readable.getReader()
    for (;;) {
      const { value, done } = await reader.read()
      if (done || stopped) break
      enc.encode(value)
      value.close()
    }
    enc.close()
  })().catch((e) => onError(String(e)))
  return {
    stop() {
      stopped = true
      track?.stop()
    },
  }
}

// ---- the camera: VP8 at each of `layers` ([width, height, bits/s, frames/s] each) to `onChunk`

let camera // the one running, for `camKeyframe`

export function camStart(device, layers, onChunk, onError) {
  let stopped = false
  let track
  const specs = []
  for (let i = 0; i < layers.length; i += 4) specs.push(layers.slice(i, i + 4))
  const me = { want: specs.map(() => true), stop() { stopped = true; track?.stop(); tileRemove('you') } }
  camera = me
  ;(async () => {
    const id = await named('videoinput', device)
    const [w, h, , fps] = specs[0]
    const stream = await navigator.mediaDevices.getUserMedia({
      video: { deviceId: id ? { exact: id } : undefined, width: { ideal: w }, height: { ideal: h }, frameRate: { ideal: fps } },
    })
    track = stream.getVideoTracks()[0]
    if (stopped) return track.stop()
    tile('you').video.srcObject = stream // our own preview is the camera itself
    const encoders = specs.map(([width, height, bitrate, framerate], i) => {
      const enc = new VideoEncoder({
        output: (chunk) => onChunk(i, copy(chunk), chunk.type === 'key', chunk.duration ?? 1e6 / framerate),
        error: (e) => onError(String(e)),
      })
      enc.configure({ codec: 'vp8', width, height, bitrate, framerate, latencyMode: 'realtime' })
      return enc
    })
    const reader = new MediaStreamTrackProcessor({ track }).readable.getReader()
    for (let n = 0; ; n++) {
      const { value: frame, done } = await reader.read()
      if (done || stopped) break
      encoders.forEach((enc, i) => {
        // (The smallest layer at half the rate, as natively; nothing queues behind a slow encoder.)
        if ((i === 2 && n % 2) || enc.encodeQueueSize > 2) return
        enc.encode(frame, { keyFrame: me.want[i] })
        me.want[i] = false
      })
      frame.close()
    }
    encoders.forEach((enc) => enc.close())
  })().catch((e) => onError(String(e)))
  return me
}

/// Every layer's next frame is a keyframe.
export function camKeyframe() {
  camera?.want.fill(true)
}

// ---- peers' sound: one decoder and <audio> each

export function audioSink() {
  const gen = new MediaStreamTrackGenerator({ kind: 'audio' })
  const writer = gen.writable.getWriter()
  const el = new Audio()
  el.srcObject = new MediaStream([gen])
  el.play().catch(() => {})
  const dec = new AudioDecoder({ output: (data) => writer.write(data).catch(() => {}), error: () => {} })
  dec.configure({ codec: 'opus', sampleRate: 48000, numberOfChannels: 1 })
  let at = 0
  // ponytail: played as it arrives; a jitter buffer (an AudioWorklet's) if it comes out choppy.
  return {
    push(bytes) {
      if (dec.state !== 'configured') return
      dec.decode(new EncodedAudioChunk({ type: 'key', timestamp: at, data: bytes.slice() }))
      at += 20000
    },
    stop() {
      el.srcObject = null
      gen.stop()
      if (dec.state !== 'closed') dec.close()
    },
  }
}

export function audioPush(sink, bytes) {
  sink.push(bytes)
}

// ---- tiles: a <video> per member, over the canvas where the app draws its tile

const tiles = new Map()

function tile(id) {
  let t = tiles.get(id)
  if (t) return t
  const video = document.createElement('video')
  video.autoplay = video.muted = video.playsInline = true
  video.style.cssText = 'position: fixed; display: none; object-fit: cover; background: #000; border-radius: 6px; pointer-events: none;'
  document.body.append(video)
  tiles.set(id, (t = { video }))
  return t
}

/// A peer's next VP8 chunk: decoded into their tile (which starts at a keyframe, and after an
/// error waits for the next).
export function tilePush(id, bytes, key) {
  const t = tile(id)
  if (!t.dec) {
    const gen = new MediaStreamTrackGenerator({ kind: 'video' })
    const writer = gen.writable.getWriter()
    t.video.srcObject = new MediaStream([gen])
    t.gen = gen
    t.at = 0
    const start = () => {
      t.started = false
      t.dec = new VideoDecoder({ output: (frame) => writer.write(frame).catch(() => frame.close()), error: start })
      t.dec.configure({ codec: 'vp8' })
    }
    start()
  }
  if (!t.started && !key) return
  t.started = true
  t.dec.decode(new EncodedVideoChunk({ type: key ? 'key' : 'delta', timestamp: (t.at += 33333), data: bytes.slice() }))
}

/// Where a tile is this frame, in CSS pixels.
export function tilePlace(id, x, y, w, h) {
  const s = tile(id).video.style
  s.left = x + 'px'
  s.top = y + 'px'
  s.width = w + 'px'
  s.height = h + 'px'
  s.display = 'block'
}

/// Out of sight until placed again (each frame begins so).
export function tilesHide() {
  for (const t of tiles.values()) t.video.style.display = 'none'
}

/// A member's tile is done with (all of them, with no `id`).
export function tileRemove(id) {
  for (const [k, t] of tiles) {
    if (id !== undefined && k !== id) continue
    t.video.remove()
    t.gen?.stop()
    if (t.dec && t.dec.state !== 'closed') t.dec.close()
    tiles.delete(k)
  }
}
