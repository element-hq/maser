// The browser's side of voice messages (voice.rs): the microphone and the speaker through
// WebAudio, as 48 kHz mono floats, and Opus through WebCodecs (encoding) and decodeAudioData.

const RATE = 48000

/// The Opus packets (20 ms each) of 48 kHz mono samples, a whole number of frames of them.
export async function encode(pcm) {
  const packets = []
  let failed
  const enc = new AudioEncoder({
    output: (chunk) => {
      const b = new Uint8Array(chunk.byteLength)
      chunk.copyTo(b)
      packets.push(b)
    },
    error: (e) => (failed = e),
  })
  enc.configure({ codec: 'opus', sampleRate: RATE, numberOfChannels: 1, bitrate: 24000 })
  for (let at = 0; at < pcm.length; at += RATE) {
    const data = pcm.subarray(at, at + RATE)
    enc.encode(new AudioData({ format: 's16', sampleRate: RATE, numberOfChannels: 1, numberOfFrames: data.length, timestamp: (at / RATE) * 1e6, data }))
  }
  await enc.flush()
  enc.close()
  if (failed) throw String(failed)
  return packets
}

/// An audio file's sound, mixed down to mono at 48 kHz.
export async function decode(bytes) {
  const buf = await new OfflineAudioContext(1, 1, RATE).decodeAudioData(bytes.buffer)
  const out = new Float32Array(buf.length)
  for (let c = 0; c < buf.numberOfChannels; c++) {
    const from = buf.getChannelData(c)
    for (let i = 0; i < out.length; i++) out[i] += from[i] / buf.numberOfChannels
  }
  return out
}

/// Whatever a start returned: stop it.
export function stop(handle) {
  handle.stop()
}

// What the microphone hears, handed over from the audio thread 50 ms at a time.
const TAP = URL.createObjectURL(
  new Blob(
    [
      `registerProcessor('tap', class extends AudioWorkletProcessor {
        held = new Float32Array(2400)
        n = 0
        process(inputs) {
          const from = inputs[0][0]
          if (!from) return true
          this.held.set(from, this.n)
          this.n += from.length
          if (this.n + from.length > this.held.length) {
            this.port.postMessage(this.held.slice(0, this.n))
            this.n = 0
          }
          return true
        }
      })`,
    ],
    { type: 'text/javascript' },
  ),
)

/// The microphone called `device` (else the default) to `onPcm`, until stopped.
export function micStart(device, onPcm, onError) {
  let stopped = false
  let stream, ctx
  ;(async () => {
    const all = device ? await navigator.mediaDevices.enumerateDevices() : []
    const id = all.find((d) => d.kind === 'audioinput' && d.label === device)?.deviceId
    stream = await navigator.mediaDevices.getUserMedia({ audio: { deviceId: id ? { exact: id } : undefined, channelCount: 1 } })
    if (stopped) return stream.getTracks().forEach((t) => t.stop())
    // (At 48 kHz whatever the microphone's rate: the context resamples.)
    ctx = new AudioContext({ sampleRate: RATE })
    await ctx.audioWorklet.addModule(TAP)
    if (stopped) return ctx.close()
    const tap = new AudioWorkletNode(ctx, 'tap', { numberOfOutputs: 0 })
    tap.port.onmessage = (e) => stopped || onPcm(e.data)
    ctx.createMediaStreamSource(stream).connect(tap)
  })().catch((e) => onError(e.message || String(e)))
  return {
    stop() {
      stopped = true
      stream?.getTracks().forEach((t) => t.stop())
      ctx?.close()
    },
  }
}

/// A speaker that plays what `pull(n)` gives (the next n samples), until stopped.
// ponytail: filled from a timer, a fifth of a second ahead: a pause or a seek is heard that
// much late, and a throttled background tab can run it dry. An AudioWorklet fed through a
// ring buffer if either matters.
export function speakerStart(pull) {
  const ctx = new AudioContext({ sampleRate: RATE })
  let next = 0
  const fill = () => {
    while (next < ctx.currentTime + 0.2) {
      const samples = pull(RATE / 20)
      const buf = ctx.createBuffer(1, samples.length, RATE)
      buf.copyToChannel(samples, 0)
      const node = ctx.createBufferSource()
      node.buffer = buf
      node.connect(ctx.destination)
      next = Math.max(next, ctx.currentTime + 0.02)
      node.start(next)
      next += samples.length / RATE
    }
  }
  fill()
  const timer = setInterval(fill, 50)
  return {
    stop() {
      clearInterval(timer)
      ctx.close()
    },
  }
}
