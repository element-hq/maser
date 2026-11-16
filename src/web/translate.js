// Bergamot (Mozilla's translation engine: `translate/` beside the page, put there by
// web/build.sh) is loaded when a translation is first asked for: its wrapper, which starts a
// worker with the engine's own wasm and fetches a model for each pair of languages (by way of
// English where there is none for the pair).
let translator
export async function translate(from, to, texts) {
  if (!translator) {
    const { BatchTranslator } = await import(new URL('translate/translator.js', document.baseURI).href)
    translator = new BatchTranslator()
  }
  return Promise.all(texts.map(async text => (await translator.translate({ from, to, text, html: false })).target.text))
}
