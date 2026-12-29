import { expect, test } from '@playwright/test'

test('guide accepts local and raster assets and isolates external links', async ({ page }) => {
  await page.goto('/')
  const result = await page.evaluate(async () => {
    const file = '/src/components/guide/sanitizeGuide.ts'
    const { sanitizeGuide } = await import(/* @vite-ignore */ file)
    const template = document.createElement('template')
    template.innerHTML = sanitizeGuide(
      '<img src="/docs/guide/example.png" onerror="unused"><img src="data:image/png;base64,YQ==">' +
      '<img src="data:image/svg+xml;base64,YQ=="><img src="/docs/guide/../outside.png">' +
      '<img src="/docs/guide/%2e%2e/private"><a href="#section">internal</a>' +
      '<a href="https://example.org/" target="_blank" rel="opener">link</a>' +
      '<a href="javascript:void(0)">invalid</a><script>unused</script>')
    const doc = template.content
    return {
      images: Array.from(doc.querySelectorAll('img'), image => image.getAttribute('src')),
      links: Array.from(doc.querySelectorAll('a'), link => [link.getAttribute('href'), link.rel]),
      unsafe: doc.querySelectorAll('script, [target], [onerror]').length,
    }
  })
  expect(result.images).toEqual(['/docs/guide/example.png', 'data:image/png;base64,YQ==', null, null, null])
  expect(result.links).toEqual([['#section', ''], ['https://example.org/', 'noopener noreferrer'], [null, '']])
  expect(result.unsafe).toBe(0)
})
