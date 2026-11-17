// Bergamot (Mozilla's translation engine: `translate/` beside the page, put there by
// web/build.sh) is loaded when a translation is first asked for: its wrapper, which starts a
// worker with the engine's own wasm and fetches a model for each pair of languages (by way of
// English where there is none for the pair).
let translator
export async function translate(from, to, texts) {
  if (!translator) {
    const { BatchTranslator } = await import(new URL('translate/translator.js', document.baseURI).href)
    const registry = new Blob([JSON.stringify(await models())], { type: 'application/json' })
    translator = new BatchTranslator({ registryUrl: URL.createObjectURL(registry) })
    // (The models are gzipped there, as files: not as an encoding the browser would undo.)
    translator.backing.fetch = async url => {
      const got = await fetch(url, { credentials: 'omit' })
      if (!got.ok) throw new Error(`${url}: ${got.status}`)
      return new Response(got.body.pipeThrough(new DecompressionStream('gzip'))).arrayBuffer()
    }
  }
  return Promise.all(texts.map(async text => (await translator.translate({ from, to, text, html: false })).target.text))
}

// The models Firefox translates with, from Mozilla's bucket of them (far more languages than
// Bergamot's own has; Firefox's own CDN for them refuses Chrome), as the registry the wrapper
// wants: `fromto` (two letters each: what else there is, is left out) to the files of the
// pair's released model. The bucket lets pages on localhost fetch from it and no others of
// ours: those ask for `translate-models/` beside the page, which the host is to proxy to it
// (web/_redirects, for Netlify).
async function models() {
  const base =
    location.hostname === 'localhost'
      ? 'https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/'
      : new URL('translate-models/', document.baseURI).href
  const { models } = await (await fetch(base + 'db/models.json')).json()
  const parts = { model: 'model', lexicalShortlist: 'lex', vocab: 'vocab', srcVocab: 'srcvocab', trgVocab: 'trgvocab' }
  const out = {}
  for (const [pair, built] of Object.entries(models)) {
    const m = built.find(m => /^Release( Desktop)?$/.test(m.releaseStatus))
    if (m && pair.length === 5)
      out[pair.replace('-', '')] = Object.fromEntries(
        Object.entries(m.files).map(([part, f]) => [parts[part], { name: base + f.path }]),
      )
  }
  return out
}
